//! Cooperative step of the inspection job.

use crate::script_runtime::route_inspect::error::InspectJobError;
use crate::script_runtime::route_inspect::job::{
    post_budget, strict_budget, InspectJob, InspectJobPhase, InspectZoneFilter,
};
use crate::script_runtime::route_inspect::search::{
    BankRowsInput, InspectBankAccess, InspectBankPlanning, InspectSearchBuilder,
    InspectSearchInput, InspectSearchPurpose,
};
use crate::script_runtime::route_inspect::{InspectJobOutput, InspectMessage};
use api::work::{Checkpoint, CooperativeJob, RetainedState, StepContext, StepOutcome};
use nav_planner::router::FindOptions;
use std::sync::Arc;

impl CooperativeJob for InspectJob {
    type Output = InspectJobOutput;
    type Error = InspectJobError;
    type Phase = api::work::InspectionPhase;

    fn request_thread(&self) -> Option<api::work::RequestThread<'_>> {
        Some(api::work::RequestThread::new(&self.thread_name))
    }

    fn step(
        &mut self,
        context: &mut StepContext<'_, Self::Phase>,
    ) -> StepOutcome<Self::Output, Self::Error> {
        loop {
            match context.checkpoint() {
                Checkpoint::Continue => {}
                Checkpoint::Yield => return StepOutcome::Yielded,
                Checkpoint::Cancel(_) => {
                    return StepOutcome::Completed(self.cancelled_output());
                }
            }

            let phase = std::mem::replace(&mut self.phase, InspectJobPhase::Start);
            if let Some(outcome) = self.step_phase(context, phase) {
                return outcome;
            }
        }
    }

    fn retained(&self) -> RetainedState {
        let bytes = self.retained_bytes().unwrap_or(usize::MAX);
        RetainedState::clean(bytes)
    }
}

impl InspectMessage {
    pub(in crate::script_runtime::route_inspect) fn as_str(&self) -> &str {
        match self {
            Self::Static(reason) => reason,
            Self::Owned(reason) => reason,
        }
    }
}

pub(super) struct BlockingDetailCursor {
    pub(in crate::script_runtime::route_inspect) keys: Box<[nav_planner::contract::ZoneKey]>,
    pub(in crate::script_runtime::route_inspect) measure_at: usize,
    pub(in crate::script_runtime::route_inspect) write_at: usize,
    pub(in crate::script_runtime::route_inspect) required_bytes: usize,
    pub(in crate::script_runtime::route_inspect) output: Option<String>,
}

impl BlockingDetailCursor {
    pub(in crate::script_runtime::route_inspect) fn new(
        keys: Box<[nav_planner::contract::ZoneKey]>,
    ) -> Self {
        Self {
            keys,
            measure_at: 0,
            write_at: 0,
            required_bytes: "blocked by danger zones: ".len(),
            output: None,
        }
    }

    /// One unit measures or writes one key, or allocates the exact output.
    pub(in crate::script_runtime::route_inspect) fn advance(
        &mut self,
        table: &nav_planner::zones::ZoneTable,
    ) -> Result<bool, InspectJobError> {
        if self.output.is_none() {
            if let Some(&key) = self.keys.get(self.measure_at) {
                let separator = if self.measure_at == 0 { 0 } else { 2 };
                self.required_bytes = self
                    .required_bytes
                    .checked_add(separator)
                    .and_then(|bytes| bytes.checked_add(table.blocking_detail_item_bytes(key)))
                    .ok_or(InspectJobError::ChargeOverflow)?;
                self.measure_at += 1;
                return Ok(false);
            }
            let mut output = String::new();
            output.try_reserve_exact(self.required_bytes)?;
            output.push_str("blocked by danger zones: ");
            self.output = Some(output);
            return Ok(false);
        }
        let Some(&key) = self.keys.get(self.write_at) else {
            return Ok(true);
        };
        let output = self
            .output
            .as_mut()
            .expect("diagnostic output exists while keys are written");
        if self.write_at != 0 {
            output.push_str(", ");
        }
        table
            .write_blocking_detail_item(key, output)
            .expect("reserved String formatting cannot fail");
        self.write_at += 1;
        Ok(false)
    }

    pub(in crate::script_runtime::route_inspect) fn retained_heap_bytes(&self) -> Option<usize> {
        self.keys
            .len()
            .checked_mul(std::mem::size_of::<nav_planner::contract::ZoneKey>())?
            .checked_add(self.output.as_ref().map_or(0, String::capacity))
    }

    pub(in crate::script_runtime::route_inspect) fn into_reason(self) -> String {
        self.output.expect("completed blocker detail has output")
    }
}

impl InspectJob {
    /// Advances one phase. `None` continues the loop with the phase now in `self.phase`.
    fn step_phase(
        &mut self,
        context: &mut StepContext<'_, api::work::InspectionPhase>,
        phase: InspectJobPhase,
    ) -> Option<StepOutcome<InspectJobOutput, InspectJobError>> {
        match phase {
            InspectJobPhase::Start => self.step_start(),
            InspectJobPhase::BuildSearch(builder) => self.step_build_search(context, *builder),
            InspectJobPhase::Search { cursor, purpose } => {
                self.step_search(context, cursor, purpose)
            }
            InspectJobPhase::PlanningRows { missing, cursor } => {
                self.step_planning_rows(context, missing, cursor)
            }
            InspectJobPhase::BankPlan(planning) => self.step_bank_plan(context, planning),
            InspectJobPhase::ApplyBank { plan } => self.step_apply_bank(context, plan),
            InspectJobPhase::BuildZoneFilter(payload) => {
                let InspectZoneFilter {
                    filter,
                    from,
                    to,
                    options,
                    bank_planned,
                    preflight,
                } = *payload;
                self.step_build_zone_filter(
                    context,
                    (filter, from, to, options, bank_planned, preflight),
                )
            }
            InspectJobPhase::BlockerDetail {
                cursor,
                bank_planned,
            } => self.step_blocker_detail(context, cursor, bank_planned),
            InspectJobPhase::Ready(output) => Some(StepOutcome::Completed(output)),
        }
    }

    fn step_start(&mut self) -> Option<StepOutcome<InspectJobOutput, InspectJobError>> {
        let (from, to, options, budget) = {
            let capture = self.capture_ref();
            (
                capture.from,
                capture.to,
                capture.opts,
                strict_budget(capture),
            )
        };
        let preflight = self
            .preflights
            .strict
            .take()
            .ok_or(InspectJobError::SearchCursor);
        let preflight = match preflight {
            Ok(preflight) => preflight,
            Err(error) => return Some(StepOutcome::Failed(error)),
        };
        self.start_single(
            from,
            to,
            options,
            budget,
            InspectSearchPurpose::Strict,
            preflight,
        );
        None
    }

    fn step_build_search(
        &mut self,
        context: &mut StepContext<'_, api::work::InspectionPhase>,
        mut builder: InspectSearchBuilder,
    ) -> Option<StepOutcome<InspectJobOutput, InspectJobError>> {
        let ready = {
            let capture = self.capture_ref();
            match builder.advance(capture) {
                Ok(ready) => ready,
                Err(error) => return Some(StepOutcome::Failed(error)),
            }
        };
        if ready {
            let (request, purpose, preflight) = builder.into_request();
            if let Err(error) = self.start_search(request, purpose, preflight) {
                return Some(StepOutcome::Failed(error));
            }
        } else {
            self.phase = InspectJobPhase::BuildSearch(Box::new(builder));
        }
        self.after_unit(context)
    }

    fn step_search(
        &mut self,
        context: &mut StepContext<'_, api::work::InspectionPhase>,
        mut cursor: nav_planner::router::SearchCursor,
        purpose: InspectSearchPurpose,
    ) -> Option<StepOutcome<InspectJobOutput, InspectJobError>> {
        match cursor.advance(context) {
            nav_planner::router::CursorStep::Yielded => {
                self.phase = InspectJobPhase::Search { cursor, purpose };
                Some(StepOutcome::Yielded)
            }
            nav_planner::router::CursorStep::Cancelled(_) => {
                Some(StepOutcome::Completed(self.cancelled_output()))
            }
            nav_planner::router::CursorStep::Failed(_) => {
                Some(StepOutcome::Failed(InspectJobError::SearchCursor))
            }
            nav_planner::router::CursorStep::Complete(completion) => {
                let (outcome, state) = completion.into_parts();
                let capture = self
                    .capture
                    .as_ref()
                    .expect("search completion returns to its inspection capture");
                debug_assert!(Arc::ptr_eq(&capture.state, &state));
                drop(state);
                drop(cursor);
                match self.handle_search(purpose, outcome) {
                    Ok(()) => None,
                    Err(error) => Some(StepOutcome::Failed(error)),
                }
            }
        }
    }

    fn step_planning_rows(
        &mut self,
        context: &mut StepContext<'_, api::work::InspectionPhase>,
        missing: nav_planner::router::MissingRequirements,
        mut cursor: nav_planner::bank_fetch::PlanningRowsCursor,
    ) -> Option<StepOutcome<InspectJobOutput, InspectJobError>> {
        let complete = {
            let capture = self.capture_ref();
            cursor.advance(&capture.bank, &missing)
        };
        if complete {
            let Some(rows) = cursor.take_rows() else {
                return Some(StepOutcome::Failed(InspectJobError::WrongOutcome));
            };
            let Some(cursor) = nav_planner::bank_fetch::BankFetchCursor::with_limits(
                rows.len(),
                self.preflights.max_plan_item_rows,
                self.capture_ref().world.banks().len(),
            ) else {
                return Some(StepOutcome::Failed(InspectJobError::ChargeOverflow));
            };
            self.phase = InspectJobPhase::BankPlan(InspectBankPlanning {
                missing,
                rows: BankRowsInput::Overlay(rows),
                cursor,
            });
        } else {
            self.phase = InspectJobPhase::PlanningRows { missing, cursor };
        }
        self.after_unit(context)
    }

    fn step_bank_plan(
        &mut self,
        context: &mut StepContext<'_, api::work::InspectionPhase>,
        mut planning: InspectBankPlanning,
    ) -> Option<StepOutcome<InspectJobOutput, InspectJobError>> {
        let complete = {
            let capture = self.capture_ref();
            let bank_rows = match &planning.rows {
                BankRowsInput::Captured => capture.bank.as_slice(),
                BankRowsInput::Overlay(rows) => rows.as_slice(),
            };
            planning.cursor.advance(
                &planning.missing,
                &capture.state,
                bank_rows,
                capture.world.banks(),
                capture.from,
                &capture.world.collision,
            )
        };
        if complete {
            if planning.cursor.planned_access().is_some() {
                let InspectBankPlanning {
                    missing,
                    rows,
                    cursor,
                } = planning;
                drop(missing);
                drop(rows);
                if let Err(error) = self.start_bank_access(InspectBankAccess { cursor }) {
                    return Some(StepOutcome::Failed(error));
                }
            } else if let Some(plan) = planning.cursor.take_plan() {
                self.phase = InspectJobPhase::ApplyBank { plan };
            } else {
                self.set_failure("NoPath", false);
            }
        } else {
            self.phase = InspectJobPhase::BankPlan(planning);
        }
        self.after_unit(context)
    }

    fn step_apply_bank(
        &mut self,
        context: &mut StepContext<'_, api::work::InspectionPhase>,
        mut plan: nav_planner::bank_fetch::BankFetchPlan,
    ) -> Option<StepOutcome<InspectJobOutput, InspectJobError>> {
        let complete = {
            let capture = self
                .capture
                .as_mut()
                .expect("bank deltas retain the same owned world state");
            let Some(state) = Arc::get_mut(&mut capture.state) else {
                return Some(StepOutcome::Failed(InspectJobError::WrongOutcome));
            };
            plan.apply_next(state)
        };
        if complete {
            drop(plan);
            let (from, to, options, budget) = {
                let capture = self.capture_ref();
                (
                    capture.from,
                    capture.to,
                    FindOptions {
                        allow_bank_fetch: false,
                        ..capture.opts
                    },
                    post_budget(capture),
                )
            };
            let preflight = match self.preflights.post.take() {
                Some(preflight) => preflight,
                None => return Some(StepOutcome::Failed(InspectJobError::SearchCursor)),
            };
            self.start_single(
                from,
                to,
                options,
                budget,
                InspectSearchPurpose::Post { bank_planned: true },
                preflight,
            );
        } else {
            self.phase = InspectJobPhase::ApplyBank { plan };
        }
        self.after_unit(context)
    }

    fn step_build_zone_filter(
        &mut self,
        context: &mut StepContext<'_, api::work::InspectionPhase>,
        (mut filter, from, to, options, bank_planned, preflight): (
            nav_planner::zones::ZoneFilterOwned,
            api::snapshot::WorldTile,
            api::snapshot::WorldTile,
            FindOptions,
            bool,
            nav_planner::router::SearchPreflight,
        ),
    ) -> Option<StepOutcome<InspectJobOutput, InspectJobError>> {
        let ready = {
            let capture = self.capture_ref();
            let Some(table) = capture.world.graph.zones.as_ref() else {
                self.set_failure("NoPath", bank_planned);
                return None;
            };
            filter.advance(table, 1)
        };
        if ready {
            if !filter.is_ready() {
                return Some(StepOutcome::Failed(InspectJobError::WrongOutcome));
            }
            filter.select_destination(Some(to));
            self.phase = InspectJobPhase::BuildSearch(Box::new(InspectSearchBuilder::new(
                (from, to),
                options,
                strict_budget(self.capture_ref()),
                InspectSearchInput::Blocking(filter),
                InspectSearchPurpose::Blockers { bank_planned },
                preflight,
            )));
        } else {
            self.phase = InspectJobPhase::BuildZoneFilter(Box::new(InspectZoneFilter {
                filter,
                from,
                to,
                options,
                bank_planned,
                preflight,
            }));
        }
        self.after_unit(context)
    }

    fn step_blocker_detail(
        &mut self,
        context: &mut StepContext<'_, api::work::InspectionPhase>,
        mut cursor: BlockingDetailCursor,
        bank_planned: bool,
    ) -> Option<StepOutcome<InspectJobOutput, InspectJobError>> {
        let complete = {
            let capture = self.capture_ref();
            let Some(table) = capture.world.graph.zones.as_ref() else {
                self.set_failure("NoPath", bank_planned);
                return None;
            };
            match cursor.advance(table) {
                Ok(complete) => complete,
                Err(error) => return Some(StepOutcome::Failed(error)),
            }
        };
        if complete {
            self.set_ready(
                InspectMessage::Owned(cursor.into_reason()),
                bank_planned,
                None,
            );
        } else {
            self.phase = InspectJobPhase::BlockerDetail {
                cursor,
                bank_planned,
            };
        }
        self.after_unit(context)
    }
}
