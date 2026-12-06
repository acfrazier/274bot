//! Save commits: the transaction's version, its rows and the outcome a COMMIT
//! settles to.

use super::*;

/// What a save's decision phase leaves: a settled outcome, or the open
/// transaction and the staged write that still has to commit.
enum Decided<'c, S: Staging> {
    Settled(Commit<S>),
    Write {
        tx: rusqlite::Transaction<'c>,
        staged: S,
        observed: Option<S::Durable>,
        head: StoreVersion,
    },
}

impl Db {
    /// One save: under the product guard, admit the transaction against the
    /// WAL bound, then in `BEGIN IMMEDIATE` let `load` read the domain's head
    /// (and its value when it changed since the caller's cached one), let
    /// `decide` stage the edit, and commit it at a version allocated from the
    /// stored sequence. Preferences and every later domain take this one
    /// path, so the allocator, the recent-commit proof of an uncertain COMMIT
    /// and the WAL admission have one owner.
    ///
    /// `begun` is the atomic abandonment boundary: it runs once the
    /// transaction has begun and before anything is written, and answers
    /// whether the service still wants the save. `false` rolls back with
    /// [`Commit::Abandoned`]; `true` commits to the transaction's own
    /// outcome (commit, rollback or uncertain resolution) whatever the
    /// service does next.
    pub(in crate::local_state) fn commit<S, L, X, B>(
        &mut self,
        request: RequestId,
        clock: Option<StoreVersion>,
        known: Option<&S::Durable>,
        begun: B,
        load: L,
        decide: X,
    ) -> Result<Commit<S>, SqlFailure>
    where
        S: Staging,
        L: FnOnce(&Connection) -> Result<Loaded<S::Durable>, SqlFailure>,
        X: FnOnce(&S::Durable) -> Result<S, ErrorCode>,
        B: FnOnce() -> bool,
    {
        let epoch = self.epoch.ok_or_else(closed)?;
        self.ensure_root_use()?;
        let guard = self.guard()?;
        let mut result = (|| {
            if self.conn.is_none() {
                // A reconnect within this service keeps its epoch.
                self.conn = Some(open_connection(&self.root)?);
                self.data_version = None;
            }
            let key = SaveKey {
                epoch,
                request,
                clock,
            };
            self.commit_locked(&guard, key, known, begun, load, decide)
        })();
        drop(guard);
        self.after_failure(&mut result);
        #[cfg(test)]
        if let Some(after) = &self.seams.after_commit {
            after(
                self.conn
                    .as_ref()
                    .map(|conn| (conn.is_autocommit(), verify_settings(conn).is_ok())),
            );
        }
        result
    }

    /// The idle TRUNCATE checkpoint, under the product guard. `Ok` with
    /// SQLite's counts either way; `busy` when a reader kept it from the
    /// reset.
    pub(in crate::local_state) fn truncate(&mut self) -> Result<Truncated, SqlFailure> {
        let guard = self.guard()?;
        self.truncate_locked(&guard)
    }

    /// [`Self::truncate`] for a caller that already holds the guard.
    fn truncate_locked(&mut self, _guard: &files::WriteLock) -> Result<Truncated, SqlFailure> {
        let conn = self.conn.as_ref().ok_or_else(closed)?;
        let (busy, log, checkpointed): (i64, i64, i64) = conn
            .query_row("PRAGMA main.wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(|error| match wait_of(&error) {
                Some(cause) => SqlFailure::Wait(cause),
                None => refused_by(error, "checkpointing the WAL"),
            })?;
        Ok(Truncated {
            busy: busy != 0,
            log,
            checkpointed,
            wal_bytes: wal_len(&self.root),
        })
    }

    /// For a maintenance command, which holds the guard and the exclusive
    /// root: make room for its ledger writes. A WAL past the admission bound
    /// gets one idle TRUNCATE; when a reader keeps that from completing, the
    /// command refuses with the cause and the full retry, never growing the
    /// log.
    pub(in crate::local_state) fn make_wal_room(
        &mut self,
        guard: &files::WriteLock,
        pages: u64,
    ) -> Result<(), SqlFailure> {
        let conn = self.conn.as_ref().ok_or_else(closed)?;
        match admit_wal(conn, &self.root, pages) {
            Err(SqlFailure::Wait(WaitCause::Wal)) => {}
            other => return other,
        }
        let reset = self.truncate_locked(guard)?;
        let conn = self.conn.as_ref().ok_or_else(closed)?;
        match admit_wal(conn, &self.root, pages) {
            Err(SqlFailure::Wait(WaitCause::Wal | WaitCause::Busy)) => Err(SqlFailure::refused(
                FailureReason::Io,
                format!(
                    "Preferences refused at {:?}: the SQLite write-ahead log holds {} frames \
                         ({} bytes), too many for another transaction ({WAL_MAX_FRAMES} frames \
                         at most), and another program keeps reading the database, so the log \
                         cannot be reset. Close every program that has the database open, then \
                         retry the same maintenance command.",
                    self.root.database_file().display().to_string(),
                    reset.log,
                    reset.wal_bytes
                ),
            )),
            other => other,
        }
    }

    fn commit_locked<S, L, X, B>(
        &mut self,
        guard: &files::WriteLock,
        key: SaveKey,
        known: Option<&S::Durable>,
        begun: B,
        load: L,
        decide: X,
    ) -> Result<Commit<S>, SqlFailure>
    where
        S: Staging,
        L: FnOnce(&Connection) -> Result<Loaded<S::Durable>, SqlFailure>,
        X: FnOnce(&S::Durable) -> Result<S, ErrorCode>,
        B: FnOnce() -> bool,
    {
        #[cfg(test)]
        let point = self.seams.point.clone();
        #[cfg(test)]
        self.stall_in_sql()?;
        let conn = self.conn.as_mut().ok_or_else(closed)?;
        let tx = begin_write_reserved(conn, &self.root, guard, "starting a save", S::MAX_PAGES)?;
        // The begun boundary: past this the transaction keeps its own
        // outcome; short of it a service that is shutting down cancels.
        let (tx, mut staged, mut observed, head) =
            match Self::decide_save(tx, known, begun, load, decide)? {
                Decided::Settled(commit) => return Ok(commit),
                Decided::Write {
                    tx,
                    staged,
                    observed,
                    head,
                } => (tx, staged, observed, head),
            };
        let Some(version) = Self::save_version(&tx, head, key.clock)? else {
            drop(tx);
            return Ok(Commit::Declined {
                code: ErrorCode::Busy { domain: S::DOMAIN },
                detail: Some(Arc::from(format!(
                    "the {} version space is spent; nothing was saved",
                    S::DOMAIN
                ))),
                observed,
            });
        };
        staged.set_version(version);
        let digest = staged.digest();
        if let Err(error) = Self::write_save_rows(&tx, &staged, key, head, version, &digest) {
            drop(tx);
            self.confirm_rolled_back()?;
            return match wait_of(&error) {
                Some(cause) => Err(SqlFailure::Wait(cause)),
                None => Ok(Commit::Declined {
                    code: statement_failure(&error, S::DOMAIN),
                    detail: Some(Arc::from(format!("the save was not written: {error}"))),
                    observed,
                }),
            };
        }
        // A test's hand inside the open write transaction (it may hold it,
        // or die in it).
        #[cfg(test)]
        if let Some(point) = &point {
            point("before-commit");
        }
        let committed = tx.commit();
        let durable = staged.durable(version, digest);
        // A test's hand right after the COMMIT returned: the save is durable
        // and nothing of it is settled yet (it may die here).
        #[cfg(test)]
        if committed.is_ok() {
            if let Some(point) = &point {
                point("after-commit");
            }
        }
        let recovered = match committed {
            Ok(()) => false,
            Err(error) => {
                match self.settle_commit_error::<S>(error, key, version, &digest, &mut observed)? {
                    Ok(recovered) => recovered,
                    Err(outcome) => return Ok(outcome),
                }
            }
        };
        let truncate_due = self.wal_truncate_due();
        Ok(Commit::Committed {
            staged,
            durable,
            observed,
            truncate_due,
            recovered,
        })
    }

    /// The decision phase of a save: the begun boundary, the head the load
    /// reads and the staged edit. Every outcome short of a write settles here,
    /// rolling the transaction back.
    fn decide_save<'c, S, L, X, B>(
        tx: rusqlite::Transaction<'c>,
        known: Option<&S::Durable>,
        begun: B,
        load: L,
        decide: X,
    ) -> Result<Decided<'c, S>, SqlFailure>
    where
        S: Staging,
        L: FnOnce(&Connection) -> Result<Loaded<S::Durable>, SqlFailure>,
        X: FnOnce(&S::Durable) -> Result<S, ErrorCode>,
        B: FnOnce() -> bool,
    {
        if !begun() {
            drop(tx);
            return Ok(Decided::Settled(Commit::Abandoned));
        }
        let Loaded { head, observed } = load(&tx)?;
        let current = observed.as_ref().or(known).ok_or_else(closed)?;
        let staged = match decide(current) {
            Ok(staged) => staged,
            Err(code) => {
                drop(tx);
                return Ok(Decided::Settled(Commit::Declined {
                    code,
                    detail: None,
                    observed,
                }));
            }
        };
        if staged.unchanged() {
            drop(tx);
            return Ok(Decided::Settled(Commit::Unchanged { staged, observed }));
        }
        if let Err((code, detail)) = staged.admit(&tx) {
            drop(tx);
            return Ok(Decided::Settled(Commit::Declined {
                code,
                detail: Some(Arc::from(detail)),
                observed,
            }));
        }
        Ok(Decided::Write {
            tx,
            staged,
            observed,
            head,
        })
    }

    /// Settle a COMMIT that returned an error: `Ok(Ok(true))` when the save is
    /// durable after all, otherwise the commit's outcome.
    fn settle_commit_error<S: Staging>(
        &mut self,
        error: rusqlite::Error,
        key: SaveKey,
        version: StoreVersion,
        digest: &ContentDigest,
        observed: &mut Option<S::Durable>,
    ) -> Result<Result<bool, Commit<S>>, SqlFailure> {
        match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::SystemIoFailure) => {
                // Uncertain: the COMMIT may or may not have reached the
                // disk. Reconnect on this worker and look for this
                // operation's row; never replay it as a new request.
                match self.resolve_uncertain(key.epoch, key.request, version, digest) {
                    Ok(true) => {
                        self.point("commit-uncertain-found");
                        Ok(Ok(true))
                    }
                    Ok(false) => {
                        self.point("commit-uncertain-lost");
                        Ok(Err(Commit::Unresolved {
                            detail: unresolved_detail(&error, None),
                            observed: observed.take(),
                        }))
                    }
                    Err(failure) => {
                        // The reconnect that would have settled it
                        // failed (plan §4.2): the save stays unresolved.
                        // It is neither retried (a retry decides against
                        // the head its own COMMIT may have made, and
                        // would settle "unchanged" or apply twice) nor
                        // reported as not saved, and a refused reopening
                        // keeps that state in front of its own cause.
                        self.point("commit-uncertain-unresolved");
                        let cause = uncertain_cause(&failure);
                        Ok(Err(Commit::Unresolved {
                            detail: unresolved_detail(&error, Some(cause)),
                            observed: observed.take(),
                        }))
                    }
                }
            }
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                self.confirm_rolled_back()?;
                self.point("commit-busy-rolled-back");
                Err(SqlFailure::Wait(WaitCause::Busy))
            }
            code => {
                self.confirm_rolled_back()?;
                self.point("commit-refused-rolled-back");
                let corrupt = matches!(
                    code,
                    Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
                );
                if corrupt {
                    return Err(self.recover_refusal(&format!("the database is damaged: {error}")));
                }
                Ok(Err(Commit::Declined {
                    code: ErrorCode::Failed {
                        domain: S::DOMAIN,
                        reason: FailureReason::Io,
                    },
                    detail: Some(Arc::from(format!(
                        "{} not saved: the database refused the commit ({error})",
                        S::DOMAIN
                    ))),
                    observed: observed.take(),
                }))
            }
        }
    }

    /// The next save's version: past the sequence, the head and the clock.
    /// `None` once the version space is spent.
    fn save_version(
        conn: &Connection,
        head: StoreVersion,
        clock: Option<StoreVersion>,
    ) -> Result<Option<StoreVersion>, SqlFailure> {
        let sequence = read_sequence(conn)?;
        let base = [Some(sequence), clock, Some(head)]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(StoreVersion::INITIAL);
        Ok(base.checked_next())
    }

    fn write_save_rows<S: Staging>(
        tx: &Connection,
        staged: &S,
        key: SaveKey,
        head: StoreVersion,
        version: StoreVersion,
        digest: &ContentDigest,
    ) -> rusqlite::Result<()> {
        staged.write(tx, version)?;
        tx.execute(
            "UPDATE store_meta SET sequence = ?1 WHERE id = 1",
            params![be(version.get())],
        )?;
        tx.execute(
            "INSERT INTO recent_commit
                     (epoch, request, domain, old_version, new_version, action, digest)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                be(key.epoch),
                be(key.request.get()),
                S::HEAD,
                be(head.get()),
                be(version.get()),
                S::ACTION,
                digest.as_slice()
            ],
        )?;
        tx.execute(
            "DELETE FROM recent_commit WHERE seq NOT IN
                     (SELECT seq FROM recent_commit ORDER BY seq DESC LIMIT ?1)",
            params![RECENT_COMMITS],
        )?;
        Ok(())
    }

    /// A successful save or first import can queue the owner's idle reset.
    pub(in crate::local_state) fn wal_truncate_due(&self) -> bool {
        self.conn
            .as_ref()
            .and_then(|conn| wal_frames(conn, &self.root).ok())
            .is_some_and(|frames| frames >= WAL_TRUNCATE_AT)
    }
}

/// The cause a save that could not be settled reports: the wait's reason or
/// the refusal's detail.
fn uncertain_cause(failure: &SqlFailure) -> &str {
    match failure {
        SqlFailure::Wait(cause) => cause.reason(),
        SqlFailure::Refused { detail, .. } => detail.trim_end_matches('.'),
    }
}
