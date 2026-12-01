//! Inventory-first preparation and selective capacity deposits for one Path.
//!
//! Needs are planned from the frame's [`Stock`]: the pack, the worn table and
//! the account's bank memory (design-bank-snapshot §4 N2). An `Unknown` bank
//! or a `Hint`-predicted shortage costs one scan trip that observes the whole
//! bank; only a `Session`-known shortage blocks in place (§2.4).
//!
//! A bank session is the run of bank trips this provisioner starts. It ends
//! when provisioning returns to the Path (`Ready`), parks (`Blocked`) or starts
//! a recipe. Then the provisioner closes the bank if its own trips opened it
//! and it is still open, because a Path step cannot act under the bank
//! interface. The one exception is a predicate scan whose Path returns to an
//! authored `bank` step: that step reuses the open bank, and the runner holds
//! the lease until the step ends. It never closes a bank that was already
//! open when its first trip began (the player's, or an earlier step's): that
//! session is not its own.
//!
//! Ownership is a [`BankLease`]. It is recorded only when a frame shows the
//! bank open after a trip of this provisioner began with the bank shut. It
//! names the login session and the bank session generation it covers, so a
//! relog, or a bank that was closed and opened again by someone else, makes it
//! void. A trip that ends by error or cancel keeps an observed lease: the
//! bank is still open, and the queue runner closes it through [`BankCloser`]
//! when input is allowed again. An operator Stop sends nothing and discards
//! the lease with the run. A Path step that needs the bank opens it again
//! through the bank kernel.
use super::compile::{
    CompiledAcquireRecipe, CompiledItemKind, CompiledProvisioning, StepContext, StepPlan, StepRun,
};
use super::families::AcquirePlan;
use crate::acquire::plan::{NeedObservation, Planner, UnmetCause, UnmetNeed};
use crate::acquire::run::{bank_open, AcquireRun, MAX_CLOSE_ATTEMPTS};
use crate::acquire::{
    AcquireOutcome, AcquireRequest, NeedKind, OpenGate, Presence, SourceSet, WorldFacts,
};
use crate::bank::{self, ops};
use crate::native::{ActionContext, ActionError, ActionHandle, NativeActions, NativeTick};
use crate::native_bank::{BankAction, BankReceipt};
use api::bank_memory::Origin;
use api::selected::{FactKey, Truth};
use api::snapshot::{ItemView, WorldTile};
use api::stock::Stock;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

/// Whether the frame's bank memory is known (`Hint` or `Session`).
fn bank_known(cx: &StepContext<'_, '_>) -> bool {
    cx.tick.cx.snapshot().stock().banked_origin() != Origin::Unknown
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProvisionPhase {
    Idle,
    Scanning,
    Spillover,
    Withdrawing,
    Closing,
    Acquiring,
    Ready,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Status {
    phase: ProvisionPhase,
    item: Option<Arc<str>>,
    need: i32,
    pack: i32,
    bank: Option<i32>,
    bank_known: bool,
    attempts: u32,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            phase: ProvisionPhase::Idle,
            item: None,
            need: 0,
            pack: 0,
            bank: None,
            bank_known: false,
            attempts: 0,
        }
    }
}

pub struct ProvisionStatus<'a> {
    pub phase: ProvisionPhase,
    pub item: Option<&'a str>,
    pub need: i32,
    pub pack: i32,
    pub bank: Option<i32>,
    pub bank_known: bool,
    pub attempts: u32,
}

#[derive(Debug)]
pub enum ProvisionEvent {
    Ready,
    BankReceipt(BankReceipt),
    Acquired,
    Blocked { item: Arc<str> },
}

/// The bank this Quester's own trips opened. It names the login session and
/// the bank session generation of the frame that showed the bank open. Any
/// other session or generation is somebody else's bank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankLease {
    session: u64,
    generation: u64,
}

impl BankLease {
    pub(super) fn new(session: u64, generation: u64) -> Self {
        Self {
            session,
            generation,
        }
    }
}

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

/// How one drive of a [`BankCloser`] ended.
pub(super) enum Closed {
    /// No bank is owed a close (none leased, voided, or no frame to judge by).
    Done,
    Pending,
    /// The close is given up and the lease dropped, so the failure is final.
    Failed(ActionError),
}

/// Closes the bank a [`BankLease`] covers, through the bank kernel's own
/// close. Its wait counts observed game ticks, with an active-time floor. A
/// close that times out is begun again, up to `MAX_CLOSE_ATTEMPTS`. It sends
/// nothing without a lease the frame still proves.
#[derive(Default)]
pub(super) struct BankCloser {
    handle: Option<Box<ActionHandle<bank::Close>>>,
    attempts: u8,
}

impl BankCloser {
    pub(super) fn active(&self) -> bool {
        self.handle.is_some()
    }

    /// Drops the close in flight. Dropping revokes it before the host can dispatch it.
    pub(super) fn cancel(&mut self) {
        self.handle = None;
        self.attempts = 0;
    }

    /// Begins the close when none is in flight and the frame still proves the
    /// lease, then polls it, so the click goes out on the tick it begins.
    pub(super) fn drive(
        &mut self,
        tick: &mut NativeTick<'_>,
        lease: &mut Option<BankLease>,
    ) -> Closed {
        if self.handle.is_none() {
            match lease_view(&tick.cx, lease) {
                LeaseView::Absent => {
                    self.attempts = 0;
                    return Closed::Done;
                }
                LeaseView::Unobserved => return Closed::Done,
                LeaseView::Owned => {}
            }
            if !tick.cx.may_continue_this_tick() {
                return Closed::Pending;
            }
            if self.attempts >= MAX_CLOSE_ATTEMPTS {
                self.attempts = 0;
                *lease = None;
                return Closed::Failed(ActionError::Failed(Arc::from(format!(
                    "bank-close-failed: bank did not close after {MAX_CLOSE_ATTEMPTS} attempts"
                ))));
            }
            match tick.actions.begin::<bank::Close>((), &mut tick.cx) {
                Ok(handle) => {
                    self.attempts += 1;
                    self.handle = Some(Box::new(handle));
                }
                Err(
                    ActionError::Busy
                    | ActionError::Held
                    | ActionError::Stale
                    | ActionError::Cancelled
                    | ActionError::BudgetExhausted,
                ) => return Closed::Pending,
                Err(error) => {
                    self.attempts = 0;
                    *lease = None;
                    return Closed::Failed(error);
                }
            }
        }
        let handle = self.handle.take().expect("a close is in flight");
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => {
                self.handle = Some(handle);
                Closed::Pending
            }
            Poll::Ready(Ok(())) => {
                *lease = None;
                self.attempts = 0;
                Closed::Done
            }
            // The bank did not shut in time, its session was replaced, or the
            // action owner refused: the next drive judges the frame again.
            Poll::Ready(Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::BudgetExhausted,
            )) => Closed::Pending,
            Poll::Ready(Err(ActionError::Failed(message)))
                if message.as_ref() == "bank did not close"
                    || message.starts_with("bank session replaced") =>
            {
                Closed::Pending
            }
            Poll::Ready(Err(error)) => {
                *lease = None;
                self.attempts = 0;
                Closed::Failed(error)
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct FoodAssessmentKey {
    stage: usize,
    origin: Option<WorldTile>,
    destination: Option<WorldTile>,
    run_ticks: u16,
    plan_revision: u64,
}

struct FoodAssessment {
    key: FoodAssessmentKey,
    request_id: u64,
    complete: bool,
    route: Option<Arc<super::survival::FoodRoute>>,
}

impl FoodAssessment {
    fn is_current(&self, key: &FoodAssessmentKey) -> bool {
        self.key == *key
    }
}

/// Cold stage preparation shares one allocation instead of growing Quester.
struct StagePreparation {
    path: Option<api::selected::FactKey>,
    /// Optional needs already logged as unmet since the last path reset.
    unmet_logged: Vec<UnmetNeed>,
    food: Option<FoodAssessment>,
    food_plan: Option<Arc<dyn StepPlan>>,
    food_plan_revision: u64,
    /// An unavailable optional bank is final for this stage, not this route.
    survival_refused_stage: usize,
    gear_stage: usize,
    gear_run: Option<Box<dyn StepRun>>,
}

pub struct Provisioner {
    bank_run: Option<AcquireRun>,
    acquire_run: Option<Box<dyn StepRun>>,
    acquire_finished: bool,
    /// The active bank trip serves only automatic stage survival supplies.
    survival_bank: bool,
    coin_drawn: bool,
    carry_drawn: u64,
    /// `usize::MAX` is outside every compiled stage slice.
    survival_stage: usize,
    preparation: Box<StagePreparation>,
    attempts: u32,
    status: Status,
    revision: u64,
    /// Bank trips started so far (wrapping), so the runner can trace a trip
    /// that began and ended within one poll.
    bank_starts: u32,
    /// The provisioner has started bank trips and has not reached the end of
    /// that session, the close included. A lease outside a session is owed to
    /// the queue runner, which closes it.
    in_session: bool,
    /// A trip began with the bank shut and no frame has shown it open yet.
    opening: bool,
    /// The current session began with a predicate scan (the runner's scan
    /// for a skip predicate that reads the bank).
    predicate_scan: bool,
    /// The step provisioning returns to is an authored `bank` step.
    next_step_banks: bool,
    /// A predicate scan's session ended `Ready` with its bank left open for
    /// the `bank` step that follows; the runner holds the lease while that
    /// step runs.
    bank_lent: bool,
    /// The active bank trip is a scan begun while the bank memory was
    /// `Unknown`, so a saved hint that loads first answers it.
    scan_for_unknown: bool,
    /// The bank this provisioner's trips opened, once a frame showed it open.
    lease: Option<BankLease>,
    closer: BankCloser,
}

// Keep the original 1,184 B ceiling. Cold preparation state is boxed so
// cached route assessments do not grow the per-bot inline layout.
const _: () = assert!(std::mem::size_of::<Provisioner>() <= 1184);

impl Default for Provisioner {
    fn default() -> Self {
        Self::new()
    }
}

impl Provisioner {
    pub fn new() -> Self {
        Self {
            bank_run: None,
            acquire_run: None,
            acquire_finished: false,
            survival_bank: false,
            coin_drawn: false,
            carry_drawn: 0,
            survival_stage: usize::MAX,
            preparation: Box::new(StagePreparation {
                path: None,
                unmet_logged: Vec::new(),
                food: None,
                food_plan: None,
                food_plan_revision: 0,
                survival_refused_stage: usize::MAX,
                gear_stage: usize::MAX,
                gear_run: None,
            }),
            attempts: 0,
            status: Status::default(),
            revision: 0,
            bank_starts: 0,
            in_session: false,
            opening: false,
            predicate_scan: false,
            next_step_banks: false,
            bank_lent: false,
            scan_for_unknown: false,
            lease: None,
            closer: BankCloser::default(),
        }
    }

    pub(super) fn set_food_plan(&mut self, plan: Option<Arc<dyn StepPlan>>) {
        let unchanged = match (&self.preparation.food_plan, &plan) {
            (Some(previous), Some(next)) => Arc::ptr_eq(previous, next),
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            self.preparation.food_plan = plan;
            self.preparation.food_plan_revision =
                self.preparation.food_plan_revision.wrapping_add(1);
        }
    }

    pub fn poll(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        active_loadout: Option<&str>,
        current_stage: Option<&FactKey>,
        return_to: Option<WorldTile>,
    ) -> Poll<Result<ProvisionEvent, ActionError>> {
        self.poll_with_incoming(cx, plan, active_loadout, current_stage, return_to, None)
    }

    pub(crate) fn poll_with_incoming(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        active_loadout: Option<&str>,
        current_stage: Option<&FactKey>,
        return_to: Option<WorldTile>,
        incoming: Option<&super::compile::incoming::StepIncoming>,
    ) -> Poll<Result<ProvisionEvent, ActionError>> {
        let result = self.poll_inner(cx, plan, active_loadout, current_stage, return_to, incoming);
        // Read after the poll, so a bank that this poll's own kernel opened is
        // recorded on the tick it appears, even when the poll ends the session.
        self.observe_bank(cx.tick);
        // An error, or a return to the Path, ends the session. The lease stays
        // with this provisioner for the queue runner to close.
        if matches!(
            result,
            Poll::Ready(Err(_) | Ok(ProvisionEvent::Ready | ProvisionEvent::Blocked { .. }))
        ) {
            self.in_session = false;
            self.opening = false;
            self.predicate_scan = false;
        }
        result
    }

    fn poll_inner(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        active_loadout: Option<&str>,
        current_stage: Option<&FactKey>,
        return_to: Option<WorldTile>,
        incoming: Option<&super::compile::incoming::StepIncoming>,
    ) -> Poll<Result<ProvisionEvent, ActionError>> {
        if self.acquire_finished {
            self.acquire_run = None;
            self.acquire_finished = false;
        }
        if self
            .preparation
            .path
            .as_ref()
            .is_some_and(|path| path != &plan.path)
        {
            self.reset(cx.tick.actions);
        }
        if self.preparation.path.is_none() {
            self.preparation.path = Some(plan.path.clone());
            self.set_coin_drawn(plan.coin_float <= 0);
        }

        if self.closer.active() {
            match self.closer.drive(cx.tick, &mut self.lease) {
                Closed::Pending => return Poll::Pending,
                Closed::Failed(error) => return Poll::Ready(Err(error)),
                Closed::Done => {}
            }
        }
        if let Some(run) = self.preparation.gear_run.as_mut() {
            match run.poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(result) => {
                    self.preparation.gear_run = None;
                    result?;
                    self.preparation.gear_stage =
                        stage_index(plan, current_stage).unwrap_or(usize::MAX);
                }
            }
        }
        self.cancel_scan_answered_by_hint(cx, plan);
        if self.bank_run.is_some() {
            return self.poll_bank(cx, plan, current_stage);
        }
        if self.acquire_run.is_some() {
            return self.poll_acquire(cx, plan);
        }

        let prepared =
            self.poll_prepare(cx, plan, active_loadout, current_stage, return_to, incoming);
        // A bank trip or recipe started by this plan acts on this tick when
        // starting it spent nothing (TICK-FIX #4/#7, E-Q7/E-Q8a).
        if prepared.is_pending() && cx.tick.cx.may_continue_this_tick() {
            if self.bank_run.is_some() {
                return self.poll_bank(cx, plan, current_stage);
            }
            if self.closer.active() {
                return match self.closer.drive(cx.tick, &mut self.lease) {
                    Closed::Failed(error) => {
                        self.in_session = false;
                        Poll::Ready(Err(error))
                    }
                    _ => Poll::Pending,
                };
            }
            if self.acquire_run.is_some() {
                return self.poll_acquire(cx, plan);
            }
        }
        prepared
    }

    /// Stops this provisioner's runs. It sends nothing. A lease that a frame
    /// showed open stays: that bank is still open and still ours. A trip that
    /// was cancelled before any frame showed its bank open owns nothing.
    pub fn cancel(&mut self) {
        self.bank_run = None;
        self.survival_bank = false;
        self.acquire_run = None;
        self.preparation.gear_run = None;
        self.preparation.food = None;
        self.closer.cancel();
        self.in_session = false;
        self.opening = false;
        self.predicate_scan = false;
        self.bank_lent = false;
        self.acquire_finished = false;
        self.set_status(
            ProvisionPhase::Idle,
            None,
            0,
            0,
            None,
            self.status.bank_known,
        );
    }

    pub fn reset(&mut self, actions: &mut NativeActions) {
        if let Some(mut run) = self.bank_run.take() {
            run.cancel(actions);
        }
        if let Some(mut run) = self.acquire_run.take() {
            run.cancel(actions);
        }
        if let Some(mut run) = self.preparation.gear_run.take() {
            run.cancel(actions);
        }
        self.preparation.gear_stage = usize::MAX;
        self.survival_stage = usize::MAX;
        self.preparation.survival_refused_stage = usize::MAX;
        self.preparation.food = None;
        self.survival_bank = false;
        self.closer.cancel();
        self.in_session = false;
        self.opening = false;
        self.predicate_scan = false;
        self.bank_lent = false;
        self.acquire_finished = false;
        self.preparation.path = None;
        self.set_coin_drawn(false);
        self.set_carry_drawn(0);
        self.attempts = 0;
        self.preparation.unmet_logged.clear();
        self.set_status(ProvisionPhase::Idle, None, 0, 0, None, false);
    }

    pub fn status(&self) -> ProvisionStatus<'_> {
        ProvisionStatus {
            phase: self.status.phase,
            item: self.status.item.as_deref(),
            need: self.status.need,
            pack: self.status.pack,
            bank: self.status.bank,
            bank_known: self.status.bank_known,
            attempts: self.status.attempts,
        }
    }

    pub(super) fn bank_phase(&self) -> Option<ProvisionPhase> {
        (self.bank_run.is_some() || self.preparation.gear_run.is_some() || self.closer.active())
            .then_some(self.status.phase)
    }

    pub(super) fn bank_starts(&self) -> u32 {
        self.bank_starts
    }

    /// This provisioner's trips are running, or its close of their bank is.
    pub(super) fn session_open(&self) -> bool {
        self.in_session
    }

    /// The bank this provisioner's trips opened, while a frame last showed it open.
    pub(super) fn bank_lease(&self) -> Option<BankLease> {
        self.lease
    }

    /// Hands the lease of an ended session to the queue runner, which closes
    /// it. `None` while a session is running: the provisioner closes that one.
    pub(super) fn take_unowned_lease(&mut self) -> Option<BankLease> {
        if self.in_session {
            None
        } else {
            self.bank_lent = false;
            self.lease.take()
        }
    }

    /// Names whether the step provisioning returns to is an authored `bank`
    /// step, so a predicate scan's open bank can be left open for it.
    pub(super) fn set_next_step_banks(&mut self, banks: bool) {
        self.next_step_banks = banks;
    }

    /// The last session ended `Ready` with its bank left open for the
    /// `bank` step that follows; the lease is still this provisioner's.
    pub(super) fn bank_lent(&self) -> bool {
        self.bank_lent && self.lease.is_some()
    }

    pub(super) fn take_trace_event(&mut self) -> Option<super::compile::StepTraceEvent> {
        self.acquire_run.as_mut()?.take_trace_event()
    }

    /// Prayers the acquisition run raised, so a survival cancel can still
    /// clear them after it drops the run.
    pub(super) fn prayer_cleanup(&self) -> crate::combat::RaisedPrayers {
        self.acquire_run
            .as_ref()
            .map_or_else(crate::combat::RaisedPrayers::empty, |run| {
                run.prayer_cleanup()
            })
    }

    pub fn status_revision(&self) -> u64 {
        self.revision
    }

    pub fn coin_drawn(&self) -> bool {
        self.coin_drawn
    }

    pub fn carry_drawn(&self) -> u64 {
        self.carry_drawn
    }

    /// A bank or acquisition run is live and may own an open dialogue.
    pub(super) fn run_live(&self) -> bool {
        self.bank_run.is_some()
            || self.closer.active()
            || self.preparation.gear_run.is_some()
            || (self.acquire_run.is_some() && !self.acquire_finished)
    }
    pub(super) fn has_run(&self) -> bool {
        self.bank_run.is_some() || self.acquire_run.is_some() || self.preparation.gear_run.is_some()
    }

    pub(super) fn transfer_in_flight(&self) -> bool {
        self.bank_run
            .as_ref()
            .is_some_and(AcquireRun::transfer_in_flight)
            || self
                .acquire_run
                .as_ref()
                .is_some_and(|run| run.transfer_in_flight())
            || self
                .preparation
                .gear_run
                .as_ref()
                .is_some_and(|run| run.transfer_in_flight())
    }

    pub(super) fn interrupt_transfer(&mut self, actions: &mut NativeActions) {
        if let Some(run) = &mut self.bank_run {
            run.interrupt_transfer(actions);
        } else if let Some(run) = &mut self.acquire_run {
            run.interrupt_transfer(actions);
        } else if let Some(run) = &mut self.preparation.gear_run {
            run.interrupt_transfer(actions);
        }
    }

    pub fn needs_progress_read(&self) -> bool {
        self.acquire_run
            .as_ref()
            .is_some_and(|run| run.needs_progress_read())
    }

    pub fn progress_read_completed(&mut self, now: Duration) {
        if let Some(run) = self.acquire_run.as_mut() {
            run.progress_read_completed(now);
        }
    }

    /// The existing advisory planner computes geometry only. It cannot walk,
    /// eat, wait for combat or otherwise change the account.
    fn poll_food_assessment(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        stage: usize,
        destination: Option<WorldTile>,
    ) -> bool {
        let snapshot = cx.tick.cx.snapshot();
        let key = FoodAssessmentKey {
            stage,
            origin: snapshot.here().map(|here| here.value),
            destination,
            run_ticks: crate::combat::frame::Frame::borrow(snapshot).map_or(0, |frame| {
                crate::combat::risk::RiskInput::observed_run_ticks(&frame)
            }),
            // The selected immutable plan includes cross, radius and options.
            plan_revision: self.preparation.food_plan_revision,
        };
        if self
            .preparation
            .food
            .as_ref()
            .is_none_or(|state| !state.is_current(&key))
        {
            // A new or discarded route changes food sizing. The route-free
            // walking fallback does not restart a bank trip already refused.
            if destination.is_some()
                || self
                    .preparation
                    .food
                    .as_ref()
                    .is_some_and(|state| state.key.destination.is_some())
            {
                self.survival_stage = if self.preparation.survival_refused_stage == stage {
                    stage
                } else {
                    usize::MAX
                };
            }
            if let Some(previous) = self.preparation.food.take() {
                cx.tick.cx.cancel_request(previous.request_id);
            }
            let request_id = destination.and_then(|tile| {
                let request = self
                    .preparation
                    .food_plan
                    .as_ref()
                    .and_then(|plan| plan.provisioning_walk_request(cx.tick.cx.evidence()))
                    .unwrap_or_else(|| {
                        super::families::reach::walk_request(tile, 0, None, cx.tick.cx.evidence())
                    });
                cx.tick.cx.assess_walk(request).ok()
            });
            #[cfg(any(test, feature = "test-hooks"))]
            api::host_log!(
                api::hostlog::Category::BankOp,
                api::hostlog::Level::Info,
                "quester food request tick={} request_id={} stage={stage} origin={:?} target={destination:?} run_ticks={} plan_revision={}",
                cx.tick.cx.evidence().tick,
                request_id.unwrap_or(0),
                key.origin,
                key.run_ticks,
                key.plan_revision,
            );
            self.preparation.food = Some(FoodAssessment {
                key,
                request_id: request_id.unwrap_or(0),
                complete: request_id.is_none(),
                route: None,
            });
            if request_id.is_none() {
                api::host_log!(
                    api::hostlog::Category::BankOp,
                    api::hostlog::Level::Info,
                    "quester food exposure: walking hunt-range fallback (no planned route)",
                );
            }
        }
        let state = self
            .preparation
            .food
            .as_mut()
            .expect("food assessment was initialized above");
        if state.complete {
            return true;
        }
        let Some(receipt) = cx.tick.cx.take_assess_receipt(state.request_id) else {
            return false;
        };
        state.route = receipt.food_route;
        state.complete = true;
        #[cfg(any(test, feature = "test-hooks"))]
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Info,
            "quester food route tick={} request_id={} origin={:?} target={:?} route_ticks={} run_ticks={} measured={} refusal={:?}",
            cx.tick.cx.evidence().tick,
            state.request_id,
            state.key.origin,
            state.key.destination,
            receipt.route_ticks,
            state.key.run_ticks,
            state.route.is_some(),
            receipt.refusal,
        );
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Info,
            "quester food exposure: {}",
            if state.route.is_some() {
                "planned route at observed speed"
            } else {
                "walking hunt-range fallback (assessment failed)"
            },
        );
        true
    }

    fn poll_prepare<'frame>(
        &mut self,
        cx: &mut StepContext<'_, 'frame>,
        plan: &CompiledProvisioning,
        active_loadout: Option<&str>,
        current_stage: Option<&FactKey>,
        return_to: Option<WorldTile>,
        incoming: Option<&super::compile::incoming::StepIncoming>,
    ) -> Poll<Result<ProvisionEvent, ActionError>> {
        let current = stage_index(plan, current_stage);
        if plan.owns_inventory
            && incoming.is_none()
            && !plan
                .survival
                .as_ref()
                .zip(current)
                .is_some_and(|(survival, stage)| survival.stage_has_risk(stage))
        {
            if let Some(ended) = self.end_ready_session(cx) {
                return ended;
            }
            self.set_status(ProvisionPhase::Ready, None, 0, 0, None, bank_known(cx));
            return Poll::Ready(Ok(ProvisionEvent::Ready));
        }
        if let Some((model, stage)) = plan.survival.as_ref().zip(current) {
            if model.stage_has_crossing(stage) && !self.poll_food_assessment(cx, stage, return_to) {
                self.set_status(ProvisionPhase::Scanning, None, 0, 0, None, bank_known(cx));
                return Poll::Pending;
            }
        }
        let snapshot = cx.tick.cx.snapshot();
        let stock = snapshot.stock();
        let known = stock.banked_origin() != Origin::Unknown;
        let Some(inventory) = snapshot.inventory() else {
            self.set_status(ProvisionPhase::Scanning, None, 0, 0, None, known);
            return Poll::Pending;
        };
        let Some(capacity) = snapshot.inventory_capacity() else {
            self.set_status(ProvisionPhase::Scanning, None, 0, 0, None, known);
            return Poll::Pending;
        };
        let inventory = inventory.value;
        let capacity = i32::from(capacity.value);
        let spillover_keep = if plan.owns_inventory {
            &plan.managed_items
        } else {
            &plan.base_spillover_keep
        };
        let mut unmet_gear = Vec::new();
        let survival = match self.prepare_survival_stage(
            cx,
            plan,
            current,
            spillover_keep,
            return_to,
            &mut unmet_gear,
        ) {
            Ok(SurvivalPrepOutcome::Pending) => return Poll::Pending,
            Ok(SurvivalPrepOutcome::Ready(target)) => target,
            Err(error) => return Poll::Ready(Err(error)),
        };

        let mut needs = Planner::new(&stock, WorldFacts::default());
        for need in unmet_gear {
            needs.note_unmet(need);
        }
        if let Err(error) =
            add_required_and_tool_needs(&cx.tick.cx, &stock, plan, current, &mut needs)
        {
            return Poll::Ready(Err(error));
        }
        let recipe_need = match resolve_recipe_need(&needs, plan) {
            Ok(need) => need,
            Err(error) => return Poll::Ready(Err(error)),
        };
        let active_need = recipe_need.as_ref().filter(|_| needs.blocked().is_none());
        let active_recipe = match resolve_active_recipe(plan, active_need) {
            Ok(recipe) => recipe,
            Err(error) => return Poll::Ready(Err(error)),
        };
        let safe_slots = count_safe_slots(inventory, spillover_keep, plan, survival.as_ref());
        let fit = PrepareFitContext {
            inventory,
            capacity,
            safe_slots,
            current,
            active_need,
            active_recipe,
            incoming,
        };
        if let Err(error) =
            self.add_optional_carry_needs(plan, active_loadout, &stock, &fit, &mut needs)
        {
            return Poll::Ready(Err(error));
        }
        if let Err(error) =
            add_survival_food_needs(plan, &stock, survival.as_ref(), &fit, &mut needs)
        {
            return Poll::Ready(Err(error));
        }
        if let Err(error) = add_recipe_and_acquirable_hints(plan, &stock, &fit, &mut needs) {
            return Poll::Ready(Err(error));
        }
        match self.dispatch_prepare_action(
            cx,
            plan,
            &mut needs,
            PrepareDispatchInput {
                survival: survival.as_ref(),
                fit: &fit,
                recipe_need: recipe_need.as_ref(),
                spillover_keep,
                return_to,
            },
        ) {
            Ok(Some(poll)) => poll,
            Ok(None) => {
                self.finish_prepare_ready(cx, plan, current, survival.as_ref(), needs.unmet())
            }
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    fn prepare_survival_stage<'frame>(
        &mut self,
        cx: &mut StepContext<'_, 'frame>,
        plan: &CompiledProvisioning,
        current: Option<usize>,
        spillover_keep: &Arc<[i32]>,
        return_to: Option<WorldTile>,
        unmet_gear: &mut Vec<UnmetNeed>,
    ) -> Result<SurvivalPrepOutcome, ActionError> {
        let (Some(survival), Some(stage)) = (&plan.survival, current) else {
            return Ok(SurvivalPrepOutcome::Ready(None));
        };
        if self.survival_stage == stage || !survival.stage_has_risk(stage) {
            return Ok(SurvivalPrepOutcome::Ready(None));
        }
        let snapshot = cx.tick.cx.snapshot();
        let stock = snapshot.stock();
        let known = stock.banked_origin() != Origin::Unknown;
        let Some(inventory) = snapshot.inventory().map(|inv| inv.value) else {
            return Ok(SurvivalPrepOutcome::Pending);
        };
        let Some(frame) = crate::combat::frame::Frame::borrow(snapshot) else {
            return Ok(SurvivalPrepOutcome::Pending);
        };
        let poison = cx.tick.cx.condition().map_or(
            api::condition::PoisonState::Unknown { since: frame.tick },
            |condition| condition.poison,
        );
        let input = crate::combat::risk::RiskInput::capture_excluding(
            &frame,
            survival.tables(),
            &crate::combat::ThreatSet::default(),
            poison,
            false,
            plan.food_reserves.as_deref().unwrap_or(&[]),
        );
        let target = survival
            .plan(
                stage,
                stock,
                input,
                Some(plan),
                self.preparation
                    .food
                    .as_ref()
                    .and_then(|assessment| assessment.route.as_deref()),
            )
            .unwrap_or_else(|why| super::survival::SurvivalNeed {
                food: None,
                gear: Vec::new(),
                bound: 1.0,
                unknown: Some(why),
            });
        #[cfg(any(test, feature = "test-hooks"))]
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Info,
            "quester food chosen tick={} request_id={:?} target={return_to:?} measured={} food={:?} unknown={:?}",
            input.tick,
            self.preparation.food.as_ref().map(|state| state.request_id),
            self.preparation
                .food
                .as_ref()
                .is_some_and(|state| state.route.is_some()),
            target.food.as_ref().map(|(item, count)| (item.id, *count)),
            target.unknown,
        );
        if self.preparation.gear_stage != stage {
            if !bank_open(&cx.tick.cx)
                && target.gear.iter().any(|item| {
                    stock.carried(item.id).unwrap_or(0) == 0
                        && stock.banked(item.id).is_none_or(|count| count > 0)
                })
            {
                self.start_bank(
                    cx,
                    plan,
                    BankAction::Scan,
                    BankStatusReceipt {
                        phase: ProvisionPhase::Scanning,
                        item: target.gear.first().map(|item| Arc::clone(&item.name)),
                        need: 1,
                        pack: 0,
                        bank: None,
                    },
                );
                self.require_survival_return(cx, return_to);
                return Ok(SurvivalPrepOutcome::Pending);
            }
            let gear: Vec<_> = target
                .gear
                .iter()
                .filter(|item| {
                    stock
                        .total(item.id)
                        .or_else(|| stock.carried(item.id))
                        .is_some_and(|count| count > 0)
                })
                .cloned()
                .collect();
            if gear
                .iter()
                .any(|item| stock.worn(item.id).unwrap_or(0) == 0)
                && (stock.free_slots().unwrap_or(0) > 0
                    || gear.iter().any(|item| stock.held(item.id).unwrap_or(0) > 0)
                    || inventory
                        .iter()
                        .any(|row| !spillover_keep.contains(&row.def.id)))
            {
                self.preparation.gear_run = Some(super::families::begin_survival_loadout(
                    super::families::s2::SurvivalLoadoutRequest {
                        items: &gear,
                        bank: plan.bank,
                        bank_required: plan.bank_required,
                        keep_ids: super::compile::inventory::capacity_keep_with_held_foods(
                            stock,
                            spillover_keep,
                            |id| survival.tables().food(id).is_some(),
                        ),
                        carried_ids: Arc::clone(&plan.carried_items),
                        equipment_slots: survival.equipment_slots(),
                        protect_worn: true,
                    },
                    cx,
                )?);
                self.in_session = true;
                self.opening = !bank_open(&cx.tick.cx);
                self.bank_starts = self.bank_starts.wrapping_add(1);
                self.set_status(ProvisionPhase::Withdrawing, None, 0, 0, None, known);
                return Ok(SurvivalPrepOutcome::Pending);
            }
            self.preparation.gear_stage = stage;
        }
        for item in &target.gear {
            if stock.carried(item.id).unwrap_or(0) == 0 {
                unmet_gear.push(UnmetNeed {
                    item: Arc::clone(&item.name),
                    need: 1,
                    have: 0,
                    cause: if stock.banked(item.id).unwrap_or(0) > 0 {
                        UnmetCause::NoRoom
                    } else {
                        UnmetCause::NoSupply
                    },
                });
            }
        }
        Ok(SurvivalPrepOutcome::Ready(Some(target)))
    }

    fn add_optional_carry_needs(
        &mut self,
        plan: &CompiledProvisioning,
        active_loadout: Option<&str>,
        stock: &Stock<'_>,
        fit: &PrepareFitContext<'_>,
        needs: &mut Planner<'_>,
    ) -> Result<(), ActionError> {
        // Optional floats can be deferred, so account for the active recipe
        // before admitting them to the withdrawal plan. The fit is exact once
        // the bank is known; an `Unknown` bank admits the need so the scan
        // learns it (design-bank-snapshot §4 F2).
        if plan.owns_inventory || plan.coin_float <= 0 {
            self.set_coin_drawn(true);
        } else if let Some(coin) = plan.coin.as_ref() {
            if !self.coin_drawn {
                if ops::count_id(fit.inventory, coin.item.id) >= coin.qty {
                    self.set_coin_drawn(true);
                } else {
                    admit_optional_held_item(
                        plan,
                        stock,
                        fit,
                        needs,
                        &OptionalCarrySpec {
                            id: coin.item.id,
                            name: &coin.item.name,
                            qty: coin.qty,
                            stackable: coin.stackable,
                        },
                    )?;
                }
            }
        }

        if let Some(carry) = active_loadout
            .filter(|_| !plan.owns_inventory)
            .and_then(|name| plan.loadout_carry.get(name))
        {
            for row in carry.iter() {
                let bit = 1u64 << row.latch_index;
                if self.carry_drawn & bit != 0 {
                    continue;
                }
                if row.qty <= 0 || ops::count_id(fit.inventory, row.item.id) >= row.qty {
                    self.set_carry_latch(row.latch_index);
                } else {
                    admit_optional_held_item(
                        plan,
                        stock,
                        fit,
                        needs,
                        &OptionalCarrySpec {
                            id: row.item.id,
                            name: &row.item.name,
                            qty: row.qty,
                            stackable: row.stackable,
                        },
                    )?;
                }
            }
        }
        Ok(())
    }

    fn dispatch_prepare_action<'frame>(
        &mut self,
        cx: &mut StepContext<'_, 'frame>,
        plan: &CompiledProvisioning,
        needs: &mut Planner<'_>,
        input: PrepareDispatchInput<'_>,
    ) -> Result<Option<Poll<Result<ProvisionEvent, ActionError>>>, ActionError> {
        let PrepareDispatchInput {
            survival,
            fit,
            recipe_need,
            spillover_keep,
            return_to,
        } = input;
        if let Some(scan) = needs.scan() {
            // One trip that observes the whole bank: an `Unknown` bank learns,
            // and a blocking `Required` shortage under `Hint` is verified
            // before parking. The next poll plans from `Session` rows at the
            // open bank.
            let item = Arc::clone(&scan.item);
            let (need, pack, bank) = (scan.need, scan.pack, scan.bank);
            self.start_bank(
                cx,
                plan,
                BankAction::Scan,
                BankStatusReceipt {
                    phase: ProvisionPhase::Scanning,
                    item: Some(item),
                    need,
                    pack,
                    bank,
                },
            );
            if survival
                .and_then(|target| target.food.as_ref())
                .is_some_and(|(item, _)| item.id == scan.id)
            {
                self.require_survival_return(cx, return_to);
            }
            return Ok(Some(Poll::Pending));
        }
        if let Some(missing) = needs.blocked() {
            if let Some(ended) = self.end_session(cx) {
                return Ok(Some(ended));
            }
            // A `Session` shortage of a required item is final (design-bank-
            // snapshot §2.4, D4): in place, before any spillover or
            // withdrawal trip — the same observation already rules the
            // target out, however much of it the bank could still cover.
            let item = Arc::from(format!("{} x{}", missing.item, missing.need));
            self.set_status(
                ProvisionPhase::Blocked,
                Some(Arc::clone(&missing.item)),
                missing.need,
                missing.pack,
                missing.bank,
                true,
            );
            return Ok(Some(Poll::Ready(Ok(ProvisionEvent::Blocked { item }))));
        }
        let survival_only = survival
            .and_then(|target| target.food.as_ref())
            .is_some_and(|(item, _)| {
                needs.withdrawal_count() > 0
                    && needs
                        .withdrawals()
                        .all(|withdrawal| withdrawal.id == item.id)
            });

        // An acquisition is checked at its selected child, not at its eventual
        // output: earlier bank steps or consume-before-add exchanges may free
        // the space. Only committed withdrawals belong to this boundary.
        let mut required_slots = if plan.owns_inventory && needs.withdrawal_count() > 0 {
            planned_survival_slots(plan, needs, fit.inventory, fit.current, None, None)
        } else {
            planned_required_slots(plan, needs, fit.inventory, None, None)
        };
        if required_slots.saturating_sub(fit.capacity) > fit.safe_slots {
            // Keep a speculative survival reserve out of an impossible fit;
            // immediate withdrawals and the selected operation remain enforced.
            required_slots = planned_slots(plan, needs, fit.inventory, None, None, false, false);
        }
        if fit.active_need.is_none() {
            if let Some(incoming) = fit.incoming {
                let immediate = planned_slots(plan, needs, fit.inventory, None, None, false, false);
                required_slots = required_slots.max(incoming.required_slots(
                    cx,
                    fit.inventory,
                    immediate,
                    |id| {
                        let held = ops::count_id(fit.inventory, id);
                        needs
                            .withdrawals()
                            .find(|row| row.id == id)
                            .map_or(held, |row| held.max(row.target))
                    },
                ));
            }
        }
        let deficit = required_slots.saturating_sub(fit.capacity);
        if deficit > 0 {
            if fit.safe_slots < deficit {
                if let Some(ended) = self.end_session(cx) {
                    return Ok(Some(ended));
                }
                let item = Arc::from(format!(
                    "inventory capacity needs {deficit} additional safe slots"
                ));
                self.set_status(
                    ProvisionPhase::Blocked,
                    Some(Arc::clone(&item)),
                    deficit,
                    fit.safe_slots,
                    None,
                    bank_known(cx),
                );
                return Ok(Some(Poll::Ready(Ok(ProvisionEvent::Blocked { item }))));
            }
            let slots = u8::try_from(deficit).map_err(|_| {
                ActionError::Unavailable(Arc::from("inventory capacity deficit overflow"))
            })?;
            let status = needs
                .first_withdrawal()
                .or_else(|| fit.active_need.map(|need| &need.need));
            let keep = if survival.is_some() {
                super::compile::inventory::capacity_keep_with_held_foods(
                    cx.tick.cx.snapshot().stock(),
                    spillover_keep,
                    |id| {
                        plan.survival
                            .as_ref()
                            .is_some_and(|model| model.tables().food(id).is_some())
                    },
                )
            } else {
                Arc::clone(spillover_keep)
            };
            let extra_keep = survival
                .and_then(|target| target.food.as_ref())
                .map(|(item, _)| item.id);
            self.start_bank(
                cx,
                plan,
                BankAction::DepositCapacity {
                    keep,
                    extra_keep,
                    slots,
                },
                BankStatusReceipt {
                    phase: ProvisionPhase::Spillover,
                    item: status.map(|need| Arc::clone(&need.item)),
                    need: status.map_or(deficit, |need| need.need),
                    pack: status.map_or(ops::occupied(fit.inventory), |need| need.pack),
                    bank: status.and_then(|need| need.bank),
                },
            );
            if survival_only {
                self.require_survival_return(cx, return_to);
            }
            return Ok(Some(Poll::Pending));
        }

        if needs.withdrawal_count() > 0 {
            let first = needs
                .first_withdrawal()
                .expect("withdrawal has a detail")
                .clone();
            let withdrawals = needs.take_withdrawals();
            self.start_bank(
                cx,
                plan,
                BankAction::WithdrawTo { withdrawals },
                BankStatusReceipt {
                    phase: ProvisionPhase::Withdrawing,
                    item: Some(Arc::clone(&first.item)),
                    need: first.need,
                    pack: first.pack,
                    bank: first.bank,
                },
            );
            if survival_only {
                self.require_survival_return(cx, return_to);
            }
            return Ok(Some(Poll::Pending));
        }
        if let (Some(recipe_need), Some(recipe)) = (recipe_need, fit.active_recipe) {
            if let Some(ended) = self.end_session(cx) {
                return Ok(Some(ended));
            }
            // A provisioning need has no step settle to restart against, so
            // this run makes one pass.
            let acquire = AcquirePlan {
                recipe: Arc::clone(&recipe_need.recipe),
                steps: Arc::clone(&recipe.steps),
                goal: None,
                max_restarts: 0,
            };
            let run = acquire.begin(cx)?;
            self.acquire_run = Some(run);
            self.set_status(
                ProvisionPhase::Acquiring,
                Some(Arc::clone(&recipe_need.need.item)),
                recipe_need.need.need,
                recipe_need.need.pack,
                recipe_need.need.bank,
                true,
            );
            return Ok(Some(Poll::Pending));
        }
        Ok(None)
    }

    fn finish_prepare_ready(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        current: Option<usize>,
        survival: Option<&super::survival::SurvivalNeed>,
        unmet: &[UnmetNeed],
    ) -> Poll<Result<ProvisionEvent, ActionError>> {
        // Equipment was handled before quest items and food, by LoadoutRun.
        if let Some(ended) = self.end_ready_session(cx) {
            return ended;
        }
        if survival.is_some()
            || plan.survival.is_none()
            || self.survival_stage != current.unwrap_or(usize::MAX)
        {
            self.log_unmet(plan, unmet);
        }
        if let Some(target) = survival {
            let label = survival_label(plan, current, "survival target", target.unknown);
            if target.unknown.is_none() {
                api::host_log!(
                    api::hostlog::Category::BankOp,
                    api::hostlog::Level::Info,
                    "quester {}: {} computed food count {} ({}, bound {:.6})",
                    plan.path.0,
                    label,
                    target.food.as_ref().map_or(0, |(_, count)| *count),
                    target
                        .food
                        .as_ref()
                        .map_or("no extra food", |(item, _)| item.name.as_ref()),
                    target.bound,
                );
            }
            self.survival_stage = current.unwrap_or(usize::MAX);
        }
        let stock = cx.tick.cx.snapshot().stock();
        let shortfall = self.preparation.unmet_logged.first().cloned();
        self.set_status(
            ProvisionPhase::Ready,
            shortfall.as_ref().map(|need| Arc::clone(&need.item)),
            shortfall.as_ref().map_or(0, |need| need.need),
            shortfall.as_ref().map_or(0, |need| need.have),
            shortfall.as_ref().and_then(|need| {
                survival
                    .and_then(|target| {
                        target.food.as_ref().filter(|(item, _)| {
                            need.item == item.name
                                || need.item
                                    == survival_label(plan, current, &item.name, target.unknown)
                        })
                    })
                    .and_then(|(item, _)| stock.banked(item.id))
            }),
            bank_known(cx),
        );
        Poll::Ready(Ok(ProvisionEvent::Ready))
    }

    fn poll_bank(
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

    fn poll_acquire(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
    ) -> Poll<Result<ProvisionEvent, ActionError>> {
        let incoming = self
            .acquire_run
            .as_ref()
            .and_then(|run| run.incoming_capacity())
            .map(Arc::clone);
        if let Some(incoming) = incoming {
            match self.poll_recipe_capacity(cx, plan, &incoming) {
                Poll::Ready(Ok(ProvisionEvent::Ready)) => {}
                other => return other,
            }
        }
        let result = self
            .acquire_run
            .as_mut()
            .expect("acquire poll has a run")
            .poll(cx);
        // Keep the finished run until the caller drains its final trace events.
        // The next poll drops it before starting any other preparation work.
        self.acquire_finished = result.is_ready();
        match result {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(_)) => Poll::Ready(Ok(ProvisionEvent::Acquired)),
        }
    }

    /// Prepare only the selected child, without recursively selecting the
    /// provisioning need whose recipe is already running.
    fn poll_recipe_capacity(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        incoming: &super::compile::incoming::StepIncoming,
    ) -> Poll<Result<ProvisionEvent, ActionError>> {
        let snapshot = cx.tick.cx.snapshot();
        let Some((inventory, capacity)) = snapshot.inventory().zip(snapshot.inventory_capacity())
        else {
            return Poll::Pending;
        };
        let stock = snapshot.stock();
        let base_keep = if plan.owns_inventory {
            &plan.managed_items
        } else {
            &plan.base_spillover_keep
        };
        let keep = if let Some(survival) = plan.survival.as_ref() {
            super::compile::inventory::capacity_keep_with_held_foods(stock, base_keep, |id| {
                survival.tables().food(id).is_some()
            })
        } else {
            Arc::clone(base_keep)
        };
        let fit = PrepareFitContext {
            inventory: inventory.value,
            capacity: i32::from(capacity.value),
            safe_slots: count_safe_slots(inventory.value, &keep, plan, None),
            current: None,
            active_need: None,
            active_recipe: None,
            incoming: Some(incoming),
        };
        let mut needs = Planner::new(&stock, WorldFacts::default());
        match self.dispatch_prepare_action(
            cx,
            plan,
            &mut needs,
            PrepareDispatchInput {
                survival: None,
                fit: &fit,
                recipe_need: None,
                spillover_keep: &keep,
                return_to: None,
            },
        ) {
            Ok(Some(poll)) => poll,
            Err(error) => Poll::Ready(Err(error)),
            Ok(None) => self
                .end_session(cx)
                .unwrap_or(Poll::Ready(Ok(ProvisionEvent::Ready))),
        }
    }

    pub(super) fn start_predicate_scan(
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
    fn cancel_scan_answered_by_hint(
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

    fn start_bank(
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
            plan.bank_required,
            Arc::from([action]),
            false,
            cx.required_after,
        );
        self.bank_run = Some(
            AcquireRun::new(
                request,
                crate::acquire::AcquirePlan::authored(),
                cx.banks,
                &cx.tick.cx,
            )
            .with_quester_walk_retries(),
        );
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

    fn require_survival_return(&mut self, cx: &StepContext<'_, '_>, return_to: Option<WorldTile>) {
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
    fn end_session(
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
    fn end_ready_session(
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
    fn observe_bank(&mut self, tick: &NativeTick<'_>) {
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

    /// One `info` line for each optional need that provisioning leaves unmet
    /// while it returns `Ready`. A repeat of the same shortfall logs nothing.
    fn log_unmet(&mut self, plan: &CompiledProvisioning, unmet: &[UnmetNeed]) {
        if self.preparation.unmet_logged.as_slice() == unmet {
            return;
        }
        for need in unmet {
            if self.preparation.unmet_logged.contains(need) {
                continue;
            }
            if need.cause == UnmetCause::AssessmentUnavailable && need.need == 0 {
                api::host_log!(
                    api::hostlog::Category::BankOp,
                    api::hostlog::Level::Info,
                    "quester {}: provisioning ready with an optional need unmet: {} (target unavailable)",
                    plan.path.0,
                    need.item,
                );
                continue;
            }
            api::host_log!(
                api::hostlog::Category::BankOp,
                api::hostlog::Level::Info,
                "quester {}: provisioning ready with an optional need unmet: {} needs {}, holds {}, short {} ({})",
                plan.path.0,
                need.item,
                need.need,
                need.have,
                need.need.saturating_sub(need.have),
                need.cause
            );
        }
        self.preparation.unmet_logged = unmet.to_vec();
    }

    fn set_coin_drawn(&mut self, drawn: bool) {
        if self.coin_drawn != drawn {
            self.coin_drawn = drawn;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    fn set_carry_drawn(&mut self, drawn: u64) {
        if self.carry_drawn != drawn {
            self.carry_drawn = drawn;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    fn set_carry_latch(&mut self, index: u8) {
        self.set_carry_drawn(self.carry_drawn | (1u64 << index));
    }

    fn set_status(
        &mut self,
        phase: ProvisionPhase,
        item: Option<Arc<str>>,
        need: i32,
        pack: i32,
        bank: Option<i32>,
        bank_known: bool,
    ) {
        let next = Status {
            phase,
            item,
            need,
            pack,
            bank,
            bank_known,
            attempts: self.attempts,
        };
        if self.status != next {
            self.status = next;
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

fn survival_label(
    plan: &CompiledProvisioning,
    current: Option<usize>,
    item: &str,
    why: Option<crate::combat::risk::UnknownWhy>,
) -> Arc<str> {
    let stage = current.and_then(|stage| plan.stages.get(stage));
    let targets = plan.survival.as_ref().zip(current).map_or_else(
        || "unknown exposure".to_owned(),
        |(model, stage)| model.stage_targets(stage),
    );
    Arc::from(format!(
        "{item} [stage {}; {targets}]{}",
        stage.map_or("unknown", |stage| stage.0.as_ref()),
        why.map_or_else(String::new, |why| format!(": {why}")),
    ))
}

struct RecipeNeed {
    need: NeedObservation,
    recipe: Arc<str>,
}

/// Bundled status fields emitted after provisioning inspects or banks an item.
struct BankStatusReceipt {
    phase: ProvisionPhase,
    item: Option<Arc<str>>,
    need: i32,
    pack: i32,
    bank: Option<i32>,
}

/// Result of preparing survival food/gear for the current quest stage.
enum SurvivalPrepOutcome {
    Pending,
    Ready(Option<super::survival::SurvivalNeed>),
}

/// Borrowed inventory capacity and active recipe context during preparation.
struct PrepareFitContext<'a> {
    inventory: &'a [ItemView],
    capacity: i32,
    safe_slots: i32,
    current: Option<usize>,
    active_need: Option<&'a RecipeNeed>,
    active_recipe: Option<&'a CompiledAcquireRecipe>,
    incoming: Option<&'a super::compile::incoming::StepIncoming>,
}

/// Item quantity and stackability descriptor for optional carry planning.
struct OptionalCarrySpec<'a> {
    id: i32,
    name: &'a Arc<str>,
    qty: i32,
    stackable: bool,
}

/// Inputs required to select and dispatch the next preparation action.
struct PrepareDispatchInput<'a> {
    survival: Option<&'a super::survival::SurvivalNeed>,
    fit: &'a PrepareFitContext<'a>,
    recipe_need: Option<&'a RecipeNeed>,
    spillover_keep: &'a Arc<[i32]>,
    return_to: Option<WorldTile>,
}

fn add_required_and_tool_needs(
    cx: &ActionContext<'_>,
    stock: &Stock<'_>,
    plan: &CompiledProvisioning,
    current: Option<usize>,
    needs: &mut Planner<'_>,
) -> Result<(), ActionError> {
    let snapshot = cx.snapshot();
    for item in plan.items.iter().filter(|_| !plan.owns_inventory) {
        if !item_due(item, current) {
            // The quest has not reached this item's stage yet: no need,
            // and no Unknown-bank scan, until it is due.
            continue;
        }
        if item.kind == CompiledItemKind::Acquirable && item.acquire.is_none() {
            // Authored steps may gather or transform these goals in stages.
            // Consider their bank hints only after the immediate needs.
            continue;
        }
        let target = i32::try_from(item.qty)
            .map_err(|_| ActionError::Unavailable(Arc::from("compiled item quantity overflow")))?;
        let mut need = bank_need(
            item.id,
            &item.name,
            target,
            NeedKind::Required,
            Presence::Carried,
        );
        if item.kind == CompiledItemKind::Acquirable && item.acquire.is_some() {
            need.sources = need.sources | SourceSet::CHILD;
        }
        needs.require(&need)?;
    }
    for need in plan
        .gather_tool_needs
        .iter()
        .filter(|_| !plan.owns_inventory)
    {
        let Some(stats) = snapshot.stats() else {
            continue;
        };
        let mut ready = false;
        let mut first_tool = None;
        let mut banked_tool = None;
        for &index in need.methods.iter() {
            let Some(method) = need.catalog.methods().get(index) else {
                continue;
            };
            match crate::gatherer::supply::method_ready(snapshot, method, true) {
                Ok(true) => {
                    ready = true;
                    break;
                }
                Err("gather usable tool missing") => {
                    for candidate in
                        crate::gatherer::supply::method_tool_candidates(method, stats.value)
                    {
                        let Some(item) = need.tools.iter().find(|item| item.id == candidate.item)
                        else {
                            continue;
                        };
                        first_tool.get_or_insert(item);
                        if stock.bank_has(candidate.item, 1) == Truth::True {
                            banked_tool = Some(item);
                            break;
                        }
                    }
                }
                Ok(false) | Err(_) => {}
            }
            if banked_tool.is_some() {
                break;
            }
        }
        if ready {
            continue;
        }
        // The banked candidate is the withdrawal; otherwise the first
        // stat-legal tool carries the need to `require`, whose origin
        // rule decides: an `Unknown` bank scans once; a `Hint` or `Session`
        // bank without a usable tool leaves the optional need alone.
        if let Some(item) = banked_tool.or(first_tool) {
            needs.require(&bank_need(
                item.id,
                &item.name,
                1,
                NeedKind::Optional,
                Presence::Carried,
            ))?;
        }
    }
    Ok(())
}

fn resolve_recipe_need(
    needs: &Planner<'_>,
    plan: &CompiledProvisioning,
) -> Result<Option<RecipeNeed>, ActionError> {
    needs
        .child_detail()
        .map(|need| {
            let recipe = plan
                .items
                .iter()
                .find(|item| item.id == need.id && item.acquire.is_some())
                .and_then(|item| item.acquire.as_ref())
                .ok_or_else(|| {
                    ActionError::Unavailable(Arc::from("compiled acquisition recipe missing"))
                })?;
            Ok::<_, ActionError>(RecipeNeed {
                need: need.clone(),
                recipe: Arc::clone(recipe),
            })
        })
        .transpose()
}

fn resolve_active_recipe<'a>(
    plan: &'a CompiledProvisioning,
    active_need: Option<&RecipeNeed>,
) -> Result<Option<&'a CompiledAcquireRecipe>, ActionError> {
    active_need
        .map(|need| {
            plan.recipes.get(need.recipe.as_ref()).ok_or_else(|| {
                ActionError::Unavailable(Arc::from("compiled acquisition recipe missing"))
            })
        })
        .transpose()
}

fn count_safe_slots(
    inventory: &[ItemView],
    spillover_keep: &[i32],
    plan: &CompiledProvisioning,
    survival: Option<&super::survival::SurvivalNeed>,
) -> i32 {
    inventory
        .iter()
        .filter(|row| {
            row.count > 0
                && !spillover_keep.contains(&row.def.id)
                && !(survival.is_some()
                    && plan
                        .survival
                        .as_ref()
                        .is_some_and(|model| model.tables().food(row.def.id).is_some()))
                && !survival.is_some_and(|need| {
                    need.gear.iter().any(|item| item.id == row.def.id)
                        || need
                            .food
                            .as_ref()
                            .is_some_and(|(item, _)| item.id == row.def.id)
                })
        })
        .count() as i32
}

fn admit_optional_held_item(
    plan: &CompiledProvisioning,
    stock: &Stock<'_>,
    fit: &PrepareFitContext<'_>,
    needs: &mut Planner<'_>,
    spec: &OptionalCarrySpec<'_>,
) -> Result<(), ActionError> {
    let have = ops::count_id(fit.inventory, spec.id);
    let fits = stock.banked(spec.id).is_none_or(|banked| {
        let incoming = Stock::incoming_slots(have, spec.qty, spec.stackable, banked);
        let already_planned = planned_required_slots(
            plan,
            needs,
            fit.inventory,
            fit.active_need,
            fit.active_recipe,
        );
        incoming
            <= fit
                .capacity
                .saturating_add(fit.safe_slots)
                .saturating_sub(already_planned)
    });
    if fits {
        needs.require(&bank_need(
            spec.id,
            spec.name,
            spec.qty,
            NeedKind::Optional,
            Presence::Held,
        ))?;
    } else {
        needs.note_unmet(UnmetNeed {
            item: Arc::clone(spec.name),
            need: spec.qty,
            have,
            cause: UnmetCause::NoRoom,
        });
    }
    Ok(())
}

fn add_survival_food_needs(
    plan: &CompiledProvisioning,
    stock: &Stock<'_>,
    survival: Option<&super::survival::SurvivalNeed>,
    fit: &PrepareFitContext<'_>,
    needs: &mut Planner<'_>,
) -> Result<(), ActionError> {
    // Gear is now worn and required quest items have reserved their slots.
    // Food takes only the space left; an optional shortfall never grants or
    // refuses movement. Route admission owns that decision.
    let Some(target) = survival else {
        return Ok(());
    };
    if let Some((item, count)) = &target.food {
        let reserved = planned_survival_slots(
            plan,
            needs,
            fit.inventory,
            fit.current,
            fit.active_need,
            fit.active_recipe,
        );
        let held = stock.held(item.id).unwrap_or(0);
        let quest_food = if plan.owns_inventory {
            plan.survival
                .as_ref()
                .and_then(|survival| {
                    fit.current
                        .and_then(|stage| survival.stage_inventory(stage))
                })
                .and_then(|stage| stage.items.iter().find(|row| row.item.id == item.id))
                .map_or(held, |row| held.max(row.qty))
        } else {
            held
        };
        let room = fit
            .capacity
            .saturating_add(if plan.owns_inventory {
                fit.safe_slots
            } else {
                0
            })
            .saturating_sub(reserved)
            .saturating_add(quest_food)
            .max(held);
        let fits = (*count).min(room);
        if fits > 0 || stock.banked(item.id).is_none() {
            // Draw the attainable target. Record one shortfall below,
            // rather than a second target from Planner::require.
            let attainable = stock.total(item.id).map_or(fits, |have| fits.min(have));
            needs.require(&bank_need(
                item.id,
                &item.name,
                attainable,
                NeedKind::Optional,
                Presence::Held,
            ))?;
        }
        let cause = if target.unknown.is_some() {
            Some(UnmetCause::AssessmentUnavailable)
        } else if stock
            .total(item.id)
            .is_some_and(|have| have < *count && have <= fits)
        {
            Some(UnmetCause::NoSupply)
        } else if fits < *count {
            Some(UnmetCause::NoRoom)
        } else if target.bound > crate::combat::risk::consts::DEATH_BOUND {
            Some(UnmetCause::SurvivalBound)
        } else {
            None
        };
        if let Some(cause) = cause {
            let label = survival_label(plan, fit.current, &item.name, target.unknown);
            needs.note_unmet(UnmetNeed {
                item: label,
                need: *count,
                have: held,
                cause,
            });
        }
    }
    if target.food.is_none() {
        if let Some(why) = target.unknown {
            needs.note_unmet(UnmetNeed {
                item: survival_label(plan, fit.current, "survival supplies", Some(why)),
                need: 0,
                have: 0,
                cause: UnmetCause::AssessmentUnavailable,
            });
        }
    }
    Ok(())
}

fn add_recipe_and_acquirable_hints(
    plan: &CompiledProvisioning,
    stock: &Stock<'_>,
    fit: &PrepareFitContext<'_>,
    needs: &mut Planner<'_>,
) -> Result<(), ActionError> {
    if let Some(recipe) = fit.active_recipe {
        for input in recipe.peak_items.iter() {
            needs.require(&bank_need(
                input.item.id,
                &input.item.name,
                input.qty,
                NeedKind::Optional,
                Presence::Held,
            ))?;
        }
    }
    for item in plan
        .items
        .iter()
        .filter(|item| item.kind == CompiledItemKind::Acquirable && item.acquire.is_none())
        .filter(|_| !plan.owns_inventory)
        .filter(|item| item_due(item, fit.current))
    {
        let target = i32::try_from(item.qty)
            .map_err(|_| ActionError::Unavailable(Arc::from("compiled item quantity overflow")))?;
        if let Some(banked) = stock.banked(item.id) {
            let pack = ops::count_id(fit.inventory, item.id);
            let incoming = Stock::incoming_slots(pack, target, item.stackable, banked);
            let immediate = planned_required_slots(
                plan,
                needs,
                fit.inventory,
                fit.active_need,
                fit.active_recipe,
            );
            if incoming
                > fit
                    .capacity
                    .saturating_add(fit.safe_slots)
                    .saturating_sub(immediate)
            {
                // An optional later-stage hint must not park a runnable Path.
                // Its authored steps still acquire it when it is needed.
                needs.note_unmet(UnmetNeed {
                    item: Arc::clone(&item.name),
                    need: target,
                    have: pack,
                    cause: UnmetCause::NoRoom,
                });
                continue;
            }
        }
        needs.require(&bank_need(
            item.id,
            &item.name,
            target,
            NeedKind::Optional,
            Presence::Carried,
        ))?;
    }
    Ok(())
}

/// Translate a Path target into the shared planner's per-need contract.
fn bank_need(
    item: i32,
    name: &Arc<str>,
    target: i32,
    kind: NeedKind,
    presence: Presence,
) -> crate::acquire::Need {
    static NO_ALTERNATIVES: std::sync::LazyLock<Arc<[i32]>> =
        std::sync::LazyLock::new(|| Arc::from([]));
    crate::acquire::Need {
        item,
        name: Arc::clone(name),
        target,
        minimum: target,
        kind,
        presence,
        sources: SourceSet::PACK | SourceSet::WORN | SourceSet::BANK,
        alternatives: Arc::clone(&NO_ALTERNATIVES),
        fetch: crate::acquire::FetchOptions::default(),
    }
}

/// Index of the quest's current stage in compiled sequence order.
/// Unknown (or unlisted) stages resolve to `None`, which keeps gated
/// items out: an early acquisition must never start on a guess.
fn stage_index(plan: &CompiledProvisioning, current_stage: Option<&FactKey>) -> Option<usize> {
    let stage = current_stage?;
    plan.stages.iter().position(|key| key == stage)
}

fn item_due(item: &super::compile::CompiledQuestItem, current: Option<usize>) -> bool {
    item.from_stage_index
        .is_none_or(|gate| current.is_some_and(|stage| stage >= gate))
}

fn has_withdrawal(needs: &Planner<'_>, id: i32) -> bool {
    needs.withdrawals().any(|withdrawal| withdrawal.id == id)
}

fn recipe_peak_target(recipe: &CompiledAcquireRecipe, id: i32) -> i32 {
    recipe
        .peak_items
        .iter()
        .find(|item| item.item.id == id)
        .map_or(0, |item| item.qty)
}

fn item_stackable(
    plan: &CompiledProvisioning,
    recipe: Option<&CompiledAcquireRecipe>,
    inventory: &[ItemView],
    id: i32,
) -> bool {
    inventory
        .iter()
        .find(|row| row.count > 0 && row.def.id == id)
        .map(|row| row.def.stackable)
        .or_else(|| {
            plan.items
                .iter()
                .find(|item| item.id == id)
                .map(|item| item.stackable)
        })
        .or_else(|| {
            plan.coin
                .as_ref()
                .filter(|item| item.item.id == id)
                .map(|item| item.stackable)
        })
        .or_else(|| {
            plan.loadout_carry
                .values()
                .flat_map(|rows| rows.iter())
                .find(|item| item.item.id == id)
                .map(|item| item.stackable)
        })
        .or_else(|| {
            recipe.and_then(|recipe| {
                recipe
                    .peak_items
                    .iter()
                    .find(|item| item.item.id == id)
                    .map(|item| item.stackable)
            })
        })
        .unwrap_or(false)
}

fn has_other_recipe_state_need(
    plan: &CompiledProvisioning,
    active_need: Option<&RecipeNeed>,
    id: i32,
) -> bool {
    active_need.is_some_and(|need| need.need.id == id)
        || plan.items.iter().any(|item| item.id == id)
        || plan.coin.as_ref().is_some_and(|coin| coin.item.id == id)
        || plan.tools.iter().any(|tool| tool.id == id)
        || plan
            .loadout_carry
            .values()
            .flat_map(|rows| rows.iter())
            .any(|row| row.item.id == id)
}

fn planned_slots(
    plan: &CompiledProvisioning,
    needs: &Planner<'_>,
    inventory: &[ItemView],
    active_need: Option<&RecipeNeed>,
    recipe: Option<&CompiledAcquireRecipe>,
    include_recipe_inputs: bool,
    include_final_outputs: bool,
) -> i32 {
    let mut slots = ops::occupied(inventory);
    if let Some(recipe) = recipe {
        if include_recipe_inputs {
            for id in recipe.consumed_ids.iter().copied() {
                if recipe_peak_target(recipe, id) > 0
                    || has_other_recipe_state_need(plan, active_need, id)
                {
                    continue;
                }
                let absent = Stock::slots_for(
                    ops::count_id(inventory, id),
                    item_stackable(plan, Some(recipe), inventory, id),
                );
                slots = slots.saturating_sub(absent).max(0);
            }
        }
        if include_final_outputs {
            for id in recipe.consumed_ids.iter().copied() {
                if has_other_recipe_state_need(plan, active_need, id) {
                    continue;
                }
                let absent = Stock::slots_for(
                    ops::count_id(inventory, id),
                    item_stackable(plan, Some(recipe), inventory, id),
                );
                slots = slots.saturating_sub(absent).max(0);
            }
        }
    }
    for withdrawal in needs.withdrawals() {
        if !include_recipe_inputs
            && include_final_outputs
            && recipe.is_some_and(|recipe| recipe.consumed_ids.contains(&withdrawal.id))
            && !has_other_recipe_state_need(plan, active_need, withdrawal.id)
        {
            continue;
        }
        let mut target = withdrawal.target;
        if include_recipe_inputs {
            target =
                target.max(recipe.map_or(0, |recipe| recipe_peak_target(recipe, withdrawal.id)));
        }
        if include_final_outputs {
            target = target.max(
                active_need
                    .filter(|need| need.need.id == withdrawal.id)
                    .map_or(0, |need| need.need.need),
            );
        }
        let pack = ops::count_id(inventory, withdrawal.id);
        let stackable = item_stackable(plan, recipe, inventory, withdrawal.id);
        slots = slots.saturating_add(
            Stock::slots_for(target, stackable).saturating_sub(Stock::slots_for(pack, stackable)),
        );
    }
    if include_recipe_inputs {
        if let Some(recipe) = recipe {
            for input in recipe.peak_items.iter() {
                if has_withdrawal(needs, input.item.id) {
                    continue;
                }
                let pack = ops::count_id(inventory, input.item.id);
                slots = slots.saturating_add(
                    Stock::slots_for(input.qty, input.stackable)
                        .saturating_sub(Stock::slots_for(pack, input.stackable)),
                );
            }
        }
    }
    if include_final_outputs {
        if let Some(recipe) = recipe {
            for input in recipe.peak_items.iter() {
                if has_withdrawal(needs, input.item.id)
                    || (recipe.consumed_ids.contains(&input.item.id)
                        && !has_other_recipe_state_need(plan, active_need, input.item.id))
                    || active_need.is_some_and(|need| need.need.id == input.item.id)
                {
                    continue;
                }
                let pack = ops::count_id(inventory, input.item.id);
                slots = slots.saturating_add(
                    Stock::slots_for(input.qty, input.stackable)
                        .saturating_sub(Stock::slots_for(pack, input.stackable)),
                );
            }
        }
    }
    if include_final_outputs {
        if let Some(need) = active_need {
            if !has_withdrawal(needs, need.need.id) {
                let stackable = item_stackable(plan, recipe, inventory, need.need.id);
                let recipe_target =
                    recipe.map_or(0, |recipe| recipe_peak_target(recipe, need.need.id));
                let target = recipe_target.max(need.need.need);
                let pack = ops::count_id(inventory, need.need.id);
                slots = slots.saturating_add(
                    Stock::slots_for(target, stackable)
                        .saturating_sub(Stock::slots_for(pack, stackable)),
                );
            }
        }
    }
    slots
}

fn planned_required_slots(
    plan: &CompiledProvisioning,
    needs: &Planner<'_>,
    inventory: &[ItemView],
    active_need: Option<&RecipeNeed>,
    recipe: Option<&CompiledAcquireRecipe>,
) -> i32 {
    if let (Some(need), Some(recipe)) = (active_need, recipe) {
        planned_slots(
            plan,
            needs,
            inventory,
            Some(need),
            Some(recipe),
            true,
            false,
        )
        .max(planned_slots(
            plan,
            needs,
            inventory,
            Some(need),
            Some(recipe),
            false,
            true,
        ))
    } else {
        planned_slots(plan, needs, inventory, None, None, false, false)
    }
}

fn planned_survival_slots(
    plan: &CompiledProvisioning,
    needs: &Planner<'_>,
    inventory: &[ItemView],
    current: Option<usize>,
    active_need: Option<&RecipeNeed>,
    recipe: Option<&CompiledAcquireRecipe>,
) -> i32 {
    let mut slots = planned_required_slots(plan, needs, inventory, active_need, recipe);
    if !plan.owns_inventory {
        return slots;
    }
    let Some(stage) = plan
        .survival
        .as_ref()
        .and_then(|survival| current.and_then(|stage| survival.stage_inventory(stage)))
    else {
        return slots;
    };
    for row in stage.items.iter() {
        let held = ops::count_id(inventory, row.item.id);
        let planned = needs
            .withdrawals()
            .find(|withdrawal| withdrawal.id == row.item.id)
            .map_or(held, |withdrawal| held.max(withdrawal.target));
        slots = slots.saturating_add(
            Stock::slots_for(planned.max(row.qty), row.stackable)
                .saturating_sub(Stock::slots_for(planned, row.stackable)),
        );
    }
    slots
}
