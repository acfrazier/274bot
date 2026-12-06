use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Instant;

use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::{Cancellation, RequestId, RequestIdMinter, Settlement};
use api::local_state::{AuditCommit, ErrorCode, FailureReason, LocalStateDomain, WriteSettlement};
use parking_lot::{Condvar, Mutex};

#[cfg(test)]
use super::files;
use super::files::StoreKey;
use super::knowledge;
use super::operator_settings::OperatorJob;
#[cfg(test)]
use super::schedule::job_class;
use super::schedule::{domain_index, take_job};
use super::sql;
use super::store::{FileState, Job, Queued, Readback, State, Terminal, WriterPhase};
use super::{emit_local_notice, PreferenceError, StateRoot};

pub(crate) struct Shared {
    pub(super) root: StateRoot,
    pub(super) open: [bool; LocalStateDomain::ALL.len()],
    pub(super) minter: Arc<RequestIdMinter>,
    pub(super) preference_path: Arc<str>,
    pub(super) preference_not_ready: PreferenceError,
    pub(super) state: Mutex<State>,
    /// Signalled on every submission and readback request: the writer
    /// thread parks on it while nothing is queued.
    pub(super) wake: Condvar,
    /// Signalled whenever a settlement lands, a readback completes, or the
    /// writer stops: the host-only waits park on it.
    pub(super) settled: Condvar,
    pub(super) writer: Mutex<Option<JoinHandle<()>>>,
}

impl Shared {
    /// Whether a read of `key` would queue behind the first preferences read
    /// while it runs. A read that is only queued, or retrying because another
    /// connection holds the SQL write lock, is no reason to wait: file reads
    /// are taken before preference jobs, so a Start keeps running.
    pub(super) fn behind_first_preferences_read(&self, key: &StoreKey, state: &State) -> bool {
        !matches!(key, StoreKey::Preferences)
            && self.open[domain_index(LocalStateDomain::Preferences)]
            && state
                .stores
                .get(&StoreKey::Preferences)
                .is_some_and(|store| {
                    matches!(store.file, FileState::Cold)
                        && matches!(store.readback, Readback::InFlight | Readback::InFlightAgain)
                })
    }

    /// Queue a readback of the admitted store `key` unless one is already
    /// queued, and make sure the writer is up. Returns the completed-readback
    /// count a read begun after this call must reach, or `None`.
    pub(super) fn request_readback(
        self: &Arc<Self>,
        state: &mut State,
        key: &StoreKey,
    ) -> Option<u64> {
        if !self.start_writer(state) {
            return None;
        }
        let seq = state.next_seq();
        let store = state.stores.get_mut(key)?;
        let target = match store.readback {
            Readback::Idle => {
                store.readback = Readback::Queued;
                store.readback_seq = seq;
                store.readbacks + 1
            }
            Readback::Queued => store.readbacks + 1,
            Readback::QueuedAgain => store.readbacks + 2,
            Readback::InFlight | Readback::InFlightAgain => {
                store.readback = Readback::InFlightAgain;
                store.readbacks + 2
            }
        };
        self.wake.notify_one();
        Some(target)
    }

    /// Start the writer thread unless it runs. `false` when it cannot run
    /// (spawn refused, or the service is stopping): nothing is queued then.
    pub(crate) fn start_writer(self: &Arc<Self>, state: &mut State) -> bool {
        match state.writer {
            WriterPhase::Running => return true,
            WriterPhase::Exited => return false,
            WriterPhase::NotStarted if state.shutdown => return false,
            WriterPhase::NotStarted => {}
        }
        let shared = Arc::clone(self);
        match thread::Builder::new()
            .name("local-state-writer".into())
            .spawn(move || shared.run())
        {
            Ok(handle) => {
                state.writer = WriterPhase::Running;
                *self.writer.lock() = Some(handle);
                true
            }
            Err(error) => {
                host_log!(
                    Category::Lifecycle,
                    Level::Warn,
                    "local state: writer thread did not start: {error}"
                );
                false
            }
        }
    }

    /// Take the next job, parking while nothing is due. `None` means the
    /// shutdown bound passed with nothing queued: the caller stops the thread.
    fn acquire_job(self: &Arc<Self>, after_shutdown: usize) -> Option<(Job, bool)> {
        let mut state = self.state.lock();
        loop {
            let next = match take_job(&mut state, Instant::now()) {
                Ok(job) => break Some((job, state.shutdown)),
                Err(next) => next,
            };
            if state.shutdown && next.is_none() {
                state.writer = WriterPhase::Exited;
                drop(state);
                self.settled.notify_all();
                if after_shutdown > 0 {
                    host_log!(
                        Category::Lifecycle,
                        Level::Info,
                        "local state: writer stopped after finishing {after_shutdown} write(s) at shutdown"
                    );
                }
                return None;
            }
            match next {
                Some(at) => {
                    self.wake.wait_until(&mut state, at);
                }
                None => self.wake.wait(&mut state),
            }
        }
    }

    /// Run one job's I/O with no lock held, returning any SQL wait cause.
    fn perform_job(self: &Arc<Self>, db: &mut sql::Db, job: &Job) -> Option<sql::WaitCause> {
        match job {
            Job::Readback(key) => self.readback_job(db, key),
            Job::Write(key, queued) => self.write_job(db, key, queued),
            Job::OperatorSettings(job) => self.run_operator_job(db, job),
            Job::Knowledge(job) => self.run_knowledge_job(db, job),
            Job::Profiles(job) => job.run(db),
            Job::Servers => self.hydrate_servers(db),
            Job::ServerEdit(job) => self.mutate_servers(db, job),
            Job::Checkpoint => self.checkpoint(db),
        }
    }

    /// Dispatch one readback by its store key.
    fn readback_job(self: &Arc<Self>, db: &mut sql::Db, key: &StoreKey) -> Option<sql::WaitCause> {
        match key {
            StoreKey::Preferences => self.readback_preferences(db),
            StoreKey::BankHint { .. } => self.readback_bank(db, key),
            StoreKey::ScriptRuntimeSettings { .. } => self.readback_runtime(db, key),
            StoreKey::Loadouts | StoreKey::AccountLoadouts { .. } => {
                self.readback_loadouts(db, key)
            }
        }
    }

    /// Dispatch one write by its store key.
    fn write_job(
        self: &Arc<Self>,
        db: &mut sql::Db,
        key: &StoreKey,
        queued: &Queued,
    ) -> Option<sql::WaitCause> {
        match key {
            StoreKey::Preferences => self.write_preferences(db, queued),
            StoreKey::BankHint { .. } => self.write_bank(db, key, queued),
            StoreKey::ScriptRuntimeSettings { .. } => self.write_runtime(db, key, queued),
            StoreKey::Loadouts | StoreKey::AccountLoadouts { .. } => {
                self.write_loadouts(db, key, queued)
            }
        }
    }

    /// Record one job's outcome: a settled preference save clears its wait,
    /// a SQL wait cause requeues the job, and a panic contains it.
    fn settle_job_outcome(
        self: &Arc<Self>,
        outcome: Result<Option<sql::WaitCause>, Box<dyn std::any::Any + Send>>,
        job: Job,
    ) {
        match outcome {
            Ok(None) => {
                if matches!(job, Job::Write(StoreKey::Preferences, _)) {
                    self.state.lock().preference_wait = None;
                }
            }
            Ok(Some(cause)) => self.requeue(job, cause),
            Err(payload) => self.contain(&job, payload.as_ref()),
        }
    }

    /// The writer thread: take the next readback, write or checkpoint, do its
    /// I/O with no lock held, record the outcome, and park when nothing is
    /// due. The preferences database lives here only; a panicking job fails
    /// its request and the store reads again. The database closes with the
    /// thread, with close-time checkpoints off.
    fn run(self: Arc<Self>) {
        let seed = self.state.lock().db_seed.take().unwrap_or_default();
        let mut db = sql::Db::new(self.root.clone(), seed.frontend, seed.root_use);
        let mut after_shutdown = 0usize;
        loop {
            let Some((job, stopping)) = self.acquire_job(after_shutdown) else {
                drop(db);
                return;
            };
            if stopping
                && matches!(
                    job,
                    Job::Write(..) | Job::OperatorSettings(OperatorJob::Edit(_))
                )
            {
                after_shutdown += 1;
            }
            if self.skip_after_abandon(&job) {
                self.settled.notify_all();
                continue;
            }
            #[cfg(test)]
            {
                db.seams = self.state.lock().sql_seams.clone();
                files::set_rows_point(db.seams.point.clone());
            }
            #[cfg(test)]
            let (job_started, class) = (Instant::now(), job_class(&job));
            let outcome = panic::catch_unwind(AssertUnwindSafe(|| self.perform_job(&mut db, &job)));
            self.settle_job_outcome(outcome, job);
            #[cfg(test)]
            {
                let hook = self.state.lock().hooks.job.clone();
                if let Some(hook) = hook {
                    hook(class, job_started.elapsed());
                }
            }
            self.settled.notify_all();
        }
    }

    /// A preferences job the shutdown bound overtook before it began:
    /// hydration and the idle checkpoint start no SQL once the service is
    /// abandoned (a save is cancelled at its own begun boundary).
    fn skip_after_abandon(&self, job: &Job) -> bool {
        let mut state = self.state.lock();
        if !state.abandoned {
            return false;
        }
        match job {
            Job::Readback(
                key @ (StoreKey::Preferences
                | StoreKey::BankHint { .. }
                | StoreKey::ScriptRuntimeSettings { .. }
                | StoreKey::Loadouts
                | StoreKey::AccountLoadouts { .. }),
            ) => {
                state.readback_done(key);
            }
            Job::OperatorSettings(OperatorJob::Read) => {
                state
                    .operator_settings
                    .reject(&self.root, "the state service has stopped");
            }
            Job::Servers => state.servers.reject("The state service has stopped"),
            Job::ServerEdit(job) => job.fail("The state service has stopped"),
            Job::Knowledge(job @ knowledge::KnowledgeJob::Read { .. }) => {
                state.knowledge.contain(job);
            }
            Job::Checkpoint => state.truncate.due = false,
            Job::Profiles(job) => job.fail(format!("{}: the state service has stopped", job.what)),
            Job::Write(..)
            | Job::OperatorSettings(OperatorJob::Edit(_))
            | Job::Knowledge(knowledge::KnowledgeJob::Write(_)) => return false,
        }
        true
    }

    /// [`Self::finish`] for a failed request whose cause goes beyond its
    /// neutral code.
    pub(super) fn finish_with_detail(
        &self,
        key: &StoreKey,
        queued: &Queued,
        settlement: WriteSettlement,
        detail: Option<Arc<str>>,
    ) {
        self.finish_detailed(key, queued, settlement, detail, false);
    }

    /// [`Self::finish_with_detail`] for a save whose COMMIT ended in a disk
    /// error the database could not settle: its watch keeps that, so nothing
    /// reports it as not saved.
    pub(super) fn finish_unresolved(
        &self,
        key: &StoreKey,
        queued: &Queued,
        settlement: WriteSettlement,
        detail: Arc<str>,
    ) {
        self.finish_detailed(key, queued, settlement, Some(detail), true);
    }

    fn finish_detailed(
        &self,
        key: &StoreKey,
        queued: &Queued,
        settlement: WriteSettlement,
        detail: Option<Arc<str>>,
        outcome_unknown: bool,
    ) {
        if let Some(detail) = detail {
            if let Some(watch) = self
                .state
                .lock()
                .preference_watches
                .get_mut(&queued.request)
            {
                watch.detail = Some(detail);
                watch.outcome_unknown = outcome_unknown;
            }
        }
        self.finish(key, queued, settlement, false);
    }

    pub(super) fn stall_read(&self) {
        #[cfg(any(test, feature = "test-support"))]
        {
            let read_stall = self.state.lock().read_stall.clone();
            if let Some(stall) = read_stall {
                stall();
            }
        }
    }

    /// Log one line of a repair (the operator's notice, the audit line, or
    /// why the repair could not be made), and hand it to a test's hook.
    pub(crate) fn notice(&self, level: Level, line: std::fmt::Arguments<'_>) {
        #[cfg(test)]
        let hook = self.state.lock().hooks.notice.clone();
        emit_local_notice(
            level,
            line,
            #[cfg(test)]
            hook.as_ref(),
        );
    }

    /// Mark a SQL transaction begun unless shutdown already cancelled its request.
    pub(super) fn begin_sql_write(&self, key: &StoreKey) -> bool {
        let mut state = self.state.lock();
        if state.abandoned {
            return false;
        }
        if let Some(in_flight) = state
            .stores
            .get_mut(key)
            .and_then(|store| store.in_flight.as_mut())
        {
            in_flight.publishing = true;
        }
        true
    }

    /// Settle a request once. A begun transaction retains its own durable outcome.
    pub(super) fn finish(
        &self,
        key: &StoreKey,
        queued: &Queued,
        settlement: WriteSettlement,
        committed: bool,
    ) {
        let mut state = self.state.lock();
        let abandoned = state.abandoned;
        let cancelled_at_bound = state
            .stores
            .get_mut(key)
            .and_then(|store| store.in_flight.take())
            .is_some_and(|in_flight| abandoned && !in_flight.publishing);
        if cancelled_at_bound {
            return;
        }
        if state.settle(key, queued.request, settlement.clone(), None) && !committed {
            drop(state);
            self.terminal(&queued.terminal(), &settlement, None);
        }
    }

    /// Log one write's terminal line (and hand it to a test's hook).
    pub(crate) fn terminal(
        &self,
        terminal: &Terminal,
        settlement: &WriteSettlement,
        successor: Option<RequestId>,
    ) {
        let (level, line) = terminal.line(settlement, successor);
        host_log!(Category::Lifecycle, level, "{line}");
        #[cfg(test)]
        {
            let hook = self.state.lock().hooks.terminal.clone();
            if let Some(hook) = hook {
                hook(&line);
            }
        }
    }

    pub(crate) fn audit(&self, audit: AuditCommit) {
        host_log!(Category::Lifecycle, Level::Info, "{audit}");
        #[cfg(any(test, feature = "test-support"))]
        {
            let hook = self.state.lock().hooks.audit.clone();
            if let Some(hook) = hook {
                hook(&audit);
            }
        }
    }

    /// The shutdown bound passed: settle what the writer has not begun to
    /// rename. Returns how many were cancelled and how many are still renaming.
    pub(crate) fn abandon(&self) -> (usize, usize) {
        let (terminals, publishing) = {
            let mut state = self.state.lock();
            state
                .operator_settings
                .reject(&self.root, "the state service has stopped");
            state.servers.abandon();
            let (mut terminals, publishing) = state.knowledge.abandon();
            let (other, other_publishing) = state.abandon();
            terminals.extend(other);
            (terminals, publishing + other_publishing)
        };
        let cancelled = Settlement::Cancelled(Cancellation::Shutdown);
        for terminal in &terminals {
            self.terminal(terminal, &cancelled, None);
        }
        (terminals.len(), publishing)
    }
}

pub(crate) fn io_failure(domain: LocalStateDomain) -> WriteSettlement {
    Settlement::Failed(ErrorCode::Failed {
        domain,
        reason: FailureReason::Io,
    })
}

pub(crate) fn dirty(domain: LocalStateDomain) -> WriteSettlement {
    Settlement::Failed(ErrorCode::Failed {
        domain,
        reason: FailureReason::Dirty,
    })
}
