//! Guardian-hold outcomes and request cancellation on the action context.

use super::*;

impl ActionContext<'_> {
    /// Where this tick stands after a guardian hold ([`AfterHold`]). Only a
    /// machine that keeps a request in flight across a hold looks at it:
    /// [`NativeActions::poll`] does for every machine that sets
    /// [`NativeMachine::RESUMES_AFTER_HOLD`], and a step that waits on a
    /// finished request's effect with no live handle does itself.
    pub fn after_hold(&self) -> AfterHold {
        self.budget.after_hold()
    }

    /// Consume the one resume that follows a guardian hold: `true` on the
    /// first observed tick that is later than the hold's settle tick. The
    /// caller then re-checks its goal and re-issues its request at most once,
    /// and logs it ([`log_hold_resume`]).
    pub fn take_hold_resume(&mut self) -> bool {
        self.budget.take_hold_resume()
    }

    /// Consume the teleport that the last guardian hold observed: the player's
    /// plane changed, or a jump between two observed frames was beyond what
    /// running covers in their ticks ([`api::query::is_teleport`]). `true` once.
    pub fn take_hold_teleport(&mut self) -> bool {
        self.budget.take_hold_teleport()
    }

    pub fn cancel_request(&mut self, request_id: u64) {
        let Some(ledger) = self.ledger.as_mut() else {
            return;
        };
        if let Some(request) = NonZeroU64::new(request_id) {
            if ledger.assess_request == Some(request)
                && ledger
                    .assess_owner
                    .as_ref()
                    .is_some_and(|owner| owner.run == self.evidence.run)
            {
                if let Some(owner) = ledger.assess_owner.as_ref() {
                    owner.cancel_interaction(request);
                }
                ledger.assess_request = None;
                ledger.assess_receipt = None;
            }
        }
        let Some(owner) = ledger.owner.as_ref() else {
            return;
        };
        if owner.run != self.evidence.run || owner.id.get() != self.action_id {
            return;
        }
        if let Some(request_id) = NonZeroU64::new(request_id) {
            owner.cancel_interaction(request_id);
            if ledger.interaction_request == Some(request_id) {
                ledger.interaction_request = None;
                ledger.interaction = None;
            }
            if ledger
                .pick_request
                .is_some_and(|pending| pending.request == request_id)
            {
                ledger.pick_request = None;
                ledger.pick = None;
            }

            for receipt in &mut ledger.batch_receipts {
                if receipt
                    .as_ref()
                    .is_some_and(|receipt| receipt.request_id == request_id.get())
                {
                    *receipt = None;
                }
            }
            owner.cancel_walk(request_id);
            if let Some(quiet) = ledger.quiet_lease {
                if quiet.request == request_id {
                    owner.release_quiet(quiet.lease);
                    ledger.quiet_lease = None;
                }
            }
            ledger
                .outbox
                .retain(|action| action.request_id != request_id);
        }
    }
}
