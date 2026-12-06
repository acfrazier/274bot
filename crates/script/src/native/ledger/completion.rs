//! Foreground revocation, completion and approach watch on the native ledger.

use super::*;

impl Ledger {
    pub fn revoke_foreground(&mut self) {
        if let Some(owner) = self.owner.take() {
            owner.revoke();
        }
        self.outbox
            .retain(|action| matches!(action.effect, HostEffect::AssessWalk(_)));
        self.walk = None;
        self.walk_prereq_allow = None;
        self.walk_progress = None;
        self.walk_events.clear();
        self.interaction = None;
        self.interaction_request = None;
        self.pick = None;
        self.pick_request = None;
        self.server_ordered = None;
        self.server_ordered_request = None;
        self.batch_receipts.fill(None);
        self.next_batch_receipt = 0;
        self.approach = None;
        self.quiet_lease = None;
    }

    pub fn revoke(&mut self) {
        self.revoke_foreground();
        if let Some(owner) = self.assess_owner.take() {
            owner.revoke();
        }
        self.outbox.clear();
        self.assess_receipt = None;
        self.assess_request = None;
        self.bank_session = None;
    }

    pub fn complete_assess_walk(&mut self, authority: &HostAuthority, receipt: AssessReceipt) {
        let request = authority.request_id();
        if !authority.live()
            || request.get() != receipt.request_id
            || authority.run() != receipt.evidence.run
            || self.assess_request != Some(request)
            || self.assess_receipt.is_some()
            || !self.assess_owner.as_ref().is_some_and(|owner| {
                owner.run == authority.run() && owner.id == authority.action_id() && owner.live()
            })
        {
            return;
        }
        self.assess_receipt = Some(receipt);
    }

    pub fn complete_interaction(&mut self, authority: &HostAuthority, receipt: InteractionReceipt) {
        if !authority.live()
            || authority.request_id().get() != receipt.request_id
            || authority.run() != receipt.evidence.run
            || !self.owner.as_ref().is_some_and(|owner| {
                owner.run == authority.run() && owner.id == authority.action_id() && owner.live()
            })
        {
            return;
        }
        let owner = self.owner.as_ref().expect("owner checked");
        if owner.batch_live(authority.request_id()) {
            owner.record_batch_receipt(authority.request_id(), receipt.accepted);
            self.batch_receipts[self.next_batch_receipt] = Some(receipt);
            self.next_batch_receipt = (self.next_batch_receipt + 1) % self.batch_receipts.len();
            owner.cancel_interaction(authority.request_id());
        } else if self.interaction_request == Some(authority.request_id())
            && self.interaction.is_none()
        {
            self.interaction = Some(receipt);
        }
    }

    /// Arm the stall watch of this interaction's accepted, approaching
    /// operation. Only the request that is still the ledger's single
    /// interaction of a live owner may arm one.
    pub fn arm_approach(&mut self, authority: &HostAuthority, watch: api::interact::ApproachWatch) {
        if self.interaction_request != Some(authority.request_id())
            || !self.owner.as_ref().is_some_and(|owner| {
                owner.run == authority.run() && owner.id == authority.action_id() && owner.live()
            })
        {
            return;
        }
        self.approach = Some(Box::new(ApproachState {
            watch: Some((authority.request_id(), watch)),
            end: None,
        }));
    }

    /// Record the typed end of this interaction's approach.
    pub fn complete_approach(
        &mut self,
        authority: &HostAuthority,
        end: crate::native::ApproachEnd,
        evidence: api::quest_progress::EvidenceStamp,
    ) {
        if self.interaction_request != Some(authority.request_id())
            || authority.run() != evidence.run
            || !self.owner.as_ref().is_some_and(|owner| {
                owner.run == authority.run() && owner.id == authority.action_id() && owner.live()
            })
        {
            return;
        }
        self.approach = Some(Box::new(ApproachState {
            watch: None,
            end: Some(crate::native::ApproachReceipt {
                request_id: authority.request_id().get(),
                evidence,
                end,
            }),
        }));
    }

    /// Feed the armed watch one snapshot. `tick` stamps a stall's receipt.
    pub fn observe_approach(&mut self, snapshot: &api::snapshot::GameSnapshot, tick: u64) {
        let Some(state) = self.approach.as_mut() else {
            return;
        };
        let Some((request, watch)) = state.watch.as_mut() else {
            return;
        };
        let Some(run) = self
            .owner
            .as_ref()
            .filter(|owner| owner.live())
            .map(|owner| owner.run)
        else {
            state.watch = None;
            return;
        };
        match watch.observe(snapshot) {
            api::interact::ApproachVerdict::Pending => {}
            api::interact::ApproachVerdict::Resolved(_) => state.watch = None,
            api::interact::ApproachVerdict::Stalled { ticks } => {
                state.end = Some(crate::native::ApproachReceipt {
                    request_id: request.get(),
                    evidence: api::quest_progress::EvidenceStamp {
                        run,
                        tick,
                        sequence: tick,
                    },
                    end: crate::native::ApproachEnd::Stalled { ticks },
                });
                state.watch = None;
            }
        }
    }

    /// Whether any approach watch is armed, so the host observes it each pass
    /// even when no new row is queued.
    pub fn has_approach_watch(&self) -> bool {
        self.approach
            .as_ref()
            .is_some_and(|state| state.watch.is_some())
    }

    /// Whether the watch of this request is still armed: the approach has not
    /// yet arrived, produced an outcome or stalled.
    pub fn approach_watching(&self, request: u64) -> bool {
        self.approach
            .as_ref()
            .and_then(|state| state.watch.as_ref())
            .is_some_and(|(armed, _)| armed.get() == request)
    }

    pub fn complete_server_ordered(
        &mut self,
        authority: &HostAuthority,
        completion: crate::native::ServerOrderedCompletion,
    ) {
        let request = authority.request_id();
        // Cancellation can revoke authority after a committed prefix. Retain
        // its terminal evidence, but never settle a replacement owner or run.
        if completion.dispatch.request_id != request.get()
            || completion.evidence.run != authority.run()
            || self.server_ordered_request != Some(request)
            || self.server_ordered.is_some()
            || !self.owner.as_ref().is_some_and(|owner| {
                owner.run == authority.run() && owner.id == authority.action_id()
            })
        {
            return;
        }
        authority.owner.cancel_interaction(request);
        self.server_ordered = Some(Box::new(completion));
        self.server_ordered_request = None;
    }

    pub fn complete_bank_pick(&mut self, authority: &HostAuthority, receipt: BankPickReceipt) {
        self.complete_pick(authority, PickReceipt::Bank(receipt));
    }

    pub fn complete_service_pick(
        &mut self,
        authority: &HostAuthority,
        receipt: ServicePickReceipt,
    ) {
        self.complete_pick(authority, PickReceipt::Service(receipt));
    }

    pub(super) fn complete_pick(&mut self, authority: &HostAuthority, receipt: PickReceipt) {
        let request = authority.request_id();
        if !authority.live()
            || request.get() != receipt.request_id()
            || authority.run() != receipt.evidence().run
            || self.pick_request
                != Some(PendingPick {
                    request,
                    channel: receipt.channel(),
                })
            || self.pick.is_some()
            || !self.owner.as_ref().is_some_and(|owner| {
                owner.run == authority.run() && owner.id == authority.action_id() && owner.live()
            })
        {
            return;
        }
        self.pick = Some(receipt);
    }
}

impl Drop for Ledger {
    fn drop(&mut self) {
        self.revoke();
    }
}
