//! Transition charges and batch emission on the action context.

use super::*;

impl ActionContext<'_> {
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

    pub(super) fn bank_mark(&self, generation: u64) -> Option<ledger::BankSessionMark> {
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

    pub(super) fn emit_with_bank_deposit(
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
        self.check_batch_room(&owner, len)?;
        let first_id = self.reserve_batch_ids(&owner, len)?;
        self.commit_batch_rows(&owner, first_id, &mut rows[..len]);
        owner.set_latest_batch(first_id);
        Ok(first_id.get())
    }

    /// Take the `len` ids of a batch once the owner, its batch room and the
    /// tick budget admit it; a refusal after the ids are acquired releases them.
    fn reserve_batch_ids(
        &mut self,
        owner: &Arc<Owner>,
        len: usize,
    ) -> Result<NonZeroU64, ActionError> {
        let ledger = self.ledger.as_ref().expect("owner checked");
        let first_id = ledger.id_range(len)?;
        if !owner.acquire_batch(first_id, len) {
            return Err(ActionError::BudgetExhausted);
        }
        if !owner.live() {
            release_batch(owner, first_id, len);
            return Err(ActionError::Cancelled);
        }
        if !self.budget.batch() {
            release_batch(owner, first_id, len);
            return Err(ActionError::BudgetExhausted);
        }
        Ok(first_id)
    }

    /// Commit the reserved id range and queue one host action per validated row.
    fn commit_batch_rows(
        &mut self,
        owner: &Arc<Owner>,
        first_id: NonZeroU64,
        rows: &mut [Option<InteractReq>],
    ) {
        let observed_walk_outcome_seq = self.observed_walk_outcome_seq;
        let ledger = self.ledger.as_mut().expect("owner checked");
        ledger.commit_id_range(first_id, rows.len());
        for (offset, row) in rows.iter_mut().enumerate() {
            let request = row.take().expect("validated compact batch prefix");
            let request_id =
                NonZeroU64::new(first_id.get() + offset as u64).expect("validated id range");
            ledger.outbox.push(HostAction {
                custody: HostCustody::owner(Arc::clone(owner)),
                request_id,
                detail: HostActionDetail::Batch(first_id),
                effect: HostEffect::Interaction(request),
                observed_walk_outcome_seq,
                protected_items: None,
            });
        }
    }

    /// The budget, outbox and owner batch room a batch of `len` rows needs before its ids are taken.
    fn check_batch_room(&self, owner: &Owner, len: usize) -> Result<(), ActionError> {
        let ledger = self.ledger.as_ref().expect("owner checked");
        if self.budget.events != 0
            || ledger.outbox.capacity().saturating_sub(ledger.outbox.len()) < len
            || owner.batch_free() < len
        {
            return Err(ActionError::BudgetExhausted);
        }
        Ok(())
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
}
