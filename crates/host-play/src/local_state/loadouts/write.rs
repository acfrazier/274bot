//! Loadout saves: the writer's decision, the commit settlement and the cache update.

use super::read::load;
use super::*;

impl Shared {
    #[cfg(any(test, feature = "test-support"))]
    fn injected_loadout_fault(&self, key: &StoreKey, queued: &Queued) -> bool {
        let stall = self.state.lock().write_stall.clone();
        if let Some(stall) = stall {
            stall();
        }
        let fault = self.state.lock().write_fault.clone();
        if fault.is_some_and(|fault| fault()) {
            self.finish(key, queued, io_failure(DOMAIN), false);
            return true;
        }
        let unknown = self.state.lock().write_unknown.clone();
        if unknown.is_some_and(|unknown| unknown()) {
            self.finish_unresolved(
                key,
                queued,
                io_failure(DOMAIN),
                sql::unresolved_detail(&"disk I/O error (test fault)", Some("the test's fault")),
            );
            return true;
        }
        false
    }

    pub(in crate::local_state) fn write_loadouts(
        &self,
        db: &mut Db,
        key: &StoreKey,
        queued: &Queued,
    ) -> Option<WaitCause> {
        #[cfg(any(test, feature = "test-support"))]
        if self.injected_loadout_fault(key, queued) {
            return None;
        }
        let (known, external, clock) = self.loadout_base(key, queued)?;
        let name = key.loadout_name();
        let committed = db.commit(
            queued.request,
            clock,
            Some(&known),
            || self.begin_sql_write(key),
            |conn| load(conn, &name, Some(&known)),
            |current| self.decide_loadout(key, queued, &name, &known, external, current),
        );
        self.settle_loadout(key, queued, committed)
    }

    /// The cached loadout store a save decides against, or `None` once it settled.
    fn loadout_base(
        &self,
        key: &StoreKey,
        queued: &Queued,
    ) -> Option<(Cached, u64, Option<StoreVersion>)> {
        let state = self.state.lock();
        let store = state.stores.get(key).expect("queued loadout store");
        match &store.file {
            FileState::Read(known) => Some((known.clone(), store.external, state.clock)),
            FileState::Rejected(rejection) => {
                let reason = rejection.reason;
                let detail = Arc::clone(&rejection.detail);
                drop(state);
                self.finish_with_detail(
                    key,
                    queued,
                    Settlement::Failed(ErrorCode::Failed {
                        domain: DOMAIN,
                        reason,
                    }),
                    Some(detail),
                );
                None
            }
            FileState::Cold => {
                drop(state);
                self.finish(key, queued, dirty(DOMAIN), false);
                None
            }
        }
    }

    fn decide_loadout<'n>(
        &self,
        key: &StoreKey,
        queued: &Queued,
        name: &'n str,
        known: &Cached,
        external: u64,
        current: &Cached,
    ) -> Result<LoadoutStaged<'n>, ErrorCode> {
        let file = CachedDecision::from_cached(current, DOMAIN);
        let external = external
            + u64::from(current.version != known.version || current.digest != known.digest);
        let staged =
            decide(key, &file, external, queued).map_err(|settlement| match settlement {
                Settlement::Failed(code) => code,
                _ => ErrorCode::Failed {
                    domain: DOMAIN,
                    reason: FailureReason::Dirty,
                },
            })?;
        validate_rows(staged.snapshot.as_loadouts().expect("loadout snapshot"))?;
        Ok(LoadoutStaged {
            name,
            staged,
            old: current.snapshot.clone(),
        })
    }

    fn settle_loadout(
        &self,
        key: &StoreKey,
        queued: &Queued,
        committed: Result<Commit<LoadoutStaged<'_>>, SqlFailure>,
    ) -> Option<WaitCause> {
        let (settlement, changed) = match committed {
            Err(SqlFailure::Wait(cause)) => return Some(cause),
            Err(SqlFailure::Refused { reason, detail }) => {
                self.notice(Level::Warn, format_args!("{detail}"));
                if let Some(store) = self.state.lock().stores.get_mut(key) {
                    store.file = FileState::Rejected(Rejection { reason, detail });
                }
                (
                    Settlement::Failed(ErrorCode::Failed {
                        domain: DOMAIN,
                        reason,
                    }),
                    false,
                )
            }
            Ok(Commit::Declined { code, observed, .. }) => {
                self.state.lock().adopt_loadouts(key, observed);
                (Settlement::Failed(code), false)
            }
            Ok(Commit::Unresolved { detail, observed }) => {
                self.state.lock().adopt_loadouts(key, observed);
                self.finish_unresolved(key, queued, io_failure(DOMAIN), detail);
                return None;
            }
            Ok(Commit::Abandoned) => (Settlement::Cancelled(Cancellation::Shutdown), false),
            Ok(Commit::Unchanged { staged, observed }) => {
                self.state.lock().adopt_loadouts(key, observed);
                (
                    Settlement::Completed(DurableReceipt::new(
                        queued.intent.identity().clone(),
                        staged.staged.previous,
                        DurableTimestamp::now(),
                        Some(queued.request),
                    )),
                    false,
                )
            }
            Ok(Commit::Committed {
                staged,
                durable,
                truncate_due,
                ..
            }) => self.commit_loadout(key, queued, staged.staged.previous, durable, truncate_due),
        };
        self.finish(key, queued, settlement, changed);
        None
    }

    fn commit_loadout(
        &self,
        key: &StoreKey,
        queued: &Queued,
        previous: StoreVersion,
        durable: Cached,
        truncate_due: bool,
    ) -> (api::local_state::WriteSettlement, bool) {
        let version = durable.version;
        let now = durable.at;
        {
            let mut state = self.state.lock();
            state.observe_version(version);
            state.truncate.due |= truncate_due;
            if let Some(store) = state.stores.get_mut(key) {
                store.file = FileState::Read(durable);
            }
        }
        self.audit(AuditCommit::after_commit(
            queued.intent.identity().clone(),
            CommitAction::LoadoutWrite,
            previous,
            version,
            AuditOrigin::Submitted {
                request: queued.request,
            },
            now,
        ));
        (
            Settlement::Completed(DurableReceipt::new(
                queued.intent.identity().clone(),
                version,
                now,
                Some(queued.request),
            )),
            true,
        )
    }
}
