use super::*;
use api::work::Checkpoint;
use api::work::CooperativeJob;
use api::work::RetainedState;
use api::work::StepContext;
use api::work::StepOutcome;
use nav_planner::bank_fetch::BankFetchCursor;
use std::task::Context;
use std::task::Poll;
use std::task::Waker;

#[path = "cooperative_bank.rs"]
mod cooperative_bank;
#[path = "cooperative_fetchable.rs"]
mod cooperative_fetchable;
#[path = "cooperative_search.rs"]
mod cooperative_search;

pub(super) type RouteStepOutcome = StepOutcome<RouteJobOutput, RouteJobError>;
pub(super) type RouteStepContext<'a> = StepContext<'a, nav_planner::contract::RoutePhase>;

/// Spends one declared unit of work. A yield or cancel leaves the stage in
/// place for the next step.
pub(super) fn spend_unit(ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
    match ctx.consume_unit() {
        Checkpoint::Continue => None,
        Checkpoint::Yield | Checkpoint::Cancel(_) => Some(StepOutcome::Yielded),
    }
}

/// Reports whether the job must yield before doing any more work.
fn checkpoint_yields(ctx: &mut RouteStepContext<'_>) -> bool {
    !matches!(ctx.checkpoint(), Checkpoint::Continue)
}

pub(super) fn failed(error: RouteJobError) -> Option<RouteStepOutcome> {
    Some(StepOutcome::Failed(error))
}

impl CooperativeJob for RouteJob {
    type Output = RouteJobOutput;
    type Error = RouteJobError;
    type Phase = nav_planner::contract::RoutePhase;

    fn step(
        &mut self,
        ctx: &mut StepContext<'_, Self::Phase>,
    ) -> StepOutcome<Self::Output, Self::Error> {
        if checkpoint_yields(ctx) {
            return StepOutcome::Yielded;
        }
        loop {
            if checkpoint_yields(ctx) {
                return StepOutcome::Yielded;
            }
            if let Some(outcome) = self.run_stage(ctx) {
                return outcome;
            }
        }
    }

    fn retained(&self) -> RetainedState {
        RetainedState::clean(
            self.submission
                .input_bytes
                .saturating_add(self.submission.scratch_bytes),
        )
    }
}

impl RouteJob {
    /// Runs the current stage once. `None` loops back to the checkpoint;
    /// `Some` is the step's outcome.
    fn run_stage(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        match self.stage {
            RouteJobStage::Targets
            | RouteJobStage::Arrival
            | RouteJobStage::CopyTargets
            | RouteJobStage::CopyAvoid => self.step_target_stage(ctx),
            RouteJobStage::PlanRows | RouteJobStage::BankPlan => self.step_plan_stage(ctx),
            RouteJobStage::FetchableEdges
            | RouteJobStage::FetchableState
            | RouteJobStage::RestoreFetchable => self.step_fetchable_stage(ctx),
            RouteJobStage::ApplyBankPlan
            | RouteJobStage::RollbackBankState
            | RouteJobStage::CopyBankAvoid => self.step_bank_stage(ctx),
            RouteJobStage::BeginDiagnostics
            | RouteJobStage::Diagnostics
            | RouteJobStage::Search
            | RouteJobStage::Assess
            | RouteJobStage::Complete => self.step_search_stage(ctx),
        }
    }

    fn step_target_stage(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        match self.stage {
            RouteJobStage::Targets => self.step_targets(ctx),
            RouteJobStage::Arrival => self.step_arrival(ctx),
            RouteJobStage::CopyTargets => self.step_copy_targets(ctx),
            _ => self.step_copy_avoid(ctx),
        }
    }

    fn step_plan_stage(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        match self.stage {
            RouteJobStage::PlanRows => self.step_plan_rows(ctx),
            _ => self.step_bank_plan(ctx),
        }
    }

    fn step_targets(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        if self.advance_targets() {
            if let Err(error) = self.start_arrival_filter() {
                return failed(error);
            }
        }
        spend_unit(ctx)
    }

    fn step_arrival(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        let Some(future) = self.arrival_future.as_mut() else {
            return failed(RouteJobError::ResultShape);
        };
        let mut poll_context = Context::from_waker(Waker::noop());
        match future.as_mut().poll(&mut poll_context) {
            Poll::Ready(targets) => {
                self.targets = targets;
                self.arrival_future = None;
                match self.prepare_search_targets() {
                    Ok(()) => None,
                    Err(error) => failed(error),
                }
            }
            Poll::Pending => spend_unit(ctx),
        }
    }

    fn step_copy_targets(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        if self.advance_goal_copy() {
            return None;
        }
        spend_unit(ctx)
    }

    fn step_copy_avoid(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        if let Some(&avoid) = self.request.avoid().get(self.search_avoid_index) {
            self.search_avoid.push(avoid);
            self.search_avoid_index += 1;
        } else {
            self.stage = RouteJobStage::Search;
            return None;
        }
        spend_unit(ctx)
    }

    fn step_plan_rows(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        let done = {
            let Some(cursor) = self.planning_cursor.as_mut() else {
                return failed(RouteJobError::ResultShape);
            };
            let Some(missing) = self.missing_requirements.as_ref() else {
                return failed(RouteJobError::ResultShape);
            };
            cursor.advance(&self.request.bank, missing)
        };
        if done {
            let Some(rows) = self
                .planning_cursor
                .take()
                .and_then(|mut cursor| cursor.take_rows())
            else {
                return failed(RouteJobError::ResultShape);
            };
            if self.search_purpose == RouteSearchPurpose::MissingTargets {
                self.fetchable_rows = Some(rows);
                self.fetchable_rows_planned = true;
                if let Err(error) = self.start_fetchable_overlay() {
                    return failed(error);
                }
            } else {
                self.planned_rows = Some(rows);
                if let Err(error) = self.start_bank_cursor() {
                    return failed(error);
                }
            }
        }
        spend_unit(ctx)
    }

    fn step_bank_plan(&mut self, ctx: &mut RouteStepContext<'_>) -> Option<RouteStepOutcome> {
        let done = {
            let Some(cursor) = self.bank_cursor.as_mut() else {
                return failed(RouteJobError::ResultShape);
            };
            let bank = self
                .planned_rows
                .as_deref()
                .unwrap_or(self.request.bank.as_slice());
            let Some(missing) = self.missing_requirements.as_ref() else {
                return failed(RouteJobError::ResultShape);
            };
            cursor.advance(
                missing,
                &self.state,
                bank,
                self.request.world.banks(),
                self.request.from,
                &self.request.world.collision,
            )
        };
        if done {
            self.finish_bank_plan_cursor();
        }
        spend_unit(ctx)
    }

    /// Hands a finished bank cursor to access search, the apply stage, or
    /// the failure path, in that order of preference.
    fn finish_bank_plan_cursor(&mut self) {
        let has_access = self
            .bank_cursor
            .as_ref()
            .and_then(BankFetchCursor::planned_access)
            .is_some();
        if has_access {
            self.schedule_search(RouteSearchPurpose::BankAccess);
        } else if let Some(plan) = self
            .bank_cursor
            .take()
            .and_then(|mut cursor| cursor.take_plan())
        {
            self.bank_plan = Some(plan);
            self.bank_plan_capture_step = 0;
            self.stage = RouteJobStage::ApplyBankPlan;
        } else {
            self.bank_cursor = None;
            self.advance_target_after_bank_failure();
        }
    }
}
