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
mod validation_shard;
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
use thread::{isolate_main, IsolateHost};
pub(super) use thread::{wire_card, CardWireFailure};

use super::bindings::{wire_runtime, WireInputs};
use super::engine::InterruptHandle;
use super::js_runtime::{HeldPromise, JsError, Runtime};
use super::snapshot::{dispatch_native_events, materialize_settings_bag, materialize_snapshot};
use crate::library::shape::LoadShape;
use script::surface::StopCompletion;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

fn lock_after_isolate_failure<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Failures before an isolate thread has been created.
#[derive(Debug, thiserror::Error)]
pub enum LoadIsolateError {
    #[error("V8 platform is not bootstrapped: call script::bootstrap_v8_platform() on main before creating any JavaScript runtime worker threads")]
    PlatformNotBootstrapped,
    #[error("V8 platform bootstrap must run on the process main thread")]
    PlatformNotMainThread,
    #[error("JS deadline supervisor: {0}")]
    Supervisor(String),
    #[error("JS deadline supervisor is at capacity")]
    SupervisorCapacity,
    #[error("JS quarantine full (A={quarantined}, retiring J={retiring_gameplay}); wait for actual isolate join")]
    QuarantineFull {
        quarantined: usize,
        retiring_gameplay: usize,
    },
    #[error(
        "JS isolate admission at process cap (active={active}, retiring J={retiring_gameplay})"
    )]
    IsolateCapacity {
        active: usize,
        retiring_gameplay: usize,
    },
    #[error("isolate thread: {0}")]
    ThreadSpawn(#[source] std::io::Error),
    #[cfg(any(test, feature = "test-hooks"))]
    #[error("test origin preparation: {0}")]
    TestPreparation(String),
}

static NEXT_PAINT_GENERATION: AtomicU64 = AtomicU64::new(1);
static LIVE_RUNTIMES: AtomicUsize = AtomicUsize::new(0);

const EXECUTION_WATCHDOG_HORIZON: Duration = Duration::from_millis(600);
const ON_STOP_DEADLINE: Duration = Duration::from_millis(50);
const RECOVERY_ANCHOR_TICK: u64 = u64::MAX;
/// Reserved execution id for synchronous client-frame listener dispatch.
pub(super) const FRAME_CALLBACK_TICK: u64 = u64::MAX - 1;
const LIFECYCLE_HOOK_TICK: u64 = u64::MAX - 2;
const CLIENT_FRAME_ACK_TIMEOUT: Duration = Duration::from_millis(800);
const CLIENT_FRAME_ACK_POLL: Duration = Duration::from_millis(100);
/// How long setup waits for V8 creation and startup evaluation before the
/// owning isolate handle interrupts it.
pub(crate) const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
const VALIDATION_TIMEOUT: Duration = Duration::from_secs(2);
const JOIN_TIMEOUT: Duration = Duration::from_secs(2);
const ISOLATE_STACK: usize = 4 * 1024 * 1024;
const MAX_HEAP: usize = 64 * 1024 * 1024;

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

const MAX_MOUSE_GESTURES: usize = 32;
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
    Full,
    WaitOnly,
    SeatPage { release_floor: u64 },
}

enum IsolateCmd {
    Run(RunCmd),
    Input(InputCmd),
    Host(HostCmd),
}

enum RunCmd {
    Tick {
        tick: u64,
        generation: u64,
        input_identity: u64,
        evidence_sequence: u64,
        mode: TickMode,
    },
    ClientFrame,
    ResetSession {
        keep_work: bool,
        generation: u64,
        execution: Option<api::identity::ExecutionId>,
        undelivered_walks: Vec<u64>,
    },
    RearmDiscardedWalk(u64),
    AlignExecution(api::identity::ExecutionId),
    Pause {
        preserve_walks: bool,
    },
    Resume,
    Stop {
        invoke_hook: bool,
    },
}

enum InputCmd {
    Snapshot(SnapshotMessage),
    Channel(Vec<u8>),
    Settings(serde_json::Map<String, serde_json::Value>),
    Loadouts(Vec<api::loadout::Loadout>),
    RecoveryHints(std::sync::Arc<RecoveryHintsCell>),
    RuntimeContext(Arc<script::surface::ScriptRuntimeContext>),
    WorldMembers(api::selected::Truth),
}

enum HostCmd {
    PaintClick {
        id: String,
        generation: u64,
    },
    PaintSelect {
        key: String,
        name: String,
        generation: u64,
    },
    RecoveryAnchor {
        generation: u64,
    },
    Probe(String, Sender<Result<serde_json::Value, String>>),
    #[cfg(feature = "test-hooks")]
    TestBlock {
        release: std::sync::Arc<(Mutex<bool>, std::sync::Condvar)>,
        entered: std::sync::Arc<(Mutex<bool>, std::sync::Condvar)>,
    },
    #[cfg(feature = "test-hooks")]
    TestNoop,
    #[cfg(feature = "test-hooks")]
    TestHeapUsage {
        collect: bool,
        reply: std::sync::mpsc::Sender<crate::HeapUsage>,
    },
}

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
    SessionReset {
        generation: u64,
    },
    TickError {
        tick: u64,
        generation: u64,
        message: String,
    },
    ScriptCut,
    ScriptStopped(ScriptStopReceipt),
    Stopped,
    Work(WorkMsg),
}

enum WorkMsg {
    Interact {
        bytes: Vec<u8>,
        generation: u64,
        observed_walk_outcome_seq: u64,
    },
    SeatBatch {
        bytes: Vec<u8>,
        generation: u64,
        observed_walk_outcome_seq: u64,
        machine_events: Vec<script::native::seat_rows::SeatMachineEvent>,
    },
    IgnoredRandoms(Vec<String>),
    Completed {
        tick: u64,
        generation: u64,
        successful: bool,
        report_errors: bool,
    },
    InFlightDone {
        generation: u64,
        tick: u64,
    },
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
    compat_journal: Option<std::sync::Arc<crate::compat::quest_journal::CompatJournalLease>>,
    paint_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    frame_interest: std::sync::Arc<AtomicUsize>,
    loc_projection_interest: std::sync::Arc<std::sync::atomic::AtomicBool>,
    frame_ack_state: Arc<Mutex<FrameAckState>>,
    frame_dispatch: Arc<FrameDispatch>,
    frame_ready: Arc<std::sync::atomic::AtomicBool>,
    stopped: std::sync::atomic::AtomicBool,
    script_stop: Mutex<Option<ScriptStopReceipt>>,
    tx: Sender<IsolateCmd>,
    queued: std::sync::Arc<AtomicUsize>,
    snapshot_refused: AtomicBool,
    rx: Mutex<Receiver<ThreadMsg>>,
    logs: Arc<Mutex<Vec<String>>>,
    tick_errors: Mutex<HashMap<(u64, u64), Vec<String>>>,
    tick_outcomes: Mutex<Vec<TickOutcome>>,
    tick_outcome_error_generation: Mutex<Option<u64>>,
    script_cut: AtomicBool,
    interacts: Mutex<Vec<QueuedInteract>>,
    #[cfg(any(test, feature = "test-hooks"))]
    interact_wire: Mutex<Vec<Vec<u8>>>,
    lifecycle: Mutex<Vec<script::interact::InteractReq>>,
    seat_batches: Mutex<VecDeque<QueuedSeatBatch>>,
    held_releases: Mutex<Vec<QueuedInteract>>,
    holding_releases: AtomicBool,
    held_fence: Mutex<Option<u64>>,
    paint: Mutex<Option<std::sync::Arc<script::paint::ScriptPaint>>>,
    ignored_randoms: Mutex<Vec<String>>,
    handle: Option<JoinHandle<()>>,
    terminate: Arc<OnceLock<InterruptHandle>>,
    setup: Mutex<SetupState>,
    in_flight: Mutex<Option<(u64, u64, Instant)>>,
    teardown: std::sync::Arc<Mutex<Teardown>>,
    proof: TeardownProof,
    #[cfg(feature = "test-hooks")]
    watchdog_suppressed: AtomicBool,
}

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
    Interrupt(InterruptHandle),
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
