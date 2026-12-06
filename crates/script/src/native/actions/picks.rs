//! Bank and service pick admission and receipts on the action context.

use super::*;

impl ActionContext<'_> {
    /// Queue one selector-owned bank pick without a game-interaction event.
    pub fn bank_pick(&mut self, request: BankPickRequest) -> Result<u64, ActionError> {
        self.emit_pick(HostEffect::BankPick(request), PickChannel::Bank, 0)
    }

    /// Queue a complete-domain service route pick without a game-interaction event.
    pub fn service_pick(&mut self, request: ServicePickRequest) -> Result<u64, ActionError> {
        self.service_pick_reserving_coins(request, 0)
    }

    pub(crate) fn service_pick_reserving_coins(
        &mut self,
        request: ServicePickRequest,
        coin_reserve: i32,
    ) -> Result<u64, ActionError> {
        self.emit_pick(
            HostEffect::ServicePick(request),
            PickChannel::Service,
            coin_reserve,
        )
    }

    pub(super) fn emit_pick(
        &mut self,
        effect: HostEffect,
        channel: PickChannel,
        coin_reserve: i32,
    ) -> Result<u64, ActionError> {
        let owner = self.owner()?;
        let ledger = self.ledger.as_mut().expect("owner checked");
        let request_id = ledger.next_id()?;
        owner.set_interaction(request_id);
        ledger.interaction = None;
        ledger.interaction_request = None;
        ledger.pick = None;
        ledger.pick_request = Some(PendingPick {
            request: request_id,
            channel,
        });
        ledger.outbox.push(HostAction {
            custody: HostCustody::owner(owner),
            request_id,
            detail: HostActionDetail::RouteCoinReserve(coin_reserve),
            effect,
            observed_walk_outcome_seq: self.observed_walk_outcome_seq,
            protected_items: None,
        });
        Ok(request_id.get())
    }

    /// Read only the live matching bank-channel result.
    pub fn bank_pick_receipt(&self, request_id: u64) -> Option<&BankPickReceipt> {
        match self.pick_receipt(request_id)? {
            PickReceipt::Bank(receipt) => Some(receipt),
            PickReceipt::Service(_) => None,
        }
    }

    /// Read only the live matching typed service-channel result.
    pub fn service_pick_receipt(&self, request_id: u64) -> Option<&ServicePickReceipt> {
        match self.pick_receipt(request_id)? {
            PickReceipt::Service(receipt) => Some(receipt),
            PickReceipt::Bank(_) => None,
        }
    }

    pub(super) fn pick_receipt(&self, request_id: u64) -> Option<&PickReceipt> {
        let ledger = self.ledger.as_ref()?;
        let owner = ledger.owner.as_ref()?;
        let pending = ledger.pick_request?;
        if owner.run != self.run()
            || owner.id.get() != self.action_id
            || !owner.interaction_live(pending.request)
            || pending.request.get() != request_id
        {
            return None;
        }
        ledger.pick.as_ref().filter(|receipt| {
            receipt.request_id() == request_id && receipt.evidence().run == self.run()
        })
    }

}
