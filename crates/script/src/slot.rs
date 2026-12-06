//! Per-uid script runner. `SlotScript` owns at most one compiled `Script`
//! and gates it on operator intent (`want_run`) and client presence
//! (`on_is_up`). `tick` runs on the caller's pump at a game-tick edge and
//! must return; panics are caught, never abort the process.

#[path = "slot/api.rs"]
mod api_seat;
#[path = "slot/bank.rs"]
mod bank_seat;
pub mod compiled;
mod diagnostics;
mod drain;
mod guardian;
mod lifecycle;
mod native_dispatch;
mod pending;
mod seat_custody;
mod seat_helpers;
mod settings_input;
#[path = "slot/shop.rs"]
mod shop_seat;
mod snapshot_post;
mod tick;
mod watchdog_feed;
use self::seat_helpers::*;
use crate::native::{Interrupt, RetainedMemory, ScriptFailure, ScriptFlow, StopReason};
pub use compiled::{prepare_config, CompiledDelivery};
use compiled::{CompiledRun, Preparation};

pub use pending::{PendingBankOp, PendingBankOpKind, PendingWithdrawX, PendingWithdrawXPhase};

use crate::native::seat::{Admission, EmissionSource, GameplaySeat};
use api::identity::{ExecutionId, Fence, RequestId, RequestIdMinter};
use api::script_contract::RequestStamp;
use std::collections::VecDeque;
use std::num::NonZeroU64;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::ctx::ScriptCtx;
use crate::native::recovery_hints::RecoveryHintsCell;
use crate::native::seat_rows::{DecodedSeatBatch, SeatStartArgs};
use crate::surface::extension::ExtensionEnd;
use crate::surface::{
    InputDelivery, LentOutcome, PostedSnapshotFacts, RuntimeControlRequest, RuntimeRunState,
    ScriptRuntimeContext, StopCompletion, SurfaceError, SurfaceFactory, SurfaceFamily, SurfaceKind,
    SurfaceReady, SurfaceRun, SurfaceStart, SurfaceWake,
};
use crate::watchdog::{ProgressWatchdog, Tile as WatchdogTile, WatchdogAction};
use api::native_input::NativeInputAuthority;
use api::random::{DetectedRandom, RandomClaim};
use api::random::{FightCancel, FightOffer, FightRead, FightReason, FightToken};
use serde::Serialize;

// The seat's host ids occupy the high host range. Other process services
// currently mint from HOST_FIRST; no separate seat instance can reuse an id.
static SEAT_REQUEST_IDS: RequestIdMinter = match RequestIdMinter::starting_at(1 << 63) {
    Ok(ids) => ids,
    Err(_) => panic!("host request namespace is too small"),
};

enum SeatEffect {
    Native(crate::native::HostAction),
    Interact(crate::interact::QueuedInteract),
}

/// Read-only, allocation-free counters for this slot's armed gameplay seat.
/// Late controls are expected duplicates, not user-visible failures.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SlotMetrics {
    pub dropped: u64,
    pub late_controls: u64,
}

/// Test-support read-only receipt for the real slot-owned seat.
#[cfg(feature = "test-hooks")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeatProbe {
    pub held: bool,
    pub dropped: u64,
    pub late_controls: u64,
    pub live: usize,
    pub results: usize,
    pub reserved_releases: usize,
    pub mirror_revokes_consumed: u64,
    pub answer_seq: u64,
    pub answer_dispatched: u64,
    pub terminal_dispatched: u64,
    pub result_seq: u64,
    pub untaken_answers: usize,
    pub seat_pages: crate::native::seat::SeatPageCounts,
}

/// The host outcome id uses the producer's namespace. Native ledger walks
/// reserve a distinct seat id from Load walks with the same numeric id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatWalkTerminal {
    Native(RequestId),
    Load(RequestId),
}
const CUT_RESTART_LIMIT: usize = 3;

const CUT_RESTART_WINDOW: Duration = Duration::from_secs(5 * 60);

/// Failure at initial loaded-script Start, distinct from an operational refusal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StartLoadError {
    /// The caller must retain this Start until its blocking condition clears.
    #[error("{0}")]
    Waiting(String),
    #[error("{0}")]
    Refused(String),
    /// No saved loadouts exist for a required saved selection.
    #[error("{0}")]
    NoLoadouts(String),
    /// The saved value does not match the current schema.
    #[error("{0}")]
    SettingValue(#[from] crate::SavedSettingValueError),
    #[error("{0}")]
    RuntimeLoad(String),
    #[error("{0}")]
    Surface(#[from] SurfaceError),
}

/// Lifecycle of the script slot. `starting` is the surface setup window.
/// `paused` covers both operator Pause and the not-`is_up` gate.
/// `stopping` is the surface retirement window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Idle,
    Starting,
    Running,
    Paused,
    Stopping,
    Error,
}

/// The next identity a slot can admit without yet changing its frontier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceStartIdentity {
    pub slot_incarnation: u64,
    pub run_key: u64,
    pub start_serial: u64,
}

/// One admitted Start, consumed only by the slot which published Loading.
#[must_use]
pub struct AdmittedSurfaceStart(SlotExecutionRef);

/// A Stop may retire only its still-owned subject and only once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpectedStopError {
    SubjectChanged,
    StopNotAdmitted,
}

/// Identity of one admitted slot execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SlotExecutionRef {
    /// Slot lifetime identity.
    pub slot_incarnation: u64,
    /// Runtime generation assigned to the admitted execution.
    pub runtime_generation: u64,
    /// Monotone Start-admission serial.
    pub start_serial: u64,
}

/// Host authorization for one expected Stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StopAuthorization {
    /// Immutable scenario plan identity.
    pub plan_id: u64,
    /// Planned table-step ordinal, or the terminal ordinal for file mode.
    pub step_ordinal: u64,
    /// This execution's Stop ordinal.
    pub stop_ordinal: u64,
}

/// Slot-issued identity of one authorized execution retirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RetirementTicket {
    /// The execution this Stop is allowed to retire.
    pub execution: SlotExecutionRef,
    /// The Rust-owned plan step that authorized this Stop.
    pub authorization: StopAuthorization,
    /// Actual generation after Stop was issued, not an inferred successor.
    pub after_generation: u64,
}

impl RetirementTicket {
    /// Match only the exact retained ticket after its slot is idle.
    ///
    /// Runtime generation may legitimately advance during Stop; the ticket,
    /// incarnation and Start serial provide the lineage instead.
    pub fn matches_idle(&self, observation: &SlotExecutionObservation) -> bool {
        observation.state == RunState::Idle
            && observation.execution.is_none()
            && observation.slot_incarnation == self.execution.slot_incarnation
            && observation.start_serial == self.execution.start_serial
            && observation.runtime_generation == self.after_generation
            && observation.retirement_ticket == Some(*self)
    }
}

/// One bounded, read-only view of slot execution and its terminal evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotExecutionObservation {
    /// Current slot lifecycle state.
    pub state: RunState,
    /// Slot lifetime identity.
    pub slot_incarnation: u64,
    /// Monotone Start-admission serial.
    pub start_serial: u64,
    /// Current runtime generation, which may change during retirement.
    pub runtime_generation: u64,
    /// Currently owned execution, if one remains.
    pub execution: Option<SlotExecutionRef>,
    /// Latest slot-issued expected-Stop ticket, if any.
    pub retirement_ticket: Option<RetirementTicket>,
    /// Typed scenario end retained by the execution ledger, if applicable.
    pub extension_end: Option<crate::surface::extension::ExtensionEnd>,
}

impl SlotExecutionObservation {
    /// Whether this exact execution ended naturally and cleanly. A supplied
    /// reason is an additional proof requirement, not an identity substitute.
    pub fn matches_natural_completion(
        &self,
        execution: SlotExecutionRef,
        receipt: Option<&ScriptLifecycleReceipt>,
        reason: Option<&str>,
    ) -> bool {
        self.state == RunState::Idle
            && self.slot_incarnation == execution.slot_incarnation
            && self.start_serial == execution.start_serial
            && self.runtime_generation == execution.runtime_generation
            && self.execution.is_none()
            && self.retirement_ticket.is_none()
            && self.extension_end.as_ref().is_none_or(|end| {
                end.binding.slot_incarnation == execution.slot_incarnation
                    && end.binding.run_key == execution.runtime_generation
                    && end.is_clean_end(
                        end.binding,
                        crate::surface::extension::ExtensionEndCause::Completed,
                    )
            })
            && match receipt {
                Some(receipt) => {
                    receipt.runtime_generation == execution.runtime_generation
                        && receipt.state == ScriptTerminalState::Completed
                        && reason.is_none_or(|needle| receipt.reason.contains(needle))
                }
                None => false,
            }
    }
}

/// Terminal script lifecycle states retained by the native host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptTerminalState {
    Stopped,
    Completed,
    Failed,
    Cancelled,
}

/// One bounded, non-consuming terminal receipt for the latest Start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScriptLifecycleReceipt {
    pub runtime_generation: u64,
    pub state: ScriptTerminalState,
    pub tick: u64,
    pub reason: String,
}

#[derive(Clone)]
enum AfterStop {
    Idle,
    Restart,
    CutLimit(String),
    Start,
    Fail(String),
}

/// How the latest operator Load Start settled. Start returns before V8
/// setup, so the caller that owns the assignment and the load diagnostic
/// commits them from this, never from Start's `Ok`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartOutcome {
    /// Setup finished; the runtime is live (Running, or Paused by the
    /// operator or the gate).
    Ready,
    /// Setup failed. The slot is Idle and `last_error` holds this diagnostic.
    Failed(String),
    /// Stopped before setup finished; nothing ran.
    Cancelled,
    /// Compiled preparation/factory validation failed; assignment is unchanged.
    Rejected(crate::native::StartError),
}

/// One atomic read of a pending operator Load Start ([`SlotScript::poll_start`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartPoll {
    /// Setup (or the reap a queued Start waits for) is still running.
    Pending,
    /// Settled since the last poll; returned exactly once.
    Settled(StartOutcome),
    /// Nothing owed: no Start was made, or its outcome was already taken
    /// (or the slot is gone).
    NotOwed,
}

/// The script's own wait for the result of its own interaction, as read on
/// one host frame ([`SlotScript::script_interaction_wait`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractionWait {
    /// Changes with each new wait.
    pub key: u64,
    /// The observed tick by which a polled owner has ended this wait itself.
    pub deadline_tick: u64,
}
/// The compatibility policy snapshot and last host-visible overlay belong to
/// one runtime generation. Session changes keep the snapshot; a new script
/// generation starts from host defaults.
#[derive(Default)]
struct RunPolicyOutput {
    runtime_generation: u64,
    compatibility: Option<api::run_policy::RunPolicyOverride>,
    published: Option<Option<api::run_policy::RunPolicyOverride>>,
    /// The newest run-policy update deferred while the frame is held.
    held_policy: Option<Option<api::run_policy::RunPolicyOverride>>,
}

#[derive(Default)]
struct SurfaceTerminal {
    ticket: Option<RetirementTicket>,
    extension_end: Option<ExtensionEnd>,
}

struct PendingLoadouts {
    execution: SlotExecutionRef,
    source: Box<dyn crate::loadouts_store::StartLoadouts>,
}

#[derive(Default)]
struct PendingStart {
    compiled: Option<compiled::PendingCompiledStart>,
    loadouts: Option<PendingLoadouts>,
}

/// Per-uid runner. A compiled script or one external surface runs, never both.
pub struct SlotScript {
    pub want_run: bool,
    state: RunState,
    compiled: Option<Box<CompiledRun>>,
    /// The last status of a blocked, failed, or completed run, for diagnostics only.
    /// It grants no instance or restart authority.
    terminal_native_status: Option<Arc<crate::native::ScriptStatus>>,
    preparing: Option<Box<Preparation>>,
    /// One Start retains its storage readback and native admission together.
    pending_start: Option<Box<PendingStart>>,
    /// A watchdog restart awaiting capacity keeps its current instance until
    /// the replacement job is accepted on a later slot turn.
    pending_compiled_restart: bool,
    /// One native owner for compiled cards and Load; the payload enum only
    /// selects an existing downstream dispatcher, never a second scheduler.
    seat: Option<Box<GameplaySeat<SeatEffect>>>,
    seat_compiled_owner: Option<RequestId>,
    seat_fence: Fence<ExecutionId>,
    seat_delivery: Vec<SeatEffect>,
    seat_native_delivery: VecDeque<crate::native::HostAction>,

    seat_interact_delivery: Vec<crate::interact::QueuedInteract>,
    /// Guardian hold is separate from the shared seat-held state.
    guardian_held: bool,
    /// The slot loop holds the frame for a reason that is not the guardian:
    /// the scene is not ready, the welcome modal is up, or a session boundary
    /// applies. A held tick, not the guardian's `SessionHeld`, so the seat is
    /// not frozen.
    seat_host_held: bool,
    /// Walk aborts the script sent while the frame was held, oldest first, for
    /// the first frame after the hold. At most `MAX_WALK_RELEASES`.
    held_aborts: Vec<crate::interact::QueuedInteract>,
    /// Lazily allocated compatibility baseline and effective-policy receipt.
    run_policy_output: Option<Box<RunPolicyOutput>>,
    /// A missing host session also freezes the shared seat.
    seat_session_held: bool,
    /// Physical Walk terminals deferred until guardian hold lifts.
    held_walk_terminals: Vec<RequestId>,
    /// Watchdog facts already filtered and dispatched by the owner seat,
    /// consumed by the host's lifecycle drain rather than the game driver.
    seat_lifecycle: Vec<crate::interact::InteractReq>,
    /// Test-only Luau wait rows accepted from the surface client's seat
    /// batches and drained by the host, not merely watchdog state.
    #[cfg(feature = "test-hooks")]
    surface_wait_drained_for_test: (usize, usize),
    /// Channels that already received the held-post refusal status in the
    /// current hold. Cleared when the folded batch is consumed after resume.
    held_channel_refusals: Vec<u64>,
    api: Option<Box<api_seat::ApiSeat>>,
    bank: Option<Box<bank_seat::BankSeat>>,
    shop: Option<Box<shop_seat::ShopSeat>>,
    retained: Option<Arc<std::sync::Mutex<RetainedMemory>>>,
    native_runtime: crate::native::ledger::Runtime,
    quest_pairs: Option<Arc<dyn crate::quester::pair::QuestPairPort>>,
    /// The slot's local-state capability, bound by the composition root;
    /// `None` when the composition opened no state service.
    local_state: Option<Arc<crate::local_state::SlotState>>,
    pair_evidence: Option<api::quest_progress::EvidenceStamp>,
    /// The latest compiled run that declared itself safely waiting for
    /// fresh world evidence, captured from a ready poll only.
    evidence_wait_run: Option<api::selected::RunKey>,
    /// Host-side Stop cleanup outlives the revoked native action owner.
    stop_prayer_cleanup: crate::combat::RaisedPrayers,
    /// The one Guardian Fight child. It lives in the slot, with its own ledger
    /// and clock; no ordinary run's poll or emission touches it.
    guardian: Option<Box<crate::combat::guardian::GuardianChild>>,
    incarnation: u64,
    /// The bound server profile's world type, bound by the host on spawn.
    world_members: api::selected::Truth,
    control_generation: u64,
    /// The compiled card's own interact queue: what its tick enqueued, drained
    /// by the host on the same frames the isolate's queue is. Never both — a
    /// slot runs a compiled script XOR a Load isolate.
    compiled_interacts: Vec<crate::interact::InteractReq>,

    compiled_interact_outcome_seqs: Vec<u64>,
    /// An abort of each registered card session is owed to the pump thread.
    /// `reset_session_work` can run on the control thread and must not touch
    /// pump-owned state. [`SlotScript::sync_compiled_clue`] applies the abort
    /// on the next observed frame. Each hook drops its live step and token
    /// while retaining the rest of its session state.
    card_abort_owed: bool,
    /// A whole registered-card instance reset is owed to the pump thread.
    /// Operator Stop starts a fresh task instance. The hook clears its step
    /// and retained session state. [`SlotScript::sync_compiled_clue`] applies
    /// the reset, which subsumes [`Self::card_abort_owed`].
    card_stop_owed: bool,
    /// The installed card view last observed by this slot's frame pump.
    card_registry: crate::registry::CardRegistrySnapshot,
    /// The active external surface run, created only on Start.
    surface: Option<Box<dyn SurfaceRun>>,
    surface_start_serial: u64,
    surface_subject_generation: Option<NonZeroU64>,
    surface_terminal: Option<Box<SurfaceTerminal>>,
    /// True after the surface reports that setup completed.
    surface_ready: bool,
    /// Stop completion; JS retires asynchronously, Luau completes on this thread.
    stop_rx: Option<std::sync::mpsc::Receiver<StopCompletion>>,

    after_stop: AfterStop,
    /// An operator Load Start has not settled yet (see [`StartOutcome`]).
    start_pending: bool,
    start_outcome: Option<StartOutcome>,
    /// `runtime_generation` before the unsettled setup's bump. A setup
    /// that fails restores it: a failed Start never counted as a Start.
    setup_generation_base: Option<u64>,

    last_world_id: Option<usize>,

    reach_cache: api::query::ReachPackCache,
    last_error: Option<String>,
    /// Work generation that owns the active tick error, if any. A successful
    /// tick from a later session must not clear an older diagnostic.
    active_tick_error_generation: Option<u64>,
    lifecycle_receipt: Option<ScriptLifecycleReceipt>,
    /// Isolate log lines not yet taken by the panel (`take_pending_logs`).
    pending_logs: Vec<String>,
    /// Dispatched game ticks since the last Start.
    ticks: u64,
    pending_withdraw_x: Option<PendingWithdrawX>,
    withdraw_x_result_seq: u64,
    withdraw_x_result: bool,
    pending_bank_op: Option<PendingBankOp>,
    bank_op_result_seq: u64,
    bank_op_result: bool,
    work_epoch: u64,
    /// Logical route run retained only across internal manual WalkTo handovers.
    manual_route_run: Option<api::selected::RunKey>,
    /// Manual outer walk policy for the active internal WalkTo card.
    manual_route_bank_fetch: Option<bool>,
    /// Frozen source/settings used for watchdog recreate. Cleared on
    /// operator Stop / new manual Start.
    surface_start: Option<SurfaceStart>,
    /// Process-owned factories bound by the host composition.
    factories: [Option<Arc<dyn SurfaceFactory>>; SurfaceKind::COUNT],
    watchdog: ProgressWatchdog,
    /// Fixed-size rolling window for terminate-driven runtime recreates.
    /// The third cut inside [`CUT_RESTART_WINDOW`] stops the script.
    cut_restart_times: [Option<Instant>; CUT_RESTART_LIMIT],

    cut_restart_next: usize,
    /// Stable source identity key for this execution (`catalog:Name` / file path).
    source_identity: Option<String>,
    /// Bumped on each successful Start and watchdog isolate replacement.
    runtime_generation: u64,
    last_settings_fp: Option<String>,
    bank_preferences: api::named_banks::BankPreferences,
    /// Isolate-facing projection for the current Load run; replaced at spawn.
    runtime_context: Arc<ScriptRuntimeContext>,
    /// Recovery hints retained across surface run restarts.
    recovery_hints: Arc<RecoveryHintsCell>,
}

// Keep this layout check active in both production and test-hooks builds;
// integration tests enable test-hooks through a dev-dependency.
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
const _: () = assert!(std::mem::size_of::<SlotScript>() <= 1624 + 64);
// macOS aarch64 measured 1672 B (1688 B with test-hooks) on 2026-12-05.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const _: () = assert!(std::mem::size_of::<SlotScript>() <= 1672 + 64);

/// Borrowed sources used to assemble one seat page for a lent surface wake.
struct SlotPageSources<'a> {
    seat: Option<&'a GameplaySeat<SeatEffect>>,
    api: Option<&'a api_seat::ApiSeat>,
    bank: Option<&'a bank_seat::BankSeat>,
    shop: Option<&'a shop_seat::ShopSeat>,
    compiled: Option<&'a CompiledRun>,
    seat_compiled_owner: Option<RequestId>,
}

impl Default for SlotScript {
    fn default() -> Self {
        Self::new()
    }
}

impl SlotScript {
    pub fn new() -> Self {
        SlotScript {
            want_run: false,
            state: RunState::Idle,
            compiled: None,
            terminal_native_status: None,
            preparing: None,
            pending_start: None,
            pending_compiled_restart: false,
            seat: None,
            seat_compiled_owner: None,
            seat_fence: Fence::new(),
            seat_delivery: Vec::new(),
            seat_native_delivery: VecDeque::new(),

            seat_interact_delivery: Vec::new(),
            guardian_held: false,
            seat_host_held: false,

            held_aborts: Vec::new(),

            run_policy_output: None,
            seat_session_held: false,
            held_walk_terminals: Vec::new(),

            seat_lifecycle: Vec::new(),
            #[cfg(feature = "test-hooks")]
            surface_wait_drained_for_test: (0, 0),

            held_channel_refusals: Vec::new(),
            api: None,
            bank: None,
            shop: None,
            retained: None,
            native_runtime: Default::default(),
            quest_pairs: None,
            local_state: None,
            pair_evidence: None,
            evidence_wait_run: None,
            stop_prayer_cleanup: crate::combat::RaisedPrayers::empty(),
            guardian: None,
            incarnation: 0,
            world_members: api::selected::Truth::Unknown,
            control_generation: 0,

            compiled_interacts: Vec::new(),

            compiled_interact_outcome_seqs: Vec::new(),

            card_abort_owed: false,

            card_stop_owed: false,
            card_registry: crate::registry::CardRegistrySnapshot::default(),

            surface: None,
            surface_start_serial: 0,
            surface_subject_generation: None,
            surface_terminal: None,

            surface_ready: false,

            stop_rx: None,

            after_stop: AfterStop::Idle,
            start_pending: false,
            start_outcome: None,

            setup_generation_base: None,

            last_world_id: None,

            reach_cache: api::query::ReachPackCache::default(),
            last_error: None,

            active_tick_error_generation: None,
            lifecycle_receipt: None,
            pending_logs: Vec::new(),
            ticks: 0,
            pending_withdraw_x: None,
            withdraw_x_result_seq: 0,
            withdraw_x_result: false,
            pending_bank_op: None,
            bank_op_result_seq: 0,
            bank_op_result: false,
            work_epoch: 0,
            manual_route_run: None,
            manual_route_bank_fetch: None,

            surface_start: None,
            factories: [const { None }; SurfaceKind::COUNT],
            watchdog: ProgressWatchdog::new(),

            cut_restart_times: [None; CUT_RESTART_LIMIT],

            cut_restart_next: 0,
            source_identity: None,
            runtime_generation: 0,
            last_settings_fp: None,
            bank_preferences: Default::default(),
            runtime_context: Arc::new(ScriptRuntimeContext::new(0)),
            recovery_hints: Arc::new(RecoveryHintsCell::new()),
        }
    }
    /// Install this Play's account-bound authority, without taking another slot lock.
    pub fn bind_quest_pairs(&mut self, port: Arc<dyn crate::quester::pair::QuestPairPort>) {
        self.quest_pairs = Some(port);
    }

    /// Install the slot's local-state capability with its account and content
    /// identity. Native cards receive it on every tick
    /// ([`crate::native::NativeTick::state`]).
    pub fn bind_local_state(&mut self, state: Arc<crate::local_state::SlotState>) {
        self.local_state = Some(state);
    }

    /// Bind the process-owned factory for one surface kind.
    pub fn bind_surface_factory(&mut self, factory: Arc<dyn SurfaceFactory>) {
        let index = factory.kind().index();
        self.factories[index] = Some(factory);
    }

    /// The bound local-state capability, if any.
    pub fn local_state(&self) -> Option<&Arc<crate::local_state::SlotState>> {
        self.local_state.as_ref()
    }

    /// The gameplay owner's key, including its actual host session.
    /// Scene-only work invalidation does not replace this key.
    pub fn seat_run(&self) -> Option<api::selected::RunKey> {
        self.seat.as_ref().map(|seat| seat.run())
    }

    /// The logical evidence run retained across scene reloads and an internal
    /// WalkTo generation. A connection boundary or replacement Start revokes it.
    pub fn manual_route_run(&self) -> Option<api::selected::RunKey> {
        self.manual_route_run
            .filter(|run| run.slot == self.incarnation)
    }

    /// Capture the manual route's causal stamp before its traveller starts.
    pub fn capture_manual_route_run(&mut self) -> api::selected::RunKey {
        let run = self
            .manual_route_run()
            .or_else(|| self.native_run())
            .or_else(|| self.seat_run())
            .unwrap_or(api::selected::RunKey {
                slot: self.incarnation,
                run: self.runtime_generation,
                session: self.work_epoch,
            });
        self.set_manual_route_run(Some(run));
        run
    }

    pub(crate) fn set_manual_route_run(&mut self, run: Option<api::selected::RunKey>) {
        self.manual_route_run = run.filter(|run| run.slot == self.incarnation);
    }
    pub fn manual_route_bank_fetch(&self) -> Option<bool> {
        let fetch = self.manual_route_bank_fetch?;
        let running_here = self.state == RunState::Running
            && self
                .native_run()
                .is_some_and(|run| run.slot == self.incarnation);
        let walk_to = self
            .compiled
            .as_ref()
            .is_some_and(|run| run.config.card() == crate::CompiledId("WalkTo"));
        (running_here && walk_to).then_some(fetch)
    }

    pub(crate) fn set_manual_route_bank_fetch(&mut self, allow: Option<bool>) {
        self.manual_route_bank_fetch = allow;
    }
    /// Carry manual prerequisite knowledge under the run that actually
    /// observed it. The hidden WalkTo's terminal is not evidence by itself.
    fn update_manual_route_run_from_fact_writer(&mut self) {
        if self.manual_route_run().is_none() || self.manual_route_bank_fetch().is_none() {
            return;
        }
        let Some(run) = self.native_run() else {
            return;
        };
        let Some(state) = self.local_state.as_ref() else {
            return;
        };
        let writer_run = state.with_prereq_memory(|memory| {
            for fact in memory.facts().iter() {
                if fact.observed.run == run {
                    return Some(run);
                }
            }
            None
        });
        if let Some(writer_run) = writer_run {
            self.set_manual_route_run(Some(writer_run));
        }
    }

    /// Record a refusal only for the current native or retained manual-route run.
    ///
    /// The host calls this before delivering the terminal to a native owner or
    /// choosing a handover, so consent denial and cancellation cannot erase the
    /// observation. A stale run or session never writes into the slot memory.
    pub fn record_gate_refusal(
        &self,
        run: api::selected::RunKey,
        observation: &api::prereq_knowledge::RefusalObservation,
    ) -> bool {
        let current =
            self.native_run()
                .or_else(|| self.seat_run())
                .unwrap_or(api::selected::RunKey {
                    slot: self.incarnation,
                    run: self.runtime_generation,
                    session: self.work_epoch,
                });
        // A scene-only down observation advances the work epoch, not this
        // logical route. Actual owner boundaries clear the retained run.
        let manual_current = self.manual_route_run() == Some(run) && current.slot == run.slot;
        if (current != run && !manual_current) || observation.fact.observed.run != run {
            return false;
        }
        let Some(api::identity::Scope::Slot(key)) = self.work_scope() else {
            return false;
        };
        if key.incarnation().get() != run.slot {
            return false;
        }
        let Some(state) = self.local_state.as_ref() else {
            return false;
        };
        state.record_prereq_fact(observation.fact.clone())
    }
    /// Align the compiled execution with the actual host session gate, not
    /// `work_epoch` (which also advances for transient down observations).
    /// Called while the host holds the gate borrow across the native tick.
    pub fn align_seat_session(&mut self, ready: Option<api::identity::SessionKey>) {
        let Some(session) = ready.filter(|key| key.slot().incarnation().get() == self.incarnation)
        else {
            self.evidence_wait_run = None;
            self.native_runtime.clear_note_progress();
            self.seat_session_held = true;
            if let Some(seat) = &mut self.seat {
                seat.hold(true);
            }
            return;
        };
        if self
            .compiled
            .as_ref()
            .is_some_and(|run| run.run.session != session.epoch())
        {
            self.evidence_wait_run = None;
            self.native_runtime.clear_note_progress();
        }
        if let Some(run) = self.compiled.as_mut() {
            if run.run.session != session.epoch() {
                run.rekey_session(session.epoch());
            }
        }
        let rekeyed = match self.seat.as_mut() {
            Some(seat) if seat.run().session != session.epoch() => {
                seat.reconnect(session.epoch());
                Some(seat.run())
            }
            _ => None,
        };
        if let Some(run) = rekeyed {
            self.discard_seat_gameplay_delivery();

            self.align_api_session(run.session);

            if let Some(isolate) = &self.surface {
                // The local work epoch can have advanced on transient down
                // observations before F0 mints this session. The carrier's
                // pending Starts must use the owner's actual execution key.
                isolate.align_execution(ExecutionId::first(run));
            }
        }
        self.seat_session_held = false;
        if let Some(seat) = &mut self.seat {
            seat.hold(self.guardian_held);
        }
        self.admit_waiting_compiled_owner();
        self.flush_held_walk_terminal();
        if let Some(run) = self.seat.as_ref().map(|seat| seat.run()) {
            self.seat_fence.arm(ExecutionId::first(run));
        }
    }

    /// Guardian authority precedes every request foreground. Called even
    /// when the host suppresses the compiled tick itself.
    pub fn seat_guardian_hold(&mut self, held: bool) {
        if held != self.guardian_held {
            // The edges tell native machines that a hold interrupted them
            // ([`crate::native::NativeMachine::after_hold`]).
            if held {
                self.native_runtime.budget.hold_begin();
            } else {
                self.native_runtime.budget.hold_end();
            }
        }
        self.guardian_held = held;
        if let Some(seat) = &mut self.seat {
            seat.hold(held || self.seat_session_held);
        }
        if held {
            self.evidence_wait_run = None;
            self.native_runtime.clear_note_progress();
            self.discard_seat_gameplay_delivery();
        } else {
            self.admit_waiting_compiled_owner();
            self.flush_held_walk_terminal();
        }
    }

    /// One host frame's observed player position for the teleport rule. Read
    /// held or not: the guardian's Maze and Mime moves happen when the script
    /// cannot see them.
    pub fn observe_player_fix(
        &mut self,
        tick: u64,
        snapshot: Option<&api::snapshot::GameSnapshot>,
    ) {
        let tile = snapshot
            .and_then(|snapshot| snapshot.local_player())
            .map(|player| player.player.network);
        self.native_runtime.budget.observe_fix(tick, tile);
    }

    /// The slot loop's frame hold that is not the guardian's: the scene is not
    /// ready, the welcome modal is up, or a session boundary applies. The seat
    /// keeps applying controls and drops held gameplay, except abort releases
    /// and the newest run policy for the first frame after the hold.
    pub fn seat_host_hold(&mut self, held: bool) {
        self.seat_host_held = held;
        if held {
            self.evidence_wait_run = None;
            self.native_runtime.clear_note_progress();
        }
    }

    fn flush_held_walk_terminal(&mut self) {
        if self.guardian_held || self.seat_session_held {
            return;
        }
        if self.held_walk_terminals.is_empty() {
            return;
        }
        if let Some(seat) = &mut self.seat {
            for id in self.held_walk_terminals.drain(..) {
                seat.walk_terminal(id);
            }
        } else {
            self.held_walk_terminals.clear();
        }
    }

    /// Snapshot the seat's bounded counters without a test-only capability or
    /// an isolate round trip. An unarmed slot has no seat events to report.
    pub fn slot_metrics(&self) -> SlotMetrics {
        self.seat
            .as_ref()
            .map_or(SlotMetrics::default(), |seat| SlotMetrics {
                dropped: seat.dropped(),
                late_controls: seat.late_controls(),
            })
    }

    /// Read-only seat state for the ignored live and test-support cells.
    #[cfg(feature = "test-hooks")]
    pub fn seat_probe(&self) -> Option<SeatProbe> {
        let seat = self.seat.as_ref()?;
        Some(SeatProbe {
            held: seat.held(),
            dropped: seat.dropped(),
            late_controls: seat.late_controls(),
            live: seat.live().len(),
            results: seat.results().len(),
            reserved_releases: seat.reserved_releases(),
            mirror_revokes_consumed: seat.mirror_revokes_consumed(),
            answer_seq: seat.answer_seq(),
            answer_dispatched: seat.answer_dispatched(),
            terminal_dispatched: seat.terminal_dispatched(),
            result_seq: seat.result_seq(),
            untaken_answers: seat.untaken_answer_count(),
            seat_pages: seat.seat_page_counts(),
        })
    }
    /// The host test rig derives its independent session gate from the same
    /// incarnation bound by `script_slot_or_insert`, not from a seat result.
    #[cfg(feature = "test-hooks")]
    pub fn slot_key_for_test(&self) -> Option<api::identity::SlotKey> {
        api::identity::SlotKey::from_incarnation(self.incarnation)
    }
}

impl Drop for SlotScript {
    fn drop(&mut self) {
        self.preparing = None;
        self.pending_start = None;
        self.teardown_compiled(StopReason::Removed);

        self.teardown_api(StopReason::Removed);

        if let Some(isolate) = self.surface.take() {
            let (tx, _rx) = std::sync::mpsc::channel();
            isolate.stop(tx);
        }
    }
}

/// An unheld running script on a random event's trap square (Maze or Mime): no
/// host guardian is solving it, so the script takes a Blocked Stop rather than
/// run against a world it cannot leave.
fn trapped_failure(ctx: &ScriptCtx<'_>) -> Option<ScriptFailure> {
    if ctx.compiled.hold {
        return None;
    }
    let (x, z, level) = ctx.here?;
    let event = match api::random::trapped_area(x, z, level)? {
        api::random::RandomKind::Maze => "Maze",
        _ => "Mime",
    };
    Some(ScriptFailure {
        code: "random-trapped".into(),
        message: format!(
            "trapped in the {event} random event at ({x}, {z}, {level}) and the host is not solving it"
        )
        .into(),
    })
}

/// Best-effort panic payload to string. Downcasts the usual `&str` and
/// `String` payloads; also unwraps a re-boxed `Box<dyn Any + Send>` payload,
/// the shape `catch_unwind` can re-arm in some unwind runtimes.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        return (*s).to_string();
    }
    if let Some(s) = payload.downcast_ref::<String>() {
        return s.clone();
    }
    if let Some(inner) = payload.downcast_ref::<Box<dyn std::any::Any + Send>>() {
        if let Some(s) = inner.downcast_ref::<&str>() {
            return (*s).to_string();
        }
        if let Some(s) = inner.downcast_ref::<String>() {
            return s.clone();
        }
    }
    "(no message)".to_string()
}

fn settings_fp(bag: &serde_json::Map<String, serde_json::Value>) -> String {
    serde_json::to_string(bag).unwrap_or_default()
}
