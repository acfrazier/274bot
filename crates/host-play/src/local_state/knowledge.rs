//! Versioned account facts on the process writer's single SQLite connection.

use std::sync::Weak;

use api::local_state::{
    validate_knowledge_payload, KnowledgeKey, KnowledgeProvenance, KnowledgeRecord,
    KnowledgeRevocation, KnowledgeStatus, KnowledgeTarget, MAX_KNOWLEDGE_RECORDS,
    MAX_KNOWLEDGE_STORES,
};
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};

use super::sql::{self, Commit, Db, Loaded, SqlFailure, Staging, WaitCause};

mod job;
mod state;
use super::*;
pub(super) use state::*;

const DOMAIN: LocalStateDomain = LocalStateDomain::Knowledge;

pub(super) const SCHEMA: &str = "
CREATE TABLE knowledge_fact (
    profile TEXT NOT NULL CHECK (length(profile) BETWEEN 1 AND 64),
    account TEXT NOT NULL CHECK (length(account) BETWEEN 1 AND 12),
    revision INTEGER NOT NULL,
    content TEXT NOT NULL CHECK (length(content) BETWEEN 1 AND 128),
    key TEXT NOT NULL CHECK (length(key) BETWEEN 1 AND 128),
    schema INTEGER NOT NULL CHECK (schema = 1),
    provenance INTEGER NOT NULL CHECK (provenance BETWEEN 0 AND 3),
    observed_stamp BLOB NOT NULL CHECK (length(observed_stamp) = 8),
    status INTEGER NOT NULL CHECK (status BETWEEN 0 AND 2),
    revocation INTEGER CHECK (revocation BETWEEN 0 AND 2),
    expected_version BLOB NOT NULL CHECK (length(expected_version) = 8),
    version BLOB NOT NULL CHECK (length(version) = 8),
    transaction_sequence BLOB NOT NULL CHECK (length(transaction_sequence) = 8),
    payload BLOB NOT NULL CHECK (length(payload) <= 4096),
    CHECK (revocation IS NULL OR (status = 2 AND length(payload) = 0)),
    PRIMARY KEY (profile, account, revision, content, key)
) STRICT, WITHOUT ROWID;
";

/// One committed fact. Its ordering comes only from the SQL write transaction.
#[derive(Clone, Debug)]
pub struct KnowledgeFact {
    record: Arc<KnowledgeRecord>,
    version: StoreVersion,
    sequence: u64,
}

impl KnowledgeFact {
    /// The exact submitted fact and its evidence metadata.
    pub fn record(&self) -> &KnowledgeRecord {
        &self.record
    }

    /// The expected version for a replacement of this fact.
    pub fn version(&self) -> StoreVersion {
        self.version
    }

    /// The root-wide monotonic sequence assigned by its committing transaction.
    pub fn transaction_sequence(&self) -> u64 {
        self.sequence
    }
}

#[derive(Debug)]
pub(in crate::local_state) struct Rows {
    pub(in crate::local_state) identity: DomainIdentity,
    pub(in crate::local_state) facts: Vec<KnowledgeFact>,
}

/// An immutable cache view that pins its identity until the last clone is dropped.
#[derive(Clone, Debug)]
pub struct KnowledgeSnapshot {
    rows: Arc<Rows>,
    _pin: Arc<()>,
}

impl KnowledgeSnapshot {
    /// The account and complete content scope of this view.
    pub fn identity(&self) -> &DomainIdentity {
        &self.rows.identity
    }

    /// A stored fact, including an explicit Unknown tombstone, or no SQL fact.
    pub fn fact(&self, key: &KnowledgeKey) -> Option<&KnowledgeFact> {
        self.rows
            .facts
            .iter()
            .find(|fact| fact.record.key() == key.as_str())
    }

    /// An absent SQL fact is Unknown without creating a durable head.
    pub fn status(&self, key: &KnowledgeKey) -> KnowledgeStatus {
        self.fact(key)
            .map_or(KnowledgeStatus::Unknown, |fact| fact.record.status())
    }

    /// An absent fact starts at INITIAL. A tombstone retains its committed version.
    pub fn version(&self, key: &KnowledgeKey) -> StoreVersion {
        self.fact(key)
            .map_or(StoreVersion::INITIAL, KnowledgeFact::version)
    }

    /// All committed facts in this bounded identity, ordered by typed key.
    pub fn records(&self) -> &[KnowledgeFact] {
        &self.rows.facts
    }
}

impl LocalStateService {
    fn check_knowledge(&self, identity: &DomainIdentity) -> Result<(), ErrorCode> {
        if identity.domain() != DOMAIN {
            return Err(ErrorCode::Validation {
                domain: DOMAIN,
                reason: ValidationReason::Identity,
            });
        }
        if !self.is_open(DOMAIN) {
            return Err(not_ready());
        }
        Ok(())
    }

    /// Queue a SQL read without blocking the caller or creating an absent durable head.
    pub fn start_knowledge_readback(
        &self,
        identity: &DomainIdentity,
    ) -> Result<ReadbackTicket, ErrorCode> {
        self.check_knowledge(identity)?;
        let mut state = self.shared.state.lock();
        if state.shutdown {
            return Err(not_ready());
        }
        if !self.shared.start_writer(&mut state) {
            return Err(not_ready());
        }
        let entry = state.knowledge.admit(identity)?;
        if !entry.can_replace() {
            return Err(busy());
        }
        let target = match entry.readback {
            Readback::Idle => {
                entry.readback = Readback::Queued;
                entry.order = entry.used;
                entry.reads + 1
            }
            Readback::Queued | Readback::QueuedAgain => entry.reads + 1,
            _ => {
                entry.readback = Readback::InFlightAgain;
                entry.reads + 2
            }
        };
        entry.retry.first.get_or_insert(Instant::now());
        let ticket = ReadbackTicket {
            resident: entry.resident,
            target,
        };
        self.shared.wake.notify_one();
        Ok(ticket)
    }

    /// Poll this read ticket. The returned snapshot pins its cache residence.
    pub fn poll_knowledge_readback(
        &self,
        identity: &DomainIdentity,
        ticket: ReadbackTicket,
    ) -> Option<Result<KnowledgeSnapshot, ErrorCode>> {
        self.finish_knowledge_readback(identity, ticket, None)
    }

    /// Wait on a control thread only. Slot and frame callers must poll instead.
    pub fn wait_knowledge_readback(
        &self,
        identity: &DomainIdentity,
        ticket: ReadbackTicket,
        timeout: Duration,
    ) -> Result<KnowledgeSnapshot, ErrorCode> {
        self.finish_knowledge_readback(identity, ticket, Some(Instant::now() + timeout))
            .unwrap_or(Err(not_ready()))
    }

    fn finish_knowledge_readback(
        &self,
        identity: &DomainIdentity,
        ticket: ReadbackTicket,
        deadline: Option<Instant>,
    ) -> Option<Result<KnowledgeSnapshot, ErrorCode>> {
        if let Err(code) = self.check_knowledge(identity) {
            return Some(Err(code));
        }
        let mut state = self.shared.state.lock();
        loop {
            let Some(entry) = state
                .knowledge
                .entries
                .iter()
                .find(|entry| entry.resident == ticket.resident && entry.identity == *identity)
            else {
                return Some(Err(not_ready()));
            };
            if entry.reads >= ticket.target {
                return Some(entry.snapshot());
            }
            if self
                .shared
                .settled
                .wait_until(&mut state, deadline?)
                .timed_out()
            {
                return None;
            }
        }
    }

    /// Read only the current resident snapshot. This method never accesses the disk.
    pub fn knowledge_snapshot(
        &self,
        identity: &DomainIdentity,
    ) -> Result<KnowledgeSnapshot, ErrorCode> {
        self.check_knowledge(identity)?;
        let mut state = self.shared.state.lock();
        if !state
            .knowledge
            .entries
            .iter()
            .any(|entry| entry.identity == *identity)
        {
            return Err(not_ready());
        }
        state.knowledge.admit(identity)?.snapshot()
    }

    /// The slot port's knowledge read ([`StatePort::start_knowledge_read`]).
    pub(super) fn port_start_knowledge_read(
        &self,
        identity: &DomainIdentity,
    ) -> Result<KnowledgeTicket, ErrorCode> {
        let ticket = self.start_knowledge_readback(identity)?;
        Ok(KnowledgeTicket::new(ticket.resident, ticket.target))
    }

    /// The slot port's read result ([`StatePort::poll_knowledge_read`]): one
    /// fact shared from the cache, never a copy, and no snapshot pin kept.
    pub(super) fn port_poll_knowledge_read(
        &self,
        identity: &DomainIdentity,
        ticket: KnowledgeTicket,
        key: &KnowledgeKey,
    ) -> Option<Result<Option<StoredKnowledge>, ErrorCode>> {
        let (resident, target) = ticket.parts();
        let snapshot =
            self.poll_knowledge_readback(identity, ReadbackTicket { resident, target })?;
        Some(snapshot.map(|snapshot| stored_fact(&snapshot, key)))
    }

    /// A Knowledge lease from the resident cache: every fact of the identity
    /// at the newest fact version. A cold identity queues one SQL read and is
    /// `NotReady`; a read already queued or running is not queued again.
    pub(super) fn knowledge_lease(
        &self,
        identity: &DomainIdentity,
    ) -> Result<DomainLease, ErrorCode> {
        self.check_knowledge(identity)?;
        let mut state = self.shared.state.lock();
        if state.shutdown {
            return Err(not_ready());
        }
        let entry = state.knowledge.admit(identity)?;
        if let Some(code) = entry.error {
            return Err(code);
        }
        if let Some(rows) = &entry.rows {
            return lease_of_rows(identity, rows);
        }
        if entry.readback == Readback::Idle {
            entry.readback = Readback::Queued;
            entry.order = entry.used;
            entry.retry.first.get_or_insert(Instant::now());
            if !self.shared.start_writer(&mut state) {
                return Err(not_ready());
            }
            self.shared.wake.notify_one();
        }
        Err(not_ready())
    }

    /// Publish a fact with mandatory per-fact CAS. Acceptance is not durability.
    pub fn publish_knowledge(&self, record: KnowledgeRecord) -> SubmitReceipt {
        match self.enqueue_publish(record) {
            Ok(request) => SubmitReceipt::Accepted { request },
            Err(code) => SubmitReceipt::Refused(code),
        }
    }

    /// Admit and queue one publish: the identity's entry must accept a replace,
    /// and the write takes the next request in the queue.
    fn enqueue_publish(&self, record: KnowledgeRecord) -> Result<RequestId, ErrorCode> {
        self.check_knowledge(record.identity())?;
        let mut state = self.shared.state.lock();
        if state.shutdown {
            return Err(not_ready());
        }
        if state.knowledge.queue.len() >= OPERATOR_QUEUE_CAP {
            return Err(busy());
        }
        let entry = state.knowledge.admit(record.identity())?;
        if !entry.can_replace() {
            return Err(busy());
        }
        let resident = entry.resident;
        if !self.shared.start_writer(&mut state) {
            return Err(not_ready());
        }
        let request = self.shared.minter.mint().map_err(|_| busy())?;
        state.knowledge.results.insert(request, None);
        state.knowledge.queue.push_back(Write {
            resident,
            request,
            record: Arc::new(record),
            retry: Retry::default(),
        });
        self.shared.wake.notify_one();
        Ok(request)
    }

    /// Publish an Unknown tombstone. A stale positive retry keeps its old expected version.
    /// `provenance` is the revoked fact's source: an `Operator` revocation
    /// records `Operator`, every other reason keeps `provenance`
    /// ([`KnowledgeRecord::invalidated_with`]).
    pub fn invalidate_knowledge(
        &self,
        identity: &DomainIdentity,
        key: KnowledgeKey,
        expected: StoreVersion,
        stamp: DurableTimestamp,
        provenance: KnowledgeProvenance,
        revocation: KnowledgeRevocation,
    ) -> SubmitReceipt {
        if let Err(code) = self.check_knowledge(identity) {
            return SubmitReceipt::Refused(code);
        }
        let payload = validate_knowledge_payload(1, &[]).expect("empty current-schema payload");
        let record = KnowledgeRecord::try_new(
            KnowledgeTarget {
                account: identity.account().clone(),
                scope: identity.scope().clone(),
                expected,
            },
            key.as_str(),
            provenance,
            KnowledgeStatus::Unknown,
            payload,
            stamp,
        )
        .expect("validated identity and typed key")
        .invalidated_with(expected, stamp, revocation);
        self.publish_knowledge(record)
    }
}

fn db_error(error: rusqlite::Error, what: &str) -> SqlFailure {
    sql::wait_of(&error).map_or_else(|| sql::refused_by(error, what), SqlFailure::Wait)
}

fn damaged() -> SqlFailure {
    SqlFailure::refused(
        FailureReason::Schema,
        "The stored knowledge fact is invalid. Restore the paired state backup.",
    )
}

fn decode_stamp(raw: &[u8]) -> Result<u64, SqlFailure> {
    sql::decode_u64(raw).ok_or_else(damaged)
}

fn provenance(value: KnowledgeProvenance) -> i64 {
    match value {
        KnowledgeProvenance::QuestList => 0,
        KnowledgeProvenance::Journal => 1,
        KnowledgeProvenance::Operator => 2,
        KnowledgeProvenance::Observed => 3,
    }
}

fn status(value: KnowledgeStatus) -> i64 {
    match value {
        KnowledgeStatus::Known => 0,
        KnowledgeStatus::Partial => 1,
        KnowledgeStatus::Unknown => 2,
    }
}

fn revocation(value: KnowledgeRevocation) -> i64 {
    match value {
        KnowledgeRevocation::Operator => 0,
        KnowledgeRevocation::ObservationRefused => 1,
        KnowledgeRevocation::ContentChanged => 2,
    }
}

fn load(conn: &Connection, identity: &DomainIdentity) -> Result<Loaded<Arc<Rows>>, SqlFailure> {
    let mut statement = conn.prepare("SELECT key,schema,provenance,observed_stamp,status,revocation,expected_version,version,transaction_sequence,payload
        FROM knowledge_fact WHERE profile=?1 AND account=?2 AND revision=?3 AND content=?4 ORDER BY key")
        .map_err(|error| db_error(error, "preparing a knowledge read"))?;
    let mut rows = statement
        .query(params![
            identity.account().profile(),
            identity.account().account(),
            identity.scope().revision().as_i32(),
            identity.scope().content()
        ])
        .map_err(|error| db_error(error, "reading knowledge"))?;
    let mut facts = Vec::new();
    let mut head = StoreVersion::INITIAL;
    while let Some(row) = rows
        .next()
        .map_err(|error| db_error(error, "reading a knowledge fact"))?
    {
        if facts.len() == MAX_KNOWLEDGE_RECORDS {
            return Err(damaged());
        }
        let fact = decode_fact(row, identity)?;
        head = head.max(fact.version);
        facts.push(fact);
    }
    Ok(Loaded {
        head,
        observed: Some(Arc::new(Rows {
            identity: identity.clone(),
            facts,
        })),
    })
}

/// Decode one `knowledge_fact` row into the fact it stores.
fn decode_fact(
    row: &rusqlite::Row<'_>,
    identity: &DomainIdentity,
) -> Result<KnowledgeFact, SqlFailure> {
    let key: String = column(row, 0)?;
    let schema: u32 = column(row, 1)?;
    let source = provenance_code(column(row, 2)?)?;
    let stamp = decode_stamp(blob(row, 3)?)?;
    let state = status_code(column(row, 4)?)?;
    let revoked = revocation_code(column(row, 5)?)?;
    let (expected, version, sequence) = version_stamps(row)?;
    let payload = blob(row, 9)?;
    if revoked.is_some() && (state != KnowledgeStatus::Unknown || !payload.is_empty()) {
        return Err(damaged());
    }
    let validated = validate_knowledge_payload(schema, payload).map_err(|_| damaged())?;
    let at = DurableTimestamp::from_unix_seconds(stamp);
    let mut record = KnowledgeRecord::try_new(
        KnowledgeTarget {
            account: identity.account().clone(),
            scope: identity.scope().clone(),
            expected,
        },
        &key,
        source,
        state,
        validated,
        at,
    )
    .map_err(|_| damaged())?;
    if let Some(reason) = revoked {
        record = record.invalidated_with(expected, at, reason);
    }
    Ok(KnowledgeFact {
        record: Arc::new(record),
        version,
        sequence,
    })
}

/// One column of a fact row, a damaged row when it cannot be read.
fn column<T: rusqlite::types::FromSql>(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> Result<T, SqlFailure> {
    row.get(index)
        .map_err(|error| db_error(error, "decoding a knowledge fact"))
}

/// One blob column of a fact row, borrowed from the row.
fn blob<'r>(row: &'r rusqlite::Row<'_>, index: usize) -> Result<&'r [u8], SqlFailure> {
    row.get_ref(index)
        .map_err(|error| db_error(error, "decoding a knowledge fact"))?
        .as_blob()
        .map_err(|_| damaged())
}

fn provenance_code(code: i64) -> Result<KnowledgeProvenance, SqlFailure> {
    match code {
        0 => Ok(KnowledgeProvenance::QuestList),
        1 => Ok(KnowledgeProvenance::Journal),
        2 => Ok(KnowledgeProvenance::Operator),
        3 => Ok(KnowledgeProvenance::Observed),
        _ => Err(damaged()),
    }
}

fn status_code(code: i64) -> Result<KnowledgeStatus, SqlFailure> {
    match code {
        0 => Ok(KnowledgeStatus::Known),
        1 => Ok(KnowledgeStatus::Partial),
        2 => Ok(KnowledgeStatus::Unknown),
        _ => Err(damaged()),
    }
}

fn revocation_code(code: Option<i64>) -> Result<Option<KnowledgeRevocation>, SqlFailure> {
    match code {
        None => Ok(None),
        Some(0) => Ok(Some(KnowledgeRevocation::Operator)),
        Some(1) => Ok(Some(KnowledgeRevocation::ObservationRefused)),
        Some(2) => Ok(Some(KnowledgeRevocation::ContentChanged)),
        _ => Err(damaged()),
    }
}

/// The expected, current and sequence stamps of a fact row, which must agree.
fn version_stamps(
    row: &rusqlite::Row<'_>,
) -> Result<(StoreVersion, StoreVersion, u64), SqlFailure> {
    let expected = StoreVersion::from_durable(decode_stamp(blob(row, 6)?)?);
    let version = StoreVersion::from_durable(decode_stamp(blob(row, 7)?)?);
    let sequence = decode_stamp(blob(row, 8)?)?;
    if version == StoreVersion::INITIAL || sequence != version.get() {
        return Err(damaged());
    }
    Ok((expected, version, sequence))
}

/// The stored form of the fact `key` names in `snapshot`, shared from the cache.
fn stored_fact(snapshot: &KnowledgeSnapshot, key: &KnowledgeKey) -> Option<StoredKnowledge> {
    snapshot
        .fact(key)
        .map(|fact| StoredKnowledge::new(Arc::clone(&fact.record), fact.version))
}

/// The lease of a resident identity's rows: every fact at the newest version.
fn lease_of_rows(identity: &DomainIdentity, rows: &Rows) -> Result<DomainLease, ErrorCode> {
    let version = rows
        .facts
        .iter()
        .map(|fact| fact.version)
        .max()
        .unwrap_or(StoreVersion::INITIAL);
    let at = rows
        .facts
        .iter()
        .map(|fact| fact.record.observed_at())
        .max_by_key(|at| at.unix_seconds())
        .unwrap_or(DurableTimestamp::from_unix_seconds(0));
    let records = rows
        .facts
        .iter()
        .map(|fact| KnowledgeRecord::clone(&fact.record))
        .collect();
    DomainLease::try_new(
        identity.clone(),
        version,
        at,
        LeaseSnapshot::knowledge(records)?,
    )
}
