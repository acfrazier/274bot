//! The cooperative worker job that drives one bank pick through its search,
//! assessment, and resolution stages.

use std::sync::atomic::Ordering;
use std::sync::Arc;
#[cfg(test)]
use std::time::Duration;
use std::time::Instant;

use api::snapshot::WorldTile;
use api::work::{
    BankPickPhase, Checkpoint, CooperativeJob, RetainedState, StepContext, StepOutcome,
};
use nav_planner::router::{CursorStep, SearchCursor, SearchRequest};

use super::result::{BankAssessmentWork, PickKind, PickResult};
use super::spec::{BankPickInput, BankPickPreflights, BankPickSearchKind, BankPickStage};
use super::state::BankPickJob;

#[path = "job_resolve.rs"]
mod job_resolve;
#[path = "job_search.rs"]
mod job_search;

pub(crate) struct CooperativeBankPickJob {
    job: BankPickJob,
    pub(crate) input: BankPickInput,
    lease: Option<nav_planner::contract::NavLease>,
    stage: BankPickStage,
    search_kind: Option<BankPickSearchKind>,
    search_preflights: BankPickPreflights,
    search_request: Option<SearchRequest>,
    target_buffer: Option<Vec<WorldTile>>,
    build_order: usize,
    build_access: usize,
    cursor: Option<SearchCursor>,
    scan_order: usize,
    scan_target: usize,
    best_scan: usize,
    best_cost: f64,
    first_target: Option<usize>,
    first_access_tile: Option<WorldTile>,
    first_order: usize,
    first_access: usize,
    first_service_cost: Option<(api::service_pick::RouteCost, i32)>,
    pending_route: Option<nav_planner::router::CompactRoute>,
    pending_many_results: Option<Box<[super::spec::BankPickTargetResult]>>,
    result: Option<PickResult>,
    assessing: Option<BankAssessmentWork>,
    #[cfg(test)]
    assessment_elapsed: Duration,
    fallback_started: bool,
}
impl CooperativeBankPickJob {
    pub(crate) fn new(
        job: BankPickJob,
        input: BankPickInput,
        preflights: BankPickPreflights,
    ) -> Self {
        let search_kind = preflights.primary.as_ref().map(|primary| primary.kind);
        Self {
            lease: Some(job.request.lease.clone()),
            job,
            input,
            stage: BankPickStage::StartSearch,
            search_kind,
            search_preflights: preflights,
            search_request: None,
            target_buffer: None,
            build_order: 0,
            build_access: 0,
            cursor: None,
            scan_order: 0,
            scan_target: 0,
            best_scan: 0,
            best_cost: f64::INFINITY,
            first_target: None,
            first_access_tile: None,
            first_order: 0,
            first_service_cost: None,
            first_access: 0,
            pending_route: None,
            pending_many_results: None,
            result: None,
            assessing: None,
            #[cfg(test)]
            assessment_elapsed: Duration::ZERO,
            fallback_started: false,
        }
    }

    fn checkpoint(
        &mut self,
        checkpoint: Checkpoint,
    ) -> Option<StepOutcome<PickResult, std::convert::Infallible>> {
        match checkpoint {
            Checkpoint::Continue => None,
            Checkpoint::Yield => Some(StepOutcome::Yielded),
            Checkpoint::Cancel(_) => {
                self.assessing = None;
                self.release_search_storage(false);
                self.pending_route = None;
                self.pending_many_results = None;
                self.result = None;
                self.first_target = None;
                self.first_access_tile = None;
                self.search_kind = None;
                self.lease = None;
                Some(StepOutcome::Yielded)
            }
        }
    }

    fn consume_unit(
        &mut self,
        ctx: &mut StepContext<'_, BankPickPhase>,
    ) -> Option<StepOutcome<PickResult, std::convert::Infallible>> {
        self.checkpoint(ctx.consume_unit())
    }

    fn step_start_search(
        &mut self,
        ctx: &mut StepContext<'_, BankPickPhase>,
    ) -> Option<StepOutcome<PickResult, std::convert::Infallible>> {
        if let Some(outcome) = self.checkpoint(ctx.checkpoint()) {
            return Some(outcome);
        }
        self.run_start_search(ctx)
    }

    fn run_start_search(
        &mut self,
        ctx: &mut StepContext<'_, BankPickPhase>,
    ) -> Option<StepOutcome<PickResult, std::convert::Infallible>> {
        if self.search_request.is_none() {
            let Some(kind) = self.search_kind else {
                self.search_error(BankPickSearchKind::Single);
                return None;
            };
            if let Err(kind) = self.begin_search_materialization(kind) {
                self.search_error(kind);
                return None;
            }
            if self.stage == BankPickStage::MaterializeTargets {
                let outcome = self.consume_unit(ctx)?;
                return Some(outcome);
            }
        }
        let Some(request) = self.search_request.take() else {
            self.search_error(self.search_kind.unwrap_or(BankPickSearchKind::Single));
            return None;
        };
        let kind = self
            .search_kind
            .expect("prepared bank search retains its kind");
        let Some(preflight) = self.current_preflight() else {
            drop(request);
            self.search_error(kind);
            return None;
        };
        match SearchCursor::new_preflighted(
            request,
            self.job.request.lease.clone(),
            Arc::clone(&self.job.request.state),
            preflight,
        ) {
            Ok(cursor) => {
                self.cursor = Some(cursor);
                self.stage = BankPickStage::Search;
                let outcome = self.consume_unit(ctx)?;
                Some(outcome)
            }
            Err(_) => {
                self.search_error(kind);
                None
            }
        }
    }

    fn step_materialize_targets(
        &mut self,
        ctx: &mut StepContext<'_, BankPickPhase>,
    ) -> Option<StepOutcome<PickResult, std::convert::Infallible>> {
        if let Some(outcome) = self.checkpoint(ctx.checkpoint()) {
            return Some(outcome);
        }
        let kind = self
            .search_kind
            .expect("materializing search retains its shape kind");
        if self.build_order >= self.job.request.order.len() {
            if self.finish_target_materialization(kind).is_err() {
                self.search_error(kind);
                return None;
            }
            self.stage = BankPickStage::StartSearch;
        } else if self.materialize_target_or_row(kind).is_err() {
            self.search_error(kind);
            return None;
        }
        let outcome = self.consume_unit(ctx)?;
        Some(outcome)
    }

    fn step_search(
        &mut self,
        ctx: &mut StepContext<'_, BankPickPhase>,
    ) -> Option<StepOutcome<PickResult, std::convert::Infallible>> {
        let step = self
            .cursor
            .as_mut()
            .expect("active bank-pick search retains its cursor")
            .advance(ctx);
        match step {
            CursorStep::Yielded => Some(
                self.checkpoint(ctx.checkpoint())
                    .unwrap_or(StepOutcome::Yielded),
            ),
            CursorStep::Cancelled(reason) => Some(
                self.checkpoint(Checkpoint::Cancel(reason))
                    .unwrap_or(StepOutcome::Yielded),
            ),
            CursorStep::Failed(_) => {
                let kind = self
                    .search_kind
                    .expect("active bank-pick search retains its shape kind");
                self.search_error(kind);
                None
            }
            CursorStep::Complete(completion) => {
                let forward_settled = completion.forward_settled();
                if timeout_fallback_due(self, Instant::now()) {
                    drop(completion);
                    self.start_timeout_fallback();
                    return None;
                }
                self.cursor = None;
                let (outcome, state) = completion.into_parts();
                drop(state);
                self.apply_search_outcome(outcome, forward_settled);
                if forward_settled > 0 {
                    ctx.publish_progress(
                        BankPickPhase::Search,
                        u32::try_from(forward_settled)
                            .expect("bank search settlement counts fit u32"),
                        None,
                    );
                }
                self.checkpoint(ctx.checkpoint())
            }
        }
    }
}

impl CooperativeJob for CooperativeBankPickJob {
    type Output = PickResult;
    type Error = std::convert::Infallible;
    type Phase = BankPickPhase;

    fn retained(&self) -> RetainedState {
        let mut retained = self.input.base_input_bytes;
        for bytes in [
            target_buffer_bytes(self),
            request_bytes(self),
            cursor_bytes(self),
            route_bytes(self),
            result_bytes(self),
            many_result_bytes(self),
            assessing_bytes(self),
        ] {
            retained = retained.saturating_add(bytes);
        }
        RetainedState::clean(retained)
    }

    fn step(
        &mut self,
        ctx: &mut StepContext<'_, Self::Phase>,
    ) -> StepOutcome<Self::Output, Self::Error> {
        if let Some(outcome) = self.checkpoint(ctx.checkpoint()) {
            return outcome;
        }
        if timeout_fallback_due(self, Instant::now()) {
            self.start_timeout_fallback();
        }
        loop {
            if timeout_fallback_signaled(self) {
                self.start_timeout_fallback();
                continue;
            }
            if let Some(outcome) = step_stage(self, ctx) {
                return outcome;
            }
        }
    }
}

fn step_stage(
    job: &mut CooperativeBankPickJob,
    ctx: &mut StepContext<'_, BankPickPhase>,
) -> Option<StepOutcome<PickResult, std::convert::Infallible>> {
    match job.stage {
        BankPickStage::StartSearch => job.step_start_search(ctx),
        BankPickStage::MaterializeTargets => job.step_materialize_targets(ctx),
        BankPickStage::Search => job.step_search(ctx),
        BankPickStage::ResolveFirst => job.step_resolve_first(ctx),
        BankPickStage::Assess => job.step_assess(ctx),
        BankPickStage::ResolveManyBest => job.step_resolve_many_best(ctx),
        BankPickStage::ResolveMany => job.step_resolve_many(ctx),
        BankPickStage::AfterRanking => job.step_after_ranking(ctx),
        BankPickStage::Finish => job.step_finish(ctx),
    }
}

fn record_result(
    index: Option<usize>,
    access_tile: Option<WorldTile>,
    kind: PickKind,
    route: Option<nav_planner::router::CompactRoute>,
) -> PickResult {
    let mut result = PickResult::plain(index, access_tile, kind);
    result.route = route;
    result
}

fn timeout_fallback_due(job: &CooperativeBankPickJob, now: Instant) -> bool {
    !job.fallback_started
        && (timeout_fallback_signaled(job)
            || job.job.deadline.is_some_and(|deadline| now >= deadline))
}

fn timeout_fallback_signaled(job: &CooperativeBankPickJob) -> bool {
    !job.fallback_started && job.job.request.timeout_fallback.load(Ordering::Acquire)
}

fn target_buffer_bytes(job: &CooperativeBankPickJob) -> usize {
    job.target_buffer.as_ref().map_or(0, |targets| {
        targets
            .capacity()
            .saturating_mul(std::mem::size_of::<WorldTile>())
    })
}

fn request_bytes(job: &CooperativeBankPickJob) -> usize {
    job.search_request.as_ref().map_or(0, |request| {
        request.retained_input_bytes().unwrap_or(usize::MAX)
    })
}

fn cursor_bytes(job: &CooperativeBankPickJob) -> usize {
    job.cursor.as_ref().map_or(0, |cursor| {
        cursor
            .input_bytes()
            .saturating_add(cursor.future_layout_bytes())
            .saturating_add(cursor.retained_bytes())
    })
}

fn route_bytes(job: &CooperativeBankPickJob) -> usize {
    job.pending_route.as_ref().map_or(0, |route| {
        nav_planner::producer::compact_route_storage_bytes(route).unwrap_or(usize::MAX)
    })
}

fn result_bytes(job: &CooperativeBankPickJob) -> usize {
    job.result
        .as_ref()
        .map_or(0, |result| result.retained_bytes().unwrap_or(usize::MAX))
}

fn many_result_bytes(job: &CooperativeBankPickJob) -> usize {
    job.pending_many_results.as_ref().map_or(0, |results| {
        results
            .len()
            .saturating_mul(std::mem::size_of::<super::spec::BankPickTargetResult>())
    })
}

fn assessing_bytes(job: &CooperativeBankPickJob) -> usize {
    job.assessing.as_ref().map_or(0, |work| work.retained_bytes)
}
