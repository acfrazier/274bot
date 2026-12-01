//! One native reservation and one terminal completion per ordered request.

use api::interact::server_ordered::{ServerOrderedDispatch, ServerOrderedRequest};
use api::quest_progress::EvidenceStamp;

use super::ledger::{HostAction, HostActionDetail, HostCustody, HostEffect};
use super::{ActionContext, ActionError};
use crate::surface::ServerOrderedEnvelope;

/// Dispatch evidence retains the existing run/session envelope outside the receipt.
pub struct ServerOrderedCompletion {
    pub evidence: EvidenceStamp,
    pub dispatch: ServerOrderedDispatch,
}

impl ActionContext<'_> {
    /// Preflight the native reservation without mutating the cycle or its budget.
    pub(crate) fn server_ordered_available(&self) -> bool {
        let Ok(owner) = self.owner() else {
            return false;
        };
        let Some(ledger) = self.ledger.as_ref() else {
            return false;
        };
        self.budget.events == 0
            && ledger.outbox.len() < ledger.outbox.capacity()
            && owner.batch_free() != 0
            && !ledger
                .server_ordered_request
                .is_some_and(|request| owner.batch_live(request))
    }
    /// Admit named native content, without an external-script declaration.
    /// The host revalidates the complete request against its drain snapshot.
    pub fn emit_server_ordered(
        &mut self,
        request: ServerOrderedRequest,
    ) -> Result<u64, ActionError> {
        request.validate_shape(self.revision)?;
        self.emit_server_ordered_envelope(ServerOrderedEnvelope::content(request))
    }

    pub(crate) fn emit_server_ordered_envelope(
        &mut self,
        envelope: ServerOrderedEnvelope,
    ) -> Result<u64, ActionError> {
        let owner = self.owner()?;
        let ledger = self.ledger.as_ref().expect("owner checked");
        // Only this native runtime's emissions charge this observed tick.
        // Foreign packet observations never enter TickBudget.
        if !self.server_ordered_available() {
            return Err(ActionError::BudgetExhausted);
        }
        let request_id = ledger.id_range(1)?;
        if !owner.acquire_batch(request_id, 1) {
            return Err(ActionError::BudgetExhausted);
        }
        if !owner.live() {
            owner.cancel_interaction(request_id);
            return Err(ActionError::Cancelled);
        }
        if !self.budget.batch() {
            owner.cancel_interaction(request_id);
            return Err(ActionError::BudgetExhausted);
        }
        let ledger = self.ledger.as_mut().expect("owner checked");
        ledger.commit_id_range(request_id, 1);
        ledger.server_ordered = None;
        ledger.server_ordered_request = Some(request_id);
        ledger.outbox.push(HostAction {
            custody: HostCustody::owner(owner),
            request_id,
            detail: HostActionDetail::None,
            effect: HostEffect::ServerOrdered(envelope),
            observed_walk_outcome_seq: self.observed_walk_outcome_seq,
            protected_items: None,
        });
        Ok(request_id.get())
    }

    /// Read the terminal dispatch for this owner. Its tick is the Client packet clock.
    pub fn server_ordered_receipt(&self, request_id: u64) -> Option<&ServerOrderedDispatch> {
        self.server_ordered_completion(request_id)
            .map(|completion| &completion.dispatch)
    }

    /// Read the owned completion, whose evidence retains the native runtime clock.
    pub fn server_ordered_completion(&self, request_id: u64) -> Option<&ServerOrderedCompletion> {
        let ledger = self.ledger.as_ref()?;
        let owner = ledger.owner.as_ref()?;
        let completion = ledger.server_ordered.as_deref()?;
        (owner.run == self.run()
            && owner.id.get() == self.action_id
            && completion.evidence.run == self.run()
            && completion.dispatch.request_id == request_id)
            .then_some(completion)
    }
}
