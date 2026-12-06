use std::sync::Arc;
use std::time::Instant;

use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::{Cancellation, DurableTimestamp, Settlement};
use api::local_state::{
    AuditCommit, AuditOrigin, CommitAction, DurableReceipt, ErrorCode, FailureReason,
    LeaseSnapshot, StoreVersion,
};

use super::adoption::{Adoption, Staged};
use super::decision::{decide, CachedDecision};
use super::files::{self, Rewrite, StoreKey};
use super::sql;
use super::store::{Cached, FileState, Queued, Retry, Truncate};
use super::writer::Shared;
use super::{dirty, io_failure};

impl Shared {
    /// Hydrate preferences from SQLite, or follow a later commit.
    pub(super) fn readback_preferences(&self, db: &mut sql::Db) -> Option<sql::WaitCause> {
        let key = StoreKey::Preferences;
        #[cfg(any(test, feature = "test-support"))]
        {
            let read_stall = self.state.lock().read_stall.clone();
            if let Some(stall) = read_stall {
                stall();
            }
        }
        let settled = self
            .state
            .lock()
            .stores
            .get(&key)
            .is_some_and(|store| matches!(store.file, FileState::Read(_)));
        let read = if settled && db.is_open() {
            db.refresh()
        } else {
            db.hydrate().map(Some)
        };
        // The lease rows of a version the store does not hold are built here,
        // with no service lock held; the swap below only moves them.
        let read = self.adopt_durable_option(read);
        let mut state = self.state.lock();
        match read {
            Err(sql::SqlFailure::Wait(cause)) => {
                drop(state);
                return Some(cause);
            }
            Ok(None) => {
                if let Some(FileState::Read(cached)) =
                    state.stores.get_mut(&key).map(|store| &mut store.file)
                {
                    cached.refreshed_at = Instant::now();
                }
            }
            Ok(Some(adoption)) => state.adopt_durable(adoption),
            Err(sql::SqlFailure::Refused { reason, detail }) => {
                state.reject_preferences(reason, detail);
            }
        }
        state.preference_wait = None;
        state.preference_readback_retry = Retry::default();
        state.readback_done(&key);
        None
    }

    /// Prepare `durable` to be taken into the preferences store. A version the
    /// store already holds needs nothing; a new one gets its lease rows built
    /// with no service lock held, so the swap only moves values.
    fn adoption(&self, durable: sql::Durable) -> Adoption {
        let held = self
            .state
            .lock()
            .stores
            .get(&StoreKey::Preferences)
            .is_some_and(|store| {
                matches!(&store.file, FileState::Read(cached) if cached.version == durable.version)
            });
        if held {
            return Adoption::Same(durable.version);
        }
        let (rows, _) = files::preference_rows(&durable.projection.document);
        Adoption::New {
            snapshot: LeaseSnapshot::preferences(rows),
            durable,
        }
    }

    /// Map a hydrated or refreshed durable read into the adoption swap value.
    fn adopt_durable_option(
        &self,
        read: Result<Option<sql::Durable>, sql::SqlFailure>,
    ) -> Result<Option<Adoption>, sql::SqlFailure> {
        match read {
            Ok(Some(durable)) => Ok(Some(self.adoption(durable))),
            Ok(None) => Ok(None),
            Err(failure) => Err(failure),
        }
    }

    /// One preference save through the database: the worker decides the edit
    /// against the durable document inside the write transaction, at a version
    /// allocated there. `Some` when the database asked to wait.
    pub(super) fn write_preferences(
        &self,
        db: &mut sql::Db,
        queued: &Queued,
    ) -> Option<sql::WaitCause> {
        let key = StoreKey::Preferences;
        #[cfg(any(test, feature = "test-support"))]
        if self.preferences_test_fault(&key, queued) {
            return None;
        }
        // Work selected before the shutdown bound that has not begun its
        // transaction when the bound passes is cancelled; its terminal is
        // already out.
        if self.state.lock().abandoned {
            self.finish(
                &key,
                queued,
                Settlement::Cancelled(Cancellation::Shutdown),
                false,
            );
            return None;
        }
        self.commit_preferences(db, &key, queued)
    }

    /// Test-only write faults: stall, fail, or leave the outcome unknown.
    /// `true` means the request is settled and the save stops here.
    #[cfg(any(test, feature = "test-support"))]
    fn preferences_test_fault(&self, key: &StoreKey, queued: &Queued) -> bool {
        let domain = key.domain();
        let stall = self.state.lock().write_stall.clone();
        if let Some(stall) = stall {
            stall();
        }
        let fault = self.state.lock().write_fault.clone();
        if fault.is_some_and(|fault| fault()) {
            host_log!(
                Category::Lifecycle,
                Level::Warn,
                "local state: {domain} write failed (test fault) path={}",
                self.root.database_file().display()
            );
            self.finish(key, queued, io_failure(domain), false);
            return true;
        }
        let unknown = self.state.lock().write_unknown.clone();
        if unknown.is_some_and(|unknown| unknown()) {
            host_log!(
                Category::Lifecycle,
                Level::Warn,
                "local state: {domain} write outcome unknown (test fault) path={}",
                self.root.database_file().display()
            );
            self.finish_unresolved(
                key,
                queued,
                io_failure(domain),
                sql::unresolved_detail(&"disk I/O error (test fault)", Some("the test's fault")),
            );
            return true;
        }
        false
    }

    /// The store snapshot a preference save needs: the durable version the
    /// edit applies to, the external counter, and the clock. `None` means the
    /// store could not serve the save and it is already settled.
    fn preferences_snapshot(
        &self,
        key: &StoreKey,
        queued: &Queued,
    ) -> Option<(sql::Durable, u64, Option<StoreVersion>)> {
        let domain = key.domain();
        let state = self.state.lock();
        let Some(store) = state.stores.get(key) else {
            drop(state);
            self.finish(key, queued, dirty(domain), false);
            return None;
        };
        let known = match &store.file {
            FileState::Read(cached) => sql::Durable {
                version: cached.version,
                projection: cached
                    .preferences
                    .clone()
                    .unwrap_or_else(|| state.preference_default.clone()),
                digest: cached.digest.unwrap_or_default(),
                len: cached.written_len,
            },
            FileState::Rejected(rejection) => {
                let settlement = Settlement::Failed(ErrorCode::Failed {
                    domain,
                    reason: rejection.reason,
                });
                let detail = Arc::clone(&rejection.detail);
                drop(state);
                self.finish_with_detail(key, queued, settlement, Some(detail));
                return None;
            }
            FileState::Cold => {
                drop(state);
                self.finish(key, queued, dirty(domain), false);
                return None;
            }
        };
        Some((known, store.external, state.clock))
    }

    /// Run the preferences save transaction and settle how it ended.
    fn commit_preferences(
        &self,
        db: &mut sql::Db,
        key: &StoreKey,
        queued: &Queued,
    ) -> Option<sql::WaitCause> {
        let (known, external, clock) = self.preferences_snapshot(key, queued)?;
        let committed = db.commit(
            queued.request,
            clock,
            Some(&known),
            || self.begin_sql_write(key),
            |conn| sql::load_preferences(conn, Some(&known)),
            |durable| self.decide_preferences(key, queued, &known, external, durable),
        );
        self.settle_preferences_commit(db, key, queued, committed)
    }

    /// Decide one durable preference version against the edit, at the version
    /// the transaction allocates.
    fn decide_preferences(
        &self,
        key: &StoreKey,
        queued: &Queued,
        known: &sql::Durable,
        external: u64,
        durable: &sql::Durable,
    ) -> Result<Staged, ErrorCode> {
        let domain = key.domain();
        let external_now = if durable.version == known.version {
            external
        } else {
            external + 1
        };
        let file = CachedDecision {
            version: durable.version,
            snapshot: None,
            preferences: Some(durable.projection.clone()),
            digest: Some(durable.digest),
            durable: true,
            written_len: durable.len,
            rewrite: Rewrite::Lossless,
        };
        decide(key, &file, external_now, queued).map_err(|settlement| match settlement {
            Settlement::Failed(code) => code,
            Settlement::Completed(_) | Settlement::Cancelled(_) => ErrorCode::Failed {
                domain,
                reason: FailureReason::Dirty,
            },
        })
    }

    /// Settle a preferences save from how its transaction ended.
    fn settle_preferences_commit(
        &self,
        db: &mut sql::Db,
        key: &StoreKey,
        queued: &Queued,
        committed: Result<sql::Commit<Staged>, sql::SqlFailure>,
    ) -> Option<sql::WaitCause> {
        let domain = key.domain();
        match committed {
            Err(sql::SqlFailure::Wait(cause)) => Some(cause),
            Err(sql::SqlFailure::Refused { reason, detail }) => {
                self.state
                    .lock()
                    .reject_preferences(reason, Arc::clone(&detail));
                self.finish_with_detail(
                    key,
                    queued,
                    Settlement::Failed(ErrorCode::Failed { domain, reason }),
                    Some(detail),
                );
                None
            }
            Ok(sql::Commit::Declined {
                code,
                detail,
                observed,
            }) => {
                self.adopt_observed_preference(observed);
                self.finish_with_detail(key, queued, Settlement::Failed(code), detail);
                None
            }
            Ok(sql::Commit::Unresolved { detail, observed }) => {
                self.adopt_observed_preference(observed);
                self.finish_unresolved(key, queued, io_failure(domain), detail);
                None
            }
            Ok(sql::Commit::Abandoned) => {
                self.finish(
                    key,
                    queued,
                    Settlement::Cancelled(Cancellation::Shutdown),
                    false,
                );
                None
            }
            Ok(sql::Commit::Unchanged { staged, observed }) => {
                self.adopt_observed_preference(observed);
                self.finish(
                    key,
                    queued,
                    Settlement::Completed(DurableReceipt::new(
                        queued.intent.identity().clone(),
                        staged.previous,
                        DurableTimestamp::now(),
                        Some(queued.request),
                    )),
                    false,
                );
                None
            }
            Ok(sql::Commit::Committed {
                staged,
                durable,
                observed,
                truncate_due,
                recovered,
            }) => {
                let audit = CommitAudit {
                    action: staged.action,
                    previous: staged.previous,
                    version: durable.version,
                };
                self.mark_preferences_committed(key, staged, &durable, observed, truncate_due);
                self.finish_preferences_committed(db, key, queued, audit, recovered)
            }
        }
    }

    /// Record a committed preference version in the store: observed version,
    /// the idle-TRUNCATE flag, and the warm read cache.
    fn mark_preferences_committed(
        &self,
        key: &StoreKey,
        staged: Staged,
        durable: &sql::Durable,
        observed: Option<sql::Durable>,
        truncate_due: bool,
    ) {
        let version = durable.version;
        let mut state = self.state.lock();
        state.observe_version(version);
        if truncate_due {
            state.truncate.due = true;
        }
        if let Some(store) = state.stores.get_mut(key) {
            if observed.is_some() {
                store.external += 1;
            }
            store.file = FileState::Read(Cached {
                version,
                at: staged.at,
                snapshot: staged.snapshot,
                preferences: staged.preferences,
                refreshed_at: Instant::now(),
                digest: Some(durable.digest),
                durable: true,
                written_len: durable.len,
                rewrite: Rewrite::Lossless,
            });
        }
    }

    /// Audit and settle a committed preference save; `recovered` logs the
    /// uncertain COMMIT that a recent-commit row proved durable.
    fn finish_preferences_committed(
        &self,
        db: &mut sql::Db,
        key: &StoreKey,
        queued: &Queued,
        audit: CommitAudit,
        recovered: bool,
    ) -> Option<sql::WaitCause> {
        let version = audit.version;
        let now = DurableTimestamp::now();
        let identity = queued.intent.identity().clone();
        let audit_record = AuditCommit::after_commit(
            identity.clone(),
            audit.action,
            audit.previous,
            version,
            AuditOrigin::Submitted {
                request: queued.request,
            },
            now,
        );
        if recovered {
            host_log!(
                Category::Lifecycle,
                Level::Info,
                "local state: recovered commit epoch={} request={} after an uncertain \
                 COMMIT; it is durable at {version}",
                db.epoch().unwrap_or_default(),
                queued.request.get()
            );
        }
        self.audit(audit_record);
        self.finish(
            key,
            queued,
            Settlement::Completed(DurableReceipt::new(
                identity,
                version,
                now,
                Some(queued.request),
            )),
            true,
        );
        None
    }

    /// Adopt a version another writer observed, when the save saw one.
    fn adopt_observed_preference(&self, observed: Option<sql::Durable>) {
        if let Some(observed) = observed {
            let adoption = self.adoption(observed);
            self.state.lock().adopt_durable(adoption);
        }
    }

    /// The idle TRUNCATE checkpoint: `Some` when it must be tried again.
    pub(super) fn checkpoint(&self, db: &mut sql::Db) -> Option<sql::WaitCause> {
        if !db.is_open() {
            self.state.lock().truncate.due = false;
            return None;
        }
        match db.truncate() {
            Ok(truncated) if !truncated.busy => {
                let mut state = self.state.lock();
                state.truncate = Truncate {
                    resets: state.truncate.resets + 1,
                    busy: state.truncate.busy,
                    ..Truncate::default()
                };
                drop(state);
                host_log!(
                    Category::Lifecycle,
                    Level::Debug,
                    "local state: preferences WAL reset (log={} checkpointed={} bytes={})",
                    truncated.log,
                    truncated.checkpointed,
                    truncated.wal_bytes
                );
                None
            }
            Ok(_) => Some(sql::WaitCause::Busy),
            Err(sql::SqlFailure::Wait(cause)) => Some(cause),
            Err(sql::SqlFailure::Refused { detail, .. }) => {
                self.state.lock().truncate.due = false;
                host_log!(
                    Category::Lifecycle,
                    Level::Warn,
                    "local state: the preferences WAL checkpoint failed: {detail}"
                );
                None
            }
        }
    }
}

/// The audit and receipt fields of a committed preference save, gathered
/// before the staged rows move into the store cache.
struct CommitAudit {
    action: CommitAction,
    previous: StoreVersion,
    version: StoreVersion,
}
