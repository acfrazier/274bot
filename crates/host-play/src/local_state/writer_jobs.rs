use std::any::Any;
use std::sync::Arc;
use std::time::Instant;

use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::{Cancellation, Settlement};
use api::local_state::{ErrorCode, FailureReason, WriteSettlement};

use super::files::StoreKey;
use super::knowledge::KnowledgeJob;
use super::operator_settings::OperatorJob;
use super::profiles::ProfileJob;
use super::servers::ServerEditJob;
use super::sql;
use super::store::{FileState, Job, Queued, Readback, Rejection, Retry, State, Terminal};
use super::writer::Shared;
use super::{PREFERENCE_DEADLINE, RETRY_FIRST, RETRY_MAX};

impl Shared {
    /// A database job asked to wait: put it back with its next delayed
    /// retry, or settle a save whose deadline passed with the wait's cause.
    pub(super) fn requeue(&self, job: Job, cause: sql::WaitCause) {
        let now = Instant::now();
        let mut state = self.state.lock();
        Self::mark_wal_truncate(&mut state, cause);
        match job {
            Job::Readback(key) if matches!(key, StoreKey::BankHint { .. }) => {
                self.requeue_bank_readback(state, key, cause, now)
            }
            Job::Readback(
                key @ (StoreKey::ScriptRuntimeSettings { .. }
                | StoreKey::Loadouts
                | StoreKey::AccountLoadouts { .. }),
            ) => self.requeue_runtime_readback(state, key, cause, now),
            Job::Readback(key) => self.requeue_preference_readback(state, key, cause, now),
            Job::Write(key, queued) => self.requeue_write(state, key, queued, cause, now),
            Job::OperatorSettings(job) => self.requeue_operator_settings(state, job, cause, now),
            Job::Knowledge(job) => self.requeue_knowledge(state, job, now),
            Job::Servers => self.requeue_servers(state, cause, now),
            Job::ServerEdit(job) => self.requeue_server_edit(state, job, cause, now),
            Job::Profiles(job) => self.requeue_profiles(state, job, cause, now),
            Job::Checkpoint => self.requeue_checkpoint(state, now),
        }
    }

    /// Mark the preferences WAL for an idle TRUNCATE when the wait was the WAL.
    fn mark_wal_truncate(state: &mut parking_lot::MutexGuard<'_, State>, cause: sql::WaitCause) {
        if cause == sql::WaitCause::Wal {
            state.truncate.due = true;
        }
    }

    /// Requeue a bank-hint readback: re-arm it, and settle the head write once
    /// its retry has expired over a cold store.
    fn requeue_bank_readback(
        &self,
        mut state: parking_lot::MutexGuard<'_, State>,
        key: StoreKey,
        cause: sql::WaitCause,
        now: Instant,
    ) {
        let expired = match state.stores.get_mut(&key) {
            Some(store) => {
                store.readback = match store.readback {
                    Readback::InFlightAgain => Readback::QueuedAgain,
                    _ => Readback::Queued,
                };
                if matches!(store.file, FileState::Cold)
                    && store
                        .queue
                        .front()
                        .is_some_and(|queued| queued.retry.expired(now))
                {
                    store.queue.pop_front().map(|queued| queued.terminal())
                } else {
                    None
                }
            }
            None => None,
        };
        state.bank_readback_retry.delay(now);
        if let Some(expired) = expired {
            self.settle_waited(&mut state, &key, vec![expired], cause);
        }
    }

    /// Requeue a runtime-settings or loadouts readback: re-arm it and its
    /// retry counter, settling the drained queue once the retry expires cold.
    fn requeue_runtime_readback(
        &self,
        mut state: parking_lot::MutexGuard<'_, State>,
        key: StoreKey,
        cause: sql::WaitCause,
        now: Instant,
    ) {
        let State {
            stores,
            runtime_readback_retries,
            ..
        } = &mut *state;
        let Some(store) = stores.get_mut(&key) else {
            return;
        };
        store.readback = match store.readback {
            Readback::InFlightAgain => Readback::QueuedAgain,
            _ => Readback::Queued,
        };
        let retry = runtime_readback_retries.entry(key.clone()).or_default();
        retry.first.get_or_insert(now);
        retry.delay(now);
        if matches!(store.file, FileState::Cold) && retry.expired(now) && !store.queue.is_empty() {
            let expired = store
                .queue
                .drain(..)
                .map(|queued| queued.terminal())
                .collect();
            self.settle_waited(&mut state, &key, expired, cause);
        }
    }

    /// Requeue the preferences readback: re-arm it and its retry, note the
    /// wait, and settle the drained writes once the preference deadline passes.
    fn requeue_preference_readback(
        &self,
        mut state: parking_lot::MutexGuard<'_, State>,
        key: StoreKey,
        cause: sql::WaitCause,
        now: Instant,
    ) {
        let expired_writes = {
            let State {
                stores,
                preference_readback_retry,
                ..
            } = &mut *state;
            let Some(store) = stores.get_mut(&key) else {
                return;
            };
            store.readback = match store.readback {
                Readback::InFlightAgain => Readback::QueuedAgain,
                _ => Readback::Queued,
            };
            let first = *preference_readback_retry.first.get_or_insert(now);
            preference_readback_retry.delay(now);
            // Saves accepted over a store that cannot open within
            // their deadline settle `Busy` with the cause; the open
            // keeps being retried.
            if matches!(store.file, FileState::Cold)
                && now.saturating_duration_since(first) >= PREFERENCE_DEADLINE
            {
                store
                    .queue
                    .drain(..)
                    .map(|queued| queued.terminal())
                    .collect()
            } else {
                Vec::new()
            }
        };
        state.preference_wait = Some(cause);
        self.settle_waited(&mut state, &key, expired_writes, cause);
    }

    /// Requeue a write whose database wait did not settle it: cancel it at the
    /// shutdown bound or past its retry, supersede a replaced bank save, else
    /// push it back on the store queue.
    fn requeue_write(
        &self,
        mut state: parking_lot::MutexGuard<'_, State>,
        key: StoreKey,
        queued: Box<Queued>,
        cause: sql::WaitCause,
        now: Instant,
    ) {
        let mut queued = *queued;
        let terminal = queued.terminal();
        if let Some(store) = state.stores.get_mut(&key) {
            store.in_flight = None;
        }
        if state.abandoned {
            drop(state);
            self.finish_terminal(
                &key,
                terminal,
                Settlement::Cancelled(Cancellation::Shutdown),
            );
            return;
        }
        // A newer queued bank save replaces this retry.
        if let StoreKey::BankHint { .. } = key {
            if let Some(next) = state
                .stores
                .get(&key)
                .and_then(|store| store.queue.front())
                .map(|next| next.request)
            {
                let cancelled = Settlement::Cancelled(Cancellation::Superseded);
                let settled = state.settle(&key, terminal.request, cancelled.clone(), Some(next));
                drop(state);
                if settled {
                    self.terminal(&terminal, &cancelled, Some(next));
                }
                return;
            }
        }
        if queued.retry.expired(now) {
            if matches!(key, StoreKey::Preferences) {
                state.preference_wait = None;
            }
            self.settle_waited(&mut state, &key, vec![terminal], cause);
            return;
        }
        queued.retry.delay(now);
        if matches!(key, StoreKey::Preferences) {
            state.preference_wait = Some(cause);
        }
        if let Some(store) = state.stores.get_mut(&key) {
            store.queue.push_front(queued);
        }
    }

    /// Requeue an operator-settings job behind its own requeue path.
    fn requeue_operator_settings(
        &self,
        mut state: parking_lot::MutexGuard<'_, State>,
        job: OperatorJob,
        cause: sql::WaitCause,
        now: Instant,
    ) {
        let abandoned = state.abandoned;
        state
            .operator_settings
            .requeue(job, &self.root, cause, now, abandoned);
    }

    /// Requeue a knowledge job, settling its terminal outside the lock.
    fn requeue_knowledge(
        &self,
        mut state: parking_lot::MutexGuard<'_, State>,
        job: KnowledgeJob,
        now: Instant,
    ) {
        let abandoned = state.abandoned;
        let terminal = state.knowledge.requeue(job, now, abandoned);
        drop(state);
        if let Some((terminal, settlement)) = terminal {
            self.terminal(&terminal, &settlement, None);
        }
    }

    /// Requeue the server-roster job: reject the roster once it is abandoned or
    /// its retry expires, else back the retry off.
    fn requeue_servers(
        &self,
        mut state: parking_lot::MutexGuard<'_, State>,
        cause: sql::WaitCause,
        now: Instant,
    ) {
        if state.abandoned || state.servers.retry.expired(now) {
            state.servers.reject(format!(
                "Server profiles could not load: {}",
                cause.reason()
            ));
        } else {
            state.servers.retry.delay(now);
        }
    }

    /// Requeue a server-roster edit: fail it once abandoned or past its retry,
    /// else push it back on the edit queue.
    fn requeue_server_edit(
        &self,
        mut state: parking_lot::MutexGuard<'_, State>,
        mut job: ServerEditJob,
        cause: sql::WaitCause,
        now: Instant,
    ) {
        if state.abandoned || job.retry.expired(now) {
            drop(state);
            job.fail(format!(
                "Server roster edit could not run: {}",
                cause.reason()
            ));
        } else {
            job.retry.delay(now);
            state.servers.edits.push_front(job);
        }
    }

    /// Requeue a profile job: fail it once abandoned or past its retry, else
    /// push it back on the profile queue.
    fn requeue_profiles(
        &self,
        mut state: parking_lot::MutexGuard<'_, State>,
        mut job: ProfileJob,
        cause: sql::WaitCause,
        now: Instant,
    ) {
        if state.abandoned || job.retry.expired(now) {
            drop(state);
            job.fail(format!("{} could not run: {}", job.what, cause.reason()));
        } else {
            job.retry.delay(now);
            state.profile_jobs.push_front(job);
        }
    }

    /// Requeue the idle WAL checkpoint with an exponential backoff.
    fn requeue_checkpoint(&self, state: parking_lot::MutexGuard<'_, State>, now: Instant) {
        let mut state = state;
        state.truncate.busy += 1;
        state.truncate.backoff = if state.truncate.backoff.is_zero() {
            RETRY_FIRST
        } else {
            (state.truncate.backoff * 2).min(RETRY_MAX)
        };
        state.truncate.retry_at = Some(now + state.truncate.backoff);
    }

    /// Settle `terminals` `Busy`, each carrying the wait's cause for its
    /// setting, with their terminal lines.
    pub(super) fn settle_waited(
        &self,
        state: &mut parking_lot::MutexGuard<'_, State>,
        key: &StoreKey,
        terminals: Vec<Terminal>,
        cause: sql::WaitCause,
    ) {
        let settlement = Settlement::Failed(ErrorCode::Busy {
            domain: key.domain(),
        });
        let detail: Arc<str> = if matches!(key, StoreKey::Preferences) {
            Arc::from(cause.text())
        } else {
            Arc::from(format!("{} not saved: {}.", key.domain(), cause.reason()))
        };
        let mut settled = Vec::new();
        for terminal in terminals {
            if let Some(watch) = state.preference_watches.get_mut(&terminal.request) {
                watch.detail = Some(Arc::clone(&detail));
            }
            if state.settle(key, terminal.request, settlement.clone(), None) {
                settled.push(terminal);
            }
        }
        parking_lot::MutexGuard::unlocked(state, || {
            host_log!(
                Category::Lifecycle,
                Level::Warn,
                "local state: {} save reached its {PREFERENCE_DEADLINE:?} deadline: {detail}",
                key.domain()
            );
            for terminal in &settled {
                self.terminal(terminal, &settlement, None);
            }
        });
    }

    /// Settle one request with its terminal line, outside the lock.
    fn finish_terminal(&self, key: &StoreKey, terminal: Terminal, settlement: WriteSettlement) {
        if self
            .state
            .lock()
            .settle(key, terminal.request, settlement.clone(), None)
        {
            self.terminal(&terminal, &settlement, None);
        }
    }

    /// A job panicked: settle what it held, so no accepted request is left
    /// without a terminal and no flag is left set.
    pub(super) fn contain(self: &Arc<Self>, job: &Job, payload: &(dyn Any + Send)) {
        let message = payload
            .downcast_ref::<&str>()
            .map(|text| (*text).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a non-text panic".into());
        let state = self.state.lock();
        match job {
            Job::Readback(key @ StoreKey::BankHint { .. }) => {
                self.contain_bank_readback(state, key, &message)
            }
            Job::Readback(key) => self.contain_readback(state, key, &message),
            Job::Write(key, queued) => self.contain_write(state, key, queued, &message),
            Job::OperatorSettings(job) => self.contain_operator_settings(state, job, &message),
            Job::Knowledge(job) => self.contain_knowledge(state, job),
            Job::Servers => self.contain_servers(state, &message),
            Job::ServerEdit(job) => self.contain_server_edit(state, job, &message),
            Job::Profiles(job) => self.contain_profiles(state, job, &message),
            Job::Checkpoint => self.contain_checkpoint(state, &message),
        }
    }

    /// Contain a panicked bank-hint readback: refuse the store and clear its
    /// readback retry.
    fn contain_bank_readback(
        &self,
        mut state: parking_lot::MutexGuard<'_, State>,
        key: &StoreKey,
        message: &str,
    ) {
        state.reject_bank(key, FailureReason::Io, message.into());
        state.bank_readback_retry = Retry::default();
        state.readback_done(key);
    }

    /// Contain a panicked readback: idle the store, refuse a runtime store that
    /// never opened, and log the panic.
    fn contain_readback(
        &self,
        mut state: parking_lot::MutexGuard<'_, State>,
        key: &StoreKey,
        message: &str,
    ) {
        state.runtime_readback_retries.remove(key);
        if let Some(store) = state.stores.get_mut(key) {
            store.readback = Readback::Idle;
            store.readbacks += 1;
            if matches!(
                key,
                StoreKey::ScriptRuntimeSettings { .. }
                    | StoreKey::Loadouts
                    | StoreKey::AccountLoadouts { .. }
            ) {
                store.file = FileState::Rejected(Rejection {
                    reason: FailureReason::Io,
                    detail: Arc::from(message),
                });
            }
        }
        host_log!(
            Category::Lifecycle,
            Level::Error,
            "local state: reading {} panicked: {message}",
            key.domain()
        );
        // The first preferences read panicked: refuse the store for
        // this run, with its cause and remedy, so Starts and bank
        // loads go on and saves settle with the refusal.
        if matches!(key, StoreKey::Preferences)
            && state
                .stores
                .get(key)
                .is_some_and(|store| matches!(store.file, FileState::Cold))
        {
            let detail = sql::first_read_panicked(&self.root, message);
            state.reject_preferences(FailureReason::Io, detail);
        }
    }

    /// Contain a panicked write: fail it and the writes queued behind it, cold
    /// the store, ask for a readback, and settle the terminals outside the lock.
    fn contain_write(
        self: &Arc<Self>,
        mut state: parking_lot::MutexGuard<'_, State>,
        key: &StoreKey,
        queued: &Queued,
        message: &str,
    ) {
        // What the store holds is no longer known: fail this write
        // and those queued behind it, and read the file again.
        let domain = key.domain();
        let mut failed = vec![queued.terminal()];
        if let Some(store) = state.stores.get_mut(key) {
            store.in_flight = None;
            store.file = FileState::Cold;
            failed.extend(store.queue.drain(..).map(|queued| queued.terminal()));
        }
        let settlement = Settlement::Failed(ErrorCode::Failed {
            domain,
            reason: FailureReason::Dirty,
        });
        let mut terminals = Vec::new();
        for terminal in failed {
            if state.settle(key, terminal.request, settlement.clone(), None) {
                terminals.push(terminal);
            }
        }
        if !state.shutdown {
            self.request_readback(&mut state, key);
        }
        drop(state);
        host_log!(
            Category::Lifecycle,
            Level::Error,
            "local state: writing {domain} panicked: {message}; the request failed and \
             the store reads its file again"
        );
        for terminal in &terminals {
            self.terminal(terminal, &settlement, None);
        }
    }

    /// Contain a panicked operator-settings job behind its own contain path.
    fn contain_operator_settings(
        &self,
        mut state: parking_lot::MutexGuard<'_, State>,
        job: &OperatorJob,
        message: &str,
    ) {
        state.operator_settings.contain(job, &self.root, message)
    }

    /// Contain a panicked knowledge job, settling its terminal outside the lock.
    fn contain_knowledge(&self, mut state: parking_lot::MutexGuard<'_, State>, job: &KnowledgeJob) {
        let terminal = state.knowledge.contain(job);
        drop(state);
        if let Some((terminal, settlement)) = terminal {
            self.terminal(&terminal, &settlement, None);
        }
    }

    /// Contain a panicked server-roster job: reject the roster.
    fn contain_servers(&self, mut state: parking_lot::MutexGuard<'_, State>, message: &str) {
        state
            .servers
            .reject(format!("The server roster job stopped: {message}"))
    }

    /// Contain a panicked server-roster edit: fail it outside the lock.
    fn contain_server_edit(
        &self,
        state: parking_lot::MutexGuard<'_, State>,
        job: &ServerEditJob,
        message: &str,
    ) {
        drop(state);
        job.fail(format!("The server roster edit stopped: {message}"));
    }

    /// Contain a panicked profile job: fail it outside the lock.
    fn contain_profiles(
        &self,
        state: parking_lot::MutexGuard<'_, State>,
        job: &ProfileJob,
        message: &str,
    ) {
        drop(state);
        job.fail(format!("{} stopped: {message}", job.what));
    }

    /// Contain a panicked WAL checkpoint: clear the due flag and log it.
    fn contain_checkpoint(&self, mut state: parking_lot::MutexGuard<'_, State>, message: &str) {
        state.truncate.due = false;
        drop(state);
        host_log!(
            Category::Lifecycle,
            Level::Error,
            "local state: the preferences WAL checkpoint panicked: {message}"
        );
    }
}
