//! Walk admission, assessment, progress and receipts on the action context.

use super::*;

impl ActionContext<'_> {
    /// Queue a compute-only walk assessment. It shares the owner's outbox but
    /// neither spends a game-event allowance nor claims movement authority.
    pub fn assess_walk(&mut self, mut request: WalkRequest) -> Result<u64, ActionError> {
        self.check_assess_admission(&request)?;
        self.stage_assess(&mut request);
        let run = self.run();
        let ledger = self.ledger.get_or_insert_with(Default::default);
        let owner = assess_owner(ledger, run)?;
        let request_id = ledger.next_id()?;
        owner.set_interaction(request_id);
        ledger.assess_receipt = None;
        ledger.assess_request = Some(request_id);
        ledger
            .outbox
            .retain(|action| !matches!(&action.effect, HostEffect::AssessWalk(_)));
        ledger.outbox.push(HostAction {
            custody: HostCustody::owner(owner),
            request_id,
            detail: HostActionDetail::None,
            effect: HostEffect::AssessWalk(request),
            observed_walk_outcome_seq: self.observed_walk_outcome_seq,
            protected_items: self.protected_items.as_ref().map(Arc::clone),
        });
        Ok(request_id.get())
    }

    /// Refuse an assessment that is not eligible now, is for another run, or names goals no
    /// Area arrival can use.
    fn check_assess_admission(&self, request: &WalkRequest) -> Result<(), ActionError> {
        if !self.eligible {
            return Err(ActionError::Held);
        }
        if request.required_after.run != self.run() {
            return Err(ActionError::Stale);
        }
        if request.candidate_goals.is_some()
            && (request.arrival != nav_planner::contract::ArrivalKind::Area
                || request.loc_id.is_some()
                || request.radius != 0)
        {
            return Err(ActionError::WalkGoals(
                super::WalkGoalsError::IncompatibleArrival,
            ));
        }
        Ok(())
    }

    /// Stage the progress evidence and the stage cross-check onto an admitted assessment.
    fn stage_assess(&self, request: &mut WalkRequest) {
        if request.evidence.is_none() {
            request.evidence = self.stage_progress.as_ref().map(|progress| {
                Arc::clone(progress) as Arc<dyn api::quest_progress::EvidenceProvider>
            });
        }
        apply_stage_cross(request, self.stage_cross.as_deref());
    }

    pub fn assess_receipt(&self, request_id: u64) -> Option<&AssessReceipt> {
        let ledger = self.ledger.as_ref()?;
        let owner = ledger.assess_owner.as_ref()?;
        if owner.run != self.run() || !owner.live() {
            return None;
        }
        ledger.assess_receipt.as_ref().filter(|receipt| {
            ledger
                .assess_request
                .map(NonZeroU64::get) == Some(request_id)
                && receipt.request_id == request_id
                && receipt.evidence.run == self.run()
        })
    }

    /// Consume the retained advisory and revoke its host continuation so a
    /// duplicate or late publication cannot restore it.
    pub fn take_assess_receipt(&mut self, request_id: u64) -> Option<AssessReceipt> {
        let receipt = self.assess_receipt(request_id)?.clone();
        self.cancel_request(request_id);
        Some(receipt)
    }

    pub fn walk(&mut self, request: WalkRequest) -> Result<u64, ActionError> {
        self.walk_reserving_coins(request, 0)
    }

    pub(crate) fn walk_from_bank_pick(
        &mut self,
        request: WalkRequest,
        assessment: Option<&Arc<crate::combat::risk::RouteAssessment>>,
    ) -> Result<u64, ActionError> {
        let detail = assessment.map_or(HostActionDetail::None, |assessment| {
            HostActionDetail::BankWalk(Arc::clone(assessment))
        });
        self.emit_walk(request, detail)
    }

    pub(crate) fn walk_reserving_coins(
        &mut self,
        request: WalkRequest,
        coin_reserve: i32,
    ) -> Result<u64, ActionError> {
        self.emit_walk(request, HostActionDetail::RouteCoinReserve(coin_reserve))
    }

    pub(super) fn emit_walk(
        &mut self,
        mut request: WalkRequest,
        detail: HostActionDetail,
    ) -> Result<u64, ActionError> {
        let owner = self.owner()?;
        if request.required_after.run != self.run() {
            return Err(ActionError::Stale);
        }
        if request.candidate_goals.is_some()
            && (request.arrival != nav_planner::contract::ArrivalKind::Area
                || request.loc_id.is_some()
                || request.radius != 0)
        {
            return Err(ActionError::WalkGoals(
                super::WalkGoalsError::IncompatibleArrival,
            ));
        }
        if request.evidence.is_none() {
            request.evidence = self.stage_progress.as_ref().map(|progress| {
                Arc::clone(progress) as Arc<dyn api::quest_progress::EvidenceProvider>
            });
        }
        apply_stage_cross(&mut request, self.stage_cross.as_deref());
        if !self.budget.event(false) {
            return Err(ActionError::BudgetExhausted);
        }
        self.walk_prereq.apply(&mut request.options);
        let ledger = self.ledger.as_mut().expect("owner checked");
        let request_id = ledger.next_id()?;
        owner.set_walk(request_id);
        ledger.walk = None;
        ledger.walk_events.clear();
        ledger.outbox.push(HostAction {
            custody: HostCustody::walk(owner, request_id),
            request_id,
            detail,
            effect: HostEffect::Walk(request),
            observed_walk_outcome_seq: self.observed_walk_outcome_seq,
            protected_items: self.protected_items.as_ref().map(Arc::clone),
        });
        Ok(request_id.get())
    }

    pub fn walk_receipt(&self, request_id: u64) -> Option<&WalkReceipt> {
        let ledger = self.ledger.as_ref()?;
        let owner = ledger.owner.as_ref()?;
        if owner.run != self.run() || owner.id.get() != self.action_id || !owner.live() {
            return None;
        }
        ledger.walk.as_ref().filter(|receipt| {
            receipt.request_id == request_id && receipt.evidence.run == self.run()
        })
    }

    /// The route follower's latest progress for this walk request:
    /// `(seq, baseline, clock)`. A new post has a new `seq`; `baseline` is
    /// the eligible-tick count at the post, and `clock` the longest enforced
    /// clock then in force.
    pub fn walk_progress(&self, request_id: u64) -> Option<(u32, u64, u32)> {
        let ledger = self.ledger.as_ref()?;
        let owner = ledger.owner.as_ref()?;
        if owner.run != self.run() || owner.id.get() != self.action_id || !owner.live() {
            return None;
        }
        ledger
            .walk_progress
            .filter(|progress| progress.request.get() == request_id)
            .map(|progress| (progress.seq, progress.baseline, progress.clock))
    }

}

/// The owner of the current assessment on this ledger, replacing a stale or revoked one.
fn assess_owner(
    ledger: &mut crate::native::ledger::Ledger,
    run: RunKey,
) -> Result<Arc<Owner>, ActionError> {
    match ledger.assess_owner.as_ref() {
        Some(owner) if owner.run == run && owner.live() => Ok(Arc::clone(owner)),
        _ => {
            if let Some(owner) = ledger.assess_owner.take() {
                owner.revoke();
            }
            let owner = Owner::new(run, ledger.next_id()?);
            ledger.assess_owner = Some(Arc::clone(&owner));
            Ok(owner)
        }
    }
}
