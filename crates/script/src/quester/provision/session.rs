//! The bank session: opening and closing the bank a trip uses, and the lease
//! that records which bank this provisioner opened.
use super::{bank_known, needs::stage_index, needs::survival_label};
use super::{
    BankCloser, BankLease, BankStatusReceipt, Closed, ProvisionEvent, ProvisionPhase, Provisioner,
};
use crate::acquire::plan::{UnmetCause, UnmetNeed};
use crate::acquire::run::{bank_open, AcquireRun, MAX_CLOSE_ATTEMPTS};
use crate::acquire::{AcquireOutcome, AcquireRequest, OpenGate};
use crate::bank;
use crate::native::{ActionContext, ActionError, NativeTick};
use crate::native_bank::{BankAction, BankReceipt};
use crate::quester::compile::CompiledProvisioning;
use crate::quester::compile::StepContext;
use api::bank_memory::Origin;
use api::selected::FactKey;
use api::snapshot::WorldTile;
use std::sync::Arc;
use std::task::Poll;

/// What the current frame says about a lease.
enum LeaseView {
    /// No lease, or the frame voided it (relog, bank shut, another session).
    Absent,
    /// The frame has no bank observation, so the lease is neither proved nor voided.
    Unobserved,
    /// The bank is open in the leased session.
    Owned,
}

/// Reads the lease against the frame and drops it when the frame voids it.
fn lease_view(cx: &ActionContext<'_>, lease: &mut Option<BankLease>) -> LeaseView {
    let Some(held) = *lease else {
        return LeaseView::Absent;
    };
    if held.session != cx.evidence().run.session {
        *lease = None;
        return LeaseView::Absent;
    }
    match cx.snapshot().bank_session() {
        None => LeaseView::Unobserved,
        Some(view) if view.value.open && view.value.generation == held.generation => {
            LeaseView::Owned
        }
        Some(_) => {
            *lease = None;
            LeaseView::Absent
        }
    }
}

impl BankCloser {
    pub(in crate::quester) fn active(&self) -> bool {
        self.handle.is_some()
    }

    /// Drops the close in flight. Dropping revokes it before the host can dispatch it.
    pub(in crate::quester) fn cancel(&mut self) {
        self.handle = None;
        self.attempts = 0;
    }

    /// Begins the close when none is in flight and the frame still proves the
    /// lease, then polls it, so the click goes out on the tick it begins.
    pub(in crate::quester) fn drive(
        &mut self,
        tick: &mut NativeTick<'_>,
        lease: &mut Option<BankLease>,
    ) -> Closed {
        if self.handle.is_none() {
            if let Some(closed) = self.begin(tick, lease) {
                return closed;
            }
        }
        let handle = self.handle.take().expect("a close is in flight");
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => {
                self.handle = Some(handle);
                Closed::Pending
            }
            Poll::Ready(result) => self.judge(result, lease),
        }
    }

    /// Begins a close when the frame still proves the lease. `Some` is the
    /// outcome when no close began in this drive.
    fn begin(
        &mut self,
        tick: &mut NativeTick<'_>,
        lease: &mut Option<BankLease>,
    ) -> Option<Closed> {
        match lease_view(&tick.cx, lease) {
            LeaseView::Absent => {
                self.attempts = 0;
                return Some(Closed::Done);
            }
            LeaseView::Unobserved => return Some(Closed::Done),
            LeaseView::Owned => {}
        }
        if !tick.cx.may_continue_this_tick() {
            return Some(Closed::Pending);
        }
        if self.attempts >= MAX_CLOSE_ATTEMPTS {
            self.attempts = 0;
            *lease = None;
            return Some(Closed::Failed(ActionError::Failed(Arc::from(format!(
                "bank-close-failed: bank did not close after {MAX_CLOSE_ATTEMPTS} attempts"
            )))));
        }
        match tick.actions.begin::<bank::Close>((), &mut tick.cx) {
            Ok(handle) => {
                self.attempts += 1;
                self.handle = Some(Box::new(handle));
                None
            }
            Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::BudgetExhausted,
            ) => Some(Closed::Pending),
            Err(error) => {
                self.attempts = 0;
                *lease = None;
                Some(Closed::Failed(error))
            }
        }
    }

    /// Judges one polled close. A transient refusal waits for the next drive.
    fn judge(&mut self, result: Result<(), ActionError>, lease: &mut Option<BankLease>) -> Closed {
        match result {
            Ok(()) => {
                *lease = None;
                self.attempts = 0;
                Closed::Done
            }
            // The bank did not shut in time, its session was replaced, or the
            // action owner refused: the next drive judges the frame again.
            Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::BudgetExhausted,
            ) => Closed::Pending,
            Err(ActionError::Failed(message))
                if message.as_ref() == "bank did not close"
                    || message.starts_with("bank session replaced") =>
            {
                Closed::Pending
            }
            Err(error) => {
                *lease = None;
                self.attempts = 0;
                Closed::Failed(error)
            }
        }
    }
}

impl Provisioner {
    pub(in crate::quester) fn poll_bank(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        current_stage: Option<&FactKey>,
    ) -> Poll<Result<ProvisionEvent, ActionError>> {
        let result = self
            .bank_run
            .as_mut()
            .expect("bank poll has a machine")
            .poll(cx.tick, OpenGate::Open);
        match result {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => {
                let optional_unreachable = self.survival_bank
                    && self
                        .bank_run
                        .as_ref()
                        .is_some_and(AcquireRun::bank_unavailable);
                self.bank_run = None;
                self.survival_bank = false;
                if let Some(stage) =
                    stage_index(plan, current_stage).filter(|_| optional_unreachable)
                {
                    let detail = match error {
                        ActionError::Unavailable(detail)
                        | ActionError::Failed(detail)
                        | ActionError::Blocked(detail) => detail,
                        other => return Poll::Ready(Err(other)),
                    };
                    let unmet = UnmetNeed {
                        item: survival_label(
                            plan,
                            Some(stage),
                            self.status.item.as_deref().unwrap_or("survival supplies"),
                            None,
                        ),
                        need: self.status.need,
                        have: self.status.pack,
                        cause: UnmetCause::NoReachableBank { detail },
                    };
                    self.log_unmet(plan, &[unmet]);
                    self.survival_stage = stage;
                    self.preparation.survival_refused_stage = stage;
                    return Poll::Pending;
                }
                Poll::Ready(Err(error))
            }
            Poll::Ready(Ok(AcquireOutcome::Done(receipt))) => {
                self.bank_run = None;
                self.survival_bank = false;
                let receipt = receipt.last_bank.unwrap_or(BankReceipt {
                    complete: receipt.complete,
                    deposited: receipt.deposited,
                });
                Poll::Ready(Ok(ProvisionEvent::BankReceipt(receipt)))
            }
            Poll::Ready(Ok(AcquireOutcome::ChildDue { .. })) => {
                self.bank_run = None;
                Poll::Ready(Err(ActionError::Unavailable(Arc::from(
                    "authored bank stage requested a child",
                ))))
            }
        }
    }

    pub(in crate::quester) fn start_predicate_scan(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
    ) {
        if self.bank_run.is_some() || self.acquire_run.is_some() {
            return;
        }
        self.start_bank(
            cx,
            plan,
            BankAction::Scan,
            BankStatusReceipt {
                phase: ProvisionPhase::Scanning,
                item: None,
                need: 0,
                pack: 0,
                bank: None,
            },
        );
        self.predicate_scan = true;
    }

    /// A scan begun because the bank memory was `Unknown` is moot once the
    /// saved hint loads (that read is asynchronous) before the bank opens:
    /// while the trip still selects or walks to a bank, it is cancelled, and
    /// this same poll replans from the `Hint`. A scan begun under a `Hint`
    /// verifies a predicted shortage and always runs.
    pub(in crate::quester) fn cancel_scan_answered_by_hint(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
    ) {
        if !self.scan_for_unknown {
            return;
        }
        let Some(run) = self.bank_run.as_mut() else {
            return;
        };
        // `progress` names the phase: "Select" picks the bank and "Access"
        // walks to it; every later phase has begun to open it.
        if cx.tick.cx.snapshot().stock().banked_origin() == Origin::Unknown
            || bank_open(&cx.tick.cx)
            || !matches!(run.progress().2, "Select" | "Access")
        {
            return;
        }
        run.cancel(cx.tick.actions);
        self.bank_run = None;
        self.scan_for_unknown = false;
        self.survival_bank = false;
        self.opening = false;
        self.predicate_scan = false;
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Info,
            "quester {}: provision bank scan cancelled: the saved bank hint loaded before the bank opened",
            plan.path.0,
        );
    }

    pub(super) fn start_bank(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        action: BankAction,
        receipt: BankStatusReceipt,
    ) {
        self.in_session = true;
        self.bank_lent = false;
        self.survival_bank = false;
        self.opening = !bank_open(&cx.tick.cx);
        self.scan_for_unknown = matches!(action, BankAction::Scan)
            && cx.tick.cx.snapshot().stock().banked_origin() == Origin::Unknown;
        let request = AcquireRequest::bank_actions(
            plan.bank,
            crate::acquire::BankSequence {
                required: plan.bank_required,
                partial_ok: false,
            },
            Arc::from([action]),
            cx.required_after,
        );
        self.bank_run = Some(AcquireRun::new(
            request,
            crate::acquire::AcquirePlan::authored(),
            cx.banks,
            &cx.tick.cx,
        ));
        self.attempts = self.attempts.saturating_add(1);
        self.bank_starts = self.bank_starts.wrapping_add(1);
        self.set_status(
            receipt.phase,
            receipt.item,
            receipt.need,
            receipt.pack,
            receipt.bank,
            bank_known(cx),
        );
    }

    pub(in crate::quester) fn require_survival_return(
        &mut self,
        cx: &StepContext<'_, '_>,
        return_to: Option<WorldTile>,
    ) {
        self.survival_bank = true;
        let target = cx
            .tick
            .cx
            .snapshot()
            .here()
            .map(|here| return_to.unwrap_or(here.value));
        self.bank_run
            .as_mut()
            .expect("survival return is attached before the bank run polls")
            .require_bank_return(target);
    }

    /// Ends the bank session: closes the bank this provisioner's trips opened
    /// and a frame still shows open. `None` means nothing is left to close.
    /// Otherwise the result is the poll result to return while the close runs.
    pub(in crate::quester) fn end_session(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<ProvisionEvent, ActionError>>> {
        match self.closer.drive(cx.tick, &mut self.lease) {
            Closed::Done => {
                self.in_session = false;
                self.predicate_scan = false;
                None
            }
            Closed::Pending => {
                if self.closer.active() {
                    self.set_status(ProvisionPhase::Closing, None, 0, 0, None, bank_known(cx));
                }
                Some(Poll::Pending)
            }
            Closed::Failed(error) => {
                self.in_session = false;
                self.predicate_scan = false;
                Some(Poll::Ready(Err(error)))
            }
        }
    }

    /// Ends the session on a return to the Path. A predicate scan's bank
    /// stays open when the step the Path returns to is an authored `bank`
    /// step that begins on this tick: that step reuses the open bank instead
    /// of a close and a reopen at the same booth. The lease stays with this
    /// provisioner; the runner holds it while that step runs and hands it to
    /// the queue runner's close once the step ends. Any other return closes
    /// the bank first, as [`Self::end_session`] does.
    pub(in crate::quester) fn end_ready_session(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<ProvisionEvent, ActionError>>> {
        if self.predicate_scan
            && self.next_step_banks
            && !self.closer.active()
            && cx.tick.cx.may_continue_this_tick()
            && matches!(lease_view(&cx.tick.cx, &mut self.lease), LeaseView::Owned)
        {
            self.bank_lent = true;
            self.in_session = false;
            self.predicate_scan = false;
            return None;
        }
        self.end_session(cx)
    }

    /// Records the lease when a frame shows an open bank that this account's
    /// own bank kernel opened. Without that evidence, a bank is the player's:
    /// the lease is neither created nor renewed. A trip that began with the
    /// bank shut creates the lease. Inside the session, a bank that the kernel
    /// reopened is the same lease under its new generation. Any other
    /// generation stays unadopted, and the next frame check voids the lease
    /// (`lease_view`), so a close in progress or due never reaches it.
    pub(in crate::quester) fn observe_bank(&mut self, tick: &NativeTick<'_>) {
        let Some(view) = tick.cx.snapshot().bank_session().map(|seen| seen.value) else {
            return;
        };
        if !view.open || !tick.cx.bank_opened_by_machine(view.generation) {
            return;
        }
        let session = tick.cx.evidence().run.session;
        if self.opening {
            self.lease = Some(BankLease::new(session, view.generation));
            self.opening = false;
        } else if self.in_session {
            if let Some(lease) = self.lease.as_mut().filter(|lease| lease.session == session) {
                lease.generation = view.generation;
            }
        }
    }
}
