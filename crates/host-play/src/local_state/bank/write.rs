//! Bank hint saves: the writer's decision, the commit settlement and the
//! observation the store adopts.

use super::*;
#[cfg(test)]
use crate::local_state::WriteIntent;
use crate::local_state::{dirty, io_failure, CachedDecision, Queued};
use api::identity::{Cancellation, Settlement};
#[cfg(test)]
use api::local_state::DomainEdit;
use api::local_state::{AuditCommit, AuditOrigin, CommitAction, DurableReceipt};

/// What an adopted save changed beyond the cached hint itself.
struct SavedFlags {
    externally_changed: bool,
    truncate_due: bool,
}

impl Shared {
    /// One bank hint save through the database: the worker decides the edit
    /// against the hint the write transaction reads, at a version allocated
    /// there. `Some` when the database asked to wait: the caller requeues the
    /// save.
    #[cfg(any(test, feature = "test-support"))]
    fn injected_bank_fault(&self, key: &StoreKey, queued: &Queued) -> bool {
        let domain = key.domain();
        let stall = self.state.lock().write_stall.clone();
        if let Some(stall) = stall {
            stall();
        }
        let fault = self.state.lock().write_fault.clone();
        if !fault.is_some_and(|fault| fault()) {
            return false;
        }
        host_log!(
            Category::Lifecycle,
            Level::Warn,
            "local state: {domain} write failed (test fault) path={}",
            self.root.database_file().display()
        );
        self.finish(key, queued, io_failure(domain), false);
        true
    }

    pub(in crate::local_state) fn write_bank(
        &self,
        db: &mut Db,
        key: &StoreKey,
        queued: &Queued,
    ) -> Option<WaitCause> {
        #[cfg(any(test, feature = "test-support"))]
        if self.injected_bank_fault(key, queued) {
            return None;
        }
        if self.state.lock().abandoned {
            self.finish(
                key,
                queued,
                Settlement::Cancelled(Cancellation::Shutdown),
                false,
            );
            return None;
        }
        let bank = BankKey::of(key).expect("a bank write names a bank hint");
        let (known, external, clock) = self.bank_base(key, queued)?;
        let known_version = known.version;
        let committed = db.bank_commit(
            queued.request,
            clock,
            &bank,
            &known,
            || self.begin_sql_write(key),
            |durable| self.decide_bank(key, queued, &bank, external, known_version, durable),
        );
        self.settle_bank(db, key, queued, committed)
    }

    /// The hint and clock a save decides against, or `None` once it settled.
    fn bank_base(
        &self,
        key: &StoreKey,
        queued: &Queued,
    ) -> Option<(BankDurable, u64, Option<StoreVersion>)> {
        let domain = key.domain();
        let state = self.state.lock();
        let Some(store) = state.stores.get(key) else {
            drop(state);
            self.finish(key, queued, dirty(domain), false);
            return None;
        };
        let known = match &store.file {
            FileState::Read(cached) => BankDurable {
                version: cached.version,
                observed_at: cached.at.unix_seconds(),
                snapshot: cached.snapshot.clone(),
                digest: cached.digest,
                omitted: match cached.rewrite {
                    Rewrite::Refused { lossy, .. } => lossy as u32,
                    Rewrite::Lossless => 0,
                },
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
        if queued.bank_observation != 0
            && state
                .bank_watermarks
                .get(key)
                .is_some_and(|mark| queued.bank_observation <= mark.fence)
        {
            let conflict = Settlement::Failed(ErrorCode::Conflict {
                expected: queued.intent.expected().unwrap_or(queued.accepted_at),
                found: known.version,
            });
            drop(state);
            self.finish(key, queued, conflict, false);
            return None;
        }
        Some((known, store.external, state.clock))
    }

    fn decide_bank(
        &self,
        key: &StoreKey,
        queued: &Queued,
        bank: &BankKey,
        external: u64,
        known_version: StoreVersion,
        durable: &BankDurable,
    ) -> Result<BankStaged, ErrorCode> {
        let domain = key.domain();
        let external_now = if durable.version == known_version {
            external
        } else {
            external + 1
        };
        let file = CachedDecision {
            version: durable.version,
            snapshot: None,
            preferences: None,
            digest: durable.digest,
            durable: true,
            written_len: 0,
            rewrite: if durable.omitted > 0 {
                Rewrite::Refused {
                    unreadable: 0,
                    lossy: durable.omitted as usize,
                }
            } else {
                Rewrite::Lossless
            },
        };
        let staged =
            decide(key, &file, external_now, queued).map_err(|settlement| match settlement {
                Settlement::Failed(code) => code,
                Settlement::Completed(_) | Settlement::Cancelled(_) => ErrorCode::Failed {
                    domain,
                    reason: FailureReason::Dirty,
                },
            })?;
        // A test may hold a save that will commit, inside its
        // transaction; one that changes nothing is not held.
        #[cfg(test)]
        if !staged.unchanged {
            let hook = self.state.lock().hooks.bank_write.clone();
            if let (Some(hook), WriteIntent::Port(DomainEdit::Bank(hint))) = (hook, &queued.intent)
            {
                hook(hint.rows());
            }
        }
        Ok(BankStaged {
            key: bank.clone(),
            staged,
        })
    }

    fn settle_bank(
        &self,
        db: &Db,
        key: &StoreKey,
        queued: &Queued,
        committed: Result<Commit<BankStaged>, SqlFailure>,
    ) -> Option<WaitCause> {
        match committed {
            Err(SqlFailure::Wait(cause)) => Some(cause),
            Err(SqlFailure::Refused { reason, detail }) => {
                self.refuse_save(key, queued, reason, detail);
                None
            }
            Ok(outcome) => {
                self.settle_commit(db, key, queued, outcome);
                None
            }
        }
    }

    fn refuse_save(
        &self,
        key: &StoreKey,
        queued: &Queued,
        reason: FailureReason,
        detail: Arc<str>,
    ) {
        let domain = key.domain();
        self.state
            .lock()
            .reject_bank(key, reason, Arc::clone(&detail));
        self.finish_with_detail(
            key,
            queued,
            Settlement::Failed(ErrorCode::Failed { domain, reason }),
            Some(detail),
        );
    }

    fn settle_commit(&self, db: &Db, key: &StoreKey, queued: &Queued, outcome: Commit<BankStaged>) {
        let domain = key.domain();
        let request = queued.request;
        match outcome {
            Commit::Declined {
                code,
                detail,
                observed,
            } => {
                self.adopt_observed(key, observed);
                self.finish_with_detail(key, queued, Settlement::Failed(code), detail);
            }
            Commit::Unresolved { detail, observed } => {
                self.adopt_observed(key, observed);
                self.finish_unresolved(key, queued, io_failure(domain), detail);
            }
            Commit::Abandoned => self.finish(
                key,
                queued,
                Settlement::Cancelled(Cancellation::Shutdown),
                false,
            ),
            Commit::Unchanged { staged, observed } => {
                self.adopt_observed(key, observed);
                self.finish(
                    key,
                    queued,
                    Settlement::Completed(DurableReceipt::new(
                        queued.intent.identity().clone(),
                        staged.staged.previous,
                        DurableTimestamp::now(),
                        Some(request),
                    )),
                    false,
                );
            }
            Commit::Committed {
                staged,
                durable,
                observed,
                truncate_due,
                recovered,
            } => {
                let version = durable.version;
                self.adopt_saved(
                    key,
                    queued,
                    &staged.staged,
                    &durable,
                    SavedFlags {
                        externally_changed: observed.is_some(),
                        truncate_due,
                    },
                );
                let now = DurableTimestamp::now();
                let identity = queued.intent.identity().clone();
                if recovered {
                    host_log!(
                        Category::Lifecycle,
                        Level::Info,
                        "local state: recovered commit epoch={} request={} after an uncertain \
                         COMMIT; it is durable at {version}",
                        db.epoch.unwrap_or_default(),
                        request.get()
                    );
                }
                self.audit(AuditCommit::after_commit(
                    identity.clone(),
                    CommitAction::BankHintWrite,
                    staged.staged.previous,
                    version,
                    AuditOrigin::Submitted { request },
                    now,
                ));
                self.finish(
                    key,
                    queued,
                    Settlement::Completed(DurableReceipt::new(
                        identity,
                        version,
                        now,
                        Some(request),
                    )),
                    true,
                );
            }
        }
    }

    fn adopt_saved(
        &self,
        key: &StoreKey,
        queued: &Queued,
        staged: &Staged,
        durable: &BankDurable,
        saved: SavedFlags,
    ) {
        let version = durable.version;
        let mut state = self.state.lock();
        state.observe_version(version);
        state.observe_bank_head(key, Some(version), queued.bank_observation != 0);
        if saved.truncate_due {
            state.truncate.due = true;
        }
        if let Some(store) = state.stores.get_mut(key) {
            if saved.externally_changed {
                store.external += 1;
            }
            store.file = FileState::Read(Cached {
                version,
                at: staged.at,
                snapshot: staged.snapshot.clone(),
                preferences: None,
                refreshed_at: Instant::now(),
                digest: durable.digest,
                durable: true,
                written_len: 0,
                rewrite: Rewrite::Lossless,
            });
        }
    }

    /// Take the hint another writer left, which a save found instead of the
    /// one the service held, into the store.
    fn adopt_observed(&self, key: &StoreKey, observed: Option<BankDurable>) {
        let Some(observed) = observed else {
            return;
        };
        let read = if observed.digest.is_some() {
            BankRead::Hint(observed)
        } else {
            BankRead::Absent
        };
        self.state.lock().adopt_bank(key, read);
    }
}
