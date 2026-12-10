//! LoadIsolate runs one V8 isolate on its own thread.

mod drains;
mod frame_ack;
mod inputs;
mod log_pump;
mod session_work;
mod spawn;
mod stop_join;
#[path = "isolate/supervisor.rs"]
mod supervisor;
#[path = "isolate/teardown.rs"]
mod teardown;
mod teardown_execution;
mod teardown_hook;
mod testing;
#[path = "isolate/thread.rs"]
mod thread;
#[path = "isolate/validation.rs"]
mod validation;
pub use supervisor::{capacity_status as isolate_capacity_status, IsolateCapacityStatus};
pub use validation::{
    validation_batch_prefix_len, validation_card_fits, CardValidation, ValidationBatch,
    ValidationError, MAX_VALIDATION_BATCH_CARDS,
};

use self::teardown::Teardown;
pub use self::teardown::TeardownProof;
use frame_ack::*;
use session_work::*;
#[cfg(feature = "test-hooks")]
pub use spawn::TestCard;
pub(crate) use spawn::{GameplayFactory, IsolateLoad};
#[cfg(feature = "test-hooks")]
pub(super) use thread::wire_for_test;
use thread::{isolate_main, IsolateHost};

use super::bindings::{wire_runtime, WireInputs};
use super::snapshot::{
    dispatch_native_events, key_string, materialize_settings_bag, materialize_snapshot,
};
use super::v8_runtime::{HeldPromise, JsError, Runtime};
use crate::library::shape::LoadShape;
use script::surface::StopCompletion;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A failed isolate may poison a shared lock before it is retired; keep its state for teardown
/// instead of propagating the failure process-wide.
fn lock_after_isolate_failure<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Failures before an isolate thread has been created.
#[derive(Debug, thiserror::Error)]
pub enum LoadIsolateError {
    /// The embedder did not initialize V8 at its process root.
    #[error("V8 platform is not bootstrapped: call script::bootstrap_v8_platform() on main before creating any JavaScript runtime worker threads")]
    PlatformNotBootstrapped,
    #[error("V8 platform bootstrap must run on the process main thread")]
    PlatformNotMainThread,
    #[error("JS deadline supervisor: {0}")]
    Supervisor(String),
    #[error("JS deadline supervisor is at capacity")]
    SupervisorCapacity,
    #[error("JS quarantine full (A={quarantined}, retiring J={retiring_gameplay}, retiring V={retiring_validation}); wait for actual isolate join")]
    QuarantineFull {
        quarantined: usize,
        retiring_gameplay: usize,
        retiring_validation: usize,
    },
    #[error("JS isolate admission at process cap (active={active}, retiring J={retiring_gameplay}, retiring V={retiring_validation})")]
    IsolateCapacity {
        active: usize,
        retiring_gameplay: usize,
        retiring_validation: usize,
    },
    /// The operating system refused to create the isolate thread.
    #[error("isolate thread: {0}")]
    ThreadSpawn(#[source] std::io::Error),
    /// A test spawn's raw origin did not prepare to the expected shape.
    #[cfg(any(test, feature = "test-hooks"))]
    #[error("test origin preparation: {0}")]
    TestPreparation(String),
}

static NEXT_PAINT_GENERATION: AtomicU64 = AtomicU64::new(1);
static LIVE_RUNTIMES: AtomicUsize = AtomicUsize::new(0);

/// Runaway bound shared by the dispatch watchdog and Pause; one normal tick lets slow work finish
/// while still bounding a non-yielding execution.
const EXECUTION_WATCHDOG_HORIZON: Duration = Duration::from_millis(600);
/// The exactly-once onStop getter/body/log drain keeps its independent,
/// deliberately short teardown budget.
const ON_STOP_DEADLINE: Duration = Duration::from_millis(50);
/// `in_flight` tick id for a live `recoveryAnchor` eval (not a game tick).
const RECOVERY_ANCHOR_TICK: u64 = u64::MAX;
/// Reserved execution id for synchronous client-frame listener dispatch.
pub(super) const FRAME_CALLBACK_TICK: u64 = u64::MAX - 1;
const LIFECYCLE_HOOK_TICK: u64 = u64::MAX - 2;
/// A frame receipt should arrive before the execution watchdog expires; this
/// final bound also covers a disconnected or otherwise unresponsive isolate.
const CLIENT_FRAME_ACK_TIMEOUT: Duration = Duration::from_millis(800);
const CLIENT_FRAME_ACK_POLL: Duration = Duration::from_millis(100);
/// How long setup waits for V8 creation and startup evaluation before the
/// owning isolate handle interrupts it.
pub(crate) const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
/// Validation uses a shorter independent deadline because it is a
/// throwaway candidate check, not a live Start.
const VALIDATION_TIMEOUT: Duration = Duration::from_secs(2);
/// How long `join` waits for the isolate thread after Stop + terminate
/// before abandoning it: a stuck isolate must never freeze the caller.
const JOIN_TIMEOUT: Duration = Duration::from_secs(2);
/// The explicit stack reservation of each admitted isolate thread.
const ISOLATE_STACK: usize = 2 * 1024 * 1024;
/// Heap cap for the isolate (~64 MB, the brief's number).
const MAX_HEAP: usize = 64 * 1024 * 1024;

/// The ClientAdapter readers that need the projection scene.
const PROJECTION_READERS: [&str; 3] = ["locBox", "overlayPosWorld", "projectAreaGameWorld"];

/// Whether the card or a sibling names a projection reader as a whole identifier; one scan per
/// start. A computed-property reader raises the demand on first call.
pub(crate) fn names_projection_reader(js: &str, siblings: &[(String, String)]) -> bool {
    fn names(text: &str) -> bool {
        PROJECTION_READERS.iter().any(|reader| {
            text.match_indices(reader).any(|(at, _)| {
                let ident = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
                let before = text[..at].chars().next_back();
                let after = text[at + reader.len()..].chars().next();
                !before.is_some_and(ident) && !after.is_some_and(ident)
            })
        })
    }
    names(js) || siblings.iter().any(|(_, source)| names(source))
}

/// Bounded pairing metadata for one isolate's mouse gestures; overflow invalidates every unmatched
/// pair.
const MAX_MOUSE_GESTURES: usize = 32;
/// Commands the host may leave unconsumed before it stops queueing ticks and deltas (~19 s at one
/// each); past it the thread is wedged. Operator commands are never dropped.
const MAX_QUEUED_COMMANDS: usize = 64;

struct SnapshotMessage {
    bytes: Vec<u8>,
    #[cfg(feature = "memory-profile")]
    _lease: crate::runtime::memory_profile::SnapshotLease,
}
use script::interact::QueuedInteract;
use script::native::recovery_hints::RecoveryHintsCell;
use script::native::seat_rows::{HeldWaitFacts, QueuedSeatBatch};

/// What one dispatched `Tick` command does on the isolate thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TickMode {
    /// A game tick: record the tick, step every machine, run the script.
    Full,
    /// An evidence wake: recheck parked waits against the changed snapshot
    /// without advancing game-tick listeners, machines or the loop.
    WaitOnly,
    /// A seat answer wake: step, resume and settle only rows the posted page changed; only
    /// terminals after `release_floor` (the last accepted dispatch) release their awaits.
    SeatPage { release_floor: u64 },
}

/// The commands the isolate thread runs, by the part of the isolate each one drives.
enum IsolateCmd {
    Run(RunCmd),
    Input(InputCmd),
    Host(HostCmd),
}

/// Ticks, frames and the session that drives the script's run.
enum RunCmd {
    Tick {
        tick: u64,
        generation: u64,
        input_identity: u64,
        evidence_sequence: u64,
        mode: TickMode,
    },
    /// One host-owned client main-loop frame; acknowledged after callback dispatch.
    ClientFrame,
    /// A session boundary. `keep_work`: hold the script's work for the next
    /// logged-in session instead of ending it.
    ResetSession {
        keep_work: bool,
        /// The work generation this reset opened: only the reset of the
        /// current generation restates the parked waits.
        generation: u64,
        /// The slot-owned RunKey for the new connection/session.
        execution: Option<api::identity::ExecutionId>,
        /// Walk rows discarded before host delivery. Their live waits must
        /// request the route again through the new session's seat.
        undelivered_walks: Vec<u64>,
    },
    /// An old-generation tick finished after the reset drained the host queue; re-arm its discarded
    /// wait on the isolate thread.
    RearmDiscardedWalk(u64),
    /// The owner is ready after a kept boundary: re-stamp pending starts with its session without
    /// resetting retained work.
    AlignExecution(api::identity::ExecutionId),
    /// Latch manual movement before a queued Pause, even if the snapshot is pending.
    ManualWalkTakeover(u64),
    Pause,
    Resume,
    /// Isolate teardown; `invoke_hook` is true for operator join and self-stop, false for raw Drop.
    Stop {
        invoke_hook: bool,
    },
}

/// The host's data for the isolate: its snapshot, channel deliveries, settings, loadouts, recovery
/// hints, run context and world type.
enum InputCmd {
    /// The host's FlatBuffer snapshot blob (`isolate.fbs`), decoded on the isolate thread into the
    /// JS scene before the next tick. Never a JSON string.
    Snapshot(SnapshotMessage),
    /// Play-owned BroadcastChannel deliveries, encoded as an InteractBatch
    /// on the existing FlatBuffer wire.
    Channel(Vec<u8>),
    /// Merged operator settings bag for the prelude's `this.settings.*`,
    /// built on the isolate thread as V8 values (never JSON text).
    Settings(serde_json::Map<String, serde_json::Value>),
    /// Available loadouts. Rust keeps them for `selectedLoadout`.
    Loadouts(Vec<api::loadout::Loadout>),
    /// The slot's recovery hints, which outlive this isolate.
    RecoveryHints(std::sync::Arc<RecoveryHintsCell>),
    /// The owning slot's run-fenced compatibility context.
    RuntimeContext(Arc<script::surface::ScriptRuntimeContext>),
    /// The slot's bound world type, read by the compat spell checks.
    WorldMembers(api::selected::Truth),
}

/// Paint, recovery, probes and the test seams.
enum HostCmd {
    /// One-shot script-local paint button, tagged with the isolate
    /// work generation so a stale overlay cannot land on a later script.
    PaintClick {
        id: String,
        generation: u64,
    },
    /// Persistent strip/rail/tabs selection, tagged with the isolate
    /// work generation so a stale overlay cannot land on a later script.
    PaintSelect {
        key: String,
        name: String,
        generation: u64,
    },
    /// Generation-bound `recoveryAnchor` sample, evaluated with the runaway bound; the reply is a
    /// FlatBuffer interact.
    RecoveryAnchor {
        generation: u64,
    },
    Probe(String, Sender<Result<serde_json::Value, String>>),
    /// Test seam: hold the isolate thread until the gate opens, after
    /// telling the caller that the thread reached this command.
    #[cfg(feature = "test-hooks")]
    TestBlock {
        release: std::sync::Arc<(Mutex<bool>, std::sync::Condvar)>,
        entered: std::sync::Arc<(Mutex<bool>, std::sync::Condvar)>,
    },
    /// Test seam: a command that does nothing.
    #[cfg(feature = "test-hooks")]
    TestNoop,
    /// Test seam: read V8's account of the isolate's memory, after a full collection when
    /// `collect` is set.
    #[cfg(feature = "test-hooks")]
    TestHeapUsage {
        collect: bool,
        reply: std::sync::mpsc::Sender<crate::HeapUsage>,
    },
}

/// The isolate thread's end of the command channel. Every receive
/// releases one slot of the host's [`MAX_QUEUED_COMMANDS`] backlog.
struct CmdQueue {
    rx: Receiver<IsolateCmd>,
    queued: std::sync::Arc<AtomicUsize>,
}

impl CmdQueue {
    fn recv(&self) -> Option<IsolateCmd> {
        let cmd = self.rx.recv().ok()?;
        self.queued
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        Some(cmd)
    }

    fn try_recv(&self) -> Option<IsolateCmd> {
        let cmd = self.rx.try_recv().ok()?;
        self.queued
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        Some(cmd)
    }
}

enum ThreadMsg {
    Log(String),
    /// The isolate thread processed the session reset that opened
    /// `generation`: every tick of the previous connection has finished.
    SessionReset {
        generation: u64,
    },
    /// A diagnostic from one tick, kept apart from user log lines so a user message cannot clear
    /// the active tick error.
    TickError {
        tick: u64,
        generation: u64,
        message: String,
    },
    /// A watchdog/Pause/session terminate cut script JS. The owning slot
    /// must recreate the isolate; in-place single-flight recovery is unsafe.
    ScriptCut,
    /// The isolate ended its own run: ScriptRunner.stop with its bounded
    /// script reason, or a runtime failure that is final.
    ScriptStopped(ScriptStopReceipt),
    /// The isolate's run is over: ScriptRunner.stop, the heap limit, or the
    /// host's Stop.
    Stopped,
    /// The work one tick produced for the host; see `WorkMsg`.
    Work(WorkMsg),
}

/// The results one tick's isolate work sends the host; each folds into the host state of its tick.
enum WorkMsg {
    /// The tick's shim interact queue, a FlatBuffer batch forwarded after the tick's JS finished.
    Interact {
        bytes: Vec<u8>,
        generation: u64,
        observed_walk_outcome_seq: u64,
    },
    /// The tick's typed I-seat producer batch, decoded only on the host side.
    SeatBatch {
        bytes: Vec<u8>,
        generation: u64,
        observed_walk_outcome_seq: u64,
        machine_events: Vec<script::native::seat_rows::SeatMachineEvent>,
    },
    IgnoredRandoms(Vec<String>),
    /// The tick whose work has fully finished. `report_errors` is false for
    /// operator Pause cancellation: termination is not a script diagnostic.
    Completed {
        tick: u64,
        generation: u64,
        successful: bool,
        report_errors: bool,
    },
    /// A non-tick isolate command finished; clear matching `in_flight`.
    InFlightDone {
        generation: u64,
        tick: u64,
    },
    /// The tick's recorded paint frame; crosses as the typed value with no FlatBuffer, and every
    /// reader shares one frame.
    Paint(std::sync::Arc<script::paint::ScriptPaint>),
}

use script::surface::TickOutcome;

/// One JS bot in its own V8 isolate, spawned on Start; commands reach the thread through a channel,
/// and ticks run on observed game-tick edges with stale ticks skipped.
pub struct LoadIsolate {
    #[cfg(feature = "memory-profile")]
    counters: std::sync::Arc<crate::runtime::memory_profile::Counters>,
    #[cfg(feature = "memory-profile")]
    last_completed: std::sync::atomic::AtomicU64,
    #[cfg(feature = "memory-profile")]
    dispatched: std::sync::atomic::AtomicU64,
    work_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    walking_ownership: std::sync::Arc<crate::machine::WalkingOwnership>,
    /// Rust-only Load journal lease shared with the isolate thread. Native
    /// v2 tick cards and compatibility cards use the same journal adapter.
    compat_journal: Option<std::sync::Arc<crate::compat::quest_journal::CompatJournalLease>>,
    /// Host-owned paint-frame identity, bumped on reset so a stale overlay cannot match a later
    /// isolate.
    paint_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Number of native frame listeners in this isolate. The host frame
    /// producer reads this before sending a synchronous client-frame command.
    frame_interest: std::sync::Arc<AtomicUsize>,
    /// Set by the native `reader.locBox` callback, read by the slot publisher.
    loc_projection_interest: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// One outstanding client-frame command and its receipt; a timed-out dispatch stays pending
    /// until its late receipt drains.
    frame_ack_state: Arc<Mutex<FrameAckState>>,
    frame_dispatch: Arc<FrameDispatch>,
    frame_ready: Arc<std::sync::atomic::AtomicBool>,
    stopped: std::sync::atomic::AtomicBool,
    /// One bounded, non-consuming terminal receipt for ScriptRunner.stop.
    script_stop: Mutex<Option<ScriptStopReceipt>>,
    tx: Sender<IsolateCmd>,
    /// Commands sent on `tx` and not yet received by the isolate thread.
    /// Bounds the channel: see [`MAX_QUEUED_COMMANDS`].
    queued: std::sync::Arc<AtomicUsize>,
    /// The latest snapshot post was refused; the next tick is refused with
    /// it, keeping each tick paired with its scene.
    snapshot_refused: AtomicBool,
    rx: Mutex<Receiver<ThreadMsg>>,
    logs: Arc<Mutex<Vec<String>>>,
    /// Typed diagnostics collected while each tick runs. Kept separate from
    /// user-authored `Log` messages so slot state cannot be driven by text.
    tick_errors: Mutex<HashMap<(u64, u64), Vec<String>>>,
    /// Completed tick outcomes waiting for the owning slot to consume them.
    tick_outcomes: Mutex<Vec<TickOutcome>>,
    /// Generation with a queued active-error outcome. Successful ticks are
    /// reported only while this is set, avoiding an allocation per tick.
    tick_outcome_error_generation: Mutex<Option<u64>>,
    /// Set when the isolate confirms that a terminate cut script JS.
    /// The owning slot consumes this once and recreates the runtime.
    script_cut: AtomicBool,
    /// Interact requests forwarded by the tick thread (the shim
    /// `Bank`/`Banking` queue), drained by the host like logs.
    interacts: Mutex<Vec<QueuedInteract>>,
    /// Test observation of every current-generation interact batch exactly
    /// as the isolate thread encoded it, before host decoding.
    #[cfg(any(test, feature = "test-hooks"))]
    interact_wire: Mutex<Vec<Vec<u8>>>,
    /// Watchdog lifecycle facts are separate from gameplay interactions.
    lifecycle: Mutex<Vec<script::interact::InteractReq>>,
    /// Ordered typed seat batches, each retaining its source generation and
    /// one push-time walk outcome stamp for the physical wire batch.
    seat_batches: Mutex<VecDeque<QueuedSeatBatch>>,
    /// AbortWalk release rows from the dropped connection, held until the
    /// isolate has processed the reconnect reset and then drained normally.
    held_releases: Mutex<Vec<QueuedInteract>>,
    /// A reconnect holds release rows from stale generation batches until
    /// the reset fence is processed; gameplay rows are discarded.
    holding_releases: AtomicBool,
    /// The generation of a reconnect reset the isolate thread has not
    /// processed yet, so stale release rows are not exposed before then.
    held_fence: Mutex<Option<u64>>,
    /// The latest forwarded paint frame, shared with every reader instead of copied.
    paint: Mutex<Option<std::sync::Arc<script::paint::ScriptPaint>>>,
    /// The bot instance's random-ignore list, forwarded by the tick
    /// thread whenever it changes (same source as the old probe path).
    ignored_randoms: Mutex<Vec<String>>,
    handle: Option<JoinHandle<()>>,
    /// Thread-safe handle that terminates a runaway tick; armed until the isolate thread returns
    /// and clears it (a cancel here would race the interrupt).
    terminate: Arc<OnceLock<v8::IsolateHandle>>,
    /// Setup receiver plus deadline; resolved from the slot observe.
    setup: Mutex<SetupState>,
    /// The tick currently being dispatched and when it was sent; the
    /// thread clears it when the tick completes.
    in_flight: Mutex<Option<(u64, u64, Instant)>>,
    /// Shared Stop/`onStop` phase. Join, Drop, and the isolate thread
    /// serialize tick-unwind vs hook vs Done under this mutex.
    teardown: std::sync::Arc<Mutex<Teardown>>,
    /// Per-isolate invoke/finish/worker evidence. Clone before Drop.
    proof: TeardownProof,
    /// Test seam: the host watchdog never interrupts a slow execution.
    #[cfg(feature = "test-hooks")]
    watchdog_suppressed: AtomicBool,
}

/// ScriptRunner.stop receipt copied off the isolate thread. This is a
/// single bounded value, independent of the panel's destructive log queue.
use script::surface::ScriptStopReceipt;

/// Non-blocking isolate boot result. Commands already queue until setup
/// finishes, so the host never waits on V8 creation on the caller thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ready {
    Pending,
    Ready,
    Failed(String),
}

/// Holds the isolate thread blocked until it drops (test seam).
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub struct ThreadBlock {
    gate: std::sync::Arc<(Mutex<bool>, std::sync::Condvar)>,
}

#[cfg(feature = "test-hooks")]
impl Drop for ThreadBlock {
    fn drop(&mut self) {
        let (lock, cv) = &*self.gate;
        *lock.lock().expect("test thread gate mutex is not poisoned") = true;
        cv.notify_all();
    }
}

enum SetupMessage {
    /// Published immediately after Runtime creation, before any
    /// user-influenced startup evaluation.
    Interrupt(v8::IsolateHandle),
    /// Final setup result after wiring the runtime and loading the module.
    Ready(Result<(), String>),
}

enum SetupState {
    Pending {
        rx: Receiver<SetupMessage>,
        deadline: Instant,
    },
    Ready,
    Failed(String),
}
