//! The walk back to the stand after a non-kill end: one walk per fight, retried on later ticks.
use super::super::super::compile::{StepContext, StepOutcome};
use super::super::reach;
use super::super::{settle_walk, walk_attempt};
use super::*;
use crate::native::{WalkAttempt, WalkRecoveryFrame};
use std::task::Poll;

impl CombatRun {
    pub(super) fn begin_return_to_stand(
        &mut self,
        stand: api::WorldTile,
        attempt: WalkAttempt,
        cx: &mut StepContext<'_, '_>,
    ) -> Result<(), ActionError> {
        let mut request = reach::walk_request(stand, 1, None, cx.required_after);
        request.cross = self.cross.iter().cloned().collect();
        request.protect = self.protect;
        let handle = cx.tick.actions.begin::<Walk>(request, &mut cx.tick.cx)?;
        self.return_recovery
            .submitted(attempt, WalkRecoveryFrame::new(&cx.tick.cx), None);
        self.phase = Phase::ReturningToStand;
        self.action = Some(Action::Walk(handle));
        Ok(())
    }

    /// Whether the local player stands on the fight's stand tile.
    fn at_stand(&self, cx: &StepContext<'_, '_>) -> bool {
        let Some(stand) = self.request.stand else {
            return false;
        };
        cx.tick
            .cx
            .snapshot()
            .local_player()
            .is_some_and(|local| crate::combat::select::stand_reached(stand, local.value))
    }

    pub(super) fn on_return_walk(
        &mut self,
        receipt: WalkReceipt,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.action = None;
        let route_ended_at_stand = matches!(&receipt.end, crate::native::WalkEnd::RouteEnded)
            && crate::native::WalkRetryState::retryable_receipt(&receipt)
            && self.at_stand(cx);
        if route_ended_at_stand {
            self.return_recovery.reset();
            return self.rebegin_combat(cx, true);
        }
        match settle_walk(&mut self.return_recovery, receipt, &cx.tick.cx) {
            // The episode sends its fresh plan from `retry_return_to_stand` on a later tick.
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(_)) => self.rebegin_combat(cx, true),
        }
    }

    /// The next attempt of the return walk's episode, sent on a later observed tick.
    pub(super) fn retry_return_to_stand(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let attempt = match walk_attempt(&mut self.return_recovery, &cx.tick.cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Ok(attempt)) => attempt,
            Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
        };
        let Some(stand) = self.request.stand else {
            return Poll::Ready(Err(ActionError::Stale));
        };
        match crate::native::defer_budget(self.begin_return_to_stand(stand, attempt, cx)) {
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            // A tick that spent its event sends the same attempt on the next one.
            Poll::Pending | Poll::Ready(Ok(())) => Poll::Pending,
        }
    }
}
