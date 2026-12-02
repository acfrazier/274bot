//! Per-uid script runner. `SlotScript` owns at most one compiled `Script`
//! and gates it on operator intent (`want_run`) and client presence
//! (`on_is_up`). `tick` runs on the caller's pump at a game-tick edge and
//! must return; panics are caught, never abort the process.

#[path = "slot/api.rs"]
mod api_seat;
#[path = "slot/bank.rs"]
mod bank_seat;
pub mod compiled;
mod pending;
#[path = "slot/shop.rs"]
mod shop_seat;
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
/// Native ledger request tokens start at one and are scoped to the current
/// run. Keep their seat release handles in the lower half of the host range;
/// the slot's compiled owner minter starts in the upper half.
fn native_walk_id(raw: u64) -> Option<RequestId> {
    (raw > 0 && raw < RequestId::HOST_FIRST)
        .then(|| RequestId::from_raw(RequestId::HOST_FIRST + raw))
        .flatten()
}

fn seat_walk_id(req: &crate::interact::InteractReq, owner: Option<RequestId>) -> Option<RequestId> {
    match req {
        crate::interact::InteractReq::Walk { request_id, .. }
        | crate::interact::InteractReq::WalkNear { request_id, .. } => {
            RequestId::from_raw(*request_id).or(owner)
        }
        // WalkTo is one immediate click, and WalkNearestBank has no
        // correlated AbortWalk handle to reserve.
        _ => None,
    }
}

/// Most lane rows, plus one row for each replacement key, that one guardian
/// hold carries before the fold refuses a later `ChannelPost`: the
/// gameplay/lifecycle capacity of one seat take (§28.5 line 179). The fold
/// refuses no other row. Resume pages the folded batch into the seat
/// (`SlotScript::consume_held_fold`), so `GameplaySeat::take` drops none of
/// its rows, however many opens, closes and inspections it carries.
const HELD_LIFECYCLE_ROWS: usize = api::script_contract::MAX_ENCODED_GAMEPLAY;

/// Lifecycle rows of which the host applies only the latest value. The fold
/// keeps one row for each key, the newest, and appends these rows after the
/// ordered lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeldReplacement {
    /// `script_interact.rs` writes the last `SetCameraYaw` of a drain.
    CameraYaw,
    /// `feed_watchdog` keeps the last anchor reply of a drain.
    RecoveryAnchor,
    /// The host keeps the highest acknowledged inspect sequence. The
    /// isolate acknowledges only an advanced sequence, so the last is highest.
    InspectAck,
    /// The host ignores an isolate-sent `ChannelMessage`.
    ChannelMessage,
    /// The host ignores an isolate-sent `ChannelStatus`.
    ChannelStatus,
    /// Stamps both watchdog clocks with the host frame time.
    NoteProgress,
    /// Stamps the scheduler clock with the host frame time.
    LoopSettled,
}

impl HeldReplacement {
    const KEYS: usize = 7;

    fn of(req: &crate::interact::InteractReq) -> Option<Self> {
        use crate::interact::InteractReq;
        Some(match req {
            InteractReq::SetCameraYaw { .. } => Self::CameraYaw,
            InteractReq::RecoveryAnchor { .. } | InteractReq::RecoveryAnchorNone => {
                Self::RecoveryAnchor
            }
            InteractReq::InspectAck { .. } => Self::InspectAck,
            InteractReq::ChannelMessage { .. } => Self::ChannelMessage,
            InteractReq::ChannelStatus { .. } => Self::ChannelStatus,
            InteractReq::NoteProgress => Self::NoteProgress,
            InteractReq::LoopSettled => Self::LoopSettled,
            _ => return None,
        })
    }
}

/// Status sent to a script whose BroadcastChannel post the hold refused.
const HELD_CHANNEL_POST_REFUSED: &str = "BroadcastChannel post dropped while the session was held";

fn seat_interact_class(
    req: &crate::interact::InteractReq,
    owner: Option<RequestId>,
) -> (
    api::script_contract::EmissionClass,
    Option<api::script_contract::Release>,
) {
    use api::script_contract::{EmissionClass, Release};
    match req {
        crate::interact::InteractReq::AbortWalk { request_id } => (
            EmissionClass::Release,
            RequestId::from_raw(*request_id)
                .or(owner)
                .map(Release::AbortWalk),
        ),
        crate::interact::InteractReq::GatherStop { .. } => {
            (EmissionClass::Release, Some(Release::GatherStop))
        }
        crate::interact::InteractReq::CombatStop { .. } => {
            (EmissionClass::Release, Some(Release::CombatStop))
        }
        _ if req.is_game() => (EmissionClass::Gameplay, None),
        _ => (EmissionClass::Lifecycle, None),
    }
}

/// Rows that `GameplaySeat::take` moves before its 141 other rows: the
/// releases and the one run-policy control. A held tick of a scene load, of
/// the welcome modal or of a watchdog recovery keeps these rows (operator
/// decision 2026-10-16: aborts are never dropped, and the newest run policy
/// is delivered after the hold).
fn seat_reserved_row(req: &crate::interact::InteractReq) -> bool {
    matches!(
        req,
        crate::interact::InteractReq::AbortWalk { .. }
            | crate::interact::InteractReq::GatherStop { .. }
            | crate::interact::InteractReq::CombatStop { .. }
            | crate::interact::InteractReq::RunPolicyOverride { .. }
    )
}

/// A second guardian hold folds over a retained batch whose pages still
/// wait, and whose controls the seat has not applied. Keep those controls
/// ahead of the newer batch's controls, in order, so each control class
/// applies in the order of the waiting and then the newer controls. The isolate repeats
/// every unacknowledged control in each batch, and keeps one control for
/// each key, so a newer control with the key of a kept control is that
/// control's repeat. Applied after it, the repeat is a duplicate or a late
/// control, so it is carried once:
/// - a start by its id (`Host::carry_typed_start` replaces the arguments of
///   a pending start, and ids are never reused),
/// - a decision by its request and prompt sequence,
/// - a cancel by its target (`Host::queue_cancel` raises the reason of a
///   pending cancel),
/// - a mirror revoke by its owner (`validate_mirror_revokes` refuses one
///   owner twice),
/// - a terminal machine event by its id and kind.
///
/// A machine phase is the current value of its id, which the isolate
/// replaces (`Host::queue_machine_event`). It repeats only the last kept
/// phase of its id. A phase that returns to an earlier value is a new
/// transition and is kept. The watermark is the higher of the two, which
/// the seat's monotone watermark gives when it applies both in order. Rows
/// fold as for every held batch.
///
/// Accepted limit (R8-M1, T13B-R10, T13B-MERGE): the order is kept inside
/// each control class, not between classes. `apply_seat_batch` applies
/// every start before every machine event. If one fold holds a terminal
/// event of request A from an older batch and a new start of request B from
/// a newer batch, resume tries B before A ends. The seat then refuses a
/// Session B as busy, and the script sees `Refused(Busy)` for B. Serial
/// apply would end A first and admit B. The fold does not change.
///
/// The sequence is reachable through a callback start, but it is rare. It
/// needs one guardian hold and both conditions below
/// (`TRACK-T1/T1.3b/review-sol-final/review.md`, "Decision 3"):
/// - The isolate emits the terminal of A before the guardian hold, and the
///   host does not drain that batch before the hold starts. While the
///   guardian holds, the seat does not complete or start a native:
///   `GameplaySeat::complete` and `GameplaySeat::start` return early
///   (`native/seat.rs:790-793`, `:1016-1018`). The isolate's machines do not
///   step (`machine::pass` returns while the host is held), so no native
///   gets a new terminal during the hold. The test
///   `guardian_hold_neither_completes_nor_starts_a_native` asserts this.
/// - An `onPaint` or event callback starts B during the hold. The script's
///   `loop()` does not run during the hold (`load/isolate/thread.rs:1709`).
///
/// A fold from two guardian holds does not occur: one player has at most
/// one active random event (`macro_events.rs2:73-75`), and the next general
/// event waits for the 500-tick event timer (`login.rs2:40`,
/// `macro_events.rs2:2-12`). So a second guardian hold does not start while
/// the pages of the first fold wait.
fn carry_waiting_controls(
    waiting: &mut crate::native::seat_rows::QueuedSeatBatch,
    newer: &mut crate::native::seat_rows::QueuedSeatBatch,
) {
    use crate::native::seat_rows::{
        SeatMachineEvent as MachineEvent, SeatMachineEventKind as MachineEventKind,
    };
    fn ahead<T>(newer: &mut Vec<T>, waiting: &mut Vec<T>, repeats: impl Fn(&[T], &T) -> bool) {
        let later = std::mem::replace(newer, std::mem::take(waiting));
        for control in later {
            if !repeats(newer, &control) {
                newer.push(control);
            }
        }
    }
    fn event_repeats(kept: &[MachineEvent], event: &MachineEvent) -> bool {
        match event.kind {
            MachineEventKind::Phase(_) => kept
                .iter()
                .rev()
                .find(|kept| kept.id == event.id && matches!(kept.kind, MachineEventKind::Phase(_)))
                .is_some_and(|kept| kept.kind == event.kind),
            kind => kept
                .iter()
                .any(|kept| kept.id == event.id && kept.kind == kind),
        }
    }
    newer.batch.consumed_terminal_seq = newer
        .batch
        .consumed_terminal_seq
        .max(waiting.batch.consumed_terminal_seq);
    ahead(
        &mut newer.batch.starts,
        &mut waiting.batch.starts,
        |kept, start| kept.iter().any(|kept| kept.id == start.id),
    );
    ahead(
        &mut newer.batch.decisions,
        &mut waiting.batch.decisions,
        |kept, decision| {
            kept.iter()
                .any(|kept| kept.of == decision.of && kept.sequence == decision.sequence)
        },
    );
    ahead(
        &mut newer.batch.cancels,
        &mut waiting.batch.cancels,
        |kept, cancel| kept.iter().any(|kept| kept.of == cancel.of),
    );
    ahead(
        &mut newer.batch.mirror_revokes,
        &mut waiting.batch.mirror_revokes,
        |kept, revoke| kept.iter().any(|kept| kept.owner == revoke.owner),
    );
    ahead(
        &mut newer.machine_events,
        &mut waiting.machine_events,
        event_repeats,
    );
}

fn seat_live_details<'a>(
    seat: &'a GameplaySeat<SeatEffect>,
    api: Option<&api_seat::ApiSeat>,
    compiled: Option<&CompiledRun>,
    compiled_owner: Option<RequestId>,
) -> [crate::native::seat_rows::SeatLiveDetails<'a>; api::script_contract::MAX_LIVE] {
    use crate::native::seat_rows::{SeatLiveDetails, SeatPromptInput};
    use crate::native::NativePhase;
    let unused_id = seat.live().first().map_or_else(
        || RequestId::isolate(1).expect("isolate namespace"),
        |entry| entry.id,
    );
    let mut details = [SeatLiveDetails {
        id: unused_id,
        phase: NativePhase::Working,
        prompt: None,
    }; api::script_contract::MAX_LIVE];
    for (detail, entry) in details.iter_mut().zip(seat.live()) {
        detail.id = entry.id;
        let prompt = seat.prompt_payload(entry.id);
        detail.prompt = prompt.map(|prompt| SeatPromptInput {
            sequence: prompt.seq,
            point: prompt.point.member(),
            args: &prompt.args,
        });
        detail.phase = if prompt.is_some() {
            NativePhase::Waiting
        } else {
            seat.machine_phase(entry.id)
                .or_else(|| api.and_then(|api| api.phase_for(entry.id)))
                .or_else(|| {
                    (compiled_owner == Some(entry.id)).then(|| {
                        compiled
                            .and_then(|run| run.output.status.as_ref().map(|status| status.phase))
                            .unwrap_or(NativePhase::Working)
                    })
                })
                .unwrap_or(NativePhase::Working)
        };
    }
    details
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
            && receipt.is_some_and(|receipt| {
                receipt.runtime_generation == execution.runtime_generation
                    && receipt.state == ScriptTerminalState::Completed
                    && reason.is_none_or(|needle| receipt.reason.contains(needle))
            })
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
    /// Setup failed. The slot is Idle and `last_error` holds this
    /// diagnostic — the one Start used to return synchronously.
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
    /// applies. That is a held tick (`28-seat-sg.md:64`), not the guardian's
    /// `SessionHeld` (`28-seat-sg.md:65`), so the seat is not frozen.
    seat_host_held: bool,
    /// Walk aborts that the script sent while the frame was held, oldest
    /// first, for the first frame after the hold (operator decision
    /// 2026-10-16). One for each walk request, at most `MAX_WALK_RELEASES`.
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
    /// The slot's local-state capability (T5.2), bound by the composition
    /// root beside the quest-pair port; `None` when the composition opened
    /// no state service for this slot.
    local_state: Option<Arc<crate::local_state::SlotState>>,
    pair_evidence: Option<api::quest_progress::EvidenceStamp>,
    /// The latest compiled run that declared itself safely waiting for
    /// fresh world evidence, captured from a ready poll only.
    evidence_wait_run: Option<api::selected::RunKey>,
    /// Host-side Stop cleanup outlives the revoked native action owner.
    stop_prayer_cleanup: crate::combat::RaisedPrayers,
    /// The one Guardian Fight child (design V11D 4.1). It lives in the slot,
    /// not in a card or its run, so a slot that never loaded a card has a
    /// home for it. It has its own ledger and active clock, and no
    /// ordinary run's poll or emission touches it.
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

// Keep this layout check active in both production and test-hooks Linux builds;
// integration tests enable test-hooks through a dev-dependency.
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
const _: () = assert!(std::mem::size_of::<SlotScript>() <= 1624 + 64);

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

    /// Install the slot's local-state capability (T5.2): the process
    /// service plus the account and content identity this slot reads and
    /// writes under. Native cards receive it on every tick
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
        self.manual_route_bank_fetch.filter(|_| {
            self.state == RunState::Running
                && self
                    .native_run()
                    .is_some_and(|run| run.slot == self.incarnation)
                && self
                    .compiled
                    .as_ref()
                    .is_some_and(|run| run.config.card() == crate::CompiledId("WalkTo"))
        })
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
            memory
                .facts()
                .iter()
                .find(|fact| fact.observed.run == run)
                .map(|fact| fact.observed.run)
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
        let rekeyed = self.seat.as_mut().and_then(|seat| {
            (seat.run().session != session.epoch()).then(|| {
                seat.reconnect(session.epoch());
                seat.run()
            })
        });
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

    /// One host frame's observed player position, for the teleport rule
    /// ([`api::query::is_teleport`]). The host calls it on every frame,
    /// after [`Self::seat_guardian_hold`], held or not: the script does not run
    /// while the guardian holds the slot, and the guardian's Maze and Mime
    /// events move the player and return it to the tile it left, so only the
    /// frames of the hold itself can show the jump.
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

    /// The slot loop's frame hold that is not the guardian's: the scene is
    /// not ready, the welcome modal is up, or a session boundary applies.
    /// Only the guardian freezes the seat (`28-seat-sg.md:65`, §27 §6 of
    /// `27-decision-r5.md`). This hold is a held tick (`28-seat-sg.md:64`):
    /// the seat keeps applying controls, and gameplay of the held frames is
    /// dropped. The operator decision of 2026-10-16 amends that row: a held
    /// tick keeps `AbortWalk` and the newest `RunPolicyOverride` for the
    /// first frame after the hold. That frame dispatches the aborts in the
    /// order the script sent them, and the kept policy applies in the same
    /// frame ([`Self::seat_held_tick`], [`Self::keep_held_aborts`]). The
    /// drain applies a `GatherStop` or `CombatStop` at once, so the order
    /// across these kinds is not kept. A watchdog recovery hold keeps the
    /// same rows. Accepted limit (T13B-MERGE): if the host observes a scene
    /// load in one frame only, no drain runs while this flag is set. A batch
    /// that the isolate emitted before the load then keeps its gameplay, and
    /// the first frame after the load delivers it. This path did the same
    /// before T1.3b.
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

    /// A non-guardian held tick discards one-shot script effects. Guardian
    /// SessionHeld takes a different path: it keeps reserved releases. A
    /// held tick of a frame that the slot loop holds (the scene is not
    /// ready, the welcome modal is up) or of a watchdog recovery keeps the
    /// abort releases and the newest run policy too (operator decision
    /// 2026-10-16, [`Self::seat_host_hold`]). The seat keeps at most one
    /// release row for each reserved release slot and one policy row
    /// (`GameplaySeat::held_tick_keeping_releases`).
    pub fn seat_held_tick(&mut self) {
        let keep = self.seat_host_held || self.watchdog.holds_script_actions();
        let Some(seat) = self.seat.as_mut() else {
            return;
        };
        if seat.held() {
            return;
        }
        if keep {
            seat.held_tick_keeping_releases();
        } else {
            seat.held_tick();
        }
        let abort = |req: &crate::interact::InteractReq| keep && seat_reserved_row(req);
        let abort_action = |action: &crate::native::HostAction| {
            let crate::native::HostEffect::Interaction(req) = &action.effect else {
                return false;
            };
            abort(req)
        };
        let mut dropped = self.seat_native_delivery.len();
        self.seat_native_delivery.retain(abort_action);
        dropped -= self.seat_native_delivery.len();

        {
            dropped += self.seat_interact_delivery.len() + self.compiled_interacts.len();
            self.seat_interact_delivery
                .retain(|queued| abort(&queued.req));
            let mut at = 0;
            let stamps = &mut self.compiled_interact_outcome_seqs;
            self.compiled_interacts.retain(|req| {
                let kept = abort(req);
                if kept {
                    at += 1;
                } else {
                    stamps.remove(at);
                }
                kept
            });
            dropped -= self.seat_interact_delivery.len() + self.compiled_interacts.len();
        }
        if let Some(ledger) = self.native_runtime.ledger.as_mut() {
            dropped += ledger.outbox.len();
            ledger.outbox.retain(abort_action);
            dropped -= ledger.outbox.len();
        }
        seat.count_dropped(dropped);
    }

    fn discard_seat_gameplay_delivery(&mut self) {
        let Some(seat) = &mut self.seat else {
            return;
        };
        let native_before = self.seat_native_delivery.len();
        self.seat_native_delivery.retain(|action| {
            let keep = match &action.effect {
                crate::native::HostEffect::Interaction(req) => {
                    seat_interact_class(req, None).0
                        != api::script_contract::EmissionClass::Gameplay
                }
                _ => false,
            };
            if !keep {
                let walk = match &action.effect {
                    crate::native::HostEffect::Walk(_) => native_walk_id(action.request_id.get()),
                    crate::native::HostEffect::Interaction(req) => seat_walk_id(req, None),
                    _ => None,
                };
                if let Some(id) = walk {
                    seat.discard_unarmed_walk(id);
                }
            }
            keep
        });
        let native_dropped = native_before - self.seat_native_delivery.len();

        let dropped = {
            let interact_before = self.seat_interact_delivery.len();
            self.seat_interact_delivery.retain(|queued| {
                let keep = seat_interact_class(&queued.req, None).0
                    != api::script_contract::EmissionClass::Gameplay;
                if !keep {
                    if let Some(id) = seat_walk_id(&queued.req, None) {
                        seat.discard_unarmed_walk(id);
                    }
                }
                keep
            });
            native_dropped + interact_before - self.seat_interact_delivery.len()
        };
        seat.count_dropped(dropped);
    }

    fn arm_seat(&mut self, run: api::selected::RunKey) {
        self.seat_fence.arm(ExecutionId::first(run));
        let mut seat = GameplaySeat::new(run);
        seat.hold(self.guardian_held || self.seat_session_held);
        self.seat = Some(Box::new(seat));
        self.held_walk_terminals.clear();
        self.seat_compiled_owner = None;
        self.seat_delivery.clear();
        self.seat_native_delivery.clear();

        self.seat_interact_delivery.clear();

        self.held_aborts.clear();

        self.clear_held_policy();

        self.seat_lifecycle.clear();

        self.held_channel_refusals.clear();
    }

    /// Arm the real gameplay seat for an external conformance test.
    #[cfg(feature = "test-hooks")]
    pub fn arm_seat_for_test(&mut self, run: api::selected::RunKey) {
        self.arm_seat(run);
    }

    /// Borrow the real gameplay seat for conformance tests only.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn seat_for_test(&self) -> Option<&GameplaySeat<impl Sized>> {
        self.seat.as_deref()
    }

    /// Count real queued wait lifecycle rows after the seat batch has drained.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn watchdog_wait_inflight_for_test(&self) -> u32 {
        self.watchdog.wait_inflight()
    }

    /// Read the published runtime state after a test observes Stop completion.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn runtime_state_for_test(&self) -> RuntimeRunState {
        self.runtime_context.state()
    }

    /// Luau WaitEnqueued and WaitSettled seat rows drained by the host since
    /// slot creation. Other surface families and direct rows are not counted.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn surface_wait_drained_for_test(&self) -> (usize, usize) {
        self.surface_wait_drained_for_test
    }

    /// Install a slot-owned typed progress page for cross-crate borrowed
    /// completion tests without changing the production binding path.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn set_progress_page_for_test(&mut self, page: Option<crate::api_progress::ProgressPage>) {
        self.api
            .get_or_insert_with(Box::<api_seat::ApiSeat>::default)
            .progress_page = page;
    }

    /// Return the number of interactions waiting for host delivery.
    #[cfg(feature = "test-hooks")]
    pub fn seat_interact_delivery_len(&self) -> usize {
        self.seat_interact_delivery.len()
    }

    /// Read the real pending-log count for conformance tests only.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn pending_log_len_for_test(&self) -> usize {
        self.pending_logs.len()
    }

    fn arm_compiled_seat(&mut self, run: api::selected::RunKey, card: crate::CompiledId) {
        if run.slot_key().is_none() {
            return;
        }
        self.arm_seat(run);
        self.admit_compiled_owner(run, card);
    }

    /// Admit the owner of a compiled run that waited for a hold to release.
    /// A seat that is held (the Guardian's `SessionHeld`, or no ready session)
    /// keeps a Start in its producer's custody (`Admission::Deferred`,
    /// `tools/seat-model`: no Start step is enabled while held). The compiled
    /// run installs at once and its owner is admitted here, on the first
    /// frame the seat is not held.
    fn admit_waiting_compiled_owner(&mut self) {
        if self.seat_compiled_owner.is_some() {
            return;
        }
        let Some(run) = self.compiled.as_ref() else {
            return;
        };
        let (key, card) = (run.run, run.config.card());
        self.admit_compiled_owner(key, card);
    }

    fn admit_compiled_owner(&mut self, run: api::selected::RunKey, card: crate::CompiledId) {
        if run.slot_key().is_none() {
            return;
        }
        if self.seat.as_ref().is_some_and(|seat| seat.held()) {
            // Held: the owner waits (see `admit_waiting_compiled_owner`).
            // No request id is minted for a Start the seat cannot take.
            return;
        }
        let kind = crate::registry::compiled_card(card).map(|card| card.native_kind);
        #[cfg(any(test, feature = "test-hooks"))]
        let kind = kind.or_else(|| {
            (card.0 == "test").then_some(crate::native::request::NativeKind::BankNearest)
        });
        let kind = kind.unwrap_or_else(|| panic!("unregistered compiled seat family: {}", card.0));
        let id = SEAT_REQUEST_IDS.mint().expect("host request id exhausted");
        let stamp = RequestStamp::new(id, None, None, ExecutionId::first(run))
            .expect("compiled run is bound");
        let admitted = self
            .seat
            .as_mut()
            .expect("armed native seat")
            .start(stamp, kind, false)
            .expect("new seat has a request credit");
        assert_eq!(admitted, Admission::Admitted);
        self.seat_compiled_owner = Some(id);
    }

    pub fn pair_world_changed(&self, host: &str, port: u16) {
        if let Some(pairs) = &self.quest_pairs {
            pairs.world_changed(host, port);
        }
    }

    /// True when either a compiled script or a JS isolate is installed.
    fn has_instance(&self) -> bool {
        self.compiled.is_some() || self.surface_active()
    }

    fn surface_subject(&self) -> Option<SlotExecutionRef> {
        self.surface_subject_generation
            .map(|runtime_generation| SlotExecutionRef {
                slot_incarnation: self.incarnation,
                runtime_generation: runtime_generation.get(),
                start_serial: self.surface_start_serial,
            })
    }

    /// Read the next per-slot execution serial without admitting an execution.
    pub(super) fn next_execution_start_serial(&self) -> Result<u64, StartLoadError> {
        self.surface_start_serial
            .checked_add(1)
            .ok_or_else(|| StartLoadError::RuntimeLoad("execution Start serial exhausted".into()))
    }

    /// Read the next surface Start identity. This creates neither ownership nor a VM.
    pub fn next_surface_start_identity(&self) -> Result<SurfaceStartIdentity, StartLoadError> {
        Ok(SurfaceStartIdentity {
            slot_incarnation: self.incarnation,
            run_key: self
                .runtime_generation
                .checked_add(1)
                .ok_or_else(|| StartLoadError::RuntimeLoad("run generation exhausted".into()))?,
            start_serial: self.next_execution_start_serial()?,
        })
    }

    fn record_surface_admission(&mut self, identity: SurfaceStartIdentity) -> SlotExecutionRef {
        self.record_execution_admission(identity.run_key, identity.start_serial)
    }

    pub(super) fn record_execution_admission(
        &mut self,
        runtime_generation: u64,
        start_serial: u64,
    ) -> SlotExecutionRef {
        let subject = SlotExecutionRef {
            slot_incarnation: self.incarnation,
            runtime_generation,
            start_serial,
        };
        self.surface_start_serial = start_serial;
        self.surface_subject_generation = NonZeroU64::new(subject.runtime_generation);
        self.surface_terminal = None;
        subject
    }

    /// Admit one owner Start without invoking its factory.
    pub fn admit_surface_loading(
        &mut self,
        start: SurfaceStart,
        identity: SurfaceStartIdentity,
    ) -> Result<AdmittedSurfaceStart, StartLoadError> {
        if self.state != RunState::Idle
            || self.has_instance()
            || self.preparing.is_some()
            || self
                .pending_start
                .as_ref()
                .is_some_and(|pending| pending.compiled.is_some())
            || identity != self.next_surface_start_identity()?
        {
            return Err(StartLoadError::Refused(
                "surface Loading did not match the Idle slot frontier".into(),
            ));
        }
        let subject = self.record_surface_admission(identity);
        self.reset_for_fresh_start();
        self.setup_generation_base = Some(self.runtime_generation);
        self.runtime_generation = identity.run_key;
        self.last_settings_fp = start.settings_bag.as_deref().map(settings_fp);
        self.surface_start = Some(start);
        self.state = RunState::Starting;
        self.begin_start_outcome();
        Ok(AdmittedSurfaceStart(subject))
    }

    /// Compile and Load only after the caller released the admission guards.
    pub fn load_admitted_surface(
        &mut self,
        token: AdmittedSurfaceStart,
    ) -> Result<(), StartLoadError> {
        if self.state != RunState::Starting
            || self.surface.is_some()
            || self.surface_subject() != Some(token.0)
        {
            return Err(StartLoadError::Refused(
                "surface Load no longer owns the admitted execution".into(),
            ));
        }
        let start = self
            .surface_start
            .take()
            .ok_or_else(|| StartLoadError::Refused("surface Load has no retained Start".into()))?;
        let extension_card = start.card.extension_dock().map(|_| Arc::clone(&start.card));
        if let Err(error) = self.spawn_surface(start, false) {
            if let Some(end) = extension_card
                .as_deref()
                .and_then(crate::surface::SurfaceCard::extension_dock)
                .and_then(|dock| dock.end())
            {
                self.surface_terminal.get_or_insert_default().extension_end = Some(end);
            }
            self.fail_setup(error.to_string());
            return Err(error);
        }
        self.observe_surface_lifecycle();
        if let Some(StartOutcome::Failed(reason)) = &self.start_outcome {
            return Err(StartLoadError::RuntimeLoad(reason.clone()));
        }
        Ok(())
    }

    /// Read the owner and the terminal frontier together under the slot lock.
    pub fn surface_execution_observation(&self) -> SlotExecutionObservation {
        let terminal = self.surface_terminal.as_deref();
        SlotExecutionObservation {
            state: self.state,
            slot_incarnation: self.incarnation,
            start_serial: self.surface_start_serial,
            runtime_generation: self.runtime_generation,
            execution: self.surface_subject(),
            retirement_ticket: terminal.and_then(|record| record.ticket),
            extension_end: terminal.and_then(|record| record.extension_end.clone()),
        }
    }

    /// Start one surface card with its immutable shared inputs.
    pub fn start_surface(&mut self, start: SurfaceStart) -> Result<(), StartLoadError> {
        if start.card.extension_dock().is_some() {
            return Err(StartLoadError::Refused(
                "an extension card requires an explicit owner Loading admission".into(),
            ));
        }
        let result = match self.state {
            RunState::Running | RunState::Paused | RunState::Starting => Err(
                StartLoadError::Refused("script already active: stop it first".to_string()),
            ),
            RunState::Stopping => {
                if self.compiled.is_some() {
                    return Err(StartLoadError::Refused(
                        "compiled script active: stop it first".to_string(),
                    ));
                }
                // A queued Start or a watchdog restart already owns the
                // reap; only a plain Stop (or a failed setup) may be followed.
                if matches!(self.after_stop, AfterStop::Start | AfterStop::Restart) {
                    return Err(StartLoadError::Refused(
                        "script already active: stop it first".to_string(),
                    ));
                }
                if let AfterStop::Fail(e) = &self.after_stop {
                    // The failed setup is being reaped; keep its diagnostic
                    // in the log instead of silently replacing it.
                    self.pending_logs.push(e.clone());
                }
                let identity = self.next_surface_start_identity()?;
                self.record_surface_admission(identity);
                self.surface_start = Some(start);
                self.after_stop = AfterStop::Start;
                self.reset_for_fresh_start();
                // The generation moves now, not when the reap finishes, so
                // the value a caller reads after Start is the one it runs.
                self.setup_generation_base = Some(self.runtime_generation);
                self.runtime_generation = identity.run_key;
                self.last_settings_fp = None;
                self.begin_start_outcome();
                Ok(())
            }
            RunState::Idle | RunState::Error => {
                if self.compiled.is_some() {
                    return Err(StartLoadError::Refused(
                        "compiled script active: stop it first".to_string(),
                    ));
                }
                let identity = self.next_surface_start_identity()?;
                self.record_surface_admission(identity);
                if let Err(error) = self.spawn_surface(start, true) {
                    self.surface_subject_generation = None;
                    return Err(error);
                }
                self.reset_for_fresh_start();
                self.begin_start_outcome();
                Ok(())
            }
        };
        if result.is_ok() {
            self.last_settings_fp = self
                .surface_start
                .as_ref()
                .and_then(|start| start.settings_bag.as_deref())
                .map(settings_fp);
        }
        result
    }

    /// Operator-Start bookkeeping shared by an immediate and a queued Start.
    fn reset_for_fresh_start(&mut self) {
        self.guardian_revoke(FightCancel::Replaced);
        self.watchdog.arm_fresh(Instant::now());
        self.want_run = true;
        self.last_error = None;
        self.active_tick_error_generation = None;
        self.lifecycle_receipt = None;
        self.terminal_native_status = None;
        self.ticks = 0;
        self.pending_withdraw_x = None;
        self.withdraw_x_result_seq = 0;
        self.withdraw_x_result = false;
        self.pending_bank_op = None;
        self.bank_op_result_seq = 0;
        self.bank_op_result = false;
        self.cut_restart_times = [None; CUT_RESTART_LIMIT];
        self.manual_route_run = None;
        self.manual_route_bank_fetch = None;
        self.cut_restart_next = 0;
    }

    fn begin_start_outcome(&mut self) {
        self.start_pending = true;
        self.start_outcome = None;
    }

    fn settle_start(&mut self, outcome: StartOutcome) {
        if std::mem::take(&mut self.start_pending) {
            self.start_outcome = Some(outcome);
        }
    }

    /// Resolve the lifecycle and read the latest operator Load Start in one
    /// step, so no observe can settle it between the outcome read and the
    /// in-flight check (the slot thread observes every frame).
    pub fn poll_start(&mut self) -> StartPoll {
        self.observe_lifecycle();
        match self.start_outcome.take() {
            Some(outcome) => StartPoll::Settled(outcome),
            None if self.start_pending => StartPoll::Pending,
            None => StartPoll::NotOwed,
        }
    }

    fn sync_runtime_state(&self) {
        let state = match self.state {
            RunState::Idle => match self.lifecycle_receipt.as_ref().map(|receipt| receipt.state) {
                Some(ScriptTerminalState::Failed) => RuntimeRunState::Crashed,
                Some(
                    ScriptTerminalState::Stopped
                    | ScriptTerminalState::Completed
                    | ScriptTerminalState::Cancelled,
                ) => RuntimeRunState::Stopped,
                None => {
                    let current = self.runtime_context.state();
                    if current.aborted() {
                        current
                    } else {
                        RuntimeRunState::Idle
                    }
                }
            },
            RunState::Starting | RunState::Running => RuntimeRunState::Running,
            RunState::Paused if !self.want_run => RuntimeRunState::Paused,
            RunState::Paused => RuntimeRunState::Running,
            RunState::Stopping => RuntimeRunState::Stopping,
            RunState::Error => RuntimeRunState::Crashed,
        };
        self.runtime_context.set_state(state);
    }

    /// Spawn the surface and enter Starting. A queued Start already moved
    /// the runtime generation, so its respawn does not bump it again.
    fn spawn_surface(&mut self, mut start: SurfaceStart, bump: bool) -> Result<(), StartLoadError> {
        self.bank_runtime_boundary();
        self.shop_runtime_boundary();
        let run_generation = self
            .runtime_generation
            .checked_add(u64::from(bump))
            .ok_or_else(|| StartLoadError::RuntimeLoad("run generation exhausted".to_string()))?;
        if self
            .pending_start
            .as_ref()
            .is_some_and(|pending| pending.loadouts.is_some())
        {
            self.surface_start = Some(start);
            self.state = RunState::Starting;
            if bump {
                self.setup_generation_base = Some(self.runtime_generation);
                self.runtime_generation = run_generation;
            }
            return Ok(());
        }
        let execution = ExecutionId::first(api::selected::RunKey {
            slot: self.incarnation,
            run: run_generation,
            session: self.work_epoch,
        });
        let kind = start.card.kind();
        let factory = self.factories[kind.index()]
            .as_ref()
            .ok_or(SurfaceError::NoFactory(kind))?;
        let native_input = Arc::clone(self.runtime_context.native_input());
        let runtime_context = Arc::new(ScriptRuntimeContext::with_native_input(
            run_generation,
            native_input,
        ));
        runtime_context.set_source_identity(self.source_identity.clone());
        let raw_settings = (kind == SurfaceKind::Js).then(|| {
            let bag =
                bank_seat::bank_run_settings(start.settings_bag.as_deref(), self.bank_preferences);
            start.settings_bag.replace(Arc::new(bag))
        });
        let mut run = factory.spawn_with_state(
            &start,
            execution,
            Arc::clone(&self.recovery_hints),
            self.local_state.clone(),
            self.world_members,
        )?;
        if let Some(raw_settings) = raw_settings {
            start.settings_bag = raw_settings;
        }
        runtime_context.set_state(RuntimeRunState::Running);
        run.bind_runtime_context(Arc::clone(&runtime_context));
        self.runtime_context = runtime_context;
        self.surface = Some(run);
        self.surface_ready = false;
        self.surface_start = Some(start);
        self.last_world_id = None;
        self.reach_cache.clear();
        self.last_error = None;
        self.active_tick_error_generation = None;
        self.lifecycle_receipt = None;
        self.runtime_context.set_stop_reason(None);
        self.ticks = 0;
        self.state = RunState::Starting;
        if bump {
            self.setup_generation_base = Some(self.runtime_generation);
            self.runtime_generation = run_generation;
            self.last_settings_fp = None;
        }
        Ok(())
    }

    fn begin_surface_stop(&mut self, after: AfterStop) -> bool {
        let Some(isolate) = self.surface.take() else {
            return false;
        };
        self.teardown_api(StopReason::Replaced);
        let (tx, rx) = std::sync::mpsc::channel();
        isolate.stop(tx);
        self.stop_rx = Some(rx);
        self.surface_ready = false;
        self.setup_generation_base = None;
        self.state = RunState::Stopping;
        self.sync_runtime_state();
        self.after_stop = after.clone();
        if matches!(after, AfterStop::Idle) {
            self.surface_start = None;
            self.source_identity = None;
            self.runtime_generation = self.runtime_generation.wrapping_add(1);
            self.watchdog.cancel_clear();
            self.last_settings_fp = None;
        }
        true
    }

    fn finish_idle_stop(&mut self) {
        self.teardown_compiled(StopReason::Operator);

        self.teardown_api(StopReason::Operator);

        self.compiled_interacts.clear();

        {
            self.compiled_interact_outcome_seqs.clear();
            self.last_world_id = None;
            self.surface_ready = false;
            self.stop_rx = None;
            self.after_stop = AfterStop::Idle;
            self.setup_generation_base = None;
            self.surface_start = None;
        }
        self.watchdog.cancel_clear();
        self.want_run = false;
        self.pending_withdraw_x = None;
        self.pending_bank_op = None;
        self.work_epoch = self.work_epoch.wrapping_add(1);
        self.manual_route_run = None;
        self.manual_route_bank_fetch = None;
        self.state = RunState::Idle;
        self.surface_subject_generation = None;
        self.source_identity = None;
        self.runtime_generation = self
            .runtime_generation
            .wrapping_add(1)
            .max(self.control_generation);
        self.last_settings_fp = None;
        self.runtime_context.set_state(RuntimeRunState::Stopped);
    }

    /// Resolve Start/Stop without blocking. The slot thread and UI pump
    /// call this once per frame.
    fn observe_surface_lifecycle(&mut self) {
        if let Some(isolate) = self.surface.as_ref() {
            if !self.surface_ready {
                match isolate.poll_ready() {
                    SurfaceReady::Pending => {}
                    SurfaceReady::Ready => {
                        self.surface_ready = true;
                        self.setup_generation_base = None;
                        if self.state == RunState::Starting {
                            if self.want_run {
                                self.state = RunState::Running;
                                self.runtime_context.native_input().publish_live();
                            } else {
                                isolate.pause();
                                self.state = RunState::Paused;
                            }
                        }
                        if self.incarnation != 0 {
                            self.arm_seat(api::selected::RunKey {
                                slot: self.incarnation,
                                run: self.runtime_generation,
                                session: self.work_epoch,
                            });
                        }
                        self.settle_start(StartOutcome::Ready);
                    }
                    SurfaceReady::Failed(e) => {
                        let isolate = self
                            .surface
                            .take()
                            .expect("failed setup still owns isolate");
                        self.teardown_api(StopReason::Replaced);
                        let (tx, rx) = std::sync::mpsc::channel();
                        isolate.stop(tx);
                        self.stop_rx = Some(rx);
                        self.surface_ready = false;
                        self.state = RunState::Stopping;
                        self.after_stop = AfterStop::Fail(e);
                        self.want_run = false;
                    }
                }
            }
        }
        self.sync_runtime_state();
        let script_cut = self
            .surface
            .as_ref()
            .is_some_and(|surface| surface.take_script_cut());
        if script_cut {
            self.handle_script_cut(Instant::now());
        }
        let Some(rx) = self.stop_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(completion) => {
                if let Some(end) = completion.extension_end {
                    self.surface_terminal.get_or_insert_default().extension_end = Some(end);
                }
                self.pending_logs.extend(completion.logs);
                if let Some(failure) = completion.hook_failure {
                    let diagnostic =
                        format!("onStop failed ({}): {}", failure.code, failure.message);
                    self.pending_logs.push(diagnostic.clone());
                    self.last_error = Some(match self.last_error.take() {
                        Some(reason) => format!("{reason}\n{diagnostic}"),
                        None => diagnostic,
                    });
                }
                self.complete_stop();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => self.stop_rx = Some(rx),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.complete_stop(),
        }
    }

    fn handle_script_cut(&mut self, now: Instant) {
        self.cut_restart_times[self.cut_restart_next] = Some(now);
        self.cut_restart_next = (self.cut_restart_next + 1) % CUT_RESTART_LIMIT;
        let recent = self
            .cut_restart_times
            .iter()
            .flatten()
            .filter(|cut| now.saturating_duration_since(**cut) <= CUT_RESTART_WINDOW)
            .count();
        if recent >= CUT_RESTART_LIMIT {
            let error =
                "script stopped after 3 runaway JavaScript cuts within 5 minutes".to_string();
            self.pending_logs.push(error.clone());
            self.last_error = Some(error.clone());
            self.active_tick_error_generation = None;
            self.want_run = false;
            self.revoke_native_input();
            if !self.begin_surface_stop(AfterStop::CutLimit(error.clone())) {
                self.finish_cut_limit(error);
            }
            return;
        }
        if let Err(error) = self.apply_surface_restart(now) {
            self.pending_logs.push(error.clone());
            self.last_error = Some(error.clone());
            self.want_run = false;
            self.revoke_native_input();
            if !self.begin_surface_stop(AfterStop::CutLimit(error.clone())) {
                self.finish_cut_limit(error);
            }
        }
    }

    fn finish_cut_limit(&mut self, error: String) {
        if let Some(state) = &self.local_state {
            state.clear_operator_loadouts();
        }
        self.surface_start = None;
        self.source_identity = None;
        self.watchdog.cancel_clear();
        self.active_tick_error_generation = None;
        self.last_error = Some(error);
        self.want_run = false;
        self.state = RunState::Error;
        self.surface_subject_generation = None;
        self.sync_runtime_state();
        self.runtime_generation = self.runtime_generation.wrapping_add(1);
        self.last_settings_fp = None;
    }

    fn complete_stop(&mut self) {
        self.stop_rx = None;
        self.last_world_id = None;
        self.pending_withdraw_x = None;
        self.pending_bank_op = None;
        self.work_epoch = self.work_epoch.wrapping_add(1);
        self.manual_route_run = None;
        self.manual_route_bank_fetch = None;
        match std::mem::replace(&mut self.after_stop, AfterStop::Idle) {
            AfterStop::Idle => {
                if let Some(state) = &self.local_state {
                    state.clear_operator_loadouts();
                }
                self.teardown_compiled(StopReason::Operator);
                self.compiled_interacts.clear();
                self.compiled_interact_outcome_seqs.clear();
                self.watchdog.cancel_clear();
                self.want_run = false;
                self.state = RunState::Idle;
                self.surface_subject_generation = None;
                self.runtime_context.set_state(RuntimeRunState::Stopped);
            }
            AfterStop::Fail(e) => self.fail_setup(e),
            AfterStop::CutLimit(error) => self.finish_cut_limit(error),
            // The cooldown was stamped when the restart was decided.
            AfterStop::Restart => match self.surface_start.clone() {
                Some(identity) => {
                    if let Err(e) = self.spawn_surface(identity, true) {
                        self.fail_setup(e.to_string());
                    }
                }
                None => self.fail_setup("watchdog restart: no retained identity".into()),
            },
            AfterStop::Start => match self.surface_start.clone() {
                Some(identity) => {
                    if let Err(e) = self.spawn_surface(identity, false) {
                        self.fail_setup(e.to_string());
                    }
                }
                None => self.fail_setup("start: no retained identity".into()),
            },
        }
        self.sync_runtime_state();
    }

    /// A setup that never reached Ready: no runtime ran, so the slot goes
    /// back to Idle with the diagnostic Start used to return, and the
    /// generation that setup took is given back.
    fn fail_setup(&mut self, e: String) {
        if let Some(state) = &self.local_state {
            state.clear_operator_loadouts();
        }
        self.last_error = Some(e.clone());
        self.active_tick_error_generation = None;
        self.pending_logs.push(e.clone());
        self.surface_start = None;
        self.source_identity = None;
        if let Some(base) = self.setup_generation_base.take() {
            self.runtime_generation = base;
        }
        self.watchdog.cancel_clear();
        self.last_settings_fp = None;
        self.want_run = false;
        self.state = RunState::Idle;
        self.surface_subject_generation = None;
        self.runtime_context.set_state(RuntimeRunState::Idle);
        self.settle_start(StartOutcome::Failed(e));
    }

    /// Operator Pause: `want_run` stays false (survives login) until
    /// Resume. Instance kept. The host ends the script's route and carries
    /// it to Resume; a watchdog recovery walk is re-armed on Resume instead
    /// ([`ProgressWatchdog::defer_recovery`]).
    pub fn pause(&mut self) {
        self.guardian_revoke(FightCancel::Paused);
        self.want_run = false;
        self.evidence_wait_run = None;
        self.native_runtime.clear_note_progress();
        self.native_runtime
            .observe_eligibility(Instant::now(), false);
        self.revoke_native_input();
        self.interrupt_compiled(Interrupt::Pause);

        self.interrupt_api(Interrupt::Pause);
        if let Some(pending) = &mut self.pending_withdraw_x {
            pending.freeze();
        }
        if let Some(pending) = &mut self.pending_bank_op {
            pending.freeze();
        }
        if self.has_instance() && matches!(self.state, RunState::Running | RunState::Starting) {
            if let Some(isolate) = &self.surface {
                isolate.pause();
            }
            {
                // A recovery walk is resumed with the script, not dropped.
                let _ = self.watchdog.defer_recovery();
                let _ = self.watchdog.set_frozen(true, Instant::now());
            }
            self.state = RunState::Paused;
            self.sync_runtime_state();
        }
    }

    /// Operator Resume: `want_run` back on. Assumes the client is up; the
    /// next `on_is_up(false)` re-gates if it is not. No-op when there is
    /// no instance or the slot errored.
    pub fn resume(&mut self) {
        if self.state == RunState::Error {
            return;
        }
        self.native_runtime.consume_manual_takeover();

        self.interrupt_compiled(Interrupt::Resume);

        self.interrupt_api(Interrupt::Resume);
        if self.state == RunState::Error {
            return;
        }
        self.want_run = true;
        if let Some(pending) = &mut self.pending_withdraw_x {
            pending.resume();
        }
        if let Some(pending) = &mut self.pending_bank_op {
            pending.resume();
        }
        if self.has_instance() && self.state == RunState::Paused {
            if let Some(isolate) = &self.surface {
                isolate.resume();
            }
            {
                let _ = self.watchdog.set_frozen(false, Instant::now());
            }
            self.state = if self.surface.is_some() && !self.surface_ready {
                RunState::Starting
            } else {
                RunState::Running
            };
            self.runtime_context.native_input().resume();
        }
        self.sync_runtime_state();
    }
    /// Deliver one client-loop frame to a live surface. This is independent
    /// of game ticks and remains gated by the slot-owned lifecycle.
    pub fn on_client_frame(&mut self) -> bool {
        self.begin_client_frame()
            .is_some_and(|dispatch| dispatch.wait_for_ack())
    }
    /// Queue a live surface's client frame without waiting for its isolate.
    /// The caller must release the slot lock before waiting on the returned
    /// dispatch.
    pub fn begin_client_frame(&mut self) -> Option<Arc<dyn crate::surface::ClientFrameDispatch>> {
        if !matches!(
            self.state,
            RunState::Starting | RunState::Running | RunState::Paused
        ) {
            return None;
        }
        self.surface
            .as_deref_mut()
            .and_then(SurfaceRun::begin_client_frame)
    }
    /// Whether the current surface has requested projection locs.
    pub fn loc_projection_wanted(&self) -> bool {
        matches!(
            self.state,
            RunState::Starting | RunState::Running | RunState::Paused
        ) && self
            .surface
            .as_deref()
            .is_some_and(SurfaceRun::loc_projection_wanted)
    }

    /// Operator Stop. JavaScript retires asynchronously on its reaper; Luau
    /// runs its bounded onStop hook on this caller before the receipt is read.
    /// Compiled teardown also runs here.
    pub fn stop(&mut self) {
        if let Some(run) = self.compiled.as_ref() {
            match catch_unwind(AssertUnwindSafe(|| run.script.prayer_cleanup())) {
                Ok(owned) => self.stop_prayer_cleanup.merge(owned),
                Err(payload) => {
                    self.pending_logs.push(format!(
                        "prayer cleanup snapshot panic: {}",
                        panic_message(&payload)
                    ));
                }
            }
        }
        self.stop_with_reason(StopReason::Operator, "operator stop");
    }

    /// Stop exactly the expected execution with the ordinary slot Stop.
    pub fn stop_expected_execution(
        &mut self,
        expected: &SlotExecutionRef,
        authorization: StopAuthorization,
    ) -> Result<RetirementTicket, ExpectedStopError> {
        if self.surface_subject().as_ref() != Some(expected) {
            return Err(ExpectedStopError::SubjectChanged);
        }
        let owned_execution =
            self.has_instance() || self.preparing.is_some() || self.pending_start.is_some();
        if self
            .surface_terminal
            .as_deref()
            .is_some_and(|record| record.ticket.is_some())
            || !owned_execution
            || !matches!(
                self.state,
                RunState::Starting | RunState::Running | RunState::Paused
            )
        {
            return Err(ExpectedStopError::StopNotAdmitted);
        }
        self.stop();
        let ticket = RetirementTicket {
            execution: *expected,
            authorization,
            after_generation: self.runtime_generation,
        };
        self.surface_terminal.get_or_insert_default().ticket = Some(ticket);
        self.observe_surface_lifecycle();
        Ok(ticket)
    }

    /// Transfer only accepted Combat raises to the ordinary host off-click pump.
    pub fn take_stop_prayer_cleanup(&mut self) -> crate::combat::RaisedPrayers {
        std::mem::take(&mut self.stop_prayer_cleanup)
    }

    /// Retire a removed slot, distinct from the operator's Stop command.
    pub fn stop_removed(&mut self) {
        self.stop_with_reason(StopReason::Removed, "removed");
    }

    fn stop_with_reason(&mut self, reason: StopReason, message: &'static str) {
        match reason {
            StopReason::Operator => self.guardian_revoke(FightCancel::Stopped),
            StopReason::Removed => self.guardian_revoke(FightCancel::SessionEnded),
            StopReason::Replaced => self.guardian_revoke(FightCancel::Replaced),
            StopReason::Error => self.guardian_revoke(FightCancel::CardFailed),
            StopReason::Completed => {}
        }
        self.terminal_native_status = None;
        let native = self.compiled.is_some()
            || self.preparing.is_some()
            || self
                .pending_start
                .as_ref()
                .is_some_and(|pending| pending.compiled.is_some());
        if native {
            self.lifecycle_receipt = Some(ScriptLifecycleReceipt {
                runtime_generation: self.control_generation.max(self.runtime_generation),
                state: ScriptTerminalState::Cancelled,
                tick: self.ticks,
                reason: message.into(),
            });
        }
        self.control_generation = self.control_generation.saturating_add(1);
        self.manual_route_run = None;
        self.manual_route_bank_fetch = None;
        self.preparing = None;
        self.pending_start = None;
        if let Some(state) = &self.local_state {
            state.clear_operator_loadouts();
        }
        self.pending_compiled_restart = false;
        self.held_walk_terminals.clear();
        if let Some(mut seat) = self.seat.take() {
            seat.stop();
        }
        self.seat_fence.revoke();
        self.seat_compiled_owner = None;
        self.seat_delivery.clear();
        self.seat_native_delivery.clear();
        self.seat_interact_delivery.clear();
        self.held_aborts.clear();
        self.clear_held_policy();
        self.seat_lifecycle.clear();
        self.held_channel_refusals.clear();
        self.teardown_api(reason);
        self.bank_runtime_boundary();
        self.bank_preferences = Default::default();
        self.shop_runtime_boundary();
        self.native_runtime.revoke();
        self.evidence_wait_run = None;
        self.retained = None;
        self.revoke_native_input();
        // The compiled clue machine's abort belongs to the pump thread (its
        // runtime is thread-local, and Stop may arrive on the control thread):
        // mark it here, and `sync_compiled_clue` applies it on the slot's next
        // observed frame. A Load slot's isolate thread owns that machine.
        // Stop is a fresh task instance — the machine's step, its strip list
        // and its abandon latch all start over — which is the marker
        // `reset_session_work` must not make: that one is a connection
        // boundary and drops the step alone.
        if !self.surface_active() && self.state != RunState::Stopping {
            self.card_stop_owed = true;
            self.card_abort_owed = false;
        }
        // A failed setup already ends Idle with its diagnostic; a Stop
        // during its reap must not turn that into a silent cancel.
        if self.state == RunState::Stopping && matches!(self.after_stop, AfterStop::Fail(_)) {
            return;
        }
        self.last_error = None;
        self.teardown_compiled(reason);

        self.active_tick_error_generation = None;
        // A Start that has not reached Ready never ran: nothing to commit.
        self.settle_start(StartOutcome::Cancelled);

        if self.state == RunState::Stopping {
            // Already reaping: a queued Start or a watchdog restart after
            // it is dropped, and the reap ends Idle.
            self.after_stop = AfterStop::Idle;
            self.setup_generation_base = None;
            self.want_run = false;
            self.surface_start = None;
            self.source_identity = None;
            self.runtime_generation = self.runtime_generation.wrapping_add(1);
            self.watchdog.cancel_clear();
            self.last_settings_fp = None;
            return;
        }

        if self.begin_surface_stop(AfterStop::Idle) {
            self.want_run = false;
            return;
        }
        self.finish_idle_stop();
    }

    /// Recompute the gate from client presence. With an instance, the slot
    /// is Running only when `up && want_run`; every other combination is
    /// Paused. Without an instance the state is untouched (Idle, or Error
    /// after a panic — `is_up` must not resurrect or wipe an error).
    pub fn on_is_up(&mut self, up: bool) {
        if !up {
            self.evidence_wait_run = None;
            self.native_runtime.clear_note_progress();
            self.runtime_context.native_input().sync_live(false);

            self.discard_mouse_interacts();
            if self.pending_withdraw_x.is_some() {
                self.complete_withdraw_x(false);
            }
            if self.pending_bank_op.is_some() {
                self.complete_bank_op(false);
            }
            self.work_epoch = self.work_epoch.wrapping_add(1);
        }
        if !self.has_instance() {
            return;
        }
        if matches!(self.state, RunState::Starting | RunState::Stopping) {
            return;
        }
        self.state = if up && self.want_run {
            RunState::Running
        } else {
            RunState::Paused
        };
        self.sync_runtime_state();
    }

    /// Re-gate a started script and invalidate deferred actions and snapshot
    /// deltas at a deliberate connection boundary (operator logout, Stop, or
    /// removal): a Load script's in-flight machine rows and task runtimes end.
    /// Operator run intent is retained.
    pub fn reset_session_work(&mut self) {
        self.session_boundary(false);
    }

    /// The connection dropped unexpectedly: as
    /// [`SlotScript::reset_session_work`], except that a Load script's work
    /// is held whole for the next session, whether automatic relog proceeds
    /// or a repeat guard waits for explicit Log in
    /// ([`SurfaceRun::reconnect_session_work`]); a compiled script's live
    /// step still ends. Returns whether the host should re-arm, on the new
    /// session, the script walk it was following: the script's work was held
    /// and the walk is not the watchdog's own recovery walk, which the
    /// boundary ends.
    pub fn reconnect_session_work(&mut self) -> bool {
        self.session_boundary(true)
    }

    fn session_boundary(&mut self, reconnect: bool) -> bool {
        self.guardian_revoke(FightCancel::SessionEnded);
        self.native_runtime.revoke();
        self.evidence_wait_run = None;
        self.native_runtime
            .observe_eligibility(Instant::now(), false);
        self.manual_route_run = None;
        self.manual_route_bank_fetch = None;
        self.on_is_up(false);

        let discarded_walks = if reconnect {
            let seat_walks = self
                .seat
                .as_ref()
                .into_iter()
                .flat_map(|seat| seat.undelivered_walk_ids().map(|id| id.get()));
            let delivered_walks = self
                .seat_interact_delivery
                .iter()
                .filter_map(|queued| seat_walk_id(&queued.req, None).map(|id| id.get()));
            let mut ids = Vec::with_capacity(api::script_contract::MAX_WALK_RELEASES);
            for id in seat_walks.chain(delivered_walks) {
                if ids.len() == api::script_contract::MAX_WALK_RELEASES {
                    break;
                }
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            ids
        } else {
            Vec::new()
        };
        // The same run continues in a new session: evidence, owners and
        // receipts stamped before the boundary cannot meet a fence after it.
        if let Some(run) = self.compiled.as_mut() {
            run.rekey_session(self.work_epoch);
        }
        if let Some(seat) = &mut self.seat {
            if reconnect {
                seat.reconnect(self.work_epoch);
            } else {
                let mut run = seat.run();
                run.session = self.work_epoch;
                seat.reset(run);
                self.seat_compiled_owner = None;
            }
        }
        if reconnect {
            self.discard_seat_gameplay_delivery();
        } else {
            self.seat_delivery.clear();
            self.seat_native_delivery.clear();
            self.seat_interact_delivery.clear();
            self.held_aborts.clear();
            self.clear_held_policy();
        }
        self.seat_lifecycle.clear();
        self.held_channel_refusals.clear();
        self.seat_fence.revoke();
        self.api_session_boundary(reconnect);
        self.bank_session_boundary(reconnect);
        self.update_bank_preferences(Default::default());
        self.shop_session_boundary(reconnect);
        if !self.surface_active() {
            // As with Stop, registered hooks run on the pump thread.
            // A connection boundary aborts live work but retains session
            // state. It does not request a whole-card instance reset.
            self.card_abort_owed = true;
        }

        let execution = ExecutionId::first(api::selected::RunKey {
            slot: self.incarnation,
            run: self.runtime_generation,
            session: self.work_epoch,
        });
        let carried_error = self.active_tick_error_generation.is_some();
        let held = reconnect && self.surface.is_some();
        if let Some(isolate) = &mut self.surface {
            let generation = if held {
                isolate.reconnect_session_work(Some(execution))
            } else {
                isolate.reset_session_work(Some(execution))
            };
            if held {
                for token in &discarded_walks {
                    isolate.rearm_host_discarded_walk(*token);
                }
            }
            self.active_tick_error_generation = carried_error.then_some(generation);
        } else {
            self.active_tick_error_generation = None;
        }
        self.last_world_id = None;
        self.reach_cache.clear();

        let abort = self.watchdog.abort_owned_recovery();
        let _ = self.watchdog.on_session_reset(Instant::now());
        held && abort != WatchdogAction::AbortWalk
    }

    /// Deliver one broker event batch to the current surface.
    /// Generation/lifecycle fencing is performed by the Play broker before
    /// this crossing; a compiled card has no BroadcastChannel surface.
    pub fn post_channel_events(&mut self, events: &[crate::interact::InteractReq]) -> bool {
        self.surface
            .as_ref()
            .is_some_and(|surface| surface.post_channel_events(events))
    }

    /// Post the merged operator settings bag to the active script surface.
    pub fn post_settings_bag(&mut self, bag: &serde_json::Map<String, serde_json::Value>) {
        if self.surface.is_none() {
            return;
        }
        let fp = settings_fp(bag);
        if self.last_settings_fp.as_deref() == Some(fp.as_str()) {
            return;
        }
        if let Some(isolate) = &self.surface {
            if self
                .surface_start
                .as_ref()
                .is_some_and(|start| start.card.kind() == SurfaceKind::Js)
            {
                isolate.post_settings_bag(&bank_seat::bank_run_settings(
                    Some(bag),
                    self.bank_preferences,
                ));
            } else {
                isolate.post_settings_bag(bag);
            }
        }
        if let Some(identity) = &mut self.surface_start {
            identity.settings_bag = Some(Arc::new(bag.clone()));
        }
        self.last_settings_fp = Some(fp);
    }

    /// Deliver settings only when identity and runtime generation match.
    /// Returns false when the edit is stale or the bag is unchanged.
    pub fn post_settings_bag_fenced(
        &mut self,
        bag: &serde_json::Map<String, serde_json::Value>,
        identity: &str,
        generation: u64,
    ) -> bool {
        if self.source_identity.as_deref() != Some(identity) {
            return false;
        }
        if self.runtime_generation != generation {
            return false;
        }
        let fp = settings_fp(bag);
        if self.last_settings_fp.as_deref() == Some(fp.as_str()) {
            return false;
        }
        if self.state == RunState::Stopping {
            if !matches!(self.after_stop, AfterStop::Start | AfterStop::Restart) {
                return false;
            }
            let Some(load_identity) = &mut self.surface_start else {
                return false;
            };
            load_identity.settings_bag = Some(Arc::new(bag.clone()));
            self.last_settings_fp = Some(fp);
            return true;
        }
        match self.state {
            RunState::Running | RunState::Paused | RunState::Starting => {}
            _ => return false,
        }
        if self.surface.is_none() {
            return false;
        }
        self.post_settings_bag(bag);
        true
    }

    pub fn attach_source_identity(&mut self, key: impl Into<String>) {
        self.source_identity = Some(key.into());
        self.runtime_context
            .set_source_identity(self.source_identity.clone());
    }

    pub fn source_identity(&self) -> Option<&str> {
        self.source_identity.as_deref()
    }

    pub fn runtime_generation(&self) -> u64 {
        self.runtime_generation
    }

    pub fn native_input(&self) -> Arc<NativeInputAuthority> {
        Arc::clone(self.runtime_context.native_input())
    }

    /// Selected-revision facts pinned by a compiled run or a live Load seat.
    pub fn compiled_game_data(&self) -> Option<Arc<api::game_data::SelectedGameData>> {
        let selected = self.compiled.as_ref().map(|run| Arc::clone(&run.selected));

        let selected = selected.or_else(|| self.api_game_data()).or_else(|| {
            self.surface_start
                .as_ref()
                .and_then(|identity| identity.game_data.as_ref())
                .map(Arc::clone)
        });
        selected
    }

    /// Permit the ordinary-fishing-type exception only for this active built-in run.
    /// This does not grant packet authority or permission to any surface/API seat.
    pub fn is_builtin_gatherer_run(&self, run: api::selected::RunKey) -> bool {
        self.state == RunState::Running
            && self.compiled.as_ref().is_some_and(|compiled| {
                compiled.run == run && compiled.config.card() == crate::CompiledId("Gatherer")
            })
    }

    /// Apply registered card lifecycle hooks on the owning slot thread.
    /// Owed Stop or session-reset work runs even without an active card.
    /// Surface runs own their lifecycle hooks on their runtime thread.
    pub fn sync_compiled_clue(&mut self, held: bool) {
        let now = std::time::Instant::now();
        // The safety lease uses wall time even when no script tick is eligible.
        let _ = self.native_quiet_read(now);
        // Pause, hold, not-ready, recovery hold and Blocked freeze the clock.
        let eligible = self.dispatch_open() && !held;
        self.native_runtime.observe_eligibility(now, eligible);
        if self.surface_active() {
            return;
        }
        let stop_owed = std::mem::take(&mut self.card_stop_owed);
        let abort_owed = std::mem::take(&mut self.card_abort_owed);
        for card in crate::registry::frame_cards(&mut self.card_registry) {
            let Some(hooks) = card.lifecycle else {
                continue;
            };
            if stop_owed {
                (hooks.on_stop)();
            } else if abort_owed {
                (hooks.on_reset)();
            }
            if self.compiled.is_none() {
                continue;
            }
            if self.state == RunState::Running && self.want_run {
                (hooks.on_resume)();
            } else {
                (hooks.on_pause)();
            }
            (hooks.on_hold)(held);
        }
    }

    /// Share the host SlotInput authority. Call on spawn before Start.
    pub fn bind_native_input(&mut self, authority: Arc<NativeInputAuthority>) {
        if let Err(authority) = self.runtime_context.bind_native_input(authority) {
            if Arc::ptr_eq(self.runtime_context.native_input(), &authority) {
                return;
            }
            let snapshot = self.runtime_context.snapshot();
            self.runtime_context = Arc::new(ScriptRuntimeContext::with_snapshot_and_native_input(
                snapshot, authority,
            ));
        }
    }

    /// Bind the server profile's world type (members or free-to-play). Call on
    /// spawn before Start; a slot with no profile keeps `Unknown`.
    pub fn bind_world_members(&mut self, world_members: api::selected::Truth) {
        self.world_members = world_members;
    }

    /// The world type bound by [`SlotScript::bind_world_members`].
    pub fn world_members(&self) -> api::selected::Truth {
        self.world_members
    }

    fn revoke_native_input(&mut self) {
        self.runtime_context.native_input().revoke();

        self.discard_mouse_interacts();
    }

    fn discard_mouse_interacts(&self) {
        if let Some(isolate) = &self.surface {
            isolate.discard_mouse_interacts();
        }
    }

    /// Whether the script may dispatch: Running by operator intent, without
    /// a watchdog recovery hold or a terminal failure. A supply park has no
    /// failure and retains the evidence-idle protocol.
    fn dispatch_open(&self) -> bool {
        let blocked = self
            .compiled
            .as_ref()
            .and_then(|run| run.output.status.as_deref())
            .is_some_and(|status| {
                status.phase == crate::native::NativePhase::Blocked && status.failure.is_some()
            });
        self.state == RunState::Running
            && self.want_run
            && self.has_instance()
            && !self.watchdog.holds_script_actions()
            && !blocked
            && !self
                .quest_pairs
                .as_ref()
                .zip(self.native_run())
                .is_some_and(|(pairs, run)| pairs.held(run))
    }
    fn foreground_action_active(&self) -> bool {
        if !self.compiled_interacts.is_empty() || !self.seat_interact_delivery.is_empty() {
            return true;
        }
        !self.seat_delivery.is_empty()
            || !self.seat_native_delivery.is_empty()
            || self.native_runtime.ledger.as_ref().is_some_and(|ledger| {
                !ledger.outbox.is_empty() || ledger.owner.as_ref().is_some_and(|owner| owner.live())
            })
    }

    pub fn sync_native_input_gate(&self) {
        let live = self.dispatch_open();
        self.runtime_context.native_input().sync_live(live);
        if !live {
            self.discard_mouse_interacts();
        }
    }

    pub fn post_loadouts(&mut self, loadouts: &[api::loadout::Loadout]) {
        if let Some(isolate) = &self.surface {
            isolate.post_loadouts(loadouts);
        }
        if let Some(identity) = &mut self.surface_start {
            identity.loadouts = Arc::from(loadouts.to_vec());
        }
    }

    /// Validate the saved loadout selection before starting the surface.
    pub fn start_surface_with_settings(
        &mut self,
        start: SurfaceStart,
    ) -> Result<(), StartLoadError> {
        self.start_surface_with_loadout_policy(start, false)
    }

    /// Start a compat JS surface with its blank default treated as no
    /// selection when the operator has no saved loadout rows.
    pub fn start_compat_surface_with_settings(
        &mut self,
        start: SurfaceStart,
    ) -> Result<(), StartLoadError> {
        self.start_surface_with_loadout_policy(start, true)
    }

    /// Admit a compat Start now and poll its durable loadouts on later turns.
    pub fn start_compat_surface_with_loadout_readback(
        &mut self,
        start: SurfaceStart,
        source: Box<dyn crate::loadouts_store::StartLoadouts>,
    ) -> Result<(), StartLoadError> {
        if self.pending_start.is_some() {
            return Err(StartLoadError::Refused(
                "script already active: stop it first".into(),
            ));
        }
        let identity = self.next_surface_start_identity()?;
        self.pending_start = Some(Box::new(PendingStart {
            compiled: None,
            loadouts: Some(PendingLoadouts {
                execution: SlotExecutionRef {
                    slot_incarnation: identity.slot_incarnation,
                    runtime_generation: identity.run_key,
                    start_serial: identity.start_serial,
                },
                source,
            }),
        }));
        if let Err(error) = self.start_surface(start) {
            self.pending_start = None;
            return Err(error);
        }
        if let Some(state) = &self.local_state {
            state.clear_operator_loadouts();
        }
        Ok(())
    }

    fn poll_loadouts(&mut self) {
        let Some(mut pending) = self
            .pending_start
            .as_mut()
            .and_then(|start| start.loadouts.take())
        else {
            return;
        };
        if self.surface_subject() != Some(pending.execution) {
            self.pending_start = None;
            return;
        }
        if self.state == RunState::Stopping {
            self.pending_start.as_mut().expect("pending Start").loadouts = Some(pending);
            return;
        }
        let Some(result) = pending.source.poll() else {
            self.pending_start.as_mut().expect("pending Start").loadouts = Some(pending);
            return;
        };
        if let Some(native) = self
            .pending_start
            .as_ref()
            .and_then(|start| start.compiled.as_ref())
        {
            let validated = match result {
                Ok(rows) => {
                    let wanted = native
                        .bag
                        .get("loadout")
                        .map(|value| value.as_str().unwrap_or(""));
                    let validated =
                        crate::loadouts_store::resolve_script_loadout_setting(rows.rows(), wanted)
                            .map(|_| ())
                            .map_err(|error| error.to_string());
                    if validated.is_ok() {
                        if let Some(state) = &self.local_state {
                            state.pin_operator_loadouts(rows);
                        }
                    }
                    validated
                }
                Err(error) if native.bag.contains_key("loadout") => Err(error),
                Err(error) => {
                    self.pending_logs.push(format!(
                        "{error}; the compiled Start continues without fresh loadouts"
                    ));
                    Ok(())
                }
            };
            if let Err(error) = validated {
                self.pending_start = None;
                self.last_error = Some(error.clone());
                self.want_run = false;
                self.state = RunState::Idle;
                self.surface_subject_generation = None;
                self.settle_start(StartOutcome::Rejected(
                    crate::native::StartError::Unavailable(error.into()),
                ));
            }
            return;
        }
        self.pending_start = None;
        let result = result.and_then(|rows| {
            let start = self
                .surface_start
                .as_mut()
                .ok_or("Start has no retained surface")?;
            let wanted = start
                .settings_bag
                .as_ref()
                .and_then(|bag| bag.get("loadout").map(|value| value.as_str().unwrap_or("")));
            crate::loadouts_store::resolve_compat_script_loadout_setting(rows.rows(), wanted)
                .map_err(|error| error.to_string())?;
            start.loadouts = rows.shared();
            if let Some(state) = &self.local_state {
                state.pin_operator_loadouts(rows);
            }
            Ok(())
        });
        if let Err(error) = result {
            self.fail_setup(error);
        } else if let Some(start) = self.surface_start.take() {
            if let Err(error) = self.spawn_surface(start, false) {
                self.fail_setup(error.to_string());
            }
        }
    }

    fn start_surface_with_loadout_policy(
        &mut self,
        start: SurfaceStart,
        compat_js: bool,
    ) -> Result<(), StartLoadError> {
        if let Some(bag) = start.settings_bag.as_deref() {
            let wanted = match bag.get("loadout") {
                None => None,
                Some(value) => Some(value.as_str().unwrap_or("")),
            };
            let resolved = if compat_js {
                crate::loadouts_store::resolve_compat_script_loadout_setting(
                    &start.loadouts,
                    wanted,
                )
            } else {
                crate::loadouts_store::resolve_script_loadout_setting(&start.loadouts, wanted)
            };
            resolved.map(|_| ()).map_err(|error| match error {
                error @ crate::loadouts_store::LoadoutResolutionError::NoLoadouts { .. } => {
                    StartLoadError::NoLoadouts(error.to_string())
                }
                other => StartLoadError::Refused(other.to_string()),
            })?;
        }
        self.start_surface(start)
    }

    /// The host uses the same surface selector at every dispatch site.
    pub fn surface_input_delivery(&self) -> InputDelivery {
        self.surface
            .as_ref()
            .map_or(InputDelivery::Posted, |surface| surface.input_delivery())
    }

    /// Complete borrowed host facts with the slot's owned family and seat
    /// pages, then deliver while the local page arrays are still alive.
    fn with_native_page<T>(
        sources: SlotPageSources<'_>,
        native: &crate::native::snapshot_source::NativeFactsInput<'_>,
        deliver: impl FnOnce(crate::native::snapshot_source::NativeFactsInput<'_>) -> T,
    ) -> T {
        let SlotPageSources {
            seat,
            api,
            bank,
            shop,
            compiled,
            seat_compiled_owner,
        } = sources;
        // Reborrow the copied facts at this call's scope, which also owns
        // the seat detail and result arrays appended below.
        let mut native = crate::native::snapshot_source::NativeFactsInput { ..*native };
        native.api_gather = api.and_then(|seat| seat.page.as_deref());
        native.api_gather_outcome = api.and_then(|seat| seat.terminal.as_ref());
        native.api_combat = api.and_then(|seat| seat.combat_page.as_deref());
        native.api_combat_outcome = api.and_then(|seat| seat.combat_terminal.as_ref());
        native.api_progress = api.and_then(|seat| seat.progress_page.as_ref());
        let details = seat.map(|seat| seat_live_details(seat, api, compiled, seat_compiled_owner));
        let mut result_values = [crate::native::seat_rows::SeatResultValue {
            id: RequestId::isolate(1).expect("isolate namespace"),
            value: &[],
        }; api::script_contract::MAX_RESULTS];
        let mut result_values_len = bank.map_or(0, |bank| bank.result_values(&mut result_values));
        if let (Some(api), Some(seat)) = (api, seat) {
            result_values_len +=
                api.result_values(seat.results(), &mut result_values[result_values_len..]);
        }
        if let (Some(shop), Some(seat)) = (shop, seat) {
            result_values_len +=
                shop.result_values(seat.results(), &mut result_values[result_values_len..]);
        }
        if let (Some(seat), Some(details)) = (seat, details.as_ref()) {
            native.seat_page = Some(
                crate::native::seat_rows::SeatPageInput::new(
                    seat.live(),
                    seat.results(),
                    &details[..seat.live().len()],
                    seat.mirror_revokes_consumed(),
                )
                .expect("slot-owned seat page invariant")
                .with_result_values(&result_values[..result_values_len])
                .expect("slot-owned result value invariant"),
            );
        }
        deliver(native)
    }

    /// Execute a borrowed wake with the prepared slot pages. The caller owns
    /// the one lifecycle gate and all ordinary seat work after this wake.
    fn dispatch_lent(
        &mut self,
        wake: SurfaceWake,
        ctx: &mut ScriptCtx<'_>,
        input: &crate::native::snapshot_source::SnapshotInput<'_>,
        native: &crate::native::snapshot_source::NativeFactsInput<'_>,
    ) -> LentOutcome {
        self.sync_runtime_state();
        let Some(surface) = self.surface.as_mut() else {
            return LentOutcome::Refused;
        };
        if surface.input_delivery() != InputDelivery::Lent {
            return LentOutcome::Refused;
        }
        let identity = self.runtime_context.native_input().lock().identity();
        let sources = SlotPageSources {
            seat: self.seat.as_deref(),
            api: self.api.as_deref(),
            bank: self.bank.as_deref(),
            shop: self.shop.as_deref(),
            compiled: self.compiled.as_deref(),
            seat_compiled_owner: self.seat_compiled_owner,
        };
        let outcome = Self::with_native_page(sources, native, |native| {
            surface.dispatch_lent(wake, ctx.tick, identity, input, native)
        });
        if let LentOutcome::Failed(failure) = &outcome {
            self.stop_blocked(failure.clone(), ctx.tick);
        }
        outcome
    }

    /// Prepare native pages and post one typed snapshot delta.
    pub fn post_snapshot_delta(
        &mut self,
        input: &crate::native::snapshot_source::SnapshotInput<'_>,
        native: crate::native::snapshot_source::NativeFactsInput<'_>,
        force_banks: bool,
    ) -> bool {
        self.sync_runtime_state();
        let Some(surface) = self.surface.as_mut() else {
            return false;
        };
        let sources = SlotPageSources {
            seat: self.seat.as_deref(),
            api: self.api.as_deref(),
            bank: self.bank.as_deref(),
            shop: self.shop.as_deref(),
            compiled: self.compiled.as_deref(),
            seat_compiled_owner: self.seat_compiled_owner,
        };
        Self::with_native_page(sources, &native, |native| {
            surface.post_snapshot_delta(input, native, force_banks)
        })
    }

    /// Prepare native pages and post one typed snapshot wake.
    pub fn post_snapshot_wake(
        &mut self,
        input: &crate::native::snapshot_source::SnapshotInput<'_>,
        native: crate::native::snapshot_source::NativeFactsInput<'_>,
        force_banks: bool,
        preserve_inv: bool,
    ) -> bool {
        let Some(surface) = self.surface.as_mut() else {
            return false;
        };
        let sources = SlotPageSources {
            seat: self.seat.as_deref(),
            api: self.api.as_deref(),
            bank: self.bank.as_deref(),
            shop: self.shop.as_deref(),
            compiled: self.compiled.as_deref(),
            seat_compiled_owner: self.seat_compiled_owner,
        };
        Self::with_native_page(sources, &native, |native| {
            surface.post_snapshot_wake(input, native, force_banks, preserve_inv)
        })
    }

    /// Last accepted snapshot identities, used to detect host completions
    /// without retaining another per-slot generation table.
    pub fn posted_snapshot_facts(&self) -> Option<PostedSnapshotFacts> {
        self.surface
            .as_ref()
            .and_then(|surface| surface.posted_snapshot_facts())
    }

    /// The `NavWorld` identity the packed banks were posted against
    /// (`None` before the first post / after a Start). A world rebuild
    /// changes the identity, forcing the banks table onto the next post.
    pub fn last_world_id(&self) -> Option<usize> {
        self.last_world_id
    }

    /// Store the `NavWorld` identity the packed banks were just posted
    /// against.
    pub fn store_last_world_id(&mut self, id: Option<usize>) {
        self.last_world_id = id;
    }

    pub fn reach_pack_cache(&mut self) -> &mut api::query::ReachPackCache {
        &mut self.reach_cache
    }

    pub fn native_quiet_read(
        &mut self,
        now: std::time::Instant,
    ) -> Option<crate::native::QuietReadOwner> {
        self.native_runtime.ledger.as_mut()?.quiet_read(now)
    }

    /// Whether a native or compatibility journal currently owns the hidden
    /// paint lease. Both paths are wall-clock revalidated on every read. The
    /// native read hides the page for at most its 10 s paint cap from the
    /// begin, however long its hold lasts.
    pub fn journal_paint_hidden(&mut self, now: std::time::Instant) -> bool {
        if self
            .native_runtime
            .ledger
            .as_mut()
            .is_some_and(|ledger| ledger.quiet_paint_hidden(now))
        {
            return true;
        }
        {
            self.surface
                .as_ref()
                .is_some_and(|surface| surface.journal_paint_hidden(now))
        }
    }

    /// The script's own wait for the result of its own interaction, read once
    /// per host frame with that frame's observed game tick. While it is
    /// `Some`, the host holds its auto-run press. The key changes with each
    /// new wait. Three owner-fenced leases count: a native modal wait
    /// (`Dialogue`), the native quiet read (the journal machine, from before
    /// its click to its observed close) and the compatibility journal. Stop,
    /// replacement and a session boundary revoke the native leases. The
    /// native quiet read also ends at its own 10 s wall bound, from its begin
    /// and renewed at each window its owner arms (its click, its capture, its
    /// close); the compatibility journal's hold ends at its own 10 s wall
    /// bound from its begin, renewed at its click.
    ///
    /// Each wait carries the deadline its owner enforces itself, as an
    /// observed tick, in the owner's own clock at this sample. A native
    /// active-clock bound is read against the runtime's active clock at
    /// `now`, which Pause, hold, not-ready and Blocked stop: it is not due
    /// until that clock reaches it, and the first sample that sees it reached
    /// fixes the deadline at that tick. A wall bound is not due until it has
    /// passed.
    pub fn script_interaction_wait(
        &mut self,
        now: std::time::Instant,
        tick: u64,
    ) -> Option<InteractionWait> {
        // Modal-wait lease numbers and request ids are separate sequences that
        // count up from one; the tag keeps their keys apart. Compatibility
        // journal keys have the top bit.
        const MODAL_WAIT_KEY_TAG: u64 = 1 << 62;
        const COMPAT_JOURNAL_KEY_TAG: u64 = 1 << 63;
        if let Some((lease, deadline_tick)) = self.native_runtime.modal_wait_tick(now, tick) {
            return Some(InteractionWait {
                key: lease.get() | MODAL_WAIT_KEY_TAG,
                deadline_tick,
            });
        }
        if let Some((quiet, deadline_tick)) = self.native_runtime.quiet_read_wait(now, tick) {
            return Some(InteractionWait {
                key: quiet.request_id.get(),
                deadline_tick,
            });
        }
        let journal = self.surface.as_ref()?.journal_wait(now)?;
        // The read's transaction identity: the token counts every begin of the
        // run and the generation every work reset, so the next read (even one
        // that begins before any free sample) has a new key.
        Some(InteractionWait {
            key: COMPAT_JOURNAL_KEY_TAG
                | (((journal.generation << 32) ^ journal.token) & !COMPAT_JOURNAL_KEY_TAG),
            deadline_tick: crate::native::WaitDeadline::self_ending_tick(
                journal.deadline,
                now,
                tick,
            ),
        })
    }

    /// Live walk ownership, not a retained destination or reconnect carry.
    pub fn live_walking_operation(&self) -> bool {
        if self.native_runtime.ledger.as_ref().is_some_and(|ledger| {
            ledger
                .owner
                .as_ref()
                .is_some_and(|owner| owner.active_walk().is_some())
                && !ledger
                    .walk
                    .as_ref()
                    .is_some_and(|receipt| receipt.end == crate::native::WalkEnd::UserInput)
        }) {
            return true;
        }

        if let Some(isolate) = &self.surface {
            return isolate.live_walking_operation();
        }
        false
    }
    /// A live native ledger owner, including work that acts in place.
    pub fn live_native_owner(&self) -> bool {
        self.native_runtime
            .ledger
            .as_ref()
            .is_some_and(|ledger| ledger.owner.as_ref().is_some_and(|owner| owner.live()))
    }

    /// Live work a manual movement takes over: a walking operation, a live
    /// native ledger owner, or a Gather or Combat API session.
    pub fn manual_input_owner(&self) -> bool {
        if self.api_session_takes_manual_input() {
            return true;
        }
        self.live_walking_operation() || self.live_native_owner()
    }

    pub fn note_manual_walk_takeover(&mut self, intent_seq: u64, tick: u64) {
        // A deliberate takeover is gameplay progress, even if the human
        // clicked an unwalkable tile and no player-info movement follows.
        self.watchdog.stamp_gameplay(Instant::now());

        if let Some(isolate) = &self.surface {
            isolate.note_manual_walk_takeover(intent_seq);
        }

        self.api_user_input();
        let Some(ledger) = self.native_runtime.ledger.as_mut() else {
            return;
        };
        // A queued native walk has not reached NavBot yet; settle the same
        // owned request directly and leave its owner live to consume UserInput.
        if let Some(action) = ledger.outbox.iter().find(|action| {
            action.live() && matches!(action.effect, crate::native::HostEffect::Walk(_))
        }) {
            let request_id = action.request_id.get();
            ledger.walk = Some(crate::native::WalkReceipt {
                goal: None,
                request_id,
                evidence: api::quest_progress::EvidenceStamp {
                    run: action.run(),
                    tick,
                    sequence: tick,
                },
                end: crate::native::WalkEnd::UserInput,
                blocked: None,
                detail: None,
                refusal: None,
                assessment: None,
                escape: None,
                prereq_allow: Default::default(),
            });
            ledger
                .outbox
                .retain(|action| action.request_id.get() != request_id);
        }
    }

    /// Only observations update the walk stamp and its cancel reason. A
    /// matching physical terminal retires its seat walk-release slot once;
    /// guardian hold defers that edge.
    pub fn observe_walk_outcome(
        &mut self,
        seq: u64,
        cancel_reason: crate::native::WalkCancelReason,
        terminal: Option<SeatWalkTerminal>,
    ) -> bool {
        let changed = self.native_runtime.observed_walk_outcome.seq() != seq;
        self.native_runtime.observed_walk_outcome =
            crate::native::ledger::ObservedWalkOutcome::new(seq, cancel_reason);
        if changed {
            let id = match terminal {
                Some(SeatWalkTerminal::Native(raw)) => native_walk_id(raw.get()),
                Some(SeatWalkTerminal::Load(id)) => Some(id),
                None => None,
            };
            if let Some(id) = id {
                if self.guardian_held {
                    if !self.held_walk_terminals.contains(&id)
                        && self.held_walk_terminals.len() < api::script_contract::MAX_WALK_RELEASES
                    {
                        self.held_walk_terminals.push(id);
                    }
                } else if let Some(seat) = &mut self.seat {
                    seat.walk_terminal(id);
                }
            }
        }
        changed
    }

    fn capture_native_seat_rows(&mut self) {
        let Some(seat) = self.seat.as_mut() else {
            return;
        };
        let active_native_walk = self
            .native_runtime
            .ledger
            .as_ref()
            .and_then(|ledger| ledger.owner.as_ref())
            .and_then(|owner| owner.active_walk())
            .and_then(|request| native_walk_id(request.get()));
        seat.retire_inactive_native_walks(active_native_walk);

        let bank_owner = self.bank.as_ref().and_then(|bank| bank.action_owner);
        let owner = bank_owner
            .or(self.seat_compiled_owner)
            .or_else(|| seat.session());
        let source = owner.map_or(EmissionSource::Root, EmissionSource::Owner);
        let Some(ledger) = self.native_runtime.ledger.as_mut() else {
            return;
        };
        for action in ledger.outbox.drain(..) {
            if !action.live() {
                seat.count_dropped(1);
                continue;
            }
            let walk = match &action.effect {
                crate::native::HostEffect::Walk(_) => native_walk_id(action.request_id.get()),
                crate::native::HostEffect::Interaction(req) => seat_walk_id(req, owner),
                _ => None,
            };
            if matches!(&action.effect, crate::native::HostEffect::Walk(_)) && walk.is_none() {
                seat.count_dropped(1);
                continue;
            }
            let (class, release) = match &action.effect {
                crate::native::HostEffect::Interaction(
                    crate::interact::InteractReq::AbortWalk { request_id },
                ) => (
                    api::script_contract::EmissionClass::Release,
                    native_walk_id(*request_id)
                        .or(owner)
                        .map(api::script_contract::Release::AbortWalk),
                ),
                crate::native::HostEffect::Interaction(req) => seat_interact_class(req, owner),
                crate::native::HostEffect::Walk(_)
                | crate::native::HostEffect::BankPick(_)
                | crate::native::HostEffect::ServicePick(_)
                | crate::native::HostEffect::AssessWalk(_)
                | crate::native::HostEffect::ServerOrdered(_) => {
                    (api::script_contract::EmissionClass::Gameplay, None)
                }
            };
            let effect = SeatEffect::Native(action);
            let result = match walk {
                Some(id) => seat.push_walk(effect, source, id),
                None => seat.push(effect, class, source, release),
            };
            if let Err(error) = result {
                self.pending_logs
                    .push(format!("seat native emission refused: {error:?}"));
            }
        }
    }

    fn capture_compiled_seat_interacts(&mut self) {
        let Some(seat) = self.seat.as_mut() else {
            return;
        };
        let owner = self.seat_compiled_owner.or_else(|| seat.session());
        let source = owner.map_or(EmissionSource::Root, EmissionSource::Owner);
        let reqs = &mut self.compiled_interacts;
        let stamps = &mut self.compiled_interact_outcome_seqs;
        debug_assert_eq!(reqs.len(), stamps.len());
        for (req, observed_walk_outcome_seq) in reqs.drain(..).zip(stamps.drain(..)) {
            if matches!(&req, crate::interact::InteractReq::NoteProgress) {
                self.pending_logs
                    .push("seat compiled interaction refused: NoteProgress is host-owned".into());
                continue;
            }
            let (class, release) = seat_interact_class(&req, owner);
            let walk = seat_walk_id(&req, owner);
            let reserved_policy =
                matches!(req, crate::interact::InteractReq::RunPolicyOverride { .. });
            let effect = SeatEffect::Interact(crate::interact::QueuedInteract {
                req,
                observed_walk_outcome_seq,
            });
            let result = match walk {
                Some(id) if class == api::script_contract::EmissionClass::Gameplay => {
                    seat.push_walk(effect, source, id)
                }
                _ if reserved_policy => seat.push_policy(effect, source),
                _ => seat.push(effect, class, source, release),
            };
            if let Err(error) = result {
                self.pending_logs
                    .push(format!("seat compiled interaction refused: {error:?}"));
            }
        }
    }

    fn dispatch_seat_rows(&mut self) {
        let Some(seat) = self.seat.as_mut() else {
            return;
        };
        seat.take();
        seat.dispatch_into(&mut self.seat_delivery);
        let mut delivery = std::mem::take(&mut self.seat_delivery);
        for row in delivery.drain(..) {
            match row {
                SeatEffect::Native(action) => self.seat_native_delivery.push_back(action),

                SeatEffect::Interact(interact)
                    if matches!(
                        &interact.req,
                        crate::interact::InteractReq::NoteProgress
                            | crate::interact::InteractReq::LoopSettled
                            | crate::interact::InteractReq::WaitEnqueued
                            | crate::interact::InteractReq::WaitSettled
                            | crate::interact::InteractReq::RecoveryAnchor { .. }
                            | crate::interact::InteractReq::RecoveryAnchorNone
                    ) =>
                {
                    self.seat_lifecycle.push(interact.req);
                }

                SeatEffect::Interact(interact) => self.seat_interact_delivery.push(interact),
            }
        }
        if self.seat_delivery.is_empty() {
            self.seat_delivery = delivery;
        }
    }

    /// A row captured before ordinary Done retains its immutable lease until
    /// the host's final dispatch fence for this frame. Error/Stop never use
    /// this path; they revoke the owner and clear the seat.
    pub fn completed_seat_dispatch_open(&self) -> bool {
        self.state == RunState::Idle
            && !self.want_run
            && self.lifecycle_receipt.as_ref().is_some_and(|receipt| {
                receipt.runtime_generation == self.runtime_generation
                    && receipt.state == ScriptTerminalState::Completed
            })
            && self
                .native_runtime
                .ledger
                .as_ref()
                .and_then(|ledger| ledger.owner.as_ref())
                .is_some_and(|owner| owner.live())
    }

    /// Queued native work the host may dispatch now. Work queued before a
    /// watchdog recovery hold waits for it to end; Blocked revoked its work.
    pub fn has_native_actions(&self) -> bool {
        if let Some(seat) = &self.seat {
            let completed = self.completed_seat_dispatch_open();
            return completed
                || (self.dispatch_open()
                    && (!self.seat_native_delivery.is_empty() || seat.has_rows()));
        }
        self.native_runtime
            .ledger
            .as_ref()
            .is_some_and(|ledger| ledger.outbox.iter().any(|action| action.live()))
            && self.dispatch_open()
    }

    /// The host calls this only while holding the slot's final dispatch fence.
    /// Keep the bounded outbox's allocation for the next observed tick. A
    /// returned action leaves the slot's custody: the host dispatches it in
    /// this pass, so it is not dropped unsent.
    pub fn take_native_action(&mut self) -> Option<crate::native::HostAction> {
        if !self.dispatch_open() && !self.completed_seat_dispatch_open() {
            return None;
        }
        if self.seat.is_some() {
            let completed = self.completed_seat_dispatch_open();
            self.dispatch_seat_rows();
            while let Some(mut action) = self.seat_native_delivery.pop_front() {
                if action.live() {
                    action.release_custody();
                    return Some(action);
                }
                if let Some(seat) = &mut self.seat {
                    seat.count_dropped(1);
                }
            }
            if completed {
                self.native_runtime.revoke();
            }
            return None;
        }
        let ledger = self.native_runtime.ledger.as_mut()?;
        while !ledger.outbox.is_empty() {
            let mut action = ledger.outbox.remove(0);
            if action.live() {
                action.release_custody();
                return Some(action);
            }
        }
        None
    }

    /// Capture the effective grants before dispatching this native walk.
    pub fn capture_native_walk_prereq_allow(
        &mut self,
        authority: &crate::native::HostAuthority,
        allow: crate::native::PrereqAllow,
    ) -> bool {
        self.ledger_of(authority.run())
            .is_some_and(|ledger| ledger.capture_walk_prereq_allow(authority, allow))
    }

    /// Record the route follower's progress for this native walk: it started
    /// an enforced clock of at most `clock` observed ticks on host `tick`.
    pub fn post_native_walk_progress(
        &mut self,
        authority: &crate::native::HostAuthority,
        clock: u32,
        tick: u64,
    ) -> bool {
        let baseline = self.native_runtime.eligible_ticks.count_through(tick);
        self.ledger_of(authority.run())
            .is_some_and(|ledger| ledger.post_walk_progress(authority, baseline, clock))
    }

    pub fn complete_native_walk(
        &mut self,
        authority: &crate::native::HostAuthority,
        mut receipt: crate::native::WalkReceipt,
    ) {
        if !authority.live()
            || authority.request_id().get() != receipt.request_id
            || authority.run() != receipt.evidence.run
        {
            return;
        }
        let child = self.guardian_owns(authority.run());
        let Some(ledger) = self.ledger_of(authority.run()) else {
            return;
        };
        if ledger.owner.as_ref().is_some_and(|owner| {
            owner.run == authority.run() && owner.id == authority.action_id() && owner.live()
        }) {
            let request_id = receipt.request_id;
            if let Some((_, allow)) = ledger
                .walk_prereq_allow
                .filter(|(request, _)| request.get() == request_id)
            {
                receipt.prereq_allow = Some(allow);
            }
            ledger.walk = Some(receipt);
            // The native ledger uses a separate seat id from a Load walk
            // with the same request number. Its accepted terminal is the
            // authority for freeing that reservation, even when the host has
            // already armed a newer route.
            if let Some(id) = native_walk_id(request_id).filter(|_| !child) {
                if self.guardian_held {
                    if !self.held_walk_terminals.contains(&id)
                        && self.held_walk_terminals.len() < api::script_contract::MAX_WALK_RELEASES
                    {
                        self.held_walk_terminals.push(id);
                    }
                } else if let Some(seat) = &mut self.seat {
                    seat.walk_terminal(id);
                }
            }
        }
    }

    /// Publish a non-terminal walk warning to the same run/action/request
    /// fence as a terminal receipt, without clearing that request's authority.
    pub fn notify_native_walk(
        &mut self,
        authority: &crate::native::HostAuthority,
        event: crate::native::WalkEvent,
    ) {
        if !authority.live()
            || authority.request_id().get() != event.request_id
            || authority.run() != event.evidence.run
        {
            return;
        }
        let Some(ledger) = self.ledger_of(authority.run()) else {
            return;
        };
        if ledger.owner.as_ref().is_some_and(|owner| {
            owner.run == authority.run() && owner.id == authority.action_id() && owner.live()
        }) {
            ledger.walk_events.push(event);
        }
    }

    pub fn complete_native_interaction(
        &mut self,
        authority: &crate::native::HostAuthority,
        receipt: crate::native::InteractionReceipt,
    ) {
        if let Some(ledger) = self.ledger_of(authority.run()) {
            ledger.complete_interaction(authority, receipt);
        }
    }

    /// Arm the stall watch of an accepted operation that must approach its
    /// target (`api::interact::ApproachWatch`).
    pub fn arm_native_approach(
        &mut self,
        authority: &crate::native::HostAuthority,
        watch: api::interact::ApproachWatch,
    ) {
        if let Some(ledger) = self.ledger_of(authority.run()) {
            ledger.arm_approach(authority, watch);
        }
    }

    /// Record the typed end of an interaction's approach.
    pub fn complete_native_approach(
        &mut self,
        authority: &crate::native::HostAuthority,
        end: crate::native::ApproachEnd,
        evidence: api::quest_progress::EvidenceStamp,
    ) {
        if let Some(ledger) = self.ledger_of(authority.run()) {
            ledger.complete_approach(authority, end, evidence);
        }
    }

    /// Whether an approach watch is armed on the foreground or Guardian
    /// ledger. The host observes it each pass, not only when rows are queued:
    /// a watch exists to see the silent wait after the click was sent.
    pub fn has_approach_watch(&mut self) -> bool {
        let main = self
            .native_runtime
            .ledger
            .as_ref()
            .is_some_and(|ledger| ledger.has_approach_watch());
        main || self.guardian.as_mut().is_some_and(|child| {
            let run = child.run();
            child
                .ledger_for(run)
                .and_then(|ledger| ledger.as_ref())
                .is_some_and(|ledger| ledger.has_approach_watch())
        })
    }

    /// Feed the armed approach watch, if any, this observation's snapshot.
    /// Counts observed server ticks from the snapshot, not passes.
    pub fn observe_native_approach(&mut self, snapshot: &api::snapshot::GameSnapshot, tick: u64) {
        if let Some(ledger) = self.native_runtime.ledger.as_mut() {
            ledger.observe_approach(snapshot, tick);
        }
        if let Some(child) = self.guardian.as_mut() {
            if let Some(ledger) = child.ledger_for(child.run()).and_then(|l| l.as_mut()) {
                ledger.observe_approach(snapshot, tick);
            }
        }
    }

    /// Deliver one terminal ordered dispatch within its original run/session.
    pub fn complete_native_server_ordered(
        &mut self,
        authority: &crate::native::HostAuthority,
        completion: crate::native::ServerOrderedCompletion,
    ) {
        if let Some(ledger) = self.ledger_of(authority.run()) {
            ledger.complete_server_ordered(authority, completion);
        }
    }

    pub fn complete_native_bank_pick(
        &mut self,
        authority: &crate::native::HostAuthority,
        receipt: crate::native_bank::BankPickReceipt,
    ) {
        if let Some(ledger) = self.ledger_of(authority.run()) {
            ledger.complete_bank_pick(authority, receipt);
        }
    }

    /// Deliver a service pick only to its still-live native run/request owner.
    pub fn complete_native_service_pick(
        &mut self,
        authority: &crate::native::HostAuthority,
        receipt: crate::native_bank::ServicePickReceipt,
    ) {
        if let Some(ledger) = self.ledger_of(authority.run()) {
            ledger.complete_service_pick(authority, receipt);
        }
    }

    pub fn complete_native_assess_walk(
        &mut self,
        authority: &crate::native::HostAuthority,
        receipt: crate::native::AssessReceipt,
    ) {
        if let Some(ledger) = self.ledger_of(authority.run()) {
            ledger.complete_assess_walk(authority, receipt);
        }
    }

    /// Diagnostic/test drain without the observed-outcome stamp. Production
    /// host dispatch uses [`Self::drain_host_interacts`] so pre-takeover walking
    /// decisions cannot become fresh merely by passing through a raw queue.
    pub fn drain_interacts(&mut self) -> Vec<crate::interact::InteractReq> {
        if self.seat.is_some() {
            self.dispatch_seat_rows();
            return std::mem::take(&mut self.seat_interact_delivery)
                .into_iter()
                .map(|queued| queued.req)
                .collect();
        }
        self.drain_interacts_stamped()
            .into_iter()
            .map(|queued| queued.req)
            .collect()
    }

    fn drain_interacts_stamped(&mut self) -> Vec<crate::interact::QueuedInteract> {
        debug_assert!(
            !(self.compiled.is_some() && self.surface.is_some()),
            "a slot never owns both a compiled script and a Load isolate"
        );
        match &self.surface {
            Some(isolate) => isolate.drain_interacts_stamped(),
            None => {
                let reqs = std::mem::take(&mut self.compiled_interacts);
                let stamps = std::mem::take(&mut self.compiled_interact_outcome_seqs);
                debug_assert_eq!(reqs.len(), stamps.len());
                reqs.into_iter()
                    .zip(stamps)
                    .map(
                        |(req, observed_walk_outcome_seq)| crate::interact::QueuedInteract {
                            req,
                            observed_walk_outcome_seq,
                        },
                    )
                    .collect()
            }
        }
    }

    /// One physical isolate batch is the custody unit: its generation and
    /// observed-walk stamp cannot be borrowed from a later producer tick.
    fn consume_seat_batch(
        &mut self,
        batch: DecodedSeatBatch,
        observed_walk_outcome_seq: u64,
        machine_events: &[crate::native::seat_rows::SeatMachineEvent],
        nav: Option<&nav_planner::contract::NavLease>,
    ) {
        if self.admit_seat_batch(&batch) {
            self.apply_seat_batch(batch, observed_walk_outcome_seq, machine_events, nav);
        }
    }

    /// Admit and apply one decoded batch through the real seat path.
    #[cfg(feature = "test-hooks")]
    pub fn consume_seat_batch_for_test(
        &mut self,
        batch: DecodedSeatBatch,
        observed_walk_outcome_seq: u64,
        machine_events: &[crate::native::seat_rows::SeatMachineEvent],
    ) {
        self.consume_seat_batch(batch, observed_walk_outcome_seq, machine_events, None);
    }

    /// Preflight a batch before any of its rows reaches the seat. A
    /// malformed batch is dropped whole, and its rows are counted.
    fn admit_seat_batch(&mut self, batch: &DecodedSeatBatch) -> bool {
        let Some(seat) = self.seat.as_ref() else {
            self.pending_logs
                .push("seat batch without an armed seat".into());
            return false;
        };
        let run = seat.run();
        let Some(execution) = self.seat_fence.current() else {
            self.pending_logs
                .push("seat batch without an execution fence".into());
            return false;
        };
        if batch.starts.iter().any(|start| {
            start.run != run.run
                || start.session != run.session
                || RequestStamp::new(start.id, start.parent, None, execution).is_err()
        }) {
            self.pending_logs
                .push("dropped malformed seat batch: start run or stamp".into());
            self.seat
                .as_mut()
                .expect("armed")
                .count_dropped(batch.reqs.len());
            return false;
        }
        if let Err(error) = seat
            .validate_mirror_revokes(batch.mirror_revokes.iter().map(|row| (row.owner, row.seq)))
        {
            // An ordered connection cannot skip an unacknowledged sequence:
            // the adapter carries a contiguous prefix until page receipt.
            self.pending_logs.push(format!(
                "dropped malformed seat batch: mirror sequence {error:?}"
            ));
            self.seat
                .as_mut()
                .expect("armed")
                .count_dropped(batch.reqs.len());
            return false;
        }
        true
    }

    /// Apply an admitted batch: push its rows, then its controls and
    /// starts, then take and dispatch.
    fn apply_seat_batch(
        &mut self,
        mut batch: DecodedSeatBatch,
        observed_walk_outcome_seq: u64,
        machine_events: &[crate::native::seat_rows::SeatMachineEvent],
        nav: Option<&nav_planner::contract::NavLease>,
    ) {
        let execution = self
            .seat_fence
            .current()
            .expect("an admitted batch has an execution fence");
        // The isolate emitted these rows before this host batch applied its
        // terminal controls. Pin push-time authority now; watermark, controls
        // and starts then settle or witness the rows before Take/Dispatch.
        self.push_seat_rows(
            batch.reqs.drain(..),
            &batch.starts,
            observed_walk_outcome_seq,
        );
        let seat = self.seat.as_mut().expect("armed");
        seat.watermark(batch.consumed_terminal_seq);
        for cancel in &batch.cancels {
            if !seat.live().iter().any(|entry| entry.id == cancel.of)
                && !seat.results().iter().any(|result| result.id == cancel.of)
                && batch.starts.iter().any(|start| start.id == cancel.of)
            {
                // The cancellation is part of the carried pending start.
                continue;
            }
            if let Err(error) = seat.cancel(cancel.of, cancel.reason) {
                self.pending_logs
                    .push(format!("seat cancel refused: {error:?}"));
            }
        }
        for revoke in &batch.mirror_revokes {
            if let Err(error) = seat.apply_mirror_revoke(revoke.owner, revoke.seq) {
                self.pending_logs
                    .push(format!("seat mirror revoke refused: {error:?}"));
            }
        }
        for decision in &mut batch.decisions {
            if seat.decide_with_answer(
                decision.of,
                decision.sequence,
                std::mem::take(&mut decision.answer),
            ) == crate::native::seat::SeatDecisionStatus::Invalid
            {
                self.pending_logs.push(format!(
                    "seat decision did not match a live prompt: {} seq {}",
                    decision.of.get(),
                    decision.sequence.get()
                ));
            }
        }
        self.stop_cancelled_api_work();
        self.stop_cancelled_bank_work();
        for start in &mut batch.starts {
            let stamp = RequestStamp::new(start.id, start.parent, None, execution)
                .expect("start stamp was preflighted");
            let cancelled = batch.cancels.iter().any(|cancel| {
                cancel.of == start.id
                    && cancel.reason == api::script_contract::CallbackCancelReason::ParentAborted
            });
            let api_foreground = self.api_owns_foreground();
            let admission = match self
                .seat
                .as_mut()
                .expect("armed")
                .start_with_api_foreground(stamp, start.kind, cancelled, api_foreground)
            {
                Ok(admission) => admission,
                Err(error) => {
                    self.pending_logs
                        .push(format!("seat start refused: {error:?}"));
                    break;
                }
            };
            match admission {
                Admission::Admitted => {
                    if batch.cancels.iter().any(|cancel| {
                        cancel.of == start.id
                            && cancel.reason
                                == api::script_contract::CallbackCancelReason::HookThrew
                    }) {
                        if let Err(error) = self.seat.as_mut().expect("armed").cancel(
                            start.id,
                            api::script_contract::CallbackCancelReason::HookThrew,
                        ) {
                            self.pending_logs
                                .push(format!("seat hook throw refused: {error:?}"));
                        }
                        continue;
                    }
                    match std::mem::replace(&mut start.args, SeatStartArgs::Empty) {
                        SeatStartArgs::Gather(settings) => {
                            self.start_api_gather(start.id.get(), &Arc::new(settings));
                        }
                        SeatStartArgs::Combat(request) => {
                            self.start_api_combat(start.id.get(), &Arc::new(request));
                        }
                        SeatStartArgs::CastNpc(request) => {
                            self.start_api_cast_npc(start.id, request);
                        }
                        SeatStartArgs::QuestProgress { name, journal_only } => {
                            self.start_api_progress(
                                start.id.get(),
                                &name,
                                journal_only,
                                nav.cloned(),
                            );
                        }
                        SeatStartArgs::Bank(request) => {
                            self.start_bank(start.id, request);
                        }
                        SeatStartArgs::Shop(request) => self.start_shop(start.id, request),
                        SeatStartArgs::Empty => {}
                    }
                }
                Admission::Deferred => break,
                Admission::Refused(_)
                | Admission::Cancelled
                | Admission::Duplicate
                | Admission::Stale => {}
            }
        }
        for event in machine_events {
            use crate::native::seat_rows::SeatMachineEventKind as MachineEventKind;
            let seat = self.seat.as_mut().expect("armed");
            let result = match event.kind {
                MachineEventKind::Phase(phase) => seat.set_machine_phase(event.id, phase),
                MachineEventKind::Done => seat.complete(event.id, false),
                MachineEventKind::Failed => seat.complete(event.id, true),
                MachineEventKind::Aborted(reason) => seat.revoke(event.id, reason),
                MachineEventKind::ManualWalk => seat.manual_walk(event.id),
            };
            if let Err(error) = result {
                self.pending_logs
                    .push(format!("seat machine event refused: {error:?}"));
            }
        }
        self.dispatch_seat_rows();
        self.settle_api_seat_terminals();
    }

    /// Pin each row's push-time authority and queue it in the seat. A row
    /// whose lineage names a start of `starts` that the seat has not
    /// admitted yet has conditional custody until that start is admitted.
    fn push_seat_rows(
        &mut self,
        rows: impl Iterator<Item = crate::native::seat_rows::SeatInteractDecoded>,
        starts: &[crate::native::seat_rows::SeatStartInput],
        observed_walk_outcome_seq: u64,
    ) {
        use api::script_contract::{AuthorityStatus, EmissionClass};
        for row in rows {
            let source = match (row.lineage, row.mirror_owner) {
                (None, None) => EmissionSource::Root,
                (lineage, mirror) => {
                    let pending = lineage.and_then(|id| {
                        let seat = self.seat.as_ref().expect("armed");
                        (!seat.live().iter().any(|entry| entry.id == id)
                            && !seat.results().iter().any(|result| result.id == id)
                            && !matches!(
                                seat.lookup(id),
                                AuthorityStatus::Revoked | AuthorityStatus::Expired
                            ))
                        .then(|| starts.iter().find(|start| start.id == id))
                        .flatten()
                    });
                    match (lineage, mirror, pending) {
                        (Some(id), None, Some(start)) => EmissionSource::Pending {
                            owner: id,
                            parent: start.parent,
                            kind: start.kind,
                        },
                        (Some(id), Some(owner), Some(start)) => EmissionSource::PendingMirror {
                            owner,
                            pending: id,
                            parent: start.parent,
                            kind: start.kind,
                        },
                        (Some(id), _, None)
                            if !self
                                .seat
                                .as_ref()
                                .expect("armed")
                                .live()
                                .iter()
                                .any(|entry| entry.id == id)
                                && !self
                                    .seat
                                    .as_ref()
                                    .expect("armed")
                                    .results()
                                    .iter()
                                    .any(|result| result.id == id)
                                && !matches!(
                                    self.seat.as_ref().expect("armed").lookup(id),
                                    AuthorityStatus::Revoked | AuthorityStatus::Expired
                                ) =>
                        {
                            EmissionSource::InvalidExternal(id)
                        }
                        (Some(id), None, None) => EmissionSource::Owner(id),
                        (parent, Some(owner), None) => EmissionSource::Mirror { owner, parent },
                        (None, Some(_), Some(_)) => {
                            unreachable!("a pending start requires a lineage id")
                        }
                        (None, None, _) => unreachable!("root handled above"),
                    }
                }
            };
            let (class, release) =
                seat_interact_class(&row.request, row.lineage.or(row.mirror_owner));
            let walk = seat_walk_id(&row.request, row.mirror_owner.or(row.lineage));
            let reserved_policy = matches!(
                row.request,
                crate::interact::InteractReq::RunPolicyOverride { .. }
            );
            let effect = SeatEffect::Interact(crate::interact::QueuedInteract {
                req: row.request,
                observed_walk_outcome_seq,
            });
            let result = match walk {
                Some(id) if class == EmissionClass::Gameplay => self
                    .seat
                    .as_mut()
                    .expect("armed")
                    .push_walk(effect, source, id),
                _ if reserved_policy => self
                    .seat
                    .as_mut()
                    .expect("armed")
                    .push_policy(effect, source),
                _ => self
                    .seat
                    .as_mut()
                    .expect("armed")
                    .push(effect, class, source, release),
            };
            if let Err(error) = result {
                self.pending_logs
                    .push(format!("seat isolate emission refused: {error:?}"));
            }
        }
    }

    fn compact_held_seat_batches(
        &mut self,
        mut batches: Vec<crate::native::seat_rows::QueuedSeatBatch>,
    ) -> Vec<crate::native::seat_rows::QueuedSeatBatch> {
        let Some(mut latest) = batches.pop() else {
            return batches;
        };
        // The isolate repeats unacknowledged starts, cancels, mirror revokes,
        // machine events and terminal watermarks. The newest batch supersedes
        // those pages. A retained batch that still waits for its pages
        // (`held_fold`) is different: the seat has not applied its controls,
        // so they stay first, in order (`carry_waiting_controls`). The order
        // between control classes (every start before every machine event at
        // resume) is an accepted limit: `carry_waiting_controls` states the
        // condition and why guardian-only holds do not reach it.
        // `SessionHeld` discards gameplay only (§28.4), so the fold bounds
        // the other rows by exact summaries:
        // - Releases are never dropped. A repeated release of the same target
        //   and id is idempotent and is carried once. Walk releases keep the
        //   16-handle reservation (§28.5).
        // - Replacements keep the newest value of each key.
        // - Wait facts fold into one exact `HeldWaitFacts` summary.
        // - Channel and inspect rows stay in one ordered lane. Only a
        //   `ChannelPost` that does not fit one seat take is refused; the
        //   sender gets a channel status and the refusal is counted.
        // The folded batch is releases, the policy row, the lane, then the
        // replacements. Resume pages it into the seat
        // (`consume_held_fold`), so the replacements land after the lane.
        use crate::interact::InteractReq;
        for waiting in batches.iter_mut().rev().filter(|batch| batch.held_fold) {
            carry_waiting_controls(waiting, &mut latest);
        }
        let mut releases: Vec<crate::native::seat_rows::SeatInteractDecoded> = Vec::new();
        let mut walk_releases = 0;
        let mut lane: Vec<crate::native::seat_rows::SeatInteractDecoded> = Vec::new();
        let mut replacements: Vec<crate::native::seat_rows::SeatInteractDecoded> = Vec::new();
        let mut policy = None;
        let mut waits = crate::native::seat_rows::HeldWaitFacts::default();
        let mut refused_posts: Vec<u64> = Vec::new();
        let mut dropped = 0;
        for batch in batches.iter_mut().chain(std::iter::once(&mut latest)) {
            waits = waits.then(std::mem::take(&mut batch.held_waits));
            for row in batch.batch.reqs.drain(..) {
                if let Some(key) = HeldReplacement::of(&row.request) {
                    match replacements
                        .iter_mut()
                        .find(|kept| HeldReplacement::of(&kept.request) == Some(key))
                    {
                        Some(kept) => *kept = row,
                        None => replacements.push(row),
                    }
                    continue;
                }
                match &row.request {
                    InteractReq::AbortWalk { .. }
                    | InteractReq::GatherStop { .. }
                    | InteractReq::CombatStop { .. } => {
                        if releases.iter().any(|kept| kept.request == row.request) {
                            continue;
                        }
                        if matches!(row.request, InteractReq::AbortWalk { .. }) {
                            if walk_releases == api::script_contract::MAX_WALK_RELEASES {
                                dropped += 1;
                                continue;
                            }
                            walk_releases += 1;
                        }
                        releases.push(row);
                    }
                    InteractReq::RunPolicyOverride { .. } => policy = Some(row),
                    InteractReq::WaitEnqueued => waits.enqueue(),
                    InteractReq::WaitSettled => waits.settle(),
                    InteractReq::ChannelPost { channel_id, .. }
                        if lane.len() + HeldReplacement::KEYS >= HELD_LIFECYCLE_ROWS =>
                    {
                        dropped += 1;
                        if !refused_posts.contains(channel_id) {
                            refused_posts.push(*channel_id);
                        }
                    }
                    _ if seat_interact_class(&row.request, row.lineage.or(row.mirror_owner)).0
                        == api::script_contract::EmissionClass::Lifecycle =>
                    {
                        lane.push(row);
                    }
                    // Gameplay normally leaves before the fold. A row that
                    // still reaches it is discarded here, and counted.
                    _ => dropped += 1,
                }
            }
        }
        if let Some(seat) = &mut self.seat {
            seat.count_dropped(dropped);
        }
        self.notify_held_channel_refusals(refused_posts);
        releases.extend(policy);
        releases.extend(lane);
        releases.extend(replacements);
        latest.batch.reqs = releases;
        latest.held_waits = waits;
        latest.held_fold = true;
        vec![latest]
    }

    /// Hand the retained guardian-hold batch to the seat in pages. A page
    /// holds no more non-reserved rows than the next `take` moves (§28.5
    /// line 179), so `take` clears none of them. Releases and the policy
    /// row lead the folded batch, and they go to the seat with the first
    /// page whatever the room: `take` moves reserved rows before its 141
    /// other rows, so they never cause its clear, and a release that frees
    /// a walk slot is never withheld behind a queue that waits for that
    /// slot (§28.5 lines 177-183). The replacements close the batch and go
    /// with the last page, after the lane. The seat takes and dispatches
    /// each page before the next is pushed. The batch's controls apply
    /// with the last page, after all of its rows are pushed, as for one
    /// batch.
    ///
    /// An early page's take also moves rows that already wait in the seat,
    /// before the batch's controls apply. The retained rows are lifecycle
    /// and release rows, whose dispatch does not read those controls.
    /// Native gameplay captured before this drain relies on the host's
    /// final authority fence (`authority.live()` in
    /// `host-play/src/script_observe.rs`), which runs after the drain.
    ///
    /// Returns the rest of the batch when the seat has no room for its
    /// next page in this frame. The caller keeps it, and every later batch
    /// behind it, for the next frame.
    fn consume_held_fold(
        &mut self,
        mut queued: crate::native::seat_rows::QueuedSeatBatch,
        nav: Option<&nav_planner::contract::NavLease>,
    ) -> Option<crate::native::seat_rows::QueuedSeatBatch> {
        if !self.admit_seat_batch(&queued.batch) {
            return None;
        }
        loop {
            let room = self.seat.as_ref().map_or(0, |seat| seat.take_room());
            let rows = &queued.batch.reqs;
            let unreserved = rows
                .iter()
                .filter(|row| !seat_reserved_row(&row.request))
                .count();
            if unreserved <= room {
                self.apply_seat_batch(
                    queued.batch,
                    queued.observed_walk_outcome_seq,
                    &queued.machine_events,
                    nav,
                );
                return None;
            }
            let replacements = rows
                .iter()
                .rev()
                .take_while(|row| HeldReplacement::of(&row.request).is_some())
                .count();
            // Every reserved row goes with this page; only the non-reserved
            // rows wait for room. The fold puts all reserved rows first.
            let page = room.min(unreserved - replacements);
            let mut cut = 0;
            let mut paged = 0;
            while let Some(row) = rows.get(cut) {
                if !seat_reserved_row(&row.request) {
                    if paged == page {
                        break;
                    }
                    paged += 1;
                }
                cut += 1;
            }
            if cut == 0 {
                return Some(queued);
            }
            self.push_seat_rows(
                queued.batch.reqs.drain(..cut),
                &queued.batch.starts,
                queued.observed_walk_outcome_seq,
            );
            self.dispatch_seat_rows();
        }
    }

    /// Tell each script channel whose post the hold refused, once in each
    /// hold, through the broker's status delivery path.
    fn notify_held_channel_refusals(&mut self, refused: Vec<u64>) {
        let mut statuses = Vec::new();
        for channel_id in refused {
            if self.held_channel_refusals.contains(&channel_id) {
                continue;
            }
            self.held_channel_refusals.push(channel_id);
            statuses.push(crate::interact::InteractReq::ChannelStatus {
                channel_id,
                message: HELD_CHANNEL_POST_REFUSED.into(),
            });
        }
        if !statuses.is_empty() {
            let _ = self.post_channel_events(&statuses);
        }
    }

    /// Hand a held batch's wait summary to the watchdog lane before the seat
    /// consumes the batch. Wait facts carry no authority and never dispatch,
    /// so they skip the seat's row limit, as `dispatch_seat_rows` routes
    /// them. The replay gives the watchdog count that the held facts give in
    /// event order, for every starting count. The hold has ended, so the
    /// channel refusal notices of the hold end too.
    fn release_held_fold(&mut self, batch: &mut crate::native::seat_rows::QueuedSeatBatch) {
        self.held_channel_refusals.clear();
        let waits = std::mem::take(&mut batch.held_waits);
        self.seat_lifecycle
            .reserve(usize::try_from(waits.rows()).unwrap_or(usize::MAX));
        self.seat_lifecycle.extend(waits.replay());
    }

    /// A Paused guardian frame still receives isolate batches. Fold their
    /// repeated control pages before the host resumes ordinary dispatch.
    pub fn retain_held_seat_batches(&mut self) {
        if !self.seat.as_ref().is_some_and(|seat| seat.held()) {
            return;
        }
        let Some(isolate) = &self.surface else {
            return;
        };
        let generation = isolate.generation();
        let batches = isolate.drain_seat_batches();
        if batches.is_empty() {
            return;
        }
        let run = self.seat.as_ref().expect("held seat").run();
        let mut carried = Vec::new();
        for mut queued in batches {
            if queued.generation != generation
                || queued
                    .batch
                    .starts
                    .iter()
                    .any(|start| start.run != run.run || start.session != run.session)
            {
                self.seat
                    .as_mut()
                    .expect("held seat")
                    .count_dropped(queued.rows());
                continue;
            }
            let before = queued.batch.reqs.len();
            queued.batch.reqs.retain(|row| {
                seat_interact_class(&row.request, row.lineage.or(row.mirror_owner)).0
                    != api::script_contract::EmissionClass::Gameplay
            });
            self.seat
                .as_mut()
                .expect("held seat")
                .count_dropped(before - queued.batch.reqs.len());
            carried.push(queued);
        }
        let carried = self.compact_held_seat_batches(carried);
        self.surface
            .as_ref()
            .expect("batch producer")
            .restore_seat_batches(carried);
    }

    #[cfg(feature = "test-hooks")]
    pub fn seat_batch_backlog(&self) -> usize {
        self.surface
            .as_ref()
            .map_or(0, |surface| surface.seat_batch_backlog())
    }

    /// Return the number of retained fold batches, not their row count.
    #[cfg(feature = "test-hooks")]
    pub fn held_fold_len(&self) -> usize {
        self.surface
            .as_ref()
            .map_or(0, |surface| surface.held_fold_len())
    }

    /// An expired hold makes its queued interaction stale (finding N1 of
    /// `HOLD-MODEL-AB`). This drain is the one place where the isolate's
    /// output reaches dispatch, so the rule applies here, by identity: the
    /// surface names the in-isolate owners whose interaction hold has expired
    /// now, and every row of theirs that is not dispatched yet is dropped,
    /// in the drained batches (also a batch that a closed dispatch carries
    /// back) and in the seat's custody. No other row is touched, also not an
    /// equal request of another family. The owner fails at its own next step
    /// (the compatibility journal: `modal-timeout`) and its script's retry
    /// applies. The drain reads the clock after the frame's hold sample, so a
    /// hold that the sample saw expired is expired here too.
    ///
    /// The raw queue ([`Self::drain_interacts_stamped`]) carries no owner. An
    /// execution-bound isolate (every production surface) sends all of its
    /// tick output as seat batches; only an isolate without an execution,
    /// which test hooks create, sends raw gameplay rows.
    fn drop_expired_hold_rows(
        &mut self,
        batches: &mut [crate::native::seat_rows::QueuedSeatBatch],
    ) {
        let Some(surface) = self.surface.as_ref() else {
            return;
        };
        let owners = surface.expired_hold_owners(Instant::now());
        if owners == [None, None] {
            return;
        }
        let mut dropped = 0;
        for queued in batches.iter_mut() {
            let before = queued.batch.reqs.len();
            queued
                .batch
                .reqs
                .retain(|row| row.mirror_owner.is_none() || !owners.contains(&row.mirror_owner));
            dropped += before - queued.batch.reqs.len();
        }
        if let Some(seat) = self.seat.as_mut() {
            for owner in owners.into_iter().flatten() {
                seat.drop_expired_hold_rows(owner);
            }
            seat.count_dropped(dropped);
        }
        if dropped > 0 {
            self.pending_logs.push(format!(
                "dropped {dropped} queued row(s) whose interaction hold expired"
            ));
        }
    }

    fn run_policy_output_mut(&mut self) -> &mut RunPolicyOutput {
        let generation = self.runtime_generation;
        self.run_policy_output.get_or_insert_with(|| {
            Box::new(RunPolicyOutput {
                runtime_generation: generation,
                ..RunPolicyOutput::default()
            })
        })
    }

    fn take_held_policy(&mut self) -> Option<Option<api::run_policy::RunPolicyOverride>> {
        self.run_policy_output
            .as_mut()
            .and_then(|state| state.held_policy.take())
    }

    fn store_held_policy(&mut self, policy: Option<api::run_policy::RunPolicyOverride>) {
        self.run_policy_output_mut().held_policy = Some(policy);
    }

    fn clear_held_policy(&mut self) {
        if let Some(state) = self.run_policy_output.as_mut() {
            state.held_policy = None;
        }
    }

    fn update_run_policy_output(
        &mut self,
        compatibility_update: Option<Option<api::run_policy::RunPolicyOverride>>,
        native: Option<api::run_policy::RunPolicyOverride>,
    ) -> Option<Option<api::run_policy::RunPolicyOverride>> {
        let generation = self.runtime_generation;
        let generation_changed = self
            .run_policy_output
            .as_ref()
            .is_some_and(|state| state.runtime_generation != generation);
        let previous_published = self
            .run_policy_output
            .as_ref()
            .is_some_and(|state| state.published.is_some());
        if self.run_policy_output.is_none() && compatibility_update.is_none() && native.is_none() {
            return None;
        }
        let state = self.run_policy_output_mut();
        if state.runtime_generation != generation {
            state.runtime_generation = generation;
            state.compatibility = None;
            state.published = None;
        }
        if let Some(update) = compatibility_update {
            state.compatibility = update;
        }
        let effective = crate::native::run_policy::effective_policy(state.compatibility, native);
        if compatibility_update.is_some() {
            state.published = Some(effective);
            return Some(effective);
        }
        if native.is_some() && state.published != Some(effective) {
            state.published = Some(effective);
            return Some(effective);
        }
        if state.published.is_some() && state.published != Some(effective) {
            state.published = Some(effective);
            return Some(effective);
        }
        if generation_changed && previous_published {
            state.published = Some(None);
            return Some(None);
        }
        None
    }

    /// Drain one host frame's decoded isolate messages, separating the latest
    /// run-policy replacement from game/lifecycle interacts. The outer option
    /// is "an update was sent"; the inner option is replace versus clear.
    pub fn drain_host_interacts(
        &mut self,
        nav: Option<&nav_planner::contract::NavLease>,
    ) -> (
        Option<Option<api::run_policy::RunPolicyOverride>>,
        Vec<crate::interact::QueuedInteract>,
        bool,
    ) {
        let mut batches = self
            .surface
            .as_ref()
            .map_or_else(Vec::new, |surface| surface.drain_seat_batches());
        self.drop_expired_hold_rows(&mut batches);
        let mut carried = Vec::new();
        // Set when the retained guardian-hold batch still has pages that
        // the seat cannot take in this frame.
        let mut paging = false;
        // Reserved rows of batches that a watchdog recovery hold drops.
        let mut watchdog_kept = Vec::new();
        for mut queued in batches {
            let current_generation = self.surface.as_ref().expect("batch producer").generation();
            if queued.generation != current_generation {
                self.pending_logs
                    .push("dropped stale seat batch generation".into());
                if let Some(seat) = self.seat.as_mut() {
                    seat.count_dropped(queued.rows());
                }
                continue;
            }
            let run = self.seat.as_ref().map(|seat| seat.run());
            if run.is_none_or(|run| {
                queued
                    .batch
                    .starts
                    .iter()
                    .any(|start| start.run != run.run || start.session != run.session)
            }) {
                self.pending_logs
                    .push("dropped malformed seat batch run stamp".into());
                if let Some(seat) = self.seat.as_mut() {
                    seat.count_dropped(queued.rows());
                }
                continue;
            }
            if self.seat.as_ref().is_some_and(|seat| seat.held()) {
                self.drop_batch_gameplay_rows(&mut queued);
                // The carrier still owns starts, controls, watermark and
                // releases. Guardian-held gameplay is never replayed.
                carried.push(queued);
                continue;
            }
            if self.seat_host_held {
                // A held tick of a frame that the slot loop holds
                // (`28-seat-sg.md:64`): the frame's gameplay is dropped and
                // counted, never dispatched after the hold. The seat is not
                // frozen, so the batch's controls and other rows apply now.
                self.drop_batch_gameplay_rows(&mut queued);
                if queued.held_fold {
                    // The guardian's retained pages wait for the hold to
                    // end, and later batches queue behind them.
                    paging = true;
                    carried.push(queued);
                    continue;
                }
            }
            if self.watchdog.holds_script_actions() {
                self.seat_held_tick();
                // A watchdog recovery hold keeps the batch's controls for
                // after the hold and drops its other rows. Operator decision
                // 2026-10-16 (aborts are never dropped): the releases and the
                // run-policy row join this frame's rows in the order the
                // script sent them. As for a held tick of a scene load, the
                // drain applies a Gather or Combat Stop at once, and
                // `keep_held_aborts` keeps the walk aborts and the newest
                // policy for the first frame after the hold.
                let mut dropped = queued.rows();
                let observed_walk_outcome_seq = queued.observed_walk_outcome_seq;
                for row in queued.batch.reqs.drain(..) {
                    if seat_reserved_row(&row.request) {
                        dropped -= 1;
                        watchdog_kept.push(crate::interact::QueuedInteract {
                            req: row.request,
                            observed_walk_outcome_seq,
                        });
                    }
                }
                queued.held_waits = crate::native::seat_rows::HeldWaitFacts::default();
                self.seat.as_mut().expect("armed").count_dropped(dropped);
                carried.push(queued);
                continue;
            }
            if !self.dispatch_open() || paging {
                // Closed dispatch keeps the batch. So do retained pages that
                // wait: later batches queue behind them, in order.
                carried.push(queued);
                continue;
            }
            self.release_held_fold(&mut queued);
            if queued.held_fold {
                if let Some(rest) = self.consume_held_fold(queued, nav) {
                    paging = true;
                    carried.push(rest);
                }
                continue;
            }
            self.consume_seat_batch(
                queued.batch,
                queued.observed_walk_outcome_seq,
                &queued.machine_events,
                nav,
            );
        }
        if !carried.is_empty() {
            let carried = if self.seat.as_ref().is_some_and(|seat| seat.held()) {
                self.compact_held_seat_batches(carried)
            } else {
                carried
            };
            self.surface
                .as_ref()
                .expect("batch producer")
                .restore_seat_batches(carried);
        }
        if self.dispatch_open() || self.completed_seat_dispatch_open() {
            self.dispatch_seat_rows();
        }
        let mut reqs = self.drain_interacts_stamped();
        if self.dispatch_open() || self.completed_seat_dispatch_open() {
            reqs.extend(std::mem::take(&mut self.seat_interact_delivery));
        }
        reqs.extend(watchdog_kept);
        let mut policy = None;
        reqs.retain(|queued| match &queued.req {
            crate::interact::InteractReq::RunPolicyOverride { policy: update } => {
                policy = Some(*update);
                false
            }
            crate::interact::InteractReq::GatherStop { .. }
            | crate::interact::InteractReq::CombatStop { .. } => {
                self.consume_api_release(&queued.req);
                false
            }
            crate::interact::InteractReq::GatherRun { .. }
            | crate::interact::InteractReq::CombatFight { .. }
            | crate::interact::InteractReq::ProgressRead { .. } => {
                self.pending_logs
                    .push("dropped malformed legacy API start outside typed seat".into());
                if let Some(seat) = self.seat.as_mut() {
                    seat.count_dropped(1);
                }
                false
            }
            _ => true,
        });
        self.keep_held_aborts(&mut policy, &mut reqs);
        let compatibility_update = policy;
        let native_policy = self
            .native_runtime
            .run_policy_override(self.native_run(), Instant::now());
        let policy = self.update_run_policy_output(compatibility_update, native_policy);
        (policy, reqs, self.api_owns_foreground())
    }

    fn drop_batch_gameplay_rows(&mut self, queued: &mut crate::native::seat_rows::QueuedSeatBatch) {
        let before = queued.batch.reqs.len();
        queued.batch.reqs.retain(|row| {
            seat_interact_class(&row.request, row.lineage.or(row.mirror_owner)).0
                != api::script_contract::EmissionClass::Gameplay
        });
        if let Some(seat) = self.seat.as_mut() {
            seat.count_dropped(before - queued.batch.reqs.len());
        }
    }

    /// While the frame is held, the host dispatches no script row: the slot
    /// loop's hold closes the `up && !hold` gate (`script_observe.rs`), and
    /// a watchdog recovery hold drops the drained rows unless an API session
    /// owns the foreground. A walk abort or a run-policy update that reached
    /// this drain would be lost. Operator decision 2026-10-16 amends
    /// `28-seat-sg.md:64`: aborts are never dropped. Keep each walk abort
    /// here, in order, and the newest policy update, and give them to the
    /// first frame after the hold: the aborts in front of that frame's rows,
    /// and the policy as that frame's update unless the frame has a newer
    /// one. `GatherStop` and `CombatStop` never reach this point: the drain
    /// applies them in the slot at once (`consume_api_release`). The seat
    /// reserves one release slot for each walk (`MAX_WALK_RELEASES`), so this
    /// keeps one abort for each walk request and at most
    /// `MAX_WALK_RELEASES`. The drain counts a further abort as dropped.
    fn keep_held_aborts(
        &mut self,
        policy: &mut Option<Option<api::run_policy::RunPolicyOverride>>,
        reqs: &mut Vec<crate::interact::QueuedInteract>,
    ) {
        let held = self.guardian_held
            || self.seat_host_held
            || (self.watchdog.holds_script_actions() && !self.api_owns_foreground());
        if !held {
            if !self.held_aborts.is_empty() {
                reqs.splice(0..0, self.held_aborts.drain(..));
            }
            // A policy update of this frame is newer than the kept one.
            let kept = self.take_held_policy();
            if policy.is_none() {
                *policy = kept;
            }
            return;
        }
        if let Some(update) = policy.take() {
            // A policy row that still waits in the seat was sent before
            // this one. Only the newest is kept.
            if let Some(seat) = self.seat.as_mut() {
                seat.discard_policy();
            }
            self.store_held_policy(update);
        }
        let mut dropped = 0;
        let kept = &mut self.held_aborts;
        reqs.retain(|queued| {
            if !matches!(queued.req, crate::interact::InteractReq::AbortWalk { .. }) {
                return true;
            }
            // Only aborts are kept, so an equal row is the same walk's abort.
            if !kept.iter().any(|held| held.req == queued.req) {
                if kept.len() < api::script_contract::MAX_WALK_RELEASES {
                    kept.push(queued.clone());
                } else {
                    dropped += 1;
                }
            }
            false
        });
        if let Some(seat) = self.seat.as_mut() {
            seat.count_dropped(dropped);
        }
    }

    /// Diagnostic/test injection: stamps raw rows with the runtime's current
    /// observed outcome. Production Pause/restoration must retain the original
    /// stamp through [`Self::restore_host_interacts`].
    pub fn restore_interacts(&mut self, drained: Vec<crate::interact::InteractReq>) {
        debug_assert!(
            !(self.compiled.is_some() && self.surface.is_some()),
            "a slot never owns both a compiled script and a Load isolate"
        );
        match &self.surface {
            Some(surface) => surface.restore_interacts_stamped(
                drained
                    .into_iter()
                    .map(|req| crate::interact::QueuedInteract {
                        req,
                        observed_walk_outcome_seq: 0,
                    })
                    .collect(),
            ),
            None => {
                let seq = self.native_runtime.observed_walk_outcome.seq();
                self.restore_host_interacts(
                    drained
                        .into_iter()
                        .map(|req| crate::interact::QueuedInteract {
                            req,
                            observed_walk_outcome_seq: seq,
                        })
                        .collect(),
                );
            }
        }
    }

    pub fn restore_host_interacts(&mut self, drained: Vec<crate::interact::QueuedInteract>) {
        match &self.surface {
            Some(isolate) => isolate.restore_interacts_stamped(drained),
            None => {
                let (mut reqs, mut stamps): (Vec<_>, Vec<_>) = drained
                    .into_iter()
                    .map(|queued| (queued.req, queued.observed_walk_outcome_seq))
                    .unzip();
                reqs.append(&mut self.compiled_interacts);
                stamps.append(&mut self.compiled_interact_outcome_seqs);
                self.compiled_interacts = reqs;
                self.compiled_interact_outcome_seqs = stamps;
            }
        }
    }

    pub fn drain_lifecycle(&mut self) -> Vec<crate::interact::InteractReq> {
        let mut facts = self
            .surface
            .as_ref()
            .map_or_else(Vec::new, |surface| surface.drain_lifecycle());
        // Production surface clients carry lifecycle facts in their seat
        // batches. Those rows reach this drain through dispatch_seat_rows,
        // rather than the surface's separate (empty) drain_lifecycle.
        #[cfg(feature = "test-hooks")]
        if self.surface_family() == Some(SurfaceFamily::LuauV2) {
            for fact in &self.seat_lifecycle {
                match fact {
                    crate::interact::InteractReq::WaitEnqueued => {
                        self.surface_wait_drained_for_test.0 += 1;
                    }
                    crate::interact::InteractReq::WaitSettled => {
                        self.surface_wait_drained_for_test.1 += 1;
                    }
                    _ => {}
                }
            }
        }
        facts.append(&mut self.seat_lifecycle);
        facts
    }

    pub fn request_recovery_anchor(&self) {
        if let Some(isolate) = &self.surface {
            isolate.request_recovery_anchor();
        }
    }

    pub fn surface_start(&self) -> Option<&SurfaceStart> {
        self.surface_start.as_ref()
    }

    /// The API family captured by the active surface card.
    pub fn surface_family(&self) -> Option<SurfaceFamily> {
        self.surface.as_ref()?;
        self.surface_start.as_ref()?.card.family()
    }

    pub fn watchdog(&self) -> &ProgressWatchdog {
        &self.watchdog
    }

    /// Record the run's current base levels (game-ready observations only).
    pub fn note_levels(&mut self, levels: impl Iterator<Item = i32>) {
        self.watchdog.note_levels(levels);
    }

    /// The armed run's runtime, gameplay idle time and levels gained.
    pub fn progress(&self, now: Instant) -> Option<crate::watchdog::ScriptProgress> {
        self.watchdog.progress(now)
    }

    /// Record a fresh player-info tick observed from game packet input.
    pub fn note_game_packet_tick(&mut self, now: Instant) {
        self.watchdog.stamp_game_packet_tick(now);
    }

    /// Apply the shared drain receipt to the packet-freshness watchdog.
    pub fn note_tick_health(
        &mut self,
        receipt: &api::tick_health::TickHealthReceipt,
        now: Instant,
    ) {
        self.watchdog.observe_tick_health(receipt, now);
    }

    fn duel_fight_pen_anchor_unreachable(player: WatchdogTile, anchor: WatchdogTile) -> bool {
        let pen_index = |tile: WatchdogTile| crate::duel_arena::pen_at(tile.x, tile.z, tile.level);
        let Some(player_pen) = pen_index(player) else {
            return false;
        };
        Some(player_pen) != pen_index(anchor)
    }

    fn hold_fight_pen_recovery_if_needed(
        &mut self,
        player: Option<WatchdogTile>,
        anchor: Option<WatchdogTile>,
    ) -> Option<WatchdogAction> {
        let (Some(player), Some(anchor)) = (player, anchor) else {
            return None;
        };
        if !self.surface_active() || !Self::duel_fight_pen_anchor_unreachable(player, anchor) {
            return None;
        }
        let action = self.watchdog.hold_in_fight_pen(anchor);
        if action != WatchdogAction::HoldInFightPen {
            return None;
        }
        self.pending_logs.push(
            "watchdog: holding recovery in a Duel Arena fight pen; the recovery anchor is outside the pen"
                .into(),
        );
        Some(action)
    }

    /// Apply isolate lifecycle facts and host tile/XP, then decide.
    pub fn feed_watchdog(
        &mut self,
        now: Instant,
        here: Option<(i32, i32, i32)>,
        xp: &[i32],
        frozen: bool,
        running: bool,
        lifecycle: &[crate::interact::InteractReq],
    ) -> WatchdogAction {
        if !self.surface_active() && self.compiled.is_none() {
            self.evidence_wait_run = None;
            self.native_runtime.clear_note_progress();
            return WatchdogAction::None;
        }
        let frozen = frozen
            || self.compiled.as_ref().is_some_and(|run| {
                run.output.status.as_ref().is_some_and(|status| {
                    status.phase == crate::native::NativePhase::Blocked && status.failure.is_some()
                })
            });
        let freeze_action = self.watchdog.set_frozen(frozen, now);
        if frozen
            || !running
            || self.state != RunState::Running
            || !self.want_run
            || here.is_none()
            || self.guardian_held
            || self.seat_host_held
            || self.seat_session_held
            || !self.dispatch_open()
        {
            self.evidence_wait_run = None;
            self.native_runtime.clear_note_progress();
        }
        if matches!(freeze_action, WatchdogAction::AbortWalk) {
            return freeze_action;
        }

        if self.surface_active() {
            if let (Some(anchor), Some((x, z, level))) =
                (self.watchdog.held_fight_pen_anchor(), here)
            {
                let player = WatchdogTile { x, z, level };
                if !Self::duel_fight_pen_anchor_unreachable(player, anchor) {
                    self.watchdog.resume_after_fight_pen(now);
                }
            }
        }
        let previous_gameplay = self.watchdog.gameplay_stamp();
        if self
            .native_run()
            .is_some_and(|run| self.native_runtime.take_note_progress(run))
        {
            self.watchdog.stamp_note_progress(now);
        } else {
            self.native_runtime.clear_note_progress();
        }
        use crate::interact::InteractReq;
        let mut anchor_reply = None;
        for op in lifecycle {
            match op {
                InteractReq::NoteProgress => self.watchdog.stamp_note_progress(now),
                InteractReq::LoopSettled => self.watchdog.stamp_scheduler(now),
                InteractReq::WaitEnqueued => self.watchdog.on_wait_enqueued(now),
                InteractReq::WaitSettled => self.watchdog.on_wait_settled(now),
                InteractReq::RecoveryAnchor { x, z, level } => {
                    anchor_reply = Some(Some(WatchdogTile {
                        x: *x,
                        z: *z,
                        level: *level,
                    }));
                }
                InteractReq::RecoveryAnchorNone => anchor_reply = Some(None),
                _ => {}
            }
        }
        if let Some(reply) = anchor_reply {
            let player = here.map(|(x, z, level)| WatchdogTile { x, z, level });

            if let Some(action) = self.hold_fight_pen_recovery_if_needed(player, reply) {
                return action;
            }
            return self.watchdog.on_anchor(now, player, reply);
        }
        if let Some((x, z, level)) = here {
            let arrived = self.watchdog.on_tile(now, WatchdogTile { x, z, level });
            if arrived != WatchdogAction::None {
                return arrived;
            }
        }
        self.watchdog.on_xp(now, xp);
        if self.watchdog.gameplay_stamp() != previous_gameplay {
            if let (Some(pairs), Some(evidence)) = (&self.quest_pairs, self.pair_evidence) {
                pairs.gameplay_progress(evidence.run, evidence, now);
            }
        }
        let current_run = self.native_run();
        let pair_wait = self
            .quest_pairs
            .as_ref()
            .zip(current_run)
            .is_some_and(|(pairs, run)| pairs.waiting(run));
        let evidence_wait = current_run.is_some_and(|run| self.evidence_wait_run == Some(run))
            && running
            && !frozen
            && !self.watchdog.frozen()
            && self.dispatch_open()
            && here.is_some()
            && !self.guardian_held
            && !self.seat_host_held
            && !self.seat_session_held
            && !self.foreground_action_active()
            && !self.has_native_actions();
        if !evidence_wait {
            self.evidence_wait_run = None;
        }
        let action = self.watchdog.observe_with_pair_wait(
            now,
            running && self.want_run,
            pair_wait || evidence_wait,
        );
        if action == WatchdogAction::RequestAnchor {
            if let Some(run) = &self.compiled {
                let anchor = match catch_unwind(AssertUnwindSafe(|| run.script.recovery_anchor())) {
                    Ok(anchor) => anchor.map(|tile| WatchdogTile {
                        x: tile.x,
                        z: tile.z,
                        level: tile.level,
                    }),
                    Err(payload) => {
                        self.fail_compiled(ScriptFailure {
                            code: "recovery-anchor-panic".into(),
                            message: panic_message(&payload).into(),
                        });
                        return WatchdogAction::None;
                    }
                };
                return self.watchdog.on_anchor(
                    now,
                    here.map(|(x, z, level)| WatchdogTile { x, z, level }),
                    anchor,
                );
            }

            // `api.gather` has a separate recovery-anchor path; keep its
            // Duel Arena fight-pen check consistent with lifecycle anchors.
            if let Some(anchor) = self.api_recovery_anchor() {
                let player = here.map(|(x, z, level)| WatchdogTile { x, z, level });
                if let Some(action) = self.hold_fight_pen_recovery_if_needed(player, anchor) {
                    return action;
                }
                return self.watchdog.on_anchor(now, player, anchor);
            }
        }
        match action {
            WatchdogAction::WarnHungLoop => self
                .pending_logs
                .push("watchdog: hung loop (10s, no scheduler progress)".into()),
            WatchdogAction::WarnNoGamePackets => self
                .pending_logs
                .push("watchdog: no game packets for 10 s".into()),
            _ => {}
        }
        action
    }

    /// Recreate the active execution kind from its effective identity.
    pub fn restart_from_identity(&mut self, now: Instant) -> Result<(), String> {
        if !self.want_run || self.state == RunState::Paused {
            return Err("watchdog restart cancelled: operator is not running".into());
        }
        if self.watchdog.frozen() {
            return Err("watchdog restart cancelled: frozen".into());
        }
        if self.compiled.as_ref().is_some_and(|run| {
            run.output.status.as_ref().is_some_and(|status| {
                status.phase == crate::native::NativePhase::Blocked && status.failure.is_some()
            })
        }) {
            return Err("watchdog restart cancelled: blocked".into());
        }
        if self.compiled.is_some() {
            return self.restart_compiled(now);
        }

        {
            if self.state == RunState::Stopping {
                // A respawn is already queued behind this reap.
                return match self.after_stop {
                    AfterStop::Restart | AfterStop::Start => Ok(()),
                    AfterStop::Idle | AfterStop::Fail(_) | AfterStop::CutLimit(_) => {
                        Err("watchdog restart cancelled: stopping".into())
                    }
                };
            }
            self.apply_surface_restart(now)
        }
    }

    /// Common retained-identity recreate used by the stall watchdog and by a
    /// confirmed JavaScript cut. Policy checks belong to the callers: a
    /// Pause-deadline cut deliberately recreates while operator-paused.
    fn apply_surface_restart(&mut self, now: Instant) -> Result<(), String> {
        let Some(identity) = self.surface_start.clone() else {
            return Err("watchdog restart: no retained identity".into());
        };
        if identity.card.extension_dock().is_some() {
            return Err("an extension card cannot reuse its dock on restart".into());
        }
        let next = self
            .next_surface_start_identity()
            .map_err(|error| error.to_string())?;
        self.record_surface_admission(next);
        self.revoke_native_input();
        // Frozen StallGuard: the restarted script finds `pendingRecovery`
        // (`StallGuard.ts:34–39`).
        self.recovery_hints.note_restart();
        if self.begin_surface_stop(AfterStop::Restart) {
            // Stamp the recovery and its cooldown at the decision, as the
            // synchronous restart did; the respawn follows the reap.
            self.watchdog.on_restart_applied(now);
            return Ok(());
        }
        self.spawn_surface(identity, true)
            .map_err(|error| error.to_string())?;
        self.watchdog.on_restart_applied(now);
        Ok(())
    }

    pub fn notify_walk_failed(&mut self, now: Instant) -> WatchdogAction {
        self.watchdog.on_walk_failed(now)
    }

    pub fn notify_hold_during_walk(&mut self) -> WatchdogAction {
        self.watchdog.on_hold_during_walk()
    }

    pub fn abort_owned_recovery(&mut self) -> WatchdogAction {
        self.watchdog.abort_owned_recovery()
    }

    /// Latest shared output frame, from the single active execution kind.
    pub fn paint(&self) -> Option<Arc<crate::paint::ScriptPaint>> {
        if let Some(run) = &self.compiled {
            return run.output.paint.clone();
        }
        self.surface.as_ref().and_then(|surface| surface.paint())
    }

    /// Forward a one-shot paint-button id to the Load isolate. No-op for a
    /// compiled script or a slot with no isolate.
    pub fn paint_click(&self, id: &str) {
        if let Some(isolate) = &self.surface {
            isolate.paint_click(id);
        }
    }

    /// Forward a persistent strip/rail/tabs selection to the Load isolate.
    /// No-op for a compiled script or a slot with no isolate.
    pub fn paint_select(&self, key: &str, name: &str) {
        if let Some(isolate) = &self.surface {
            isolate.paint_select(key, name);
        }
    }

    /// The bot instance's random-ignore list (a Load isolate's
    /// `inst.ignoredRandoms?.()`, default `[]`; empty for a compiled
    /// script — there is no instance). Cached on the isolate thread
    /// after each tick; no probe round-trip.
    pub fn ignored_randoms(&self) -> Vec<String> {
        if self.state != RunState::Running || !self.want_run {
            return Vec::new();
        }
        match &self.surface {
            Some(isolate) => isolate.ignored_randoms(),
            None => Vec::new(),
        }
    }

    /// Evaluate a test or status expression in the active surface.
    pub fn probe(&self, expr: &str) -> Result<serde_json::Value, SurfaceError> {
        match &self.surface {
            Some(isolate) => isolate.probe(expr),
            None => Err(SurfaceError::Probe("no load isolate".to_string())),
        }
    }
    /// Whether this slot's isolate owns an interruptible execution.
    #[doc(hidden)]
    pub fn surface_execution_active(&self) -> bool {
        self.surface
            .as_ref()
            .is_some_and(|surface| surface.execution_active())
    }

    /// Monotonic identity and activity of this slot's latest interruptible
    /// isolate execution.
    #[doc(hidden)]
    pub fn surface_execution_sequence(&self) -> (u64, bool) {
        self.surface
            .as_ref()
            .map_or((0, false), |surface| surface.execution_sequence())
    }

    /// Poll evidence-ready machines at the latest observed tick. This does
    /// not dispatch a JS game tick, advance real-tick waits or renew the native
    /// event budget. Held runs remain frozen.
    pub fn on_snapshot_change(&mut self, ctx: &mut ScriptCtx<'_>) {
        let _ = self.on_snapshot_change_with_input(ctx, None);
    }

    /// A borrowed evidence wake uses the same gate and seat tail as a posted
    /// wake; it does not dispatch a game tick.
    pub fn on_snapshot_change_lent(
        &mut self,
        ctx: &mut ScriptCtx<'_>,
        input: &crate::native::snapshot_source::SnapshotInput<'_>,
        native: crate::native::snapshot_source::NativeFactsInput<'_>,
    ) -> LentOutcome {
        self.on_snapshot_change_with_input(ctx, Some((input, &native)))
    }

    fn on_snapshot_change_with_input(
        &mut self,
        ctx: &mut ScriptCtx<'_>,
        lent: Option<(
            &crate::native::snapshot_source::SnapshotInput<'_>,
            &crate::native::snapshot_source::NativeFactsInput<'_>,
        )>,
    ) -> LentOutcome {
        self.observe_lifecycle();
        if self.state != RunState::Running || !self.want_run || ctx.compiled.hold {
            self.evidence_wait_run = None;
            self.native_runtime.clear_note_progress();
            return LentOutcome::Refused;
        }
        if self.surface.is_some() {
            if let Some(failure) = trapped_failure(ctx) {
                self.stop_blocked(failure, ctx.tick);
                return LentOutcome::Refused;
            }
            let outcome = if let Some((input, native)) = lent {
                self.dispatch_lent(SurfaceWake::Evidence, ctx, input, native)
            } else if self.surface_input_delivery() == InputDelivery::Posted {
                let identity = self.runtime_context.native_input().lock().identity();
                self.surface
                    .as_ref()
                    .expect("surface checked above")
                    .on_snapshot_change_at(ctx.tick, identity);
                LentOutcome::Accepted
            } else {
                LentOutcome::Refused
            };
            if !matches!(outcome, LentOutcome::Accepted) {
                return outcome;
            }
            self.tick_surface_native_seats(ctx);
            return outcome;
        }
        self.poll_compiled_frame(ctx);
        LentOutcome::Refused
    }

    fn tick_surface_native_seats(&mut self, ctx: &mut ScriptCtx<'_>) {
        self.tick_api(ctx);
        self.tick_bank_scoped(ctx, bank_seat::BankPoll::All);
        self.tick_shop(ctx);
        self.capture_native_seat_rows();
        self.settle_api_seat_terminals();
    }

    /// The `SeatAnswer` producer: an owed answer page on a seat that is not
    /// held, for a slot whose surface can receive it. A held seat refuses a
    /// prompt and a decision, and the bank loop turns a refused prompt into a
    /// failed row, so nothing runs while held. A slot without a surface
    /// (a compiled run) has nobody to dispatch to.
    pub fn seat_answer_owed(&self) -> bool {
        self.surface.is_some()
            && self
                .seat
                .as_ref()
                .is_some_and(|seat| !seat.held() && seat.answer_page_owed())
    }

    /// Poll only the owner runtime of each untaken seat answer, for that
    /// request. Never dispatches a game tick, an evidence wake or a wait
    /// settle. Returns whether observe may post the seat page and dispatch
    /// `SeatPage`.
    pub fn on_seat_answer(&mut self, ctx: &mut ScriptCtx<'_>) -> bool {
        self.observe_lifecycle();
        if !self.dispatch_open()
            || ctx.compiled.hold
            || self.surface.is_none()
            || self.seat.as_ref().is_none_or(|seat| seat.held())
            || trapped_failure(ctx).is_some()
        {
            return false;
        }
        if self
            .seat
            .as_ref()
            .is_some_and(|seat| seat.has_untaken_answers())
        {
            self.tick_bank_scoped(ctx, bank_seat::BankPoll::Answered);
            self.capture_native_seat_rows();
        }
        debug_assert!(
            !self
                .seat
                .as_ref()
                .is_some_and(|seat| seat.has_untaken_answers()),
            "a seat answer has an owner runtime that on_seat_answer polls"
        );
        true
    }

    /// Dispatch the page that observe posted for a seat answer to the rows it
    /// changed. `release_floor` is [`Self::seat_terminal_dispatched`] as of
    /// the capture. Returns whether the surface accepted the dispatch.
    pub fn on_seat_page_at(&self, snap_tick: u64, release_floor: u64) -> bool {
        let identity = self.runtime_context.native_input().lock().identity();
        self.surface
            .as_ref()
            .is_some_and(|surface| surface.on_seat_page_at(snap_tick, identity, release_floor))
    }

    /// The seat answer was polled earlier in this pass. Prepare its current
    /// page now, then dispatch it before releasing the borrowed host facts.
    pub fn on_seat_page_lent(
        &mut self,
        ctx: &mut ScriptCtx<'_>,
        release_floor: u64,
        input: &crate::native::snapshot_source::SnapshotInput<'_>,
        native: crate::native::snapshot_source::NativeFactsInput<'_>,
    ) -> LentOutcome {
        if !self.dispatch_open()
            || ctx.compiled.hold
            || self.seat.as_ref().is_none_or(|seat| seat.held())
        {
            return LentOutcome::Refused;
        }
        self.dispatch_lent(SurfaceWake::SeatPage { release_floor }, ctx, input, &native)
    }

    /// The seat's answer-page change counter, for the capture before a post.
    pub fn seat_answer_seq(&self) -> u64 {
        self.seat.as_ref().map_or(0, |seat| seat.answer_seq())
    }

    /// The seat's newest result sequence, for the capture before a post.
    pub fn seat_result_seq(&self) -> u64 {
        self.seat.as_ref().map_or(0, |seat| seat.result_seq())
    }

    /// The release floor of the next seat page dispatch.
    pub fn seat_terminal_dispatched(&self) -> u64 {
        self.seat
            .as_ref()
            .map_or(0, |seat| seat.terminal_dispatched())
    }

    /// Record an accepted `SeatPage` dispatch: it carried every change up to
    /// `carried` and every result up to `carried_terminal`.
    pub fn mark_seat_answer_dispatched(&mut self, carried: u64, carried_terminal: u64) {
        if let Some(seat) = &mut self.seat {
            seat.mark_answer_dispatched(carried, carried_terminal);
        }
    }

    /// Count one attempted `SeatPage` dispatch for the receipt line and
    /// return the counts so far.
    pub fn note_seat_page(
        &mut self,
        outcome: crate::native::seat::SeatPageOutcome,
    ) -> crate::native::seat::SeatPageCounts {
        self.seat.as_mut().map_or_else(Default::default, |seat| {
            seat.note_seat_page(outcome);
            seat.seat_page_counts()
        })
    }

    /// Call only on observed server tick. Dispatches the JS isolate's
    /// `on_game_tick` (compiled path) only while Running && want_run. A
    /// compiled panic is caught: the slot goes Error with the message, the
    /// instance is dropped, the run is over.
    ///
    /// Around a compiled tick this installs the slot's own interact queue as
    /// the ctx's enqueue sink, so the verbs the tick dispatches land on the
    /// same drain the isolate's forwarded requests ride; the queue is taken
    /// back whatever the tick does. A panic also marks the clue machine's
    /// abort, which the slot's next observed frame applies.
    pub fn on_game_tick(&mut self, ctx: &mut ScriptCtx<'_>) {
        let held = ctx.compiled.hold;
        let _ = self.on_game_tick_with_input(ctx, held, None);
    }

    /// Deliver one borrowed tick inside the host input builder, with the same
    /// gate and seat tail as a posted tick.
    pub fn on_game_tick_lent(
        &mut self,
        ctx: &mut ScriptCtx<'_>,
        held: bool,
        input: &crate::native::snapshot_source::SnapshotInput<'_>,
        native: crate::native::snapshot_source::NativeFactsInput<'_>,
    ) -> LentOutcome {
        let held = held || ctx.compiled.hold;
        self.on_game_tick_with_input(ctx, held, Some((input, &native)))
    }

    fn on_game_tick_with_input(
        &mut self,
        ctx: &mut ScriptCtx<'_>,
        held: bool,
        lent: Option<(
            &crate::native::snapshot_source::SnapshotInput<'_>,
            &crate::native::snapshot_source::NativeFactsInput<'_>,
        )>,
    ) -> LentOutcome {
        self.observe_lifecycle();
        self.native_runtime.observe_run_policy_tick(ctx.tick);
        if self.state != RunState::Running || !self.want_run {
            self.evidence_wait_run = None;
            self.native_runtime.clear_note_progress();
            return LentOutcome::Refused;
        }
        if self.surface.is_some() {
            if let Some(failure) = trapped_failure(ctx) {
                self.stop_blocked(failure, ctx.tick);
                return LentOutcome::Refused;
            }
            let outcome = if let Some((input, native)) = lent {
                self.dispatch_lent(SurfaceWake::Tick { held }, ctx, input, native)
            } else if self.surface_input_delivery() == InputDelivery::Posted {
                self.surface
                    .as_ref()
                    .expect("surface checked above")
                    .on_game_tick_at(
                        ctx.tick,
                        self.runtime_context.native_input().lock().identity(),
                    );
                LentOutcome::Accepted
            } else {
                LentOutcome::Refused
            };
            if !matches!(outcome, LentOutcome::Accepted) {
                return outcome;
            }
            if held {
                self.seat_held_tick();
                return outcome;
            }
            self.tick_surface_native_seats(ctx);
            return outcome;
        }
        if self.compiled.is_none() {
            return LentOutcome::Refused;
        }
        self.ticks += 1;
        self.poll_compiled_frame(ctx);
        LentOutcome::Refused
    }

    /// Both real ticks and evidence wakes use the same compiled frame path.
    /// `Runtime::frame_context` observes the tick idempotently, so a wake can
    /// consume evidence but cannot replenish an already-spent event budget.
    fn poll_compiled_frame(&mut self, ctx: &mut ScriptCtx<'_>) {
        self.evidence_wait_run = None;
        let dispatch_open = self.dispatch_open();
        let Some(run) = self.compiled.as_mut() else {
            self.native_runtime.clear_note_progress();
            return;
        };
        if !dispatch_open
            || self.watchdog.frozen()
            || ctx.compiled.hold
            || self.guardian_held
            || self.seat_host_held
            || self.seat_session_held
        {
            self.native_runtime.clear_note_progress();
        }
        // Park this slot's interact queue in the ctx for the tick: the verbs
        // the card dispatches then land on the same drain the isolate's
        // forwarded requests ride.

        {
            ctx.compiled.interacts = Some(std::mem::take(&mut self.compiled_interacts));
        }
        let result = match trapped_failure(ctx) {
            Some(failure) => Ok(ScriptFlow::Blocked(failure)),
            None => {
                let mut retained = self
                    .retained
                    .as_ref()
                    .expect("compiled retention")
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                self.pair_evidence = Some(api::quest_progress::EvidenceStamp {
                    run: run.run,
                    tick: ctx.tick,
                    sequence: ctx.tick,
                });
                let service_authority = ctx.compiled.service_gate.and_then(|gate| {
                    self.seat_fence.current().map(|execution| {
                        crate::native::ServiceAuthority::new(execution, &self.seat_fence, gate)
                    })
                });
                let (result, interacts) = run.tick(
                    ctx,
                    &mut retained,
                    &mut self.native_runtime,
                    self.quest_pairs.as_deref(),
                    self.local_state.as_deref(),
                    compiled::SeatTickPorts {
                        authority: service_authority,
                        prompt: self
                            .seat
                            .as_mut()
                            .map(|seat| seat.as_mut() as &mut dyn crate::native::SeatPromptPort),
                    },
                );

                {
                    ctx.compiled.interacts = interacts;
                }
                run.finish_tick();
                result
            }
        };
        self.update_manual_route_run_from_fact_writer();
        if result.is_ok() {
            self.watchdog.stamp_scheduler(Instant::now());
        }

        {
            self.compiled_interacts = ctx.compiled.interacts.take().unwrap_or_default();
            self.compiled_interact_outcome_seqs.resize(
                self.compiled_interacts.len(),
                self.native_runtime.observed_walk_outcome.seq(),
            );
        }
        self.capture_native_seat_rows();

        self.capture_compiled_seat_interacts();
        let ready_observation = ctx.here.is_some()
            && ctx.snapshot.is_some_and(|snapshot| {
                snapshot.ingame()
                    && snapshot.scene_state() == 2
                    && !crate::native::death::hitpoints_zero(Some(snapshot.stats()))
            });
        if !ready_observation {
            self.native_runtime.clear_note_progress();
        }
        let wait_is_safe = matches!(&result, Ok(ScriptFlow::Continue))
            && ready_observation
            && !ctx.compiled.hold
            && !self.watchdog.frozen()
            && self.dispatch_open()
            && !self.guardian_held
            && !self.seat_host_held
            && !self.seat_session_held
            && !self.foreground_action_active()
            && !self.has_native_actions();
        if wait_is_safe {
            let (run_key, waits) = {
                let run = self.compiled.as_ref().expect("compiled run retained");
                (
                    run.run,
                    catch_unwind(AssertUnwindSafe(|| run.script.waits_for_evidence())),
                )
            };
            match waits {
                Ok(true) => self.evidence_wait_run = Some(run_key),
                Ok(false) => {}
                Err(payload) => {
                    self.fail_compiled(ScriptFailure {
                        code: "evidence-wait-panic".into(),
                        message: panic_message(&payload).into(),
                    });
                    return;
                }
            }
        }
        match result {
            Ok(ScriptFlow::Continue | ScriptFlow::Complete)
                if self.compiled.as_ref().is_some_and(|run| {
                    run.output.status.as_ref().is_some_and(|status| {
                        status.phase == crate::native::NativePhase::Blocked
                            && status.failure.is_some()
                    })
                }) =>
            {
                let failure = self
                    .compiled
                    .as_ref()
                    .and_then(|run| run.output.status.as_ref())
                    .and_then(|status| status.failure.clone())
                    .expect("terminal blocked status");
                self.stop_blocked(failure, ctx.tick);
            }
            Ok(ScriptFlow::Continue) => {}
            Ok(ScriptFlow::Blocked(failure)) => self.stop_blocked(failure, ctx.tick),
            Ok(ScriptFlow::Complete) => {
                if let Some(id) = self.seat_compiled_owner.take() {
                    if let Some(seat) = &mut self.seat {
                        let _ = seat.complete(id, false);
                    }
                }
                self.revoke_native_input();

                {
                    self.compiled_interacts.clear();
                    self.compiled_interact_outcome_seqs.clear();
                }
                self.terminal_native_status = self
                    .compiled
                    .as_ref()
                    .and_then(|run| run.output.status.as_ref().map(Arc::clone));
                self.teardown_compiled(StopReason::Completed);
                self.watchdog.cancel_clear();
                self.state = RunState::Idle;
                self.want_run = false;
                self.lifecycle_receipt = Some(ScriptLifecycleReceipt {
                    runtime_generation: self.runtime_generation,
                    state: ScriptTerminalState::Completed,
                    tick: ctx.tick,
                    reason: "completed".into(),
                });
                self.surface_subject_generation = None;
            }
            Err(failure) => self.fail_compiled(failure),
        }
    }

    fn publish_terminal_native_failure(
        &mut self,
        failure: ScriptFailure,
    ) -> Option<Arc<crate::native::ScriptStatus>> {
        use crate::native::NativeOutput;
        let run = self.compiled.as_mut()?;
        let status = crate::native::ScriptStatus {
            run: run.run,
            card: run.config.card(),
            phase: crate::native::NativePhase::Blocked,
            active_settings: run.config.revision(),
            pending_settings: run.pending.as_ref().map(|next| next.revision()),
            fields: run
                .output
                .status
                .as_ref()
                .map_or_else(|| Arc::from([]), |status| Arc::clone(&status.fields)),
            survival: run
                .output
                .status
                .as_ref()
                .map_or_else(crate::survival::SurvivalReport::default, |status| {
                    status.survival
                }),
            failure: Some(failure),
        };
        // Publish through the same change-only logging seam as card statuses.
        run.output.status(status);
        run.output.status.clone()
    }

    /// Use the operator Stop cleanup, retaining only the terminal diagnostic.
    /// A Blocked flow is terminal even when the card omitted its status;
    /// a published Blocked phase is terminal only when it carries a failure.
    fn stop_blocked(&mut self, failure: ScriptFailure, tick: u64) {
        if self.compiled.is_none() {
            let generation = self.runtime_generation;
            let reason = format!("{}: {}", failure.code, failure.message);
            self.stop_with_reason(StopReason::Error, "blocked");
            self.pending_logs.push(reason.clone());
            self.last_error = Some(reason.clone());
            self.lifecycle_receipt = Some(ScriptLifecycleReceipt {
                runtime_generation: generation,
                state: ScriptTerminalState::Failed,
                tick,
                reason,
            });
            return;
        }

        let status = self
            .publish_terminal_native_failure(failure)
            .expect("blocked compiled run");
        let generation = self.runtime_generation;
        self.stop();
        self.lifecycle_receipt = Some(ScriptLifecycleReceipt {
            runtime_generation: generation,
            state: ScriptTerminalState::Failed,
            tick,
            reason: status
                .failure
                .as_ref()
                .expect("blocked failure")
                .message
                .to_string(),
        });
        self.terminal_native_status = Some(status);
    }

    pub fn state(&self) -> RunState {
        self.state
    }

    /// The runtime that answers random-event claims: the slot incarnation and
    /// its runtime generation. Start, Stop, slot replacement and watchdog
    /// replacement change it; Pause and Resume keep it. The host compares it
    /// with the runtime a claim was made under.
    pub fn random_claim_runtime(&self) -> (u64, u64) {
        (self.incarnation, self.runtime_generation)
    }

    /// Inactive slots return the event to Host. Running Load scripts publish
    /// current ignore membership; running compiled scripts retain their edge claim.
    pub fn current_random_claim(&self, ev: &DetectedRandom) -> Option<RandomClaim> {
        if self.state != RunState::Running || !self.want_run {
            return Some(RandomClaim::Host);
        }
        let isolate = self.surface.as_ref()?;
        Some(if isolate.ignores_random(&ev.name) {
            RandomClaim::Handle
        } else {
            RandomClaim::Host
        })
    }

    /// The random-event rising-edge knock. Load reads its current cached
    /// ignore membership. Compiled scripts invoke `on_random` once per event.
    /// Idle / Paused / not-want-run slots answer `Host`.
    pub fn on_random(&mut self, ev: &DetectedRandom) -> RandomClaim {
        if self.state != RunState::Running || !self.want_run {
            return RandomClaim::Host;
        }

        if let Some(claim) = self.current_random_claim(ev) {
            return claim;
        }
        let Some(run) = &mut self.compiled else {
            return RandomClaim::Host;
        };
        match catch_unwind(AssertUnwindSafe(|| run.script.on_random(ev))) {
            Ok(claim) => claim,
            Err(payload) => {
                self.fail_compiled(ScriptFailure {
                    code: "random-panic".into(),
                    message: panic_message(&payload).into(),
                });
                RandomClaim::Host
            }
        }
    }

    /// Offer a Guardian Fight to this slot (design V11D 4.1): the shared
    /// Combat core against one exact event actor. Any child held before is
    /// replaced. A slot that never loaded a card can host the child.
    pub fn guardian_offer(
        &mut self,
        offer: FightOffer,
        selected: &Arc<api::game_data::SelectedGameData>,
    ) -> Result<(), FightReason> {
        if self.incarnation == 0 {
            return Err(FightReason::NoService);
        }
        let protected = self.compiled.as_ref().and_then(|run| {
            catch_unwind(AssertUnwindSafe(|| run.script.protected_items()))
                .ok()
                .flatten()
        });
        let run = crate::combat::guardian::child_run(
            self.incarnation,
            offer.token.serial,
            self.work_epoch,
        );
        let child = crate::combat::guardian::GuardianChild::begin(offer, run, selected, protected)?;
        self.guardian_revoke(FightCancel::Replaced);
        self.guardian = Some(Box::new(child));
        Ok(())
    }

    /// Revoke the held Guardian child before the next dispatch, whatever the
    /// card state: the cancellation is recorded for the Guardian's next read
    /// and the prayers the core raised go to the host's cleanup.
    pub fn guardian_revoke(&mut self, cancel: FightCancel) {
        let Some(child) = self.guardian.as_mut() else {
            return;
        };
        child.revoke(cancel);
        let owed = child.take_prayer_cleanup();
        self.stop_prayer_cleanup.merge(owed);
    }

    /// As [`Self::guardian_revoke`], for the child of `token` only.
    pub fn guardian_revoke_token(&mut self, token: FightToken, cancel: FightCancel) {
        if self.guardian_token() == Some(token) {
            self.guardian_revoke(cancel);
        }
    }

    /// The token of the held child, if any.
    pub fn guardian_token(&self) -> Option<FightToken> {
        self.guardian.as_ref().map(|child| child.token())
    }

    /// What the Guardian reads about the child of `token`; `None` when the
    /// slot holds no such child.
    pub fn guardian_read(&self, token: FightToken) -> Option<FightRead> {
        self.guardian
            .as_ref()
            .filter(|child| child.token() == token)
            .map(|child| child.read())
    }

    /// The Guardian folded the child's end: drop it. A child still alive is
    /// revoked first.
    pub fn guardian_release(&mut self, token: FightToken) {
        if self.guardian_token() != Some(token) {
            return;
        }
        if !self.guardian.as_ref().is_some_and(|child| child.done()) {
            self.guardian_revoke(FightCancel::SettingChanged);
        }
        self.guardian = None;
    }

    /// One observation of the Guardian child, in a frame the host built.
    /// `online` is the host's word that the session is current and ready
    /// apart from the Guardian's own hold, and that no manual takeover holds
    /// the account.
    pub fn guardian_tick(&mut self, ctx: &mut ScriptCtx<'_>, online: bool) {
        if let Some(child) = self.guardian.as_mut() {
            child.step(ctx, online);
        }
    }

    /// Whether an admitted action of the Guardian child waits for dispatch.
    pub fn guardian_has_actions(&self) -> bool {
        self.guardian
            .as_ref()
            .is_some_and(|child| child.has_actions())
    }

    /// The next admitted action of the Guardian child, custody released to the
    /// host dispatch.
    pub fn take_guardian_action(&mut self) -> Option<crate::native::HostAction> {
        self.guardian.as_mut()?.take_action()
    }

    /// The next admitted row the host dispatch sends. The Guardian child's
    /// rows go first. `child_only` leaves the card's own rows where they are:
    /// the Guardian holds the card, so only its child's rows may go out.
    pub fn take_dispatch_action(&mut self, child_only: bool) -> Option<crate::native::HostAction> {
        if let Some(action) = self.take_guardian_action() {
            return Some(action);
        }
        if child_only {
            return None;
        }
        self.take_native_action()
    }

    /// Run the single upkeep guard of the walk out for the child of `token`
    /// once for this observation (see
    /// [`crate::combat::guardian::GuardianChild::escape_upkeep`]).
    pub fn guardian_escape_upkeep(
        &mut self,
        token: FightToken,
        tick: u16,
        upkeep: impl FnOnce(&mut Option<crate::combat::WalkGuard>),
    ) -> Option<bool> {
        let child = self
            .guardian
            .as_mut()
            .filter(|child| child.token() == token)?;
        child.escape_upkeep(tick, upkeep)
    }

    /// The first click of the walk out of the child of `token` reached the
    /// Driver (see [`crate::combat::guardian::GuardianChild::escape_sent`]).
    pub fn guardian_escape_sent(&mut self, token: FightToken) {
        if let Some(child) = self
            .guardian
            .as_mut()
            .filter(|child| child.token() == token)
        {
            child.escape_sent();
        }
    }

    fn guardian_owns(&self, run: api::selected::RunKey) -> bool {
        self.guardian
            .as_ref()
            .is_some_and(|child| child.run() == run)
    }

    /// The ledger that owns `run`'s actions: the Guardian child's own, or the
    /// slot's.
    fn ledger_of(
        &mut self,
        run: api::selected::RunKey,
    ) -> Option<&mut Box<crate::native::ledger::Ledger>> {
        match self.guardian.as_mut() {
            Some(child) if child.run() == run => {
                child.ledger_for(run).and_then(|ledger| ledger.as_mut())
            }
            _ => self.native_runtime.ledger.as_mut(),
        }
    }

    pub fn memory_metrics(&self) -> Option<serde_json::Value> {
        self.surface
            .as_ref()
            .and_then(|surface| surface.memory_metrics())
    }

    pub fn memory_progress(&self) -> serde_json::Value {
        self.surface.as_ref().map_or_else(
            || serde_json::json!({}),
            |surface| surface.memory_progress(),
        )
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Latest ScriptRunner.stop receipt. Reading it never drains panel logs.
    pub fn lifecycle_receipt(&self) -> Option<ScriptLifecycleReceipt> {
        self.lifecycle_receipt.clone()
    }
    /// Generation whose Failed, Stopped, or Completed lifecycle releases host navigation.
    /// Copies only the scalar; the receipt's diagnostic remains borrowed in place.
    pub fn terminal_lifecycle_generation(&self) -> Option<u64> {
        let receipt = self.lifecycle_receipt.as_ref()?;
        matches!(
            receipt.state,
            ScriptTerminalState::Failed
                | ScriptTerminalState::Stopped
                | ScriptTerminalState::Completed
        )
        .then_some(receipt.runtime_generation)
    }

    /// Reason of the latest lifecycle receipt when a run at or after
    /// `generation` ended Failed. A watchdog restart issues a newer
    /// generation, so that run's failure counts; an older generation belongs
    /// to an earlier run. The reason stays borrowed in place.
    pub fn failed_lifecycle_since(&self, generation: u64) -> Option<&str> {
        self.lifecycle_receipt
            .as_ref()
            .filter(|receipt| {
                receipt.state == ScriptTerminalState::Failed
                    && receipt.runtime_generation >= generation
            })
            .map(|receipt| receipt.reason.as_str())
    }

    /// Drain isolate tick / `this.log` lines. Tick errors update
    /// [`Self::last_error`]. Copies are kept for [`Self::take_pending_logs`].
    pub fn drain_logs(&mut self) -> Vec<String> {
        self.observe_lifecycle();
        let (logs, outcomes, stopped, script_stop) = match &self.surface {
            Some(isolate) => {
                let logs = isolate.drain_logs();
                let outcomes = isolate.drain_tick_outcomes();
                (
                    logs,
                    outcomes,
                    isolate.stopped(),
                    isolate.script_stop_receipt(),
                )
            }
            None => (Vec::new(), Vec::new(), false, None),
        };
        for outcome in outcomes {
            match outcome {
                crate::surface::TickOutcome::Error {
                    tick,
                    generation,
                    message,
                } => {
                    self.last_error = Some(format!("tick {tick}: {message}"));
                    self.active_tick_error_generation = Some(generation);
                }
                crate::surface::TickOutcome::Success { generation, .. }
                    if self.active_tick_error_generation == Some(generation) =>
                {
                    self.last_error = None;
                    self.active_tick_error_generation = None;
                }
                crate::surface::TickOutcome::Success { .. } => {}
            }
        }
        self.pending_logs.extend(logs.iter().cloned());
        if stopped {
            let runtime_generation = self.runtime_generation;
            match script_stop {
                // The runtime ended the run itself: a failed card, not a
                // stop the script asked for.
                Some(crate::surface::ScriptStopReceipt {
                    tick,
                    reason,
                    failure: Some(code),
                }) => self.stop_blocked(
                    ScriptFailure {
                        code: Arc::from(code),
                        message: Arc::from(reason),
                    },
                    tick,
                ),
                Some(receipt) => {
                    self.stop();
                    api::host_log!(
                        api::hostlog::Category::ScriptLifecycle,
                        api::hostlog::Level::Info,
                        "script requested stop tick={} reason={}",
                        receipt.tick,
                        receipt.reason
                    );
                    self.last_error = Some(format!(
                        "script requested stop on tick {}: {}",
                        receipt.tick, receipt.reason
                    ));
                    self.lifecycle_receipt = Some(ScriptLifecycleReceipt {
                        runtime_generation,
                        state: ScriptTerminalState::Stopped,
                        tick: receipt.tick,
                        reason: receipt.reason,
                    });
                    self.runtime_context.set_stop_reason(
                        self.lifecycle_receipt
                            .as_ref()
                            .map(|receipt| receipt.reason.clone()),
                    );
                }
                None => self.stop(),
            }
            self.observe_lifecycle();
        }
        self.sync_runtime_state();
        logs
    }

    /// Take log lines staged by [`Self::drain_logs`] (panel log pane).
    pub fn take_pending_logs(&mut self) -> Vec<String> {
        self.observe_lifecycle();
        std::mem::take(&mut self.pending_logs)
    }

    /// Whether a surface run is installed.
    pub fn surface_active(&self) -> bool {
        self.surface.is_some()
    }

    /// Borrow the active run for cross-crate surface-owner tests.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn with_surface_run_for_test<R>(
        &mut self,
        inspect: impl FnOnce(&mut dyn SurfaceRun) -> R,
    ) -> Option<R> {
        self.surface.as_mut().map(|run| inspect(run.as_mut()))
    }

    /// Whether the surface retains facts from an accepted snapshot.
    #[doc(hidden)]
    pub fn has_posted_snapshot(&self) -> bool {
        self.posted_snapshot_facts().is_some()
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

/// An unheld running script standing on a random event's trap square (the Maze
/// or the Mime stage). Only that event's own solution leads off the square,
/// and an unheld frame means the host guardian is not running one (it gave
/// up, was explicitly ignored, or random events are off). Native and Load
/// scripts take the same terminal Blocked Stop rather than running against
/// a world they cannot leave through ordinary work.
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

#[cfg(test)]
#[path = "slot/seat_wire_tests.rs"]
mod seat_wire_tests;
