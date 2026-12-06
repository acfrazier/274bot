//! Interaction receipts, dispatch and approach watches on the action context.

use super::*;

impl ActionContext<'_> {
    pub fn interaction_receipt(&self, request_id: u64) -> Option<&InteractionReceipt> {
        let ledger = self.ledger.as_ref()?;
        let owner = ledger.owner.as_ref()?;
        if owner.run != self.run() || owner.id.get() != self.action_id || !owner.live() {
            return None;
        }
        ledger
            .interaction
            .iter()
            .chain(ledger.batch_receipts.iter().flatten())
            .find(|receipt| receipt.request_id == request_id && receipt.evidence.run == self.run())
    }

    /// What the host's dispatch lifecycle has done with this action's single
    /// interaction `request_id` ([`InteractionDispatch`]). The settled receipt
    /// comes first. Without one, the request is `Queued` only while it is
    /// still this action's current single interaction and the host has not
    /// discarded it: a cancelled request (`cancel_request` cleared it) or a
    /// superseded one (a later emit, pick or assessment replaced it) is
    /// `Unsent`: its queued action, if one remains, has lost its authority
    /// (`HostAction::live`), so the host drops it and no receipt will come.
    fn interaction_queued(
        &self,
        ledger: &crate::native::ledger::Ledger,
        request: NonZeroU64,
    ) -> bool {
        ledger.interaction_request == Some(request)
            && ledger.owner.as_ref().is_some_and(|owner| {
                owner.run == self.run()
                    && owner.id.get() == self.action_id
                    && owner.interaction_queued(request)
            })
    }

    pub fn interaction_dispatch(&self, request_id: u64) -> InteractionDispatch<'_> {
        if let Some(receipt) = self.interaction_receipt(request_id) {
            return InteractionDispatch::Settled(receipt);
        }
        let queued = self
            .ledger
            .as_ref()
            .zip(NonZeroU64::new(request_id))
            .is_some_and(|(ledger, request)| self.interaction_queued(ledger, request));
        if queued {
            InteractionDispatch::Queued
        } else {
            InteractionDispatch::Unsent
        }
    }

    /// How this interaction request's approach ended without the engine
    /// operating its target, when it did ([`ApproachEnd`]): the host refused
    /// an unreachable target, or the sent operation stopped moving the
    /// player for [`api::interact::APPROACH_STALL_TICKS`] observed server
    /// ticks with no outcome. `None` until then. The owner re-routes or
    /// fails on it.
    pub fn approach_end(&self, request_id: u64) -> Option<&ApproachReceipt> {
        let ledger = self.ledger.as_ref()?;
        let owner = ledger.owner.as_ref()?;
        if owner.run != self.run() || owner.id.get() != self.action_id || !owner.live() {
            return None;
        }
        ledger.approach.as_ref()?.end.as_ref().filter(|receipt| {
            receipt.request_id == request_id && receipt.evidence.run == self.run()
        })
    }

    /// Whether this interaction request's approach is still being watched:
    /// the op was sent, the player has not yet arrived, produced an outcome
    /// or stalled. An owner that must not report success before the target
    /// is reached waits while this holds, and reads [`Self::approach_end`]
    /// when it ends.
    pub fn approach_watching(&self, request_id: u64) -> bool {
        let Some(ledger) = self.ledger.as_ref() else {
            return false;
        };
        ledger.owner.as_ref().is_some_and(|owner| {
            owner.run == self.run() && owner.id.get() == self.action_id && owner.live()
        }) && ledger.approach_watching(request_id)
    }

    /// Whether the host discarded this action's walk `request_id` before it
    /// armed the route (a guardian hold, a held tick, a session reset dropped
    /// its queued action). No walk receipt will come for it: the machine that
    /// still wants the walk sends it again.
    pub fn walk_unsent(&self, request_id: u64) -> bool {
        let Some((ledger, request)) = self.ledger.as_ref().zip(NonZeroU64::new(request_id)) else {
            return false;
        };
        ledger.owner.as_ref().is_some_and(|owner| {
            owner.run == self.run()
                && owner.id.get() == self.action_id
                && owner.walk_unsent(request)
        })
    }
}
