//! The walk that approaches a prerequisite's talk target.
use super::outcome::{action_refusal, approach_refusal};
use super::{Phase, PrereqRun, RepairWalk, StepOutcome};
use crate::native::walk::Walk;
use crate::native::{ActionContext, ActionError, ActionHandle, NativeActions, WalkEnd};
use api::prereq_steps::PrereqStep;
use std::task::Poll;

impl PrereqRun {
    pub(super) fn step_approach(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        repair: RepairWalk<'_>,
        row: &PrereqStep,
        mut handle: Option<ActionHandle<Walk>>,
    ) -> StepOutcome {
        if handle.is_none() {
            if !cx.may_begin_this_tick() {
                self.phase = Phase::Approach(handle);
                return StepOutcome::Pending;
            }
            match actions.begin::<Walk>(
                repair.request(row.target.anchor, row.target.leash, cx.evidence()),
                cx,
            ) {
                Ok(walk) => handle = Some(walk),
                Err(ActionError::BudgetExhausted) => {
                    self.phase = Phase::Approach(handle);
                    return StepOutcome::Pending;
                }
                Err(error) => {
                    return StepOutcome::Ready(Err(action_refusal(self.step(row), error)));
                }
            }
        }
        match actions.poll(handle.as_ref().expect("step approach owner"), cx) {
            Poll::Pending => {
                self.phase = Phase::Approach(handle);
                StepOutcome::Pending
            }
            Poll::Ready(Ok(receipt)) if receipt.end == WalkEnd::Arrived => {
                self.phase = Phase::TalkStart;
                StepOutcome::Continue
            }
            Poll::Ready(Ok(receipt)) => {
                StepOutcome::Ready(Err(approach_refusal(self.step(row), receipt.end)))
            }
            Poll::Ready(Err(error)) => {
                StepOutcome::Ready(Err(action_refusal(self.step(row), error)))
            }
        }
    }
}
