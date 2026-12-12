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

use crate::acquire::plan::{NeedObservation, UnmetNeed};
use crate::acquire::run::AcquireRun;
use crate::bank;
use crate::native::{ActionError, ActionHandle};
use crate::native_bank::BankReceipt;
use crate::quester::compile::{
    CompiledAcquireRecipe, CompiledProvisioning, StepContext, StepPlan, StepRun,
};
use api::bank_memory::Origin;
use api::selected::FactKey;
use api::snapshot::{ItemView, WorldTile};
use std::sync::Arc;
use std::task::Poll;

mod dispatch;
mod food;
mod needs;
mod prepare;
mod recipe;
mod session;
mod slots;
mod state;
mod survival_prep;

use needs::stage_index;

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
    bank_run: Option<Box<AcquireRun>>,
    acquire_run: Option<Box<dyn StepRun>>,
    acquire_finished: bool,
    /// The survival need the runner is parked on and wants fetched: food or
    /// a cure that neither pack, worn gear nor bank holds.
    supply_want: Option<crate::survival::math::SurvivalNeed>,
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

const _: () = assert!(std::mem::size_of::<Provisioner>() <= 256);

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
            supply_want: None,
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

    /// Asks the provisioner to fetch the supplies a survival need names, or
    /// (`None`) withdraws the request. The request outlives `cancel`.
    pub(super) fn want_survival_supply(
        &mut self,
        want: Option<crate::survival::math::SurvivalNeed>,
    ) {
        self.supply_want = want;
    }

    pub(super) fn survival_supply_wanted(&self) -> bool {
        self.supply_want.is_some()
    }

    /// The survival need a supply fetch is in flight for, if any.
    pub(super) fn survival_supply(&self) -> Option<crate::survival::math::SurvivalNeed> {
        self.supply_want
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
        self.observe_bank(cx.tick);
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

    /// Plumbing of one poll: the run already in flight answers first; only when
    /// none is live does the planner decide what to do this tick.
    fn begin_poll(&mut self, cx: &mut StepContext<'_, '_>, plan: &CompiledProvisioning) {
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
    }

    /// Drives a close already in flight. `Some` is the poll result while it
    /// runs or fails; `None` means the close finished.
    fn drive_close_first(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<ProvisionEvent, ActionError>>> {
        if !self.closer.active() {
            return None;
        }
        match self.closer.drive(cx.tick, &mut self.lease) {
            Closed::Pending => Some(Poll::Pending),
            Closed::Failed(error) => Some(Poll::Ready(Err(error))),
            Closed::Done => None,
        }
    }

    /// Polls the equipment loadout run. `Some` while it runs or when it fails.
    fn poll_gear_run(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        current_stage: Option<&FactKey>,
    ) -> Option<Poll<Result<ProvisionEvent, ActionError>>> {
        let run = self.preparation.gear_run.as_mut()?;
        match run.poll(cx) {
            Poll::Pending => Some(Poll::Pending),
            Poll::Ready(result) => {
                self.preparation.gear_run = None;
                if let Err(error) = result {
                    return Some(Poll::Ready(Err(error)));
                }
                self.preparation.gear_stage =
                    stage_index(plan, current_stage).unwrap_or(usize::MAX);
                None
            }
        }
    }

    /// Polls the bank trip or recipe that is already live. `None` when neither is.
    fn poll_live_run(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        current_stage: Option<&FactKey>,
    ) -> Option<Poll<Result<ProvisionEvent, ActionError>>> {
        if self.bank_run.is_some() {
            return Some(self.poll_bank(cx, plan, current_stage));
        }
        if self.acquire_run.is_some() {
            return Some(self.poll_acquire(cx, plan));
        }
        None
    }

    /// A bank trip or recipe that planning started acts on this tick. `None`
    /// keeps the planned result.
    fn resume_after_prepare(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        plan: &CompiledProvisioning,
        current_stage: Option<&FactKey>,
    ) -> Option<Poll<Result<ProvisionEvent, ActionError>>> {
        if self.bank_run.is_some() {
            return Some(self.poll_bank(cx, plan, current_stage));
        }
        if self.closer.active() {
            return Some(match self.closer.drive(cx.tick, &mut self.lease) {
                Closed::Failed(error) => {
                    self.in_session = false;
                    Poll::Ready(Err(error))
                }
                _ => Poll::Pending,
            });
        }
        if self.acquire_run.is_some() {
            return Some(self.poll_acquire(cx, plan));
        }
        None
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
        self.begin_poll(cx, plan);
        if let Some(poll) = self.drive_close_first(cx) {
            return poll;
        }
        if let Some(poll) = self.poll_gear_run(cx, plan, current_stage) {
            return poll;
        }
        self.cancel_scan_answered_by_hint(cx, plan);
        if let Some(poll) = self.poll_live_run(cx, plan, current_stage) {
            return poll;
        }
        let prepared =
            self.poll_prepare(cx, plan, active_loadout, current_stage, return_to, incoming);
        if prepared.is_pending() && cx.tick.cx.may_continue_this_tick() {
            if let Some(poll) = self.resume_after_prepare(cx, plan, current_stage) {
                return poll;
            }
        }
        prepared
    }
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
