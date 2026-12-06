//! The knowledge write job: the staged fact rows and the writer's run of a job.

use super::*;

pub(in crate::local_state) struct StagedFact {
    rows: Arc<Rows>,
    index: usize,
    previous: StoreVersion,
}

impl Staging for StagedFact {
    type Durable = Arc<Rows>;
    const DOMAIN: LocalStateDomain = DOMAIN;
    const MAX_PAGES: u64 = 32;
    const HEAD: &'static str = "knowledge";
    const ACTION: &'static str = "knowledge-write";
    fn unchanged(&self) -> bool {
        false
    }
    fn admit(&self, tx: &Connection) -> Result<(), (ErrorCode, &'static str)> {
        if self.rows.facts.len() != 1 || self.previous != StoreVersion::INITIAL {
            return Ok(());
        }
        let identities: i64 = tx.query_row("SELECT count(*) FROM (SELECT 1 FROM knowledge_fact GROUP BY profile,account,revision,content)", [], |row| row.get(0))
            .map_err(|_| (failed(FailureReason::Io), "Could not count stored knowledge identities."))?;
        if identities >= MAX_KNOWLEDGE_STORES as i64 {
            return Err((
                identities_full(),
                "The durable knowledge identity limit is full. No fact was evicted, and the new identity is refused until facts are reclaimed.",
            ));
        }
        Ok(())
    }
    fn digest(&self) -> ContentDigest {
        let record = &self.rows.facts[self.index].record;
        let mut hash = Sha256::new();
        hash_identity(&mut hash, record);
        hash_fields(&mut hash, record);
        hash.finalize().into()
    }
    fn set_version(&mut self, version: StoreVersion) {
        let fact = &mut Arc::get_mut(&mut self.rows)
            .expect("unpublished staged rows")
            .facts[self.index];
        fact.version = version;
        fact.sequence = version.get();
    }
    fn write(&self, tx: &Connection, version: StoreVersion) -> rusqlite::Result<()> {
        let record = &self.rows.facts[self.index].record;
        let identity = record.identity();
        tx.execute("INSERT INTO knowledge_fact
            (profile,account,revision,content,key,schema,provenance,observed_stamp,status,revocation,expected_version,version,transaction_sequence,payload)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?12,?13)
            ON CONFLICT(profile,account,revision,content,key) DO UPDATE SET schema=excluded.schema,
            provenance=excluded.provenance,observed_stamp=excluded.observed_stamp,status=excluded.status,
            revocation=excluded.revocation,expected_version=excluded.expected_version,version=excluded.version,
            transaction_sequence=excluded.transaction_sequence,payload=excluded.payload",
            params![identity.account().profile(),identity.account().account(),identity.scope().revision().as_i32(),identity.scope().content(),
                record.key(),record.schema_version(),provenance(record.provenance()),sql::be(record.observed_at().unix_seconds()),
                status(record.status()),record.revocation().map(revocation),sql::be(record.expected().get()),sql::be(version.get()),record.payload()])?;
        Ok(())
    }
    fn durable(&self, _version: StoreVersion, _digest: ContentDigest) -> Arc<Rows> {
        Arc::clone(&self.rows)
    }
}

impl Shared {
    pub(in crate::local_state) fn run_knowledge_job(
        &self,
        db: &mut Db,
        job: &KnowledgeJob,
    ) -> Option<WaitCause> {
        if let Err(error) = db.open_for_domain() {
            return self.knowledge_failure(job, error);
        }
        match job {
            KnowledgeJob::Read { resident, identity } => {
                self.run_read_job(db, job, *resident, identity)
            }
            KnowledgeJob::Write(write) => self.run_write_job(db, job, write),
        }
    }

    fn run_read_job(
        &self,
        db: &mut Db,
        job: &KnowledgeJob,
        resident: u64,
        identity: &DomainIdentity,
    ) -> Option<WaitCause> {
        self.stall_read();
        let mut result = read_knowledge_rows(db, identity);
        db.after_failure(&mut result);
        match result {
            Ok(rows) => {
                let mut state = self.state.lock();
                if let Some(entry) = state.knowledge.entry(resident) {
                    // A write may have retired a held generation since this
                    // read was admitted: refuse it as admission would, so no
                    // third generation is ever live.
                    if !entry.adopt(rows) {
                        entry.error = Some(busy());
                    }
                    entry.reads += 1;
                    entry.readback = if entry.readback == Readback::InFlightAgain {
                        Readback::Queued
                    } else {
                        Readback::Idle
                    };
                    entry.retry = Retry::default();
                }
                None
            }
            Err(error) => self.knowledge_failure(job, error),
        }
    }

    fn run_write_job(&self, db: &mut Db, job: &KnowledgeJob, write: &Write) -> Option<WaitCause> {
        {
            let mut state = self.state.lock();
            if !state
                .knowledge
                .entry(write.resident)
                .is_some_and(|entry| entry.can_replace())
            {
                drop(state);
                self.finish_knowledge(write, Settlement::Failed(busy()));
                return None;
            }
        }
        let committed = db.commit(
            write.request,
            None,
            None,
            || {
                let mut state = self.state.lock();
                if state.abandoned {
                    return false;
                }
                if let Some(active) = &mut state.knowledge.active {
                    active.2 = true;
                }
                true
            },
            |conn| load(conn, write.record.identity()),
            |current: &Arc<Rows>| stage_fact(write, current),
        );
        self.settle_outcome(job, write, committed)
    }

    /// Settle a write from the outcome of its commit attempt.
    fn settle_outcome(
        &self,
        job: &KnowledgeJob,
        write: &Write,
        committed: Result<Commit<StagedFact>, SqlFailure>,
    ) -> Option<WaitCause> {
        match committed {
            Err(error) => self.knowledge_failure(job, error),
            Ok(Commit::Committed {
                staged,
                durable,
                truncate_due,
                ..
            }) => {
                self.settle_committed(write, staged, durable, truncate_due);
                None
            }
            Ok(Commit::Declined {
                code,
                observed,
                detail,
            }) => {
                if let Some(detail) = detail {
                    self.notice(Level::Warn, format_args!("{detail}"));
                }
                if let Some(rows) = observed {
                    if let Some(entry) = self.state.lock().knowledge.entry(write.resident) {
                        entry.adopt(rows);
                    }
                }
                self.finish_knowledge(write, Settlement::Failed(code));
                None
            }
            Ok(Commit::Unresolved { detail, .. }) => {
                self.notice(Level::Warn, format_args!("{detail}"));
                if let Some(entry) = self.state.lock().knowledge.entry(write.resident) {
                    entry.error = Some(failed(FailureReason::Io));
                }
                self.finish_knowledge(write, Settlement::Failed(failed(FailureReason::Io)));
                None
            }
            Ok(Commit::Abandoned) => {
                self.finish_knowledge(write, Settlement::Cancelled(Cancellation::Shutdown));
                None
            }
            Ok(Commit::Unchanged { .. }) => {
                unreachable!("knowledge publications always advance the transaction sequence")
            }
        }
    }

    /// Adopt a committed publication into the resident entry, audit it and settle
    /// the write as durable.
    fn settle_committed(
        &self,
        write: &Write,
        staged: StagedFact,
        durable: Arc<Rows>,
        truncate_due: bool,
    ) {
        let fact = &durable.facts[staged.index];
        let version = fact.version;
        let at = DurableTimestamp::now();
        {
            let mut state = self.state.lock();
            state.truncate.due |= truncate_due;
            if let Some(entry) = state.knowledge.entry(write.resident) {
                // The job checked `can_replace` and no reader can
                // re-pin an unheld retired generation since.
                let adopted = entry.adopt(durable);
                debug_assert!(adopted, "a checked write adopts its commit");
            }
        }
        self.audit(AuditCommit::after_commit(
            write.record.identity().clone(),
            CommitAction::KnowledgeWrite,
            staged.previous,
            version,
            AuditOrigin::Submitted {
                request: write.request,
            },
            at,
        ));
        self.finish_knowledge(
            write,
            Settlement::Completed(DurableReceipt::new(
                write.record.identity().clone(),
                version,
                at,
                Some(write.request),
            )),
        );
    }

    fn knowledge_failure(&self, job: &KnowledgeJob, error: SqlFailure) -> Option<WaitCause> {
        match error {
            SqlFailure::Wait(cause) => Some(cause),
            SqlFailure::Refused { reason, detail } => {
                self.notice(Level::Warn, format_args!("{detail}"));
                match job {
                    KnowledgeJob::Read { resident, .. } => {
                        if let Some(entry) = self.state.lock().knowledge.entry(*resident) {
                            entry.end_reads(failed(reason));
                        }
                    }
                    KnowledgeJob::Write(write) => {
                        self.finish_knowledge(write, Settlement::Failed(failed(reason)))
                    }
                }
                None
            }
        }
    }

    fn finish_knowledge(&self, write: &Write, settlement: WriteSettlement) {
        if self
            .state
            .lock()
            .knowledge
            .settle(write, settlement.clone())
        {
            self.terminal(
                &Terminal {
                    identity: write.record.identity().clone(),
                    request: write.request,
                    action: CommitAction::KnowledgeWrite,
                },
                &settlement,
                None,
            );
        }
    }
}

/// The identity part of a fact's digest: each key part length-prefixed, then the revision.
fn hash_identity(hash: &mut Sha256, record: &KnowledgeRecord) {
    for part in [
        record.identity().account().profile(),
        record.identity().account().account(),
        record.identity().scope().content(),
        record.key(),
    ] {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    hash.update(record.identity().scope().revision().as_i32().to_be_bytes());
}

/// The field part of a fact's digest, in the order the stored row holds them.
fn hash_fields(hash: &mut Sha256, record: &KnowledgeRecord) {
    hash.update(record.schema_version().to_be_bytes());
    hash.update(provenance(record.provenance()).to_be_bytes());
    hash.update(status(record.status()).to_be_bytes());
    hash.update(record.observed_at().unix_seconds().to_be_bytes());
    hash.update(record.expected().get().to_be_bytes());
    hash.update(record.revocation().map_or(-1, revocation).to_be_bytes());
    hash.update(record.payload());
}

/// One read of an identity's rows in its own transaction.
fn read_knowledge_rows(db: &mut Db, identity: &DomainIdentity) -> Result<Arc<Rows>, SqlFailure> {
    let conn = db.conn.as_mut().ok_or_else(sql::closed)?;
    let tx = conn
        .transaction()
        .map_err(|error| db_error(error, "starting a knowledge read"))?;
    let loaded = load(&tx, identity)?;
    tx.commit()
        .map_err(|error| db_error(error, "ending a knowledge read"))?;
    Ok(loaded
        .observed
        .expect("knowledge read always projects absence"))
}

/// The staged rows of one publication: the write's fact in place of the key's
/// previous one, after its expected version is checked.
fn stage_fact(write: &Write, current: &Arc<Rows>) -> Result<StagedFact, ErrorCode> {
    let index = current
        .facts
        .binary_search_by(|fact| fact.record.key().cmp(write.record.key()));
    let previous = index
        .as_ref()
        .ok()
        .map_or(StoreVersion::INITIAL, |index| current.facts[*index].version);
    if write.record.expected() != previous {
        return Err(ErrorCode::Conflict {
            expected: write.record.expected(),
            found: previous,
        });
    }
    if index.is_err() && current.facts.len() >= MAX_KNOWLEDGE_RECORDS {
        return Err(ErrorCode::Validation {
            domain: DOMAIN,
            reason: ValidationReason::TooManyRows,
        });
    }
    let mut facts = current.facts.clone();
    let fact = KnowledgeFact {
        record: Arc::clone(&write.record),
        version: StoreVersion::INITIAL,
        sequence: 0,
    };
    let index = match index {
        Ok(index) => {
            facts[index] = fact;
            index
        }
        Err(index) => {
            facts.insert(index, fact);
            index
        }
    };
    Ok(StagedFact {
        rows: Arc::new(Rows {
            identity: current.identity.clone(),
            facts,
        }),
        index,
        previous,
    })
}
