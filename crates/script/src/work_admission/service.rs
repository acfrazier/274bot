//! The WorkService lifecycle: construction, health, waits, shutdown and drop.

use super::worker::{latch_outage, request_cancel, worker_thread};
use super::*;
use api::identity::{
    Cancellation, IdentityError, ProcessIncarnation, ProcessOrigin, PublishSequence, RequestId,
    RequestIdMinter, Scope, WorkIdentity,
};
use api::process_condition::{
    AdmissionRefusal, ConditionCause, ConditionId, ProcessCapability, ProcessConditions,
    ProcessServiceCode,
};
use api::work::{
    AdmissionBounds, JobState, LedgerError, MonotonicClock, SubmissionRefusal, WorkCapacity,
    WorkExecution, WorkFamilySpec, WorkPublications, WorkTicket,
};
use parking_lot::{Condvar, Mutex, MutexGuard};
use rand::RngCore;
use std::collections::{HashMap, VecDeque};
use std::num::{NonZeroU32, NonZeroU64, NonZeroUsize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
impl WorkService {
    pub(super) fn new(incarnation: ProcessIncarnation) -> Self {
        Self::build(incarnation, Arc::new(api::work::SystemClock))
    }

    pub(super) fn build(
        incarnation: ProcessIncarnation,
        clock: Arc<dyn MonotonicClock + Send + Sync>,
    ) -> Self {
        Self::build_with_spawn(incarnation, clock, spawn_worker)
    }

    pub(super) fn build_with_spawn(
        incarnation: ProcessIncarnation,
        clock: Arc<dyn MonotonicClock + Send + Sync>,
        spawn: impl FnOnce(Arc<WorkerShared>) -> std::io::Result<JoinHandle<()>>,
    ) -> Self {
        let origin = ProcessOrigin::at(clock.now());
        let bounds = admission_bounds();
        let shared = worker_shared(incarnation, origin, clock);
        let worker = match spawn(Arc::clone(&shared)) {
            Ok(worker) => Some(worker),
            Err(_) => {
                // The unavailable service keeps its process identity and
                // typed condition so every later caller receives the frozen
                // restart-required refusal, never a transient Full/start error.
                latch_outage(&shared, ConditionCause::StartFailed, shared.clock.now());
                None
            }
        };
        let worker_joined = worker.is_none();
        Self {
            incarnation,
            ids: RequestIdMinter::new(),
            bounds,
            jobs: HashMap::with_capacity(MAX_WORK_JOBS),
            last_job: None,
            stopping: false,
            shared,
            request_threads: HashMap::with_capacity(MAX_WORK_JOBS),
            _worker: worker,
            worker_joined,
            worker_panicked: false,
        }
    }

    /// Return the process-wide singleton, drawing its process nonce once from
    /// the OS CSPRNG (redrawing only if that draw is zero).
    pub fn shared() -> Result<Arc<Mutex<Self>>, WorkStartError> {
        SHARED_WORK.as_ref().map(Arc::clone).map_err(|error| *error)
    }

    /// Stop the process worker at an application exit without creating one
    /// for a run that never requested background work.
    pub fn shutdown_if_started() -> Result<(), WorkShutdownError> {
        if !WORK_INITIALIZED.load(Ordering::Acquire) {
            return Ok(());
        }
        let Ok(shared) = SHARED_WORK.as_ref() else {
            return Ok(());
        };
        Self::shutdown(shared)
    }

    pub(super) fn draw_incarnation() -> Result<ProcessIncarnation, WorkStartError> {
        loop {
            let mut bytes = [0_u8; std::mem::size_of::<u64>()];
            rand::rngs::OsRng
                .try_fill_bytes(&mut bytes)
                .map_err(|_| WorkStartError::OsRandom)?;
            if let Some(nonce) = NonZeroU64::new(u64::from_ne_bytes(bytes)) {
                return Ok(ProcessIncarnation::from_start_nonce(nonce));
            }
        }
    }

    /// The process incarnation this service fences.
    pub const fn incarnation(&self) -> ProcessIncarnation {
        self.incarnation
    }

    /// Mint a host request ID and compose it with the requested scope and
    /// optional originating request.
    pub fn mint_identity(
        &mut self,
        scope: Scope,
        origin: Option<RequestId>,
    ) -> Result<WorkIdentity, IdentityError> {
        WorkIdentity::new(self.ids.mint()?, self.incarnation, scope, origin)
    }

    /// Read the service's latched process conditions. The guard is required
    /// because the worker health observer may publish a sticky outage.
    pub fn conditions(&self) -> MutexGuard<'_, ProcessConditions> {
        self.observe_health();
        self.shared.health.lock()
    }

    /// The WorkAdmission condition, if the worker has become unavailable.
    pub fn health(&self) -> Option<ConditionId> {
        self.observe_health();
        self.shared
            .health
            .lock()
            .latched(ProcessServiceCode::WorkAdmissionUnavailable)
            .map(|condition| condition.id())
    }

    /// Current reserved job, byte, and operation-handle capacity.
    pub fn capacity(&self) -> WorkCapacity {
        self.observe_health();
        self.shared.capacity.lock().snapshot()
    }

    /// The service's capacity/progress/terminal publications.
    pub fn publications(&self) -> &WorkPublications {
        self.observe_health();
        &self.shared.publications
    }

    /// Number of dispatches that returned after their soft wall-time
    /// checkpoint. Such delay never changes an accepted job's terminal.
    pub fn slice_overruns(&self) -> u64 {
        self.shared.slice_overruns.load(Ordering::Acquire)
    }

    /// Replaceable progress reports dropped after one job's immutable
    /// snapshot custody fills. Dropping them never changes its terminal.
    pub fn dropped_progress_reports(&self) -> u64 {
        self.shared.progress_drops.load(Ordering::Acquire)
    }

    /// Current internal notification epoch. Publication and shutdown state
    /// changes are recorded before advancing this epoch.
    pub fn publication_epoch(&self) -> u64 {
        self.shared.notifier.epoch.load(Ordering::Acquire)
    }

    /// Explicitly observe worker health without waiting for worker progress.
    pub fn observe_health(&self) {
        let now = self.shared.clock.now();
        {
            let mut active = self.shared.active.lock();
            if let Some(active) = active.as_mut().filter(|active| !active.returned) {
                let elapsed = now.saturating_duration_since(active.started);
                if elapsed >= WORKER_STALL_LIMIT && !active.stall_warned {
                    active.stall_warned = true;
                    api::host_log!(
                        api::hostlog::Category::Lifecycle,
                        api::hostlog::Level::Warn,
                        "background work is slow: step has not returned after {elapsed:?} job={:?}",
                        active.entry,
                    );
                }
            }
        }
        for entry in self.jobs.values() {
            if entry.family.policy().execution() != WorkExecution::RequestThread {
                continue;
            }
            let mut active = entry.request_active.lock();
            let Some(active) = active.as_mut().filter(|active| !active.returned) else {
                continue;
            };
            let elapsed = now.saturating_duration_since(active.started);
            if elapsed >= WORKER_STALL_LIMIT && !active.stall_warned {
                active.stall_warned = true;
                api::host_log!(
                    api::hostlog::Category::Lifecycle,
                    api::hostlog::Level::Warn,
                    "request work step stalled after {elapsed:?} family={:?} job={:?}",
                    entry.family,
                    entry.identity.job(),
                );
            }
        }
    }

    /// Wake the sole worker after a command has been published.
    pub fn wake(&self) {
        self.shared.wake_worker();
    }

    /// Stop admission and register `Shutdown` for every accepted job.
    /// Join returned threads until the fixed deadline, without holding the
    /// service mutex during a wait. Pump paths never call this method.
    ///
    /// `ThreadsNotReturned` is not a retirement acknowledgement. The service
    /// retains those handles and their custody until the threads return.
    /// A later call can finish their joins.
    pub fn shutdown(shared: &Arc<parking_lot::Mutex<Self>>) -> Result<(), WorkShutdownError> {
        Self::shutdown_with_timeout(shared, WORKER_SHUTDOWN_LIMIT)
    }

    pub(super) fn shutdown_with_timeout(
        shared: &Arc<parking_lot::Mutex<Self>>,
        timeout: Duration,
    ) -> Result<(), WorkShutdownError> {
        let deadline = Instant::now() + timeout;
        shared.lock().begin_shutdown();
        loop {
            let (notifier, epoch) = {
                let mut service = shared.lock();
                service.observe_health();
                service.join_finished_threads();
                if service.worker_joined && service.request_threads.is_empty() {
                    return if service.worker_panicked {
                        Err(WorkShutdownError::WorkerPanicked)
                    } else {
                        Ok(())
                    };
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(service.shutdown_deadline_error());
                }
                (
                    Arc::clone(&service.shared.notifier),
                    service.publication_epoch(),
                )
            };
            let remaining = deadline.saturating_duration_since(Instant::now());
            notifier.wait_for_change(epoch, remaining.min(Duration::from_millis(10)));
        }
    }

    // Only shutdown can declare an unreturned worker unavailable by time.
    // Admission is already stopped, so a late return cannot poison later work.
    pub(super) fn shutdown_deadline_error(&self) -> WorkShutdownError {
        if !self.worker_joined && !self.shared.exited.load(Ordering::Acquire) {
            latch_outage(
                &self.shared,
                ConditionCause::ProgressLost,
                self.shared.clock.now(),
            );
        }
        WorkShutdownError::ThreadsNotReturned {
            background_worker: !self.worker_joined,
            request_threads: self.request_threads.len(),
        }
    }

    // Only shutdown calls this method. Finished handles may be discarded by
    // pump cleanup, but pump paths never join a thread.
    pub(super) fn join_finished_threads(&mut self) {
        if self._worker.as_ref().is_some_and(JoinHandle::is_finished) {
            let worker = self._worker.take().expect("finished worker handle");
            self.worker_panicked |= worker.join().is_err();
            self.worker_joined = true;
        }
        for (_, thread) in self
            .request_threads
            .extract_if(|_, thread| thread.is_finished())
        {
            self.worker_panicked |= thread.join().is_err();
        }
    }

    pub(super) fn begin_shutdown(&mut self) {
        if self.stopping {
            return;
        }
        self.stopping = true;
        self.shared
            .shutdown_requested
            .store(true, Ordering::Release);
        for entry in self.jobs.values() {
            request_cancel(&self.shared, entry, Cancellation::Shutdown);
        }
        self.observe_health();
        {
            let mut queue = self.shared.queue.lock();
            queue.stopping = true;
        }
        self.shared.wake.notify_all();
        self.shared.notifier.signal_change();
    }

    /// Whether the worker thread has not yet reported an outage. A `true`
    /// result does not assert that a step is making progress; use `health`.
    pub fn worker_available(&self) -> bool {
        self.observe_health();
        !self.shared.unavailable.load(Ordering::Acquire)
    }
    /// Current accepted-job state for a matching identity-bound ticket.
    pub fn state<F: WorkFamilySpec>(&self, ticket: &WorkTicket<F>) -> Option<JobState> {
        self.observe_health();
        let entry = self
            .jobs
            .get(&ticket.job())
            .filter(|entry| entry.matches(ticket))?;
        if !entry.terminal.is_pending() {
            return None;
        }
        Some(entry.control.lock().state)
    }

    /// Wait for a ticket's terminal from a non-pump context. The service
    /// mutex is released before each condition-variable wait. A wait for
    /// pending background work from this service's worker fails immediately.
    ///
    /// There is no overall timeout. Periodic checks warn about a slow step;
    /// they do not declare an outage from elapsed time. A never-returning
    /// preparation can remain pending until process exit. Pump callers check
    /// completion before joining rather than waiting here.
    pub fn wait_terminal<F: WorkFamilySpec>(
        shared: &Arc<parking_lot::Mutex<Self>>,
        ticket: &WorkTicket<F>,
    ) -> Result<(), WorkWaitError> {
        loop {
            let (notifier, epoch) = {
                let service = shared.lock();
                service.observe_health();
                let epoch = service.publication_epoch();
                let entry = service
                    .jobs
                    .get(&ticket.job())
                    .filter(|entry| entry.matches(ticket))
                    .ok_or(LedgerError::StaleIdentity)?;
                if entry.terminal.is_consumed() {
                    return Err(LedgerError::AlreadyConsumed.into());
                }
                if !entry.terminal.is_pending() {
                    return Ok(());
                }
                if entry.family.policy().execution() == WorkExecution::BackgroundWorker
                    && service
                        ._worker
                        .as_ref()
                        .is_some_and(|worker| worker.thread().id() == thread::current().id())
                {
                    return Err(WorkWaitError::WouldDeadlock);
                }
                (Arc::clone(&service.shared.notifier), epoch)
            };
            // Check for one slow-step warning periodically. Elapsed time does
            // not settle the job or declare the background worker unavailable.
            notifier.wait_for_change(epoch, WORKER_HEALTH_RECHECK_INTERVAL);
        }
    }

    /// Park only a non-pump caller until the bounded ledger changes. A Full
    /// refusal retains the producer's input; retry mints a fresh identity.
    pub fn wait_for_capacity_change(
        shared: &Arc<parking_lot::Mutex<Self>>,
        observed: PublishSequence,
    ) {
        loop {
            let (notifier, epoch) = {
                let service = shared.lock();
                if service.stopping
                    || !service.worker_available()
                    || service.shared.publications.capacity().sequence() != observed
                {
                    return;
                }
                (
                    Arc::clone(&service.shared.notifier),
                    service.publication_epoch(),
                )
            };
            notifier.wait_for_change(epoch, WORKER_HEALTH_RECHECK_INTERVAL);
        }
    }

    /// Wait once for a publication change without holding the service mutex.
    ///
    /// The notifier's gate closes the check-to-wait race: if the epoch changed
    /// before this call parks, the notifier returns immediately. `timeout`
    /// bounds every wait; callers must handle `TimedOut` and `Unavailable`.
    pub fn wait_for_publication_change(
        shared: &Arc<parking_lot::Mutex<Self>>,
        observed: u64,
        timeout: Duration,
    ) -> PublicationWaitOutcome {
        let (notifier, epoch) = {
            let service = shared.lock();
            if service.stopping {
                return PublicationWaitOutcome::Unavailable;
            }
            let epoch = service.publication_epoch();
            if epoch != observed {
                return PublicationWaitOutcome::Changed;
            }
            (Arc::clone(&service.shared.notifier), epoch)
        };

        let changed = notifier.wait_for_change(epoch, timeout);
        let service = shared.lock();
        if service.stopping {
            PublicationWaitOutcome::Unavailable
        } else if changed || service.publication_epoch() != observed {
            PublicationWaitOutcome::Changed
        } else {
            PublicationWaitOutcome::TimedOut
        }
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn with_clock_for_tests(
        incarnation: ProcessIncarnation,
        clock: Arc<dyn MonotonicClock + Send + Sync>,
    ) -> Self {
        Self::build(incarnation, clock)
    }

    pub(super) fn cleanup_released(&mut self) {
        self.request_threads
            .retain(|_, thread| !thread.is_finished());
        self.jobs.retain(|_, entry| {
            if entry.released.load(Ordering::Acquire) {
                self.shared.registry.lock().remove(&entry.identity.job());
                false
            } else {
                true
            }
        });
    }

    pub(super) fn refusal_for_unavailable(
        &self,
        identity: WorkIdentity,
    ) -> Option<SubmissionRefusal> {
        let health = self.shared.health.lock();
        match health.admit(
            ProcessCapability::BackgroundWork,
            Some(identity.job()),
            identity.scope(),
        ) {
            Ok(()) => None,
            Err(AdmissionRefusal::Unavailable(refusal)) => {
                Some(SubmissionRefusal::Unavailable(refusal))
            }
        }
    }

    pub(super) fn publish_capacity(&self) {
        let snapshot = self.shared.capacity.lock().snapshot();
        let _ = self
            .shared
            .publications
            .capacity()
            .publish(snapshot, &*self.shared.notifier);
    }
}

impl Drop for WorkService {
    fn drop(&mut self) {
        self.begin_shutdown();
        let deadline = Instant::now() + WORKER_SHUTDOWN_LIMIT;
        loop {
            self.join_finished_threads();
            if self.worker_joined && self.request_threads.is_empty() {
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let error = self.shutdown_deadline_error();
                api::host_log!(
                    api::hostlog::Category::Lifecycle,
                    api::hostlog::Level::Error,
                    "{error}",
                );
                // Dropping a handle detaches it. Its thread still owns the
                // shared ledger and exact job custody until actual return.
                return;
            }
            let epoch = self.publication_epoch();
            self.shared
                .notifier
                .wait_for_change(epoch, remaining.min(Duration::from_millis(10)));
        }
    }
}

/// Spawn the background worker thread that serves `shared`.
fn spawn_worker(shared: Arc<WorkerShared>) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("work-admission".to_owned())
        .spawn(move || worker_thread(shared))
}

/// The fixed admission bounds of the process-wide service.
fn admission_bounds() -> AdmissionBounds {
    AdmissionBounds::new(
        NonZeroUsize::new(MAX_WORK_JOBS).expect("nonzero fixed bound"),
        NonZeroUsize::new(MAX_WORK_BYTES).expect("nonzero fixed bound"),
        NonZeroU32::new(MAX_OPERATION_HANDLES).expect("nonzero fixed bound"),
    )
}

/// The worker's shared state for one process incarnation, with empty queues,
/// registries and health.
fn worker_shared(
    incarnation: ProcessIncarnation,
    origin: ProcessOrigin,
    clock: Arc<dyn MonotonicClock + Send + Sync>,
) -> Arc<WorkerShared> {
    let publications = Arc::new(WorkPublications::new(Scope::Process));
    let notifier = Arc::new(ServiceNotifier::default());
    Arc::new(WorkerShared {
        incarnation,
        origin,
        clock,
        queue: Mutex::new(WorkerQueue {
            jobs: VecDeque::with_capacity(MAX_WORK_JOBS),
            stopping: false,
        }),
        wake: Condvar::new(),
        active: Mutex::new(None),
        health: Mutex::new(ProcessConditions::new(incarnation)),
        capacity: Mutex::new(CapacityLedger::default()),
        registry: Mutex::new(HashMap::with_capacity(MAX_WORK_JOBS)),
        publications,
        notifier,
        slice_overruns: AtomicU64::new(0),
        progress_drops: AtomicU64::new(0),
        cancellation_noops: AtomicU64::new(0),
        shutdown_requested: AtomicBool::new(false),
        unavailable: AtomicBool::new(false),
        exited: AtomicBool::new(false),
    })
}
