//! Resolution-stage behavior of the cooperative bank-pick job: assessing the
//! chosen route and settling first/many-target results.

use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Instant;

use super::super::result::{
    assess_bank_route, BankAssessmentWork, BankWalkGrant, PickKind, PickResult,
};
use super::super::spec::{BankPickSearchKind, BankPickStage};
use super::{record_result, timeout_fallback_due, CooperativeBankPickJob};
use api::work::{BankPickPhase, StepContext, StepOutcome};
use script::combat::risk::RouteAssessment;
use script::native::WalkRefusal;
use script::native_bank::ServicePickOutcome;

impl CooperativeBankPickJob {
    pub(super) fn assess_candidate(
        &mut self,
        index: usize,
        route: nav_planner::router::CompactRoute,
    ) {
        let native = self.job.request.native.as_ref().expect("native First");
        let access_tile = route.destination();
        let ticks = route.ticks();
        let route_bytes = nav_planner::producer::compact_route_storage_bytes(&route)
            .expect("preflight bounds the compact route");
        let future = assess_bank_route(
            Arc::clone(&native.world),
            self.job.request.lease.clone(),
            native.admission,
            Some(route),
        );
        self.assessing = Some(BankAssessmentWork {
            retained_bytes: route_bytes
                + std::mem::size_of_val(&future)
                + self.input.assessment_scratch_bytes,
            future: Box::pin(future),
            index,
            access_tile,
            ticks,
        });
        self.stage = BankPickStage::Assess;
    }

    pub(super) fn finish_assessment(
        &mut self,
        assessment: Option<Arc<RouteAssessment>>,
        refusal: Option<WalkRefusal>,
    ) {
        let work = self.assessing.take().expect("completed assessment");
        if refusal.is_some() {
            // A separately ranked Mage bank must not replace an admitted bank
            // with a refusal, or replace the first refusal with a different one.
            if self
                .result
                .as_ref()
                .is_none_or(|result| result.grant.is_none() && result.refusal.is_none())
            {
                let mut result = PickResult::plain(None, None, PickKind::NoCandidate);
                result.assessment = assessment;
                result.refusal = refusal;
                self.result = Some(result);
            }
        } else {
            let request = &self.job.request;
            let native = request.native.as_ref().expect("native First");
            let mut result = PickResult::plain(
                Some(work.index),
                Some(work.access_tile),
                PickKind::Reachable,
            );
            result.assessment = assessment;
            result.grant = Some(BankWalkGrant {
                decision: native.admission.decision,
                run: native.evidence.run,
                nav: request.lease.identity(),
            });
            self.best_cost = work.ticks;
            self.result = Some(result);
            if let Some(return_to) = request.return_target() {
                self.start_return_search(work.access_tile, return_to);
                return;
            }
        }
        self.stage = BankPickStage::AfterRanking;
    }

    pub(super) fn step_resolve_first(
        &mut self,
        ctx: &mut StepContext<'_, BankPickPhase>,
    ) -> Option<StepOutcome<PickResult, std::convert::Infallible>> {
        let is_service = self.job.request.service.is_some();
        let Some(target) = self.first_access_tile else {
            self.result = Some(if is_service {
                PickResult::service(ServicePickOutcome::NotSettled)
            } else {
                record_result(None, None, PickKind::NoCandidate, None)
            });
            self.stage = BankPickStage::Finish;
            return None;
        };
        if self.first_order >= self.job.request.order.len() {
            self.result = Some(if is_service {
                PickResult::service(ServicePickOutcome::NotSettled)
            } else {
                record_result(None, Some(target), PickKind::Reachable, None)
            });
            self.stage = BankPickStage::Finish;
            return None;
        }
        let candidate = &self.job.request.order[self.first_order];
        match self.job.request.candidate_access(candidate) {
            Some(tiles) if self.first_access < tiles.len() => {
                let access_tile = tiles[self.first_access];
                self.first_access += 1;
                if access_tile == target {
                    if !is_service {
                        let route = self.pending_route.take().expect("native First route");
                        self.assess_candidate(candidate.index, route);
                        return None;
                    }
                    self.result = Some(
                        match (u16::try_from(candidate.index).ok(), self.first_service_cost) {
                            (Some(index), Some((cost, coins_spent))) => {
                                PickResult::service(ServicePickOutcome::Routed {
                                    index,
                                    access_tile,
                                    cost,
                                    coins_spent,
                                    unjudged: self.job.request.service_rows.unjudged,
                                })
                            }
                            _ => PickResult::service(ServicePickOutcome::NotSettled),
                        },
                    );
                    self.stage = BankPickStage::AfterRanking;
                }
            }
            _ => {
                self.first_order += 1;
                self.first_access = 0;
            }
        }
        let outcome = self.consume_unit(ctx)?;
        Some(outcome)
    }

    pub(super) fn step_assess(
        &mut self,
        ctx: &mut StepContext<'_, BankPickPhase>,
    ) -> Option<StepOutcome<PickResult, std::convert::Infallible>> {
        let work = self.assessing.as_mut().expect("active bank assessment");
        #[cfg(test)]
        let started = Instant::now();
        let poll = work
            .future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
        #[cfg(test)]
        {
            self.assessment_elapsed += started.elapsed();
        }
        match poll {
            Poll::Ready((assessment, refusal)) => {
                self.finish_assessment(assessment, refusal);
                None
            }
            Poll::Pending => {
                let outcome = self.consume_unit(ctx)?;
                Some(outcome)
            }
        }
    }

    pub(super) fn step_resolve_many_best(
        &mut self,
        ctx: &mut StepContext<'_, BankPickPhase>,
    ) -> Option<StepOutcome<PickResult, std::convert::Infallible>> {
        let result_count = self
            .pending_many_results
            .as_ref()
            .expect("non-reconstructing many search retains its bounded results")
            .len();
        if self.best_scan >= result_count {
            self.pending_many_results = None;
            if self.first_target.is_some() {
                self.scan_order = 0;
                self.scan_target = 0;
                self.stage = BankPickStage::ResolveMany;
            } else {
                self.result = Some(record_result(
                    self.job.request.first(),
                    None,
                    PickKind::AirFallback,
                    None,
                ));
                self.stage = BankPickStage::AfterRanking;
            }
            return None;
        }
        let ticks = self
            .pending_many_results
            .as_ref()
            .expect("non-reconstructing many search retains its bounded results")
            .get(self.best_scan)
            .and_then(|result| result.as_ref().ok())
            .map(|result| result.ticks);
        if let Some(ticks) = ticks {
            if ticks < self.best_cost {
                self.best_cost = ticks;
                self.first_target = Some(self.best_scan);
            }
        }
        self.best_scan += 1;
        let outcome = self.consume_unit(ctx)?;
        Some(outcome)
    }

    pub(super) fn step_resolve_many(
        &mut self,
        ctx: &mut StepContext<'_, BankPickPhase>,
    ) -> Option<StepOutcome<PickResult, std::convert::Infallible>> {
        let Some(target) = self.first_target else {
            unreachable!("settled many-target outcome retains its target index");
        };
        if self.scan_order >= self.job.request.order.len() {
            unreachable!("many-target index maps to a bank candidate");
        }
        let candidate = &self.job.request.order[self.scan_order];
        self.scan_order += 1;
        if self.job.request.bank_facts().banks()[candidate.index].routable {
            let flat = self.scan_target;
            self.scan_target += 1;
            if flat == target {
                let route = if self.job.request.walk_generation.is_some() {
                    Some(
                        self.pending_route
                            .take()
                            .expect("walk search reconstructs its selected route"),
                    )
                } else {
                    self.pending_route = None;
                    None
                };
                let result = record_result(Some(candidate.index), None, PickKind::Reachable, route);
                self.result = Some(result);
                self.stage = BankPickStage::AfterRanking;
            }
        }
        let outcome = self.consume_unit(ctx)?;
        Some(outcome)
    }

    pub(super) fn step_after_ranking(
        &mut self,
        _ctx: &mut StepContext<'_, BankPickPhase>,
    ) -> Option<StepOutcome<PickResult, std::convert::Infallible>> {
        // Search with the broader policy only against the Mage
        // bank's own access tiles. It cannot qualify another bank.
        if self.search_preflights.mage.is_some() {
            self.search_kind = Some(BankPickSearchKind::Mage);
            self.stage = BankPickStage::StartSearch;
        } else if self.result.is_none() {
            self.start_fallback_search();
        } else if self.search_preflights.journal.is_some()
            && self.result.as_ref().is_some_and(|result| {
                result.kind == PickKind::NoCandidate && result.refusal.is_none()
            })
        {
            self.start_journal_search();
        } else {
            self.stage = BankPickStage::Finish;
        }
        None
    }

    pub(super) fn step_finish(
        &mut self,
        ctx: &mut StepContext<'_, BankPickPhase>,
    ) -> Option<StepOutcome<PickResult, std::convert::Infallible>> {
        if let Some(outcome) = self.checkpoint(ctx.checkpoint()) {
            return Some(outcome);
        }
        let _ = self
            .result
            .as_ref()
            .expect("completed bank pick has a result");
        ctx.publish_progress(BankPickPhase::Post, 1, Some(1));
        if let Some(outcome) = self.checkpoint(ctx.checkpoint()) {
            return Some(outcome);
        }
        if timeout_fallback_due(self, Instant::now()) {
            self.start_timeout_fallback();
            return None;
        }
        self.search_preflights.primary = None;
        self.search_preflights.fallback = None;
        self.search_preflights.journal = None;
        self.search_preflights.return_route = None;
        self.search_kind = None;
        self.search_request = None;
        self.target_buffer = None;
        let mut result = self
            .result
            .take()
            .expect("completed bank pick retains its result");
        if result.route.is_some() && result.nav_lease.is_none() {
            result.nav_lease = self.lease.take();
        }
        Some(StepOutcome::Completed(result))
    }
}
