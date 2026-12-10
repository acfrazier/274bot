//! Closing the NPC page after a conversation, as an owned action.
use super::outcome::{action_refusal, failed};
use super::page::chat_open;
use super::wait::{wait_log, TickWait};
use super::{CloseResult, Done, Phase, PrereqRun, StepOutcome, PAGE_TICKS, SEND_SLACK_TICKS};
use crate::interact::InteractReq;
use crate::native::{
    ActionContext, ActionError, ActionHandle, NativeActions, NativeMachine, PrereqFailure,
    PrereqWaitName,
};
use crate::quester::families::dialogue::DIALOG_GAP_TICKS;
use api::prereq_steps::PrereqStep;
use std::task::Poll;

/// Closing is an owned action, not an emission made after dropping a dialogue.
pub(super) struct ClosePage {
    request_id: u64,
    wait: TickWait,
    closed_at: Option<u64>,
}
impl NativeMachine for ClosePage {
    type Args = ();
    type Output = Result<(), PrereqFailure>;
    fn begin(_: (), cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let wait = TickWait::new(cx, PAGE_TICKS + SEND_SLACK_TICKS).started(PrereqWaitName::W4);
        let request_id = cx.emit(InteractReq::CloseModal)?;
        Ok(Self {
            request_id,
            wait,
            closed_at: None,
        })
    }
    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        if let Some(receipt) = cx.interaction_receipt(self.request_id) {
            if !receipt.accepted {
                return Poll::Ready(Err(ActionError::Failed(
                    "close modal dispatch rejected".into(),
                )));
            }
            self.wait.since = receipt.evidence.tick;
            if cx.evidence().tick > receipt.evidence.tick && !chat_open(cx) {
                let closed = *self.closed_at.get_or_insert_with(|| {
                    wait_log(PrereqWaitName::W4, self.wait, cx.evidence().tick, "closed");
                    cx.evidence().tick
                });
                if cx.evidence().tick.saturating_sub(closed) >= DIALOG_GAP_TICKS {
                    return Poll::Ready(Ok(Ok(())));
                }
            } else if chat_open(cx) {
                self.closed_at = None;
            }
        }
        if self.closed_at.is_none() && self.wait.spent(cx.evidence().tick) {
            return Poll::Ready(Ok(Err(self
                .wait
                .failure(PrereqWaitName::W4, cx.evidence().tick))));
        }
        Poll::Pending
    }
    fn cancel(&mut self) {}
}

impl PrereqRun {
    pub(super) fn step_close_start(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        row: &PrereqStep,
        result: CloseResult,
    ) -> StepOutcome {
        match actions.begin::<ClosePage>((), cx) {
            Ok(handle) => {
                self.phase = Phase::Close { handle, result };
                StepOutcome::Continue
            }
            Err(ActionError::BudgetExhausted) => {
                self.phase = Phase::CloseStart(result);
                StepOutcome::Pending
            }
            Err(error) => StepOutcome::Ready(Err(action_refusal(self.step(row), error))),
        }
    }

    pub(super) fn step_close(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        row: &PrereqStep,
        handle: ActionHandle<ClosePage>,
        result: CloseResult,
    ) -> StepOutcome {
        match actions.poll(&handle, cx) {
            Poll::Pending => {
                self.phase = Phase::Close { handle, result };
                StepOutcome::Pending
            }
            Poll::Ready(Ok(Ok(()))) => StepOutcome::Ready(match result {
                CloseResult::Done => Ok(Done {
                    crossed: false,
                    witnessed: None,
                }),
                CloseResult::Refusal(refusal) => Err(refusal),
            }),
            Poll::Ready(Ok(Err(why))) => StepOutcome::Ready(Err(failed(self.step(row), why))),
            Poll::Ready(Err(error)) => {
                StepOutcome::Ready(Err(action_refusal(self.step(row), error)))
            }
        }
    }
}
