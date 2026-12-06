//! Process-wide work admission, request threads and the background worker.
//!
//! Each registered request-thread family gets one short-lived thread per job.
//! Its yields continue on that thread. The background worker serves only the
//! families that have not migrated. One ledger retains identity, cancellation,
//! job slots, declared bytes, operation handles and unconsumed terminals.
//! Ordinary steps request a yield after 64 work units or 10 ms.

use api::identity::{
    Cancellation, ProcessIncarnation, ProcessOrigin, RequestId, RequestIdMinter, WorkIdentity,
};
use api::process_condition::{ProcessConditions, ProcessServiceCode};
use api::work::{
    AdmissionBounds, CooperativeViolation, JobState, LedgerError, MonotonicClock, ProgressReport,
    RetainedState, SharedCancellation, SliceBudget, WorkCharge, WorkFamily, WorkProgress,
    WorkPublications,
};
use parking_lot::{Condvar, Mutex};
use std::any::{Any, TypeId};
use std::cell::UnsafeCell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
pub mod cancellation;

mod ledger;
mod progress;
mod service;
mod submit;
mod worker;

/// Work units allowed in one dispatch.
pub const WORK_UNITS_PER_SLICE: u32 = 64;
/// Soft elapsed-time checkpoint for ordinary dispatches. Returning after
/// this bound is reported as an overrun, not a cooperation failure.
pub const WORK_SLICE: Duration = Duration::from_millis(10);
/// One verify-and-decode of the pinned 274/289 gathering family (at most
/// 1,411,973 embedded input bytes). Only the first Profile Prepare step may
/// use this qualified allowance; later steps return to the ordinary quantum.
pub(crate) const GATHERING_DECODE_SLICE: Duration = Duration::from_millis(100);
/// One bounded Quester registry action (at most a 1 MiB document). Release
/// samples were 1.324 ms in T1.2 r2 and 1.99 ms in r2 review; the 250 ms
/// reporting allowance also clears the prior 110–136 ms debug observations.
/// The seal returns to the ordinary quantum.
pub(crate) const QUESTER_REGISTRY_SLICE: Duration = Duration::from_millis(250);
/// One bounded Quester Path profile compilation. The largest bundled Path
/// measured 6.197 ms in T1.2 r2 and 7.94 ms in r2 review (release), versus
/// 110–136 ms in the debug host probe. The 250 ms reporting allowance
/// leaves margin on both configurations.
pub(crate) const QUESTER_PROGRESS_SLICE: Duration = Duration::from_millis(250);

/// Closed, T1-internal declarations of the only longer units in this endpoint.
/// Callers cannot supply a duration or widen an arbitrary preparation family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QualifiedUnit {
    GatheringFamilyDecode,
    QuesterRegistryAction,
    QuesterProgressCompile,
}

/// Report an active step once after this diagnostic interval. The measured
/// 60.02 s cache-fill stall shows that elapsed time cannot prove worker loss.
/// This is a warning cadence, never an admission or cancellation deadline.
pub const WORKER_STALL_LIMIT: Duration = Duration::from_secs(60);
/// Maximum time shutdown waits for the worker to return and be joined.
const WORKER_SHUTDOWN_LIMIT: Duration = Duration::from_secs(5);
/// Interval between slow-step warning checks while waiting for notifications.
const WORKER_HEALTH_RECHECK_INTERVAL: Duration = Duration::from_secs(1);
/// Warn when one active step takes longer than this to return.
const SLOW_STEP_WARNING_LIMIT: Duration = Duration::from_secs(5);
/// Maximum simultaneously accepted jobs, including unconsumed terminals.
const MAX_WORK_JOBS: usize = 64;
/// Two independently maximal 128 MiB preparations may coexist. Ordinary
/// catalogue and folder work charges their smaller measured footprint; the
/// second reservation is headroom, not permission for unbounded input.
const MAX_WORK_BYTES: usize = 256 * 1024 * 1024 + MAX_WORK_JOBS * PROGRESS_BYTES_PER_JOB;
/// WorkAdmission operation handles across all accepted jobs.
const MAX_OPERATION_HANDLES: u32 = 8;
/// Immutable borrowed snapshots cannot be overwritten while a reader holds
/// `WorkAdmission::progress`. Reserve bounded custody; after it fills, drop
/// later replaceable progress reports without failing the accepted job.
/// Cooperative preparations publish at most 1,027 snapshots regardless of
/// their dispatch count.
const MAX_PROGRESS_SNAPSHOTS_PER_JOB: usize = 32_768;
/// A qualified registry dispatch consumes one scheduler-owned action even
/// when the job yields without reporting progress. The 4,096-entry scan,
/// at most 512 candidates and 64 KiB reads of 1 MiB files fit beneath this
/// cap with margin; an arbitrary callback cannot renew a long allowance.
const MAX_QUALIFIED_DISPATCHES_PER_JOB: usize = MAX_PROGRESS_SNAPSHOTS_PER_JOB;
const PROGRESS_CHUNK: usize = 64;
const PROGRESS_BYTES_PER_JOB: usize = std::mem::size_of::<ProgressHistory>()
    + (MAX_PROGRESS_SNAPSHOTS_PER_JOB - PROGRESS_CHUNK)
        * std::mem::size_of::<OnceLock<WorkProgress>>()
    + (MAX_PROGRESS_SNAPSHOTS_PER_JOB / PROGRESS_CHUNK) * std::mem::size_of::<Box<ProgressBlock>>();
const TERMINAL_PENDING: u8 = 0;
const TERMINAL_PUBLISHED: u8 = 1;
const TERMINAL_CONSUMED: u8 = 2;

type Erased = Box<dyn Any + Send>;

/// Failure to create the process-wide worker service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WorkStartError {
    /// The OS CSPRNG failed while naming the process incarnation.
    #[error("{}", ProcessServiceCode::WorkAdmissionUnavailable.operator_text())]
    OsRandom,
}

/// Failure to wait for an admitted job's terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WorkWaitError {
    #[error("work terminal ledger: {0}")]
    Ledger(#[from] LedgerError),
    /// The sole background worker cannot run queued work while it waits.
    #[error("the WorkAdmission worker cannot wait for its own pending background work")]
    WouldDeadlock,
}

/// Failure to complete an orderly worker shutdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WorkShutdownError {
    /// One or more execution threads did not return before the fixed deadline.
    #[error("WorkAdmission shutdown deadline: background_worker={background_worker}, request_threads={request_threads}")]
    ThreadsNotReturned {
        /// Whether the background worker still owns its thread.
        background_worker: bool,
        /// Number of request threads that have not returned.
        request_threads: usize,
    },
    /// The worker thread exited by panicking outside a job boundary.
    #[error("the WorkAdmission worker panicked before shutdown acknowledgement")]
    WorkerPanicked,
}
/// Result of one bounded wait for any WorkAdmission publication or lifecycle change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicationWaitOutcome {
    /// The notification epoch changed; the caller should reread its publication.
    Changed,
    /// No publication or lifecycle change occurred before the supplied timeout.
    TimedOut,
    /// WorkAdmission is shutting down or unavailable for this process incarnation.
    Unavailable,
}

static WORK_INITIALIZED: AtomicBool = AtomicBool::new(false);
static SHARED_WORK: LazyLock<Result<Arc<Mutex<WorkService>>, WorkStartError>> =
    LazyLock::new(|| {
        let incarnation = WorkService::draw_incarnation()?;
        let service = Arc::new(Mutex::new(WorkService::new(incarnation)));
        WORK_INITIALIZED.store(true, Ordering::Release);
        Ok(service)
    });

/// The process-wide WorkAdmission scheduler.
///
/// Hosted processes obtain the sole service through [`WorkService::shared`].
/// The explicit-incarnation builder is private to the service and tests.
pub struct WorkService {
    incarnation: ProcessIncarnation,
    ids: RequestIdMinter,
    bounds: AdmissionBounds,
    jobs: HashMap<RequestId, Arc<JobEntry>>,
    last_job: Option<RequestId>,
    stopping: bool,
    shared: Arc<WorkerShared>,
    _worker: Option<JoinHandle<()>>,
    request_threads: HashMap<RequestId, JoinHandle<()>>,
    worker_joined: bool,
    worker_panicked: bool,
}

impl std::fmt::Debug for WorkService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkService")
            .field("incarnation", &self.incarnation)
            .field("charged", &self.capacity())
            .field("stopping", &self.stopping)
            .field("health", &self.health())
            .finish_non_exhaustive()
    }
}

/// A snapshot of actual resource custody. `bytes` includes the fixed bounded
/// per-job progress history as well as the family-supplied charge.
#[derive(Default)]
struct CapacityLedger {
    jobs: usize,
    bytes: usize,
    handles: u32,
    bounded_bytes: usize,
}

#[derive(Clone, Copy)]
struct ActiveStep {
    entry: RequestId,
    started: Instant,
    returned: bool,
    stall_warned: bool,
}

struct WorkerQueue {
    jobs: VecDeque<Arc<JobEntry>>,
    stopping: bool,
}

struct WorkerShared {
    incarnation: ProcessIncarnation,
    origin: ProcessOrigin,
    clock: Arc<dyn MonotonicClock + Send + Sync>,
    queue: Mutex<WorkerQueue>,
    wake: Condvar,
    active: Mutex<Option<ActiveStep>>,
    health: Mutex<ProcessConditions>,
    capacity: Mutex<CapacityLedger>,
    registry: Mutex<HashMap<RequestId, Weak<JobEntry>>>,
    publications: Arc<WorkPublications>,
    notifier: Arc<ServiceNotifier>,
    slice_overruns: AtomicU64,
    progress_drops: AtomicU64,
    cancellation_noops: AtomicU64,
    shutdown_requested: AtomicBool,
    unavailable: AtomicBool,
    exited: AtomicBool,
}

#[derive(Default)]
struct ServiceNotifier {
    epoch: AtomicU64,
    gate: Mutex<()>,
    changed: Condvar,
}

struct EntryControl {
    state: JobState,
    stranded: api::process_condition::StrandedCustody,
    abandoned: bool,
    cancellation_claimed: bool,
    progress_sequence: u64,
    progress_dropped: bool,
    qualified_unit: Option<QualifiedUnit>,
    qualified_dispatches: usize,
}

struct JobEntry {
    identity: WorkIdentity,
    spec: TypeId,
    family: WorkFamily,
    revision: api::work::InputRevision,
    charge: WorkCharge,
    job: Mutex<Option<Box<dyn ErasedJob>>>,
    control: Mutex<EntryControl>,
    cancellation: Arc<SharedCancellation>,
    terminal: TerminalCell,
    progress: ProgressHistory,
    settlement: fn(ServiceTerminal) -> Erased,
    map_cancellation: fn(Cancellation) -> Cancellation,
    returned: AtomicBool,
    released: AtomicBool,
    request_active: Mutex<Option<ActiveStep>>,
}

/// A one-shot terminal cell. Once published, the worker never touches the
/// payload again. `WorkService::consume` has exclusive access to the service
/// and moves the payload out; readers only borrow while it remains published.
struct TerminalCell {
    value: UnsafeCell<Option<Erased>>,
    state: AtomicU8,
}

// SAFETY: `TerminalCell`'s value is initialized once under JobEntry::control,
// published with Release/Acquire, and thereafter immutable except for the
// exclusive consumer operation documented above. The contained type is Send.
unsafe impl Sync for TerminalCell {}

type ProgressBlock = [OnceLock<WorkProgress>; PROGRESS_CHUNK];

struct ProgressHistory {
    first: ProgressBlock,
    overflow: Mutex<Vec<Box<ProgressBlock>>>,
    len: AtomicUsize,
    writer: Mutex<()>,
}

enum ErasedStep {
    Yielded,
    Completed(Erased),
    Failed(Erased),
}

struct SliceReport {
    continued: bool,
    exceeded: bool,
    progress: Option<ProgressReport>,
}

trait ErasedJob: Send {
    fn step(
        &mut self,
        clock: &dyn MonotonicClock,
        budget: SliceBudget,
        cancellation: &dyn api::work::CancellationSource,
    ) -> (ErasedStep, SliceReport);
    fn retained(&self) -> RetainedState;
}

struct TypedJob<F, J> {
    job: J,
    family: std::marker::PhantomData<fn() -> F>,
}

enum ServiceTerminal {
    Cancelled(Cancellation),
    Cooperation(CooperativeViolation),
    FailedInternally,
    Unavailable(api::process_condition::UnavailableTerminal),
}

struct WorkerExit<'a>(&'a WorkerShared);

struct StepTiming {
    started: Instant,
    returned_at: Instant,
    allowance: Duration,
    qualified: Option<QualifiedUnit>,
}
