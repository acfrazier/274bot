//! Search-stage behavior of the cooperative bank-pick job: starting and
//! materializing searches, applying their outcomes, and the timeout fallback.

use std::sync::Arc;

use api::snapshot::WorldTile;
use nav_planner::router::{
    GateRelaxation, RouteError, SearchOutcome, SearchPreflight, SearchRequest, BANK_TARGET_BUDGET,
    FIRST_TARGET_BUDGET, NODE_BUDGET,
};
use script::native::WalkRefusal;
use script::native_bank::ServicePickOutcome;

use super::super::queue::{service_first_route_error, service_route_cost};
use super::super::result::{PickKind, PickResult};
use super::super::spec::{BankPickSearchKind, BankPickStage};
use super::super::{BANK_RETURN_FAILURE_DETAIL, BANK_SELECTION_TIMEOUT_DETAIL};
use super::{record_result, CooperativeBankPickJob};

impl CooperativeBankPickJob {
    pub(super) fn release_search_storage(&mut self, keep_fallback: bool) {
        self.cursor = None;
        self.search_request = None;
        self.target_buffer = None;
        self.search_preflights.primary = None;
        self.search_preflights.mage = None;
        self.search_preflights.diagnosis = None;
        if !keep_fallback {
            self.search_preflights.fallback = None;
            self.search_preflights.journal = None;
            self.search_preflights.return_route = None;
        }
    }

    pub(super) fn abandon_search(&mut self) {
        self.fallback_started = true;
        self.release_search_storage(false);
        self.pending_route = None;
        self.pending_many_results = None;
        self.first_target = None;
        self.first_access_tile = None;
        self.search_kind = None;
    }

    pub(super) fn start_return_search(&mut self, from: WorldTile, to: WorldTile) {
        let preflight = self.search_preflights.return_route.take();
        self.release_search_storage(false);
        self.search_preflights.return_route = preflight;
        self.search_kind = Some(BankPickSearchKind::Return);
        self.search_request = Some(SearchRequest::Single {
            from,
            to,
            options: self.job.request.return_options(),
            avoid: Box::default(),
            max_settles: NODE_BUDGET,
        });
        self.stage = BankPickStage::StartSearch;
    }

    pub(super) fn start_fallback_search(&mut self) {
        self.fallback_started = true;
        self.release_search_storage(true);
        self.pending_route = None;
        self.pending_many_results = None;
        self.result = None;
        self.first_target = None;
        self.first_access_tile = None;
        self.search_kind = Some(BankPickSearchKind::Single);
        self.search_request = self.job.request.single_search_request();
        if self.search_request.is_some() {
            self.stage = BankPickStage::StartSearch;
        } else {
            self.search_preflights.fallback = None;
            let index = self.job.request.first();
            self.result = Some(record_result(
                index,
                None,
                if index.is_some() {
                    PickKind::AirFallback
                } else {
                    PickKind::NoCandidate
                },
                None,
            ));
            self.stage = BankPickStage::Finish;
        }
    }

    pub(super) fn start_service_diagnosis(&mut self) {
        let diagnosis = self.search_preflights.diagnosis.take();
        self.release_search_storage(false);
        self.search_preflights.diagnosis = diagnosis;
        self.pending_route = None;
        self.pending_many_results = None;
        self.first_target = None;
        self.first_access_tile = None;
        self.build_order = 0;
        self.build_access = 0;
        self.search_kind = Some(BankPickSearchKind::UnresolvedQuestGates);
        self.stage = BankPickStage::StartSearch;
    }

    pub(super) fn start_journal_search(&mut self) {
        self.release_search_storage(true);
        self.search_kind = Some(BankPickSearchKind::Journal);
        self.stage = BankPickStage::StartSearch;
    }

    pub(super) fn start_timeout_fallback(&mut self) {
        self.assessing = None;
        if self.job.request.service.is_some() {
            self.settle_unsettled_service();
            return;
        }
        if self.search_kind == Some(BankPickSearchKind::Journal) {
            // Strict routing already proved NoPath. The computation window
            // may stop diagnosis, but cannot replace its retained failure or
            // completed NeedsStep with a bank that routing did not admit.
            self.fallback_started = true;
            self.release_search_storage(false);
            self.search_kind = None;
            self.stage = BankPickStage::Finish;
            return;
        }
        if self.job.request.native.is_some() {
            self.abandon_search();
            if self
                .result
                .as_ref()
                .is_none_or(|result| result.refusal.is_none())
            {
                self.result = Some(PickResult::incomplete(BANK_SELECTION_TIMEOUT_DETAIL, None));
            }
            self.stage = BankPickStage::Finish;
            return;
        }
        if self.job.request.walk_generation.is_some() {
            self.start_fallback_search();
            return;
        }
        self.abandon_search();
        self.result = Some(record_result(
            self.job.request.first(),
            None,
            PickKind::AirFallback,
            None,
        ));
        self.stage = BankPickStage::Finish;
    }

    pub(super) fn settle_unsettled_service(&mut self) {
        self.fallback_started = true;
        self.release_search_storage(false);
        self.pending_route = None;
        self.pending_many_results = None;
        self.first_target = None;
        self.first_access_tile = None;
        self.search_kind = None;
        self.result = Some(PickResult::service(ServicePickOutcome::NotSettled));
        self.stage = BankPickStage::Finish;
    }

    pub(super) fn accept_mage_route(&mut self, route: nav_planner::router::CompactRoute) {
        if route.ticks() >= self.best_cost {
            return;
        }
        let request = &self.job.request;
        let index = request
            .mage_candidate()
            .expect("Mage search has a target")
            .index;
        let access_tile = request.native.is_some().then(|| route.destination());
        let walk_route = request.walk_generation.is_some().then_some(route);
        self.result = Some(record_result(
            Some(index),
            access_tile,
            PickKind::Reachable,
            walk_route,
        ));
    }

    pub(super) fn search_error(&mut self, kind: BankPickSearchKind) {
        if kind == BankPickSearchKind::Mage {
            self.cursor = None;
            self.search_request = None;
            self.search_preflights.mage = None;
            self.stage = BankPickStage::AfterRanking;
            return;
        }
        if self.job.request.service.is_some() {
            self.release_search_storage(false);
            self.search_kind = None;
            self.result = Some(PickResult::service(ServicePickOutcome::NotSettled));
            self.stage = BankPickStage::Finish;
            return;
        }
        self.release_search_storage(
            matches!(kind, BankPickSearchKind::Many) && self.job.request.walk_generation.is_some(),
        );
        self.search_kind = (kind == BankPickSearchKind::Journal).then_some(kind);
        match kind {
            BankPickSearchKind::Journal => {
                // The strict NoPath and its detail remain the failure outcome.
                self.stage = BankPickStage::Finish;
            }
            BankPickSearchKind::Return | BankPickSearchKind::First => {
                let detail = if kind == BankPickSearchKind::Return {
                    BANK_RETURN_FAILURE_DETAIL
                } else {
                    "bank selection search did not complete"
                };
                self.result = Some(PickResult::incomplete(detail, None));
                self.stage = BankPickStage::Finish;
            }
            BankPickSearchKind::Many if self.job.request.walk_generation.is_some() => {
                self.start_fallback_search();
            }
            BankPickSearchKind::Many | BankPickSearchKind::Single => {
                let index = self.job.request.first();
                self.result = Some(record_result(
                    index,
                    None,
                    if index.is_some() {
                        PickKind::AirFallback
                    } else {
                        PickKind::NoCandidate
                    },
                    None,
                ));
                self.stage = BankPickStage::Finish;
            }
            BankPickSearchKind::Mage | BankPickSearchKind::UnresolvedQuestGates => {
                unreachable!("the specialized bank search error was handled");
            }
        }
    }

    pub(super) fn begin_search_materialization(
        &mut self,
        kind: BankPickSearchKind,
    ) -> Result<(), BankPickSearchKind> {
        match kind {
            BankPickSearchKind::Single => {
                self.search_request = self.job.request.single_search_request();
                if self.search_request.is_none() {
                    return Err(kind);
                }
                Ok(())
            }
            BankPickSearchKind::Mage => {
                self.search_request = Some(self.job.request.mage_search_request().ok_or(kind)?);
                Ok(())
            }
            BankPickSearchKind::Return => Err(kind),
            BankPickSearchKind::Many
            | BankPickSearchKind::First
            | BankPickSearchKind::UnresolvedQuestGates
            | BankPickSearchKind::Journal => {
                let mut targets = Vec::new();
                targets
                    .try_reserve_exact(self.job.request.target_count)
                    .map_err(|_| kind)?;
                self.target_buffer = Some(targets);
                self.build_order = 0;
                self.build_access = 0;
                self.stage = BankPickStage::MaterializeTargets;
                Ok(())
            }
        }
    }

    pub(super) fn materialize_target_or_row(&mut self, kind: BankPickSearchKind) -> Result<(), ()> {
        let request = &self.job.request;
        let target = match kind {
            BankPickSearchKind::Many => {
                let Some(candidate) = request.order.get(self.build_order) else {
                    return Ok(());
                };
                self.build_order += 1;
                request.bank_facts().banks()[candidate.index]
                    .routable
                    .then_some(request.bank_facts().banks()[candidate.index].tile)
            }
            BankPickSearchKind::First
            | BankPickSearchKind::UnresolvedQuestGates
            | BankPickSearchKind::Journal => {
                let Some(candidate) = request.order.get(self.build_order) else {
                    return Ok(());
                };
                match request.candidate_access(candidate) {
                    Some(tiles) if self.build_access < tiles.len() => {
                        let target = tiles[self.build_access];
                        self.build_access += 1;
                        Some(target)
                    }
                    _ => {
                        self.build_order += 1;
                        self.build_access = 0;
                        None
                    }
                }
            }
            BankPickSearchKind::Single | BankPickSearchKind::Mage | BankPickSearchKind::Return => {
                unreachable!("single searches have no target array")
            }
        };
        if let Some(target) = target {
            let targets = self
                .target_buffer
                .as_mut()
                .expect("target array is being built");
            if targets.len() >= request.target_count {
                return Err(());
            }
            targets.push(target);
        }
        Ok(())
    }

    pub(super) fn finish_target_materialization(
        &mut self,
        kind: BankPickSearchKind,
    ) -> Result<(), ()> {
        let targets = self
            .target_buffer
            .as_ref()
            .expect("target array is being built");
        if targets.len() != self.job.request.target_count {
            return Err(());
        }
        let targets = self
            .target_buffer
            .take()
            .expect("target array is being built")
            .into_boxed_slice();
        self.search_request = Some(match kind {
            BankPickSearchKind::Many => SearchRequest::Many {
                from: self.job.request.from,
                targets,
                options: self.job.request.opts,
                avoid: Box::default(),
                max_settles: BANK_TARGET_BUDGET,
                reconstruct_best: self.job.request.walk_generation.is_some(),
            },
            BankPickSearchKind::First => {
                if let Some(service) = &self.job.request.service {
                    let mut request = nav_planner::service_pick::routed_request(
                        self.job.request.from,
                        targets,
                        self.job.request.opts,
                        self.job
                            .request
                            .service_avoid_rects()
                            .to_vec()
                            .into_boxed_slice(),
                        FIRST_TARGET_BUDGET,
                    );
                    if let SearchRequest::First { options, .. } = &mut request {
                        options.prefer_target_order = service.request.prefer_order;
                    }
                    request
                } else {
                    let mut options = self.job.request.opts;
                    options.allow_teleports = false;
                    if self.job.request.return_target().is_some() {
                        options.allow_bank_fetch = false;
                    }
                    SearchRequest::First {
                        from: self.job.request.from,
                        targets,
                        fallback: Box::default(),
                        options,
                        avoid: Box::default(),
                        max_settles: self.job.request.target_budget(),
                    }
                }
            }
            BankPickSearchKind::UnresolvedQuestGates => {
                let mut options = self.job.request.opts;
                options.allow_teleports = false;
                options.allow_bank_fetch = false;
                SearchRequest::UnresolvedQuestGates {
                    from: self.job.request.from,
                    targets,
                    options,
                    avoid: self
                        .job
                        .request
                        .service_avoid_rects()
                        .to_vec()
                        .into_boxed_slice(),
                    max_settles: NODE_BUDGET,
                }
            }
            BankPickSearchKind::Journal => {
                let mut options = self.job.request.opts;
                options.allow_teleports = false;
                SearchRequest::ActionableQuestGates {
                    from: self.job.request.from,
                    targets,
                    options,
                    avoid: Box::default(),
                    max_settles: self.job.request.target_budget(),
                    relaxation: GateRelaxation::UnknownOnly,
                }
            }
            BankPickSearchKind::Single | BankPickSearchKind::Mage | BankPickSearchKind::Return => {
                unreachable!("single searches have no target array")
            }
        });
        Ok(())
    }

    pub(super) fn current_preflight(&mut self) -> Option<SearchPreflight> {
        if self.search_kind == Some(BankPickSearchKind::Return) {
            return self.search_preflights.return_route.take();
        }
        if self.search_kind == Some(BankPickSearchKind::UnresolvedQuestGates) {
            return self.search_preflights.diagnosis.take();
        }
        if self.search_kind == Some(BankPickSearchKind::Journal) {
            return self.search_preflights.journal.take();
        }
        if self.search_kind == Some(BankPickSearchKind::Mage) {
            return self.search_preflights.mage.take();
        }
        if self.fallback_started {
            return self.search_preflights.fallback.take();
        }
        self.search_preflights
            .primary
            .take()
            .map(|primary| primary.token)
    }

    pub(super) fn apply_search_outcome(&mut self, outcome: SearchOutcome, forward_settled: usize) {
        match outcome {
            SearchOutcome::Single { route } => {
                self.apply_single_outcome(route, forward_settled);
            }
            SearchOutcome::First { search } => {
                self.apply_first_outcome(search, forward_settled);
            }
            SearchOutcome::Many { results, best } => {
                self.apply_many_outcome(results, best);
            }
            SearchOutcome::UnresolvedQuestGates(gates) => {
                self.result = Some(PickResult::service(ServicePickOutcome::NoPath {
                    unresolved: gates.map(Arc::from),
                    unjudged: self.job.request.service_rows.unjudged,
                }));
                self.stage = BankPickStage::Finish;
            }
            SearchOutcome::ActionableQuestGates(gates) => {
                if let Some(gates) = gates {
                    self.result
                        .as_mut()
                        .expect("journal diagnosis retains the strict failure")
                        .prereq_gates = Some(gates.into());
                }
                self.stage = BankPickStage::Finish;
            }
            SearchOutcome::MissingItemReqs(_)
            | SearchOutcome::MissingItemReqsForRoute { .. }
            | SearchOutcome::BlockingZones(_)
            | SearchOutcome::EntranceRequirements(_) => {
                unreachable!("bank-pick search returns a route outcome")
            }
        }
    }

    pub(super) fn apply_single_outcome(
        &mut self,
        route: Result<nav_planner::router::CompactRoute, RouteError>,
        forward_settled: usize,
    ) {
        match self.search_kind {
            Some(BankPickSearchKind::Mage) => {
                if let Ok(route) = route {
                    self.accept_mage_route(route);
                }
                self.stage = BankPickStage::AfterRanking;
            }
            Some(BankPickSearchKind::Return) => {
                if let Err(error) = route {
                    self.result = Some(match error {
                        RouteError::NoPath => {
                            let mut result = PickResult::plain(None, None, PickKind::NoCandidate);
                            result.failure_detail = Some(Arc::from(BANK_RETURN_FAILURE_DETAIL));
                            result
                        }
                        RouteError::BudgetExhausted => PickResult::incomplete(
                            BANK_RETURN_FAILURE_DETAIL,
                            Some(forward_settled),
                        ),
                    });
                }
                self.stage = BankPickStage::Finish;
            }
            _ => {
                let index = self.job.request.first();
                self.result = Some(match route {
                    Ok(route) => record_result(index, None, PickKind::AirFallback, Some(route)),
                    Err(_) => record_result(index, None, PickKind::AirFallback, None),
                });
                self.stage = BankPickStage::Finish;
            }
        }
    }

    pub(super) fn apply_first_outcome(
        &mut self,
        search: nav_planner::router::CompactFirstRouteSearch,
        forward_settled: usize,
    ) {
        if self.search_kind == Some(BankPickSearchKind::Mage) {
            let (route, _) = search.into_routes();
            self.stage = BankPickStage::AfterRanking;
            if let Ok(route) = route {
                if route.ticks() < self.best_cost {
                    let index = self
                        .job
                        .request
                        .mage_candidate()
                        .expect("Mage search has a target")
                        .index;
                    self.assess_candidate(index, route);
                }
            }
            return;
        }
        let is_service = self.job.request.service.is_some();
        let (route, _) = search.into_routes();
        match route {
            Ok(route) if is_service => {
                self.settle_service_route(route);
            }
            Ok(route) => {
                let access_tile = route.destination();
                self.pending_route = Some(route);
                self.first_access_tile = Some(access_tile);
                self.first_order = 0;
                self.first_access = 0;
                self.stage = BankPickStage::ResolveFirst;
            }
            Err(error) if is_service => {
                if let Some(outcome) = service_first_route_error(error) {
                    self.result = Some(PickResult::service(outcome));
                    self.stage = BankPickStage::Finish;
                } else {
                    self.start_service_diagnosis();
                }
            }
            Err(error) => {
                self.record_first_route_error(error, forward_settled);
            }
        }
    }

    pub(super) fn settle_service_route(&mut self, route: nav_planner::router::CompactRoute) {
        let access_tile = route.destination();
        const COINS: i32 = 995;
        let inv = &self.job.request.state.inv;
        let held = inv.get(&COINS).copied().unwrap_or(0);
        let fare = route.item_consumed(COINS, held);
        let cost = service_route_cost(&route).zip(fare);
        drop(route);
        if let Some(cost) = cost {
            self.first_access_tile = Some(access_tile);
            self.first_service_cost = Some(cost);
            self.first_order = 0;
            self.first_access = 0;
            self.stage = BankPickStage::ResolveFirst;
        } else {
            self.result = Some(PickResult::service(ServicePickOutcome::NotSettled));
            self.stage = BankPickStage::Finish;
        }
    }

    pub(super) fn record_first_route_error(&mut self, error: RouteError, forward_settled: usize) {
        api::host_log!(
            api::hostlog::Category::NavEvent,
            api::hostlog::Level::Warn,
            "bank selection search refused: reason=first-access-route error={error:?} from={:?} candidates={} targets={} settled={forward_settled} budget={}",
            self.job.request.from,
            self.job.request.order.len(),
            self.job.request.target_count,
            self.job.request.target_budget(),
        );
        let mut result = record_result(None, None, PickKind::NoCandidate, None);
        result.failure_detail = Some(Arc::from(match error {
            RouteError::NoPath => "bank selection failed: NoPath",
            RouteError::BudgetExhausted => "bank selection failed: BudgetExhausted",
        }));
        if error != RouteError::NoPath {
            self.search_preflights.journal = None;
            self.search_preflights.mage = None;
            result.refusal = Some(WalkRefusal::SearchIncomplete {
                nodes_settled: Some(forward_settled),
            });
        }
        self.result = Some(result);
        self.stage = BankPickStage::AfterRanking;
    }

    pub(super) fn apply_many_outcome(
        &mut self,
        results: Box<[Result<nav_planner::router::TargetCost, nav_planner::router::TargetError>]>,
        best: Option<(usize, nav_planner::router::CompactRoute)>,
    ) {
        if let Some((target, route)) = best {
            drop(results);
            self.best_cost = route.ticks();
            self.first_target = Some(target);
            self.pending_route = Some(route);
            self.scan_order = 0;
            self.scan_target = 0;
            self.stage = BankPickStage::ResolveMany;
        } else if self.job.request.walk_generation.is_some() {
            drop(results);
            self.stage = BankPickStage::AfterRanking;
        } else {
            self.pending_many_results = Some(results);
            self.best_scan = 0;
            self.best_cost = f64::INFINITY;
            self.first_target = None;
            self.stage = BankPickStage::ResolveManyBest;
        }
    }
}
