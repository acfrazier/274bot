//! Batch validation, native interaction classification and the batch release path.

use super::*;


/// Whether `emit` may queue `request`: a game interaction the host dispatches
/// once, not a route (the typed walk owns those), bank selection, broker
/// channel, script mouse, inspect request/ack, SetCameraYaw, host run policy,
/// GatherRun, GatherStop, ProgressRead or isolate lifecycle marker.
pub(super) fn native_interaction(request: &InteractReq) -> bool {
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

pub(super) fn not_an_interaction() -> ActionError {
    // One process allocation, never a new error string per refusal.
    static REASON: LazyLock<Arc<str>> =
        LazyLock::new(|| Arc::from("not a native interaction: walks use ActionContext::walk"));
    ActionError::Unavailable(Arc::clone(&REASON))
}
pub(super) const BATCH_ROWS: usize = 5;

pub(super) fn batch_shape_error() -> ActionError {
    static REASON: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("batch shape"));
    ActionError::Unavailable(Arc::clone(&REASON))
}

pub(super) fn selected_protect_component(revision: api::selected::ClientRevision, component_id: i32) -> bool {
    const PROTECT_NAMES: [&str; 3] = [
        "Protect from Magic",
        "Protect from Missiles",
        "Protect from Melee",
    ];
    match api::game_data::for_revision(revision) {
        Ok(data) => data.prayers().iter().any(|prayer| {
            PROTECT_NAMES.contains(&prayer.name.as_str()) && prayer.button_com == component_id
        }),
        Err(_) => false,
    }
}

pub(super) fn validate_batch(
    rows: &[Option<InteractReq>; BATCH_ROWS],
    revision: api::selected::ClientRevision,
) -> Result<usize, ActionError> {
    let len = compact_len(rows)?;
    let wire_cost = validate_wire(rows, len)?;
    validate_protect_repeat(rows, len, revision, wire_cost)?;
    Ok(len)
}

/// The rows must be a non-empty compact prefix: every `Some` precedes every `None`.
fn compact_len(rows: &[Option<InteractReq>; BATCH_ROWS]) -> Result<usize, ActionError> {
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
    Ok(len)
}

/// Each prefix row must be a native interaction whose wire cost and terminal position fit.
/// Returns the batch's total wire cost.
fn validate_wire(rows: &[Option<InteractReq>; BATCH_ROWS], len: usize) -> Result<i32, ActionError> {
    let mut wire_cost = 0;
    let mut eats = 0;
    let mut terminal_seen = false;
    for (index, row) in rows.iter().take(len).enumerate() {
        let request = row.as_ref().expect("compact prefix was counted");
        if !native_interaction(request) {
            return Err(batch_shape_error());
        }
        let (cost, terminal) = row_cost(request, len, &mut eats)?;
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
    Ok(wire_cost)
}

/// One row's wire cost and whether it ends the batch.
fn row_cost(
    request: &InteractReq,
    len: usize,
    eats: &mut i32,
) -> Result<(i32, bool), ActionError> {
    match request {
        InteractReq::SideTab { tab: 0 } if len == 1 => Ok((0, true)),
        InteractReq::IfButton { .. }
        | InteractReq::Wear { .. }
        | InteractReq::SetRetaliate { .. } => Ok((1, false)),
        InteractReq::Held { action, .. } if action == "Eat" => {
            *eats += 1;
            if *eats > 2 {
                return Err(batch_shape_error());
            }
            Ok((1, *eats == 2))
        }
        InteractReq::Held { action, .. } if action == "Drink" => Ok((1, true)),
        InteractReq::Npc { .. }
        | InteractReq::Player { .. }
        | InteractReq::UseWidgetOn { .. }
        | InteractReq::Obj { .. } => Ok((2, true)),
        _ => Err(batch_shape_error()),
    }
}

/// At most one protect-prayer component may repeat, directly after its first use, and only
/// within the wire budget.
fn validate_protect_repeat(
    rows: &[Option<InteractReq>; BATCH_ROWS],
    len: usize,
    revision: api::selected::ClientRevision,
    wire_cost: i32,
) -> Result<(), ActionError> {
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
    Ok(())
}

pub(super) fn release_batch(owner: &Owner, first_id: NonZeroU64, len: usize) {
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
        if let Some(done) = poll_admission(handle, cx) {
            return done;
        }
        let mut machine = handle.machine.borrow_mut();
        let Some(active) = machine.as_mut() else {
            return Poll::Ready(Err(ActionError::Cancelled));
        };
        if M::RESUMES_AFTER_HOLD {
            if let Some(done) = resume_after_hold(handle, cx, active) {
                return done;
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

/// Admission for one poll: the handle must still be live, the tick eligible and the budget spent.
fn poll_admission<M: NativeMachine>(
    handle: &ActionHandle<M>,
    cx: &mut ActionContext<'_>,
) -> Option<Poll<Result<M::Output, ActionError>>> {
    poll_live(handle, cx).or_else(|| poll_budget::<M>(cx))
}

fn poll_live<M: NativeMachine>(
    handle: &ActionHandle<M>,
    cx: &mut ActionContext<'_>,
) -> Option<Poll<Result<M::Output, ActionError>>> {
    if handle.owner.run != cx.run() {
        return Some(Poll::Ready(Err(ActionError::Stale)));
    }
    if !handle.owner.live() {
        return Some(Poll::Ready(Err(ActionError::Cancelled)));
    }
    cx.action_id = handle.owner.id.get();
    None
}

fn poll_budget<M: NativeMachine>(
    cx: &mut ActionContext<'_>,
) -> Option<Poll<Result<M::Output, ActionError>>> {
    if !cx.eligible {
        return Some(Poll::Pending);
    }
    if let Err(error) = cx.owner() {
        return Some(Poll::Ready(Err(error)));
    }
    if !cx.budget.transition() {
        return Some(Poll::Pending);
    }
    None
}

/// The after-hold resume of a machine that resumes; `None` means the poll goes on to the machine.
fn resume_after_hold<M: NativeMachine>(
    handle: &ActionHandle<M>,
    cx: &mut ActionContext<'_>,
    active: &mut M,
) -> Option<Poll<Result<M::Output, ActionError>>> {
    match cx.after_hold() {
        // The guardian's last request can still be taking effect.
        AfterHold::Settling => Some(Poll::Pending),
        AfterHold::Resume => {
            let resumed = catch_unwind(AssertUnwindSafe(|| active.after_hold(cx)));
            match resumed {
                Ok(Ok(resume)) => {
                    cx.take_hold_resume();
                    log_hold_resume(&handle.owner.id.to_string(), resume);
                    None
                }
                // The tick's event allowance is spent: try next tick.
                Ok(Err(ActionError::BudgetExhausted)) => Some(Poll::Pending),
                Ok(Err(error)) => {
                    cx.take_hold_resume();
                    Some(Poll::Ready(Err(error)))
                }
                Err(panic) => {
                    handle.owner.revoke();
                    resume_unwind(panic)
                }
            }
        }
        AfterHold::None => None,
    }
}
