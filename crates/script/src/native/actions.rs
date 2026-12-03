use super::ledger::{
    BankDepositTrace, HostAction, HostActionDetail, HostCustody, HostEffect, PendingPick,
    PickChannel, PickReceipt,
};
use super::owner::Owner;
use super::*;
use crate::native_bank::{
    BankPickReceipt, BankPickRequest, ServicePickReceipt, ServicePickRequest,
};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

/// Add the stage's declared crossings to this step's. A non-empty set is the
/// script's request to cross danger zones on this walk. The host decides
/// permission (global override or this request) and keeps the survival check.
/// The food guard is armed for the whole walk.
fn apply_stage_cross(request: &mut WalkRequest, stage: Option<&[Arc<str>]>) {
    if let Some(stage) = stage {
        let duplicates = request
            .cross
            .iter()
            .enumerate()
            .filter(|(index, zone)| request.cross[..*index].contains(zone))
            .count();
        let missing = stage
            .iter()
            .filter(|zone| !request.cross.contains(zone))
            .count();
        if missing != 0 || duplicates != 0 {
            let mut cross = Vec::with_capacity(request.cross.len() - duplicates + missing);
            for zone in request.cross.iter().chain(stage) {
                if !cross.contains(zone) {
                    cross.push(Arc::clone(zone));
                }
            }
            request.cross = cross.into_boxed_slice();
        }
    }
    if !request.cross.is_empty() && !request.cure_guard {
        request.food_guard = true;
        request.allow.food = true;
    }
}

impl ActionContext<'_> {
    pub(super) fn owner(&self) -> Result<Arc<Owner>, ActionError> {
        let owner = self
            .ledger
            .as_ref()
            .and_then(|ledger| ledger.owner.as_ref())
            .ok_or(ActionError::Stale)?;
        if owner.run != self.run() || owner.id.get() != self.action_id {
            return Err(ActionError::Stale);
        }
        if !owner.live() {
            return Err(ActionError::Cancelled);
        }
        if !self.eligible {
            return Err(ActionError::Held);
        }
        Ok(Arc::clone(owner))
    }

    /// Begin the quiet read of a page this owner opens. `deadline` is the
    /// bound this owner enforces itself; renew it with
    /// [`Self::renew_quiet_read`] when the owner arms a new window.
    pub fn begin_quiet_read(
        &mut self,
        request_id: u64,
        deadline: WaitDeadline,
    ) -> Result<QuietReadLease, ActionError> {
        let owner = self.owner()?;
        let request_id = NonZeroU64::new(request_id).ok_or(ActionError::Stale)?;
        let wall_now = self.wall_now;
        let ledger = self.ledger.as_mut().expect("owner checked");
        let lease_id = ledger.next_id()?;
        if !owner.acquire_quiet(lease_id) {
            return Err(ActionError::Busy);
        }
        ledger.quiet_lease = Some(ledger::QuietRead {
            request: request_id,
            lease: lease_id,
            since: wall_now,
            hold_until: wall_now + ledger::QUIET_READ_WALL_BOUND,
        });
        ledger.quiet_deadline = Some((lease_id, deadline));
        Ok(QuietReadLease { owner, lease_id })
    }

    /// The owner armed a new window for its quiet read, as it sends its click
    /// or its close, or captures the page. The lease's wall bound runs from
    /// this poll, so the verb that the window follows never goes out against a
    /// hold that ends in the same frame. The paint-hide cap does not move.
    pub fn renew_quiet_read(&mut self, lease: &QuietReadLease, deadline: WaitDeadline) {
        let wall_now = self.wall_now;
        if let Some(ledger) = self.ledger.as_mut() {
            if let Some(quiet) = ledger
                .quiet_lease
                .as_mut()
                .filter(|quiet| quiet.lease == lease.lease_id)
            {
                quiet.hold_until = wall_now + ledger::QUIET_READ_WALL_BOUND;
                ledger.quiet_deadline = Some((lease.lease_id, deadline));
            }
        }
    }

    pub fn end_quiet_read(&mut self, lease: QuietReadLease) {
        drop(lease);
    }

    /// Begin one wait for the page this owner's own interaction opens. A newer
    /// lease of the same owner replaces the older one. Lease numbers come from
    /// their own sequence, so request ids are unchanged. `deadline` is the
    /// bound this owner enforces itself; renew it with
    /// [`Self::renew_modal_wait`] when the owner's bound moves.
    pub fn begin_modal_wait(
        &mut self,
        deadline: WaitDeadline,
    ) -> Result<ModalWaitLease, ActionError> {
        let owner = self.owner()?;
        let ledger = self.ledger.as_mut().expect("owner checked");
        ledger.modal_wait_seq = ledger.modal_wait_seq.wrapping_add(1);
        let lease_id = NonZeroU64::new(ledger.modal_wait_seq).ok_or(ActionError::Cancelled)?;
        ledger.modal_wait_deadline = Some((lease_id, deadline));
        if !owner.set_modal_wait(lease_id) {
            return Err(ActionError::Cancelled);
        }
        Ok(ModalWaitLease { owner, lease_id })
    }
    /// Hold an auto-run policy overlay until this guard is dropped or its finite
    /// [`WaitDeadline::Tick`] or [`WaitDeadline::Active`] expires. Session/run
    /// revocation also releases it; [`WaitDeadline::AwaitingDispatch`] is refused.
    ///
    /// The guard may span multiple foreground native machines. Its explicit
    /// fields override the compatibility policy; unspecified fields retain the
    /// latest compatibility values. Release restores that latest policy, or
    /// host defaults. A later native lease replaces this one.
    ///
    /// This uses the existing host-policy route, not gameplay sending: it
    /// consumes no send-rate allowance, interaction event, or request id.
    pub fn hold_run_policy(
        &mut self,
        policy: api::run_policy::RunPolicyOverride,
        deadline: WaitDeadline,
    ) -> Result<RunPolicyLease, ActionError> {
        if !self.eligible {
            return Err(ActionError::Held);
        }
        if matches!(deadline, WaitDeadline::AwaitingDispatch) {
            return Err(ActionError::Unavailable(Arc::from(
                "a run-policy lease requires a finite deadline",
            )));
        }
        let evidence = self.evidence;
        self.run_policy.get_or_insert_with(Default::default).hold(
            evidence.run,
            evidence.tick,
            policy,
            deadline,
        )
    }
    /// The owner's bound for its live modal wait moved.
    pub fn renew_modal_wait(&mut self, lease: &ModalWaitLease, deadline: WaitDeadline) {
        if let Some(ledger) = self.ledger.as_mut() {
            if ledger
                .modal_wait_deadline
                .is_some_and(|(id, _)| id == lease.lease_id)
            {
                ledger.modal_wait_deadline = Some((lease.lease_id, deadline));
            }
        }
    }

    /// Whether a movement with these step crossings is covered by a crossing
    /// declaration: the test `apply_stage_cross` applies to a walk request (a
    /// non-empty union of the step's and the stage's zones).
    pub(crate) fn crossing_declared(&self, step: &[Arc<str>]) -> bool {
        !step.is_empty()
            || self
                .stage_cross
                .as_deref()
                .is_some_and(|stage| !stage.is_empty())
    }

    pub fn charge_transition(&mut self) -> bool {
        self.eligible && self.budget.transition()
    }

    /// This tick already spent its interaction or walk event allowance.
    pub(crate) fn interaction_event_spent(&self) -> bool {
        self.budget.events != 0
    }

    /// The one same-tick continuation rule (TICK-FIX #4/#5/#6/#7): a caller
    /// that has just begun a machine, or whose machine or step has just
    /// completed, carries on within this observed tick (polls the new handle,
    /// evaluates the settle, begins the next one) only while the tick's single
    /// interaction event is unspent. A `begin` that already emitted (Walk,
    /// Reach, Talk-to, OneOp) leaves nothing a same-tick poll could add; one
    /// that did not (Select, Open, BankMachine, JournalMachine, a Dialogue
    /// adopting a live page, Buy, Make, Combat, Wear) acts now instead of a
    /// tick later. This never replenishes the per-tick budget and never
    /// dispatches another `on_game_tick`.
    ///
    /// Nor does it continue on the tick that first shows the player on a new
    /// level or in a rebuilt build area ([`Self::entered_scene`]); the work
    /// starts on the next tick instead.
    pub(crate) fn may_continue_this_tick(&self) -> bool {
        self.eligible && !self.interaction_event_spent() && !self.entered_scene()
    }

    /// A seat continuation keeps its owned arguments until admission can spend
    /// a transition. This check does not consume or renew the slot's budget.
    pub fn may_begin_this_tick(&self) -> bool {
        self.may_continue_this_tick() && self.budget.transition_available()
    }

    /// This observed tick is the first to show the player on a new level or
    /// in a rebuilt build area (`ledger::TickBudget::entered_scene`): its
    /// frame can still hold the old locs, so a loc op chosen from it can name
    /// a loc the server has since changed. Same-tick continuation and walk
    /// arrival wait for the next tick.
    pub(crate) fn entered_scene(&self) -> bool {
        self.budget.entered_scene()
    }

    /// The open bank session `generation` is known to withdraw as items:
    /// this account's native kernel opened it, and the server's open label
    /// resets `%bankcert` to 0 (`content/scripts/interface_bank/scripts/
    /// bank.rs2:18-19`), or it pressed Item in it. No native path presses Note.
    pub(crate) fn bank_item_mode(&self, generation: u64) -> bool {
        self.bank_mark(generation)
            .is_some_and(|mark| mark.item_mode)
    }

    /// Record that bank session `generation` withdraws as items. A machine
    /// that only pressed Item in a session it found open does not make that
    /// session its own open.
    pub(crate) fn note_bank_item_mode(&mut self, generation: u64) {
        let run = self.run();
        let opened_by_machine = self
            .bank_mark(generation)
            .is_some_and(|mark| mark.opened_by_machine);
        if let Some(ledger) = self.ledger.as_mut() {
            ledger.bank_session = Some(ledger::BankSessionMark {
                run,
                generation,
                item_mode: true,
                opened_by_machine,
            });
        }
    }

    /// Record that this account's native bank machine sent its own open
    /// request and bank session `generation` appeared after it. That session
    /// starts in Item mode (`bank.rs2:18-19`).
    pub(crate) fn note_bank_opened_by_machine(&mut self, generation: u64) {
        let run = self.run();
        if let Some(ledger) = self.ledger.as_mut() {
            ledger.bank_session = Some(ledger::BankSessionMark {
                run,
                generation,
                item_mode: true,
                opened_by_machine: true,
            });
        }
    }

    /// The open bank session `generation` of this login run is the one a
    /// native bank machine of this account opened with its own open request.
    pub(crate) fn bank_opened_by_machine(&self, generation: u64) -> bool {
        self.bank_mark(generation)
            .is_some_and(|mark| mark.opened_by_machine)
    }

    fn bank_mark(&self, generation: u64) -> Option<ledger::BankSessionMark> {
        let run = self.run();
        self.ledger
            .as_ref()?
            .bank_session
            .filter(|mark| mark.run == run && mark.generation == generation)
    }

    /// Queue one game interaction. Walks go through [`Self::walk`], which owns
    /// their follow and terminal receipt; route, channel, mouse, run-policy
    /// and lifecycle requests are host-owned and never native interactions.
    pub fn emit(&mut self, request: InteractReq) -> Result<u64, ActionError> {
        self.emit_with_bank_deposit(request, None)
    }

    pub(crate) fn emit_bank_deposit(
        &mut self,
        request: InteractReq,
        trace: &Arc<BankDepositTrace>,
    ) -> Result<u64, ActionError> {
        self.emit_with_bank_deposit(request, Some(Arc::clone(trace)))
    }

    fn emit_with_bank_deposit(
        &mut self,
        request: InteractReq,
        bank_deposit: Option<Arc<BankDepositTrace>>,
    ) -> Result<u64, ActionError> {
        let owner = self.owner()?;
        if !native_interaction(&request) {
            return Err(not_an_interaction());
        }
        if !self.budget.event(false) {
            return Err(ActionError::BudgetExhausted);
        }
        let ledger = self.ledger.as_mut().expect("owner checked");
        let request_id = ledger.next_id()?;
        owner.set_interaction(request_id);
        ledger.interaction = None;
        ledger.approach = None;
        ledger.interaction_request = Some(request_id);
        ledger.outbox.push(HostAction {
            custody: HostCustody::interaction(owner, request_id),
            request_id,
            detail: bank_deposit.map_or(HostActionDetail::None, HostActionDetail::BankDeposit),
            effect: HostEffect::Interaction(request),
            observed_walk_outcome_seq: self.observed_walk_outcome_seq,
            protected_items: None,
        });
        Ok(request_id.get())
    }
    /// Admit one ordered, wire-bounded interaction batch by taking ownership
    /// of its compact request prefix.
    pub fn emit_batch(&mut self, mut rows: [Option<InteractReq>; 5]) -> Result<u64, ActionError> {
        let owner = self.owner()?;
        let len = validate_batch(&rows, self.revision)?;
        let ledger = self.ledger.as_ref().expect("owner checked");
        if self.budget.events != 0
            || ledger.outbox.capacity().saturating_sub(ledger.outbox.len()) < len
            || owner.batch_free() < len
        {
            return Err(ActionError::BudgetExhausted);
        }
        let first_id = ledger.id_range(len)?;
        if !owner.acquire_batch(first_id, len) {
            return Err(ActionError::BudgetExhausted);
        }
        if !owner.live() {
            release_batch(&owner, first_id, len);
            return Err(ActionError::Cancelled);
        }
        if !self.budget.batch() {
            release_batch(&owner, first_id, len);
            return Err(ActionError::BudgetExhausted);
        }

        let ledger = self.ledger.as_mut().expect("owner checked");
        ledger.commit_id_range(first_id, len);
        for (offset, row) in rows.iter_mut().take(len).enumerate() {
            let request = row.take().expect("validated compact batch prefix");
            let request_id =
                NonZeroU64::new(first_id.get() + offset as u64).expect("validated id range");
            ledger.outbox.push(HostAction {
                custody: HostCustody::owner(Arc::clone(&owner)),
                request_id,
                detail: HostActionDetail::Batch(first_id),
                effect: HostEffect::Interaction(request),
                observed_walk_outcome_seq: self.observed_walk_outcome_seq,
                protected_items: None,
            });
        }
        owner.set_latest_batch(first_id);
        Ok(first_id.get())
    }

    /// Queue a slot-exact drop without superseding another disposal request.
    /// Dispatch receipts release authority; inventory observation proves loss.
    pub fn emit_disposal(&mut self, request: InteractReq) -> Result<u64, ActionError> {
        let owner = self.owner()?;
        if !matches!(&request, InteractReq::Held { action, slot: Some(_), .. } if action == "Drop")
        {
            static REASON: LazyLock<Arc<str>> =
                LazyLock::new(|| Arc::from("disposal requires a slot-exact Drop"));
            return Err(ActionError::Unavailable(Arc::clone(&REASON)));
        }
        let ledger = self.ledger.as_ref().expect("owner checked");
        if self.budget.events >= 5
            || ledger.outbox.capacity() == ledger.outbox.len()
            || owner.batch_free() == 0
        {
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
        if !self.budget.event(true) {
            owner.cancel_interaction(request_id);
            return Err(ActionError::BudgetExhausted);
        }
        let ledger = self.ledger.as_mut().expect("owner checked");
        ledger.commit_id_range(request_id, 1);
        ledger.outbox.push(HostAction {
            custody: HostCustody::owner(owner),
            request_id,
            detail: HostActionDetail::None,
            effect: HostEffect::Interaction(request),
            observed_walk_outcome_seq: self.observed_walk_outcome_seq,
            protected_items: None,
        });
        Ok(request_id.get())
    }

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

    fn emit_pick(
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

    fn pick_receipt(&self, request_id: u64) -> Option<&PickReceipt> {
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

    /// Queue a compute-only walk assessment. It shares the owner's outbox but
    /// neither spends a game-event allowance nor claims movement authority.
    pub fn assess_walk(&mut self, mut request: WalkRequest) -> Result<u64, ActionError> {
        if !self.eligible {
            return Err(ActionError::Held);
        }
        let run = self.run();
        if request.required_after.run != run {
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
        let ledger = self.ledger.get_or_insert_with(Default::default);
        let owner = match ledger.assess_owner.as_ref() {
            Some(owner) if owner.run == run && owner.live() => Arc::clone(owner),
            _ => {
                if let Some(owner) = ledger.assess_owner.take() {
                    owner.revoke();
                }
                let owner = Owner::new(run, ledger.next_id()?);
                ledger.assess_owner = Some(Arc::clone(&owner));
                owner
            }
        };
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

    pub fn assess_receipt(&self, request_id: u64) -> Option<&AssessReceipt> {
        let ledger = self.ledger.as_ref()?;
        let owner = ledger.assess_owner.as_ref()?;
        if owner.run != self.run() || !owner.live() {
            return None;
        }
        ledger.assess_receipt.as_ref().filter(|receipt| {
            ledger
                .assess_request
                .is_some_and(|id| id.get() == request_id)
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

    fn emit_walk(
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
    pub fn interaction_dispatch(&self, request_id: u64) -> InteractionDispatch<'_> {
        if let Some(receipt) = self.interaction_receipt(request_id) {
            return InteractionDispatch::Settled(receipt);
        }
        let queued = self
            .ledger
            .as_ref()
            .zip(NonZeroU64::new(request_id))
            .is_some_and(|(ledger, request)| {
                ledger.interaction_request == Some(request)
                    && ledger.owner.as_ref().is_some_and(|owner| {
                        owner.run == self.run()
                            && owner.id.get() == self.action_id
                            && owner.interaction_queued(request)
                    })
            });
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

/// Whether `emit` may queue `request`: a game interaction the host dispatches
/// once, not a route (the typed walk owns those), bank selection, broker
/// channel, script mouse, inspect request/ack, SetCameraYaw, host run policy,
/// GatherRun, GatherStop, ProgressRead or isolate lifecycle marker.
fn native_interaction(request: &InteractReq) -> bool {
    request.is_game()
        && !matches!(
            request,
            InteractReq::Walk { .. }
                | InteractReq::WalkNear { .. }
                | InteractReq::WalkNearestBank
                | InteractReq::AbortWalk { .. }
                | InteractReq::Mouse { .. }
        )
}

fn not_an_interaction() -> ActionError {
    // One process allocation, never a new error string per refusal.
    static REASON: LazyLock<Arc<str>> =
        LazyLock::new(|| Arc::from("not a native interaction: walks use ActionContext::walk"));
    ActionError::Unavailable(Arc::clone(&REASON))
}
const BATCH_ROWS: usize = 5;

fn batch_shape_error() -> ActionError {
    static REASON: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("batch shape"));
    ActionError::Unavailable(Arc::clone(&REASON))
}

fn selected_protect_component(revision: api::selected::ClientRevision, component_id: i32) -> bool {
    const PROTECT_NAMES: [&str; 3] = [
        "Protect from Magic",
        "Protect from Missiles",
        "Protect from Melee",
    ];
    api::game_data::for_revision(revision)
        .ok()
        .is_some_and(|data| {
            data.prayers().iter().any(|prayer| {
                PROTECT_NAMES.contains(&prayer.name.as_str()) && prayer.button_com == component_id
            })
        })
}

fn validate_batch(
    rows: &[Option<InteractReq>; BATCH_ROWS],
    revision: api::selected::ClientRevision,
) -> Result<usize, ActionError> {
    let mut len = 0;
    let mut ended = false;
    for row in rows {
        match row {
            Some(_) if ended => return Err(batch_shape_error()),
            Some(_) => len += 1,
            None => ended = true,
        }
    }
    if len == 0 {
        return Err(batch_shape_error());
    }

    let mut wire_cost = 0;
    let mut eats = 0;
    let mut terminal_seen = false;
    for (index, row) in rows.iter().take(len).enumerate() {
        let request = row.as_ref().expect("compact prefix was counted");
        if !native_interaction(request) {
            return Err(batch_shape_error());
        }
        let (cost, terminal) = match request {
            InteractReq::SideTab { tab: 0 } if len == 1 => (0, true),
            InteractReq::IfButton { .. }
            | InteractReq::Wear { .. }
            | InteractReq::SetRetaliate { .. } => (1, false),
            InteractReq::Held { action, .. } if action == "Eat" => {
                eats += 1;
                if eats > 2 {
                    return Err(batch_shape_error());
                }
                (1, eats == 2)
            }
            InteractReq::Held { action, .. } if action == "Drink" => (1, true),
            InteractReq::Npc { .. }
            | InteractReq::Player { .. }
            | InteractReq::UseWidgetOn { .. }
            | InteractReq::Obj { .. } => (2, true),
            _ => return Err(batch_shape_error()),
        };
        wire_cost += cost;
        if terminal {
            if terminal_seen || index + 1 != len {
                return Err(batch_shape_error());
            }
            terminal_seen = true;
        }
    }
    if wire_cost > 5 {
        return Err(batch_shape_error());
    }

    let mut repeated_component = None;
    for index in 0..len {
        let Some(InteractReq::IfButton { component_id }) = rows[index].as_ref() else {
            continue;
        };
        let repeated = (0..index).find(|&previous| {
            matches!(
                rows[previous].as_ref(),
                Some(InteractReq::IfButton {
                    component_id: prior
                }) if prior == component_id
            )
        });
        if let Some(previous) = repeated {
            if repeated_component.is_some()
                || index != previous + 1
                || !selected_protect_component(revision, *component_id)
            {
                return Err(batch_shape_error());
            }
            repeated_component = Some(*component_id);
        }
    }
    if repeated_component.is_some() && wire_cost > 4 {
        return Err(batch_shape_error());
    }
    Ok(len)
}

fn release_batch(owner: &Owner, first_id: NonZeroU64, len: usize) {
    for offset in 0..len {
        let request_id =
            NonZeroU64::new(first_id.get() + offset as u64).expect("validated id range");
        owner.cancel_interaction(request_id);
    }
}

impl QuietReadLease {
    /// Revalidate after a wall-clock safety expiry, including on resume while
    /// the machine's active clock has been frozen.
    pub fn live(&self) -> bool {
        self.owner.quiet(self.lease_id)
    }
}

impl Drop for QuietReadLease {
    fn drop(&mut self) {
        self.owner.release_quiet(self.lease_id);
    }
}

impl Drop for ModalWaitLease {
    fn drop(&mut self) {
        self.owner.release_modal_wait(self.lease_id);
    }
}

impl<M: NativeMachine> Drop for ActionHandle<M> {
    fn drop(&mut self) {
        // No user code runs until the host authority is invalidated. Contain a
        // second panic from cleanup during unwinding as well as ordinary Drop.
        self.owner.revoke();
        if let Some(mut machine) = self.machine.get_mut().take() {
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| machine.cancel())) {
                std::mem::forget(payload);
            }
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| drop(machine))) {
                std::mem::forget(payload);
            }
        }
    }
}

impl<M: NativeMachine> ActionHandle<M> {
    pub(crate) fn machine_prayer_cleanup(&self) -> crate::combat::RaisedPrayers {
        let machine = self.machine.borrow();
        match machine.as_ref() {
            Some(machine) => machine.prayer_cleanup(),
            None => crate::combat::RaisedPrayers::empty(),
        }
    }

    /// Read the live machine without polling it; `None` once it completed. A
    /// live proof reads a machine's own state with it (the PvP V2 switch trace).
    pub fn inspect<R>(&self, read: impl FnOnce(&M) -> R) -> Option<R> {
        self.machine.borrow().as_ref().map(read)
    }

    /// Observe a live machine's receipts under its existing owner. This does
    /// not poll, send, or spend an observed-tick allowance.
    pub(crate) fn inspect_in<R>(
        &self,
        cx: &mut ActionContext<'_>,
        read: impl FnOnce(&M, &ActionContext<'_>) -> R,
    ) -> Option<R> {
        if self.owner.run != cx.run() || !self.owner.live() {
            return None;
        }
        cx.action_id = self.owner.id.get();
        cx.owner().ok()?;
        self.machine
            .borrow()
            .as_ref()
            .map(|machine| read(machine, cx))
    }
}

impl ActionHandle<crate::combat::Combat> {
    /// Give this attempt the stand-approach walks its quest step already spent.
    /// The step owns the count: a kill-budget end rebegins the fight inside it.
    pub(crate) fn seed_stand_walk_failures(&self, failures: u8) {
        if let Some(machine) = self.machine.borrow_mut().as_mut() {
            machine.seed_stand_walk_failures(failures);
        }
    }

    /// Price the Guardian event fight's escape for the next poll: the full
    /// walking-tick bound, `0` for unknown.
    pub fn set_escape_walk(&self, ticks: u16) {
        if let Some(machine) = self.machine.borrow_mut().as_mut() {
            machine.set_escape_walk(ticks);
        }
    }

    /// Read accepted combat prayer-cleanup debt without polling the machine.
    pub fn prayer_cleanup(&self) -> crate::combat::RaisedPrayers {
        let machine = self.machine.borrow();
        let Some(combat) = machine.as_ref() else {
            return crate::combat::RaisedPrayers::empty();
        };
        let plan_first_id = combat.prayer_plan_first_id();
        let accepted_prefix = self
            .owner
            .latest_batch_receipt()
            .filter(|(first_id, _)| *first_id == plan_first_id)
            .map(|(_, accepted_prefix)| accepted_prefix)
            .unwrap_or(0);
        combat.prayer_cleanup(accepted_prefix)
    }
}

impl NativeActions {
    pub fn begin<M: NativeMachine>(
        &mut self,
        args: M::Args,
        cx: &mut ActionContext<'_>,
    ) -> Result<ActionHandle<M>, ActionError> {
        self.begin_with(cx, |cx| M::begin(args, cx))
    }

    pub(crate) fn begin_with<M: NativeMachine>(
        &mut self,
        cx: &mut ActionContext<'_>,
        begin: impl FnOnce(&mut ActionContext<'_>) -> Result<M, ActionError>,
    ) -> Result<ActionHandle<M>, ActionError> {
        if !cx.eligible {
            return Err(ActionError::Held);
        }
        let run = cx.run();
        let ledger = cx.ledger.get_or_insert_with(Default::default);
        if ledger.owner.as_ref().is_some_and(|owner| owner.live()) {
            return Err(ActionError::Busy);
        }
        if !cx.budget.transition() {
            return Err(ActionError::BudgetExhausted);
        }
        ledger.revoke_foreground();
        let owner = Owner::new(run, ledger.next_id()?);
        ledger.owner = Some(Arc::clone(&owner));
        cx.action_id = owner.id.get();
        // A machine that begins now was not interrupted by an earlier hold.
        cx.budget.clear_hold();
        let result = catch_unwind(AssertUnwindSafe(|| begin(cx)));
        match result {
            Ok(Ok(machine)) => Ok(ActionHandle {
                owner,
                machine: RefCell::new(Some(machine)),
            }),
            Ok(Err(error)) => {
                owner.revoke();
                Err(error)
            }
            Err(panic) => {
                owner.revoke();
                resume_unwind(panic)
            }
        }
    }

    /// Resume a retained request cursor after a kept session boundary.
    /// The caller selects the request from the closed reconnect-policy table;
    /// interrupted sub-operations and non-kept resets must not call this.
    pub fn resume_kept<M: NativeMachine>(
        &mut self,
        kind: super::request::NativeKind,
        handle: &mut ActionHandle<M>,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        if kind.policy().reconnect() != api::script_contract::ReconnectPolicy::Resume {
            return Err(ActionError::Stale);
        }
        let previous = handle.owner.run;
        let run = cx.run();
        if handle.owner.live()
            || previous.slot != run.slot
            || previous.run != run.run
            || previous.session == run.session
            || handle.machine.get_mut().is_none()
        {
            return Err(ActionError::Stale);
        }
        if !cx.eligible {
            return Err(ActionError::Held);
        }
        let ledger = cx.ledger.get_or_insert_with(Default::default);
        if ledger.owner.as_ref().is_some_and(|owner| owner.live()) {
            return Err(ActionError::Busy);
        }
        if !cx.budget.transition() {
            return Err(ActionError::BudgetExhausted);
        }
        ledger.revoke_foreground();
        let owner = Owner::new(run, ledger.next_id()?);
        ledger.owner = Some(Arc::clone(&owner));
        cx.action_id = owner.id.get();
        cx.budget.clear_hold();
        handle.owner = owner;
        Ok(())
    }

    pub fn poll<M: NativeMachine>(
        &mut self,
        handle: &ActionHandle<M>,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<M::Output, ActionError>> {
        if handle.owner.run != cx.run() {
            return Poll::Ready(Err(ActionError::Stale));
        }
        if !handle.owner.live() {
            return Poll::Ready(Err(ActionError::Cancelled));
        }
        cx.action_id = handle.owner.id.get();
        if !cx.eligible {
            return Poll::Pending;
        }
        if let Err(error) = cx.owner() {
            return Poll::Ready(Err(error));
        }
        if !cx.budget.transition() {
            return Poll::Pending;
        }
        let mut machine = handle.machine.borrow_mut();
        let Some(active) = machine.as_mut() else {
            return Poll::Ready(Err(ActionError::Cancelled));
        };
        if M::RESUMES_AFTER_HOLD {
            match cx.after_hold() {
                // The guardian's last request can still be taking effect.
                AfterHold::Settling => return Poll::Pending,
                AfterHold::Resume => {
                    let resumed = catch_unwind(AssertUnwindSafe(|| active.after_hold(cx)));
                    match resumed {
                        Ok(Ok(resume)) => {
                            cx.take_hold_resume();
                            log_hold_resume(&handle.owner.id.to_string(), resume);
                        }
                        // The tick's event allowance is spent: try next tick.
                        Ok(Err(ActionError::BudgetExhausted)) => return Poll::Pending,
                        Ok(Err(error)) => {
                            cx.take_hold_resume();
                            return Poll::Ready(Err(error));
                        }
                        Err(panic) => {
                            handle.owner.revoke();
                            resume_unwind(panic)
                        }
                    }
                }
                AfterHold::None => {}
            }
        }
        let result = catch_unwind(AssertUnwindSafe(|| active.poll(cx)));
        match result {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(result)) => {
                handle.owner.revoke();
                let completed = machine.take();
                drop(machine);
                drop(completed);
                Poll::Ready(result)
            }
            Err(panic) => {
                handle.owner.revoke();
                resume_unwind(panic)
            }
        }
    }
    /// Interrupt a live machine without completing or revoking its handle.
    pub fn interrupt<M: NativeMachine>(&mut self, handle: &ActionHandle<M>) {
        if !handle.owner.live() {
            return;
        }
        let mut machine = handle.machine.borrow_mut();
        let Some(active) = machine.as_mut() else {
            return;
        };
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| active.interrupt())) {
            resume_unwind(payload);
        }
    }

    /// Consume one warning from this walk's live request without completing
    /// its machine or spending an interaction/transition allowance.
    pub fn take_walk_event(
        &mut self,
        handle: &ActionHandle<super::walk::Walk>,
        cx: &mut ActionContext<'_>,
    ) -> Option<super::WalkEvent> {
        if handle.owner.run != cx.run() || !handle.owner.live() {
            return None;
        }
        let request = handle.owner.active_walk()?;
        let ledger = cx.ledger.as_mut()?;
        if !ledger
            .owner
            .as_ref()
            .is_some_and(|owner| Arc::ptr_eq(owner, &handle.owner))
        {
            return None;
        }
        let index = ledger.walk_events.iter().position(|event| {
            event.request_id == request.get() && event.evidence.run == handle.owner.run
        })?;
        Some(ledger.walk_events.remove(index))
    }
    /// Queue and observe advisory route work through the same frame authority
    /// used by the native action context.
    pub fn assess_walk(
        &mut self,
        request: WalkRequest,
        cx: &mut ActionContext<'_>,
    ) -> Result<u64, ActionError> {
        cx.assess_walk(request)
    }

    pub fn assess_receipt<'a>(
        &self,
        cx: &'a ActionContext<'_>,
        request_id: u64,
    ) -> Option<&'a AssessReceipt> {
        cx.assess_receipt(request_id)
    }

    pub fn take_assess_receipt(
        &mut self,
        cx: &mut ActionContext<'_>,
        request_id: u64,
    ) -> Option<AssessReceipt> {
        cx.take_assess_receipt(request_id)
    }

    pub fn cancel<M: NativeMachine>(&mut self, handle: ActionHandle<M>) {
        drop(handle);
    }
}
