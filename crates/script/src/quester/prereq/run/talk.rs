//! Opening and driving the Talk conversation for one prerequisite, including reclaim loops.
use super::chat::{ChatDone, ChatDrive};
use super::outcome::{action_refusal, failed};
use super::{CloseResult, Done, Phase, PrereqBudget, PrereqRun, StepOutcome};
use crate::local_state::SlotState;
use crate::native::{
    ActionContext, ActionError, NativeActions, PrereqFailure, PrereqMissing, PrereqRefusal,
};
use api::prereq_steps::{BranchOutcome, PrereqStep};
use std::task::Poll;

impl PrereqRun {
    pub(super) fn step_talk_start(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        budget: &mut PrereqBudget,
        row: &PrereqStep,
    ) -> StepOutcome {
        if budget.talks >= 4 {
            return StepOutcome::Ready(Err(failed(self.step(row), PrereqFailure::ReclaimLoop)));
        }
        match ChatDrive::begin(actions, cx, row, false) {
            Ok(drive) => {
                budget.talks += 1;
                self.phase = Phase::Talk(drive);
                StepOutcome::Continue
            }
            Err(ActionError::BudgetExhausted) => {
                self.phase = Phase::TalkStart;
                StepOutcome::Pending
            }
            Err(error) => StepOutcome::Ready(Err(action_refusal(self.step(row), error))),
        }
    }

    pub(super) fn step_talk(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        state: Option<&SlotState>,
        row: &PrereqStep,
        ordinal: u16,
        mut drive: ChatDrive,
    ) -> StepOutcome {
        match drive.poll(actions, cx, state, row, ordinal, &self.gate.gate) {
            Poll::Pending => {
                self.phase = Phase::Talk(drive);
                StepOutcome::Pending
            }
            Poll::Ready(Err(why)) => StepOutcome::Ready(Err(failed(self.step(row), why))),
            Poll::Ready(Ok(ChatDone::Close { missing, witnessed })) => {
                drop(drive);
                let result = if let Some(required) = missing {
                    CloseResult::Refusal(PrereqRefusal::PreconditionMissing {
                        step: self.step(row),
                        missing: PrereqMissing::FreeSlots { required },
                    })
                } else if witnessed {
                    CloseResult::Done
                } else {
                    CloseResult::Refusal(PrereqRefusal::StepUnwitnessed {
                        step: self.step(row),
                    })
                };
                self.phase = Phase::CloseStart(result);
                StepOutcome::Continue
            }
            Poll::Ready(Ok(ChatDone::Drained {
                branch: Some(index),
                ..
            })) => {
                if row.talk.branches[index].outcome == BranchOutcome::Reclaimed {
                    let left = self.repeats_left.as_mut().expect("resolved repeat bound");
                    if *left == 0 {
                        return StepOutcome::Ready(Err(failed(
                            self.step(row),
                            PrereqFailure::ReclaimLoop,
                        )));
                    }
                    *left -= 1;
                    self.phase = Phase::TalkStart;
                    StepOutcome::Continue
                } else {
                    StepOutcome::Ready(Ok(Done {
                        crossed: false,
                        witnessed: None,
                    }))
                }
            }
            Poll::Ready(Ok(_)) => StepOutcome::Ready(Err(PrereqRefusal::StepUnwitnessed {
                step: self.step(row),
            })),
        }
    }
}
