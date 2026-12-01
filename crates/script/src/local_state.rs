//! The slot's hand on the process local-state service (T5.2,
//! `21-census-ownership-dag.md` §4.2): the neutral [`LocalStatePort`]
//! capability plus the durable identity the slot reads and writes under.
//!
//! The composition root creates the service and binds one [`SlotState`]
//! per slot ([`crate::SlotScript::bind_local_state`]); the native tick
//! receives the same capability ([`crate::native::NativeTick::state`]), so
//! native cards never rediscover roots or open files. `script` never
//! resolves `HOME`, never opens a default store, and never reads a file
//! for these domains: a cold domain answers [`ErrorCode::NotReady`] and
//! the caller retries on a later turn, or refuses its own work with that
//! typed reason.

use std::sync::Arc;

use api::loadout::Loadout;
use api::local_state::{
    AccountKey, ContentScope, DomainIdentity, DomainLease, ErrorCode, KnowledgeKey,
    KnowledgeRecord, LocalStateDomain, LocalStatePort, StoreVersion,
};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

/// The port a slot's capability holds: the frozen [`LocalStatePort`] plus
/// one cheap read, so a consumer holding the rows of one store version can
/// see they are still current without the port copying the whole store
/// into a new lease. The process service implements it.
pub trait StatePort: LocalStatePort + Send + Sync {
    /// The version a lease of `identity` would carry now, or the code the
    /// lease would refuse with (a cold domain is `NotReady` and queues its
    /// hydration, as a lease does). Copies no rows.
    fn lease_version(&self, identity: &DomainIdentity) -> Result<StoreVersion, ErrorCode>;

    /// Queue one read of `identity`'s committed knowledge facts. Never
    /// blocks on the disk: the read runs on the service's writer and
    /// [`Self::poll_knowledge_read`] answers it on a later turn. A port with
    /// no knowledge store never hydrates one: `NotReady`.
    fn start_knowledge_read(
        &self,
        identity: &DomainIdentity,
    ) -> Result<KnowledgeTicket, ErrorCode> {
        Err(ErrorCode::NotReady {
            domain: identity.domain(),
        })
    }

    /// The fact `key` as the read `ticket` found it: `None` while the read
    /// runs, `Ok(None)` when no SQL fact exists (Unknown at
    /// [`StoreVersion::INITIAL`]), or the typed refusal. Never waits, and an
    /// unfinished read allocates nothing.
    fn poll_knowledge_read(
        &self,
        identity: &DomainIdentity,
        ticket: KnowledgeTicket,
        key: &KnowledgeKey,
    ) -> Option<Result<Option<StoredKnowledge>, ErrorCode>> {
        let _ = (ticket, key);
        Some(Err(ErrorCode::NotReady {
            domain: identity.domain(),
        }))
    }
}

/// A queued knowledge read. Opaque to consumers: only the port that issued
/// it reads it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnowledgeTicket {
    resident: u64,
    target: u64,
}

impl KnowledgeTicket {
    /// A port's own two read counters.
    pub const fn new(resident: u64, target: u64) -> Self {
        Self { resident, target }
    }

    /// The counters [`Self::new`] took.
    pub const fn parts(self) -> (u64, u64) {
        (self.resident, self.target)
    }
}

/// One committed knowledge fact, shared with the store's cache, and the
/// durable version a replacement of it must expect.
#[derive(Debug, Clone)]
pub struct StoredKnowledge {
    record: Arc<KnowledgeRecord>,
    version: StoreVersion,
}

impl StoredKnowledge {
    pub fn new(record: Arc<KnowledgeRecord>, version: StoreVersion) -> Self {
        Self { record, version }
    }

    /// The fact exactly as committed, status included (`Partial` stays `Partial`).
    pub fn record(&self) -> &KnowledgeRecord {
        &self.record
    }

    /// The expected version for a replacement of this fact.
    pub fn version(&self) -> StoreVersion {
        self.version
    }
}

/// The capability one slot holds: the port and the identity its leases
/// and submissions carry. Private fields: the identity is the
/// composition's, never rewritten by a consumer.
pub struct SlotState {
    port: Arc<dyn StatePort>,
    account: AccountKey,
    scope: ContentScope,
    /// Cached rows and whether the active Start pinned their version.
    loadouts: Mutex<(Option<OperatorLoadouts>, bool)>,
    /// Session facts survive a card's retirement. Their run stamps control authority.
    prereq: Mutex<api::prereq_knowledge::SessionMemory>,
}

impl SlotState {
    /// Bind `port` for `account` under `scope`.
    pub fn new(port: Arc<dyn StatePort>, account: AccountKey, scope: ContentScope) -> Self {
        Self {
            port,
            account,
            scope,
            loadouts: Mutex::new((None, false)),
            prereq: Mutex::new(api::prereq_knowledge::SessionMemory::default()),
        }
    }

    /// The port itself, for a consumer that submits or observes.
    pub fn port(&self) -> &dyn StatePort {
        &*self.port
    }

    /// The account the slot reads and writes as.
    pub fn account(&self) -> &AccountKey {
        &self.account
    }

    /// The content scope the slot observes under.
    pub fn scope(&self) -> &ContentScope {
        &self.scope
    }

    /// Capture one immutable view for a route demand, never a live lock in search.
    pub fn prereq_snapshot(&self) -> api::prereq_knowledge::SessionMemory {
        self.prereq.lock().clone()
    }

    /// Record a witnessed content outcome on the slot's account capability.
    pub fn record_prereq_fact(&self, fact: api::prereq_knowledge::Fact) -> bool {
        self.prereq.lock().record(fact)
    }

    pub(crate) fn with_prereq_memory<T>(
        &self,
        read: impl FnOnce(&api::prereq_knowledge::SessionMemory) -> T,
    ) -> T {
        read(&self.prereq.lock())
    }

    /// The durable identity of `domain` for this slot.
    pub fn identity(&self, domain: LocalStateDomain) -> DomainIdentity {
        DomainIdentity::new(domain, self.account.clone(), self.scope.clone())
    }

    /// The current read lease of `domain` for this slot.
    pub fn lease(&self, domain: LocalStateDomain) -> Result<DomainLease, ErrorCode> {
        self.port.lease(&self.identity(domain))
    }

    /// Freeze this Start's immutable loadout lease until the run ends.
    pub fn pin_operator_loadouts(&self, loadouts: OperatorLoadouts) {
        *self.loadouts.lock() = (Some(loadouts), true);
    }

    /// Release the previous run's lease at its terminal boundary or before Start.
    pub fn clear_operator_loadouts(&self) {
        *self.loadouts.lock() = (None, false);
    }
    /// The active Start's immutable rows, or the current service version when
    /// no Start pinned a lease. A cold or refused store keeps its typed error.
    pub fn operator_loadouts(&self) -> Result<OperatorLoadouts, ErrorCode> {
        let mut last = self.loadouts.lock();
        if last.1 {
            return Ok(last.0.as_ref().expect("pinned loadouts").clone());
        }
        let identity = self.identity(LocalStateDomain::LoadoutsReferences);
        let version = self.port.lease_version(&identity)?;
        if let Some(last) = last.0.as_ref().filter(|last| last.version == version) {
            return Ok(last.clone());
        }
        let lease = self.port.lease(&identity)?;
        let current = OperatorLoadouts::from_lease(&lease);
        last.0 = Some(current.clone());
        Ok(current)
    }
}

/// The operator's loadout rows at one version: the immutable input the
/// posted-isolate model and the quester's compile take, shared without
/// copying (`Arc<[Loadout]>`) and keyed for the compile cache by the
/// content digest of the rows, so two processes or two services at the
/// same version with different files never share a compiled path.
#[derive(Debug, Clone)]
pub struct OperatorLoadouts {
    rows: Arc<[Loadout]>,
    version: StoreVersion,
    digest: [u8; 32],
}

impl OperatorLoadouts {
    /// No capability was bound: a composition that opened no state
    /// domains (the legacy direct connection, a bare test slot) plans
    /// with no operator rows. Explicitly absent, not "not ready".
    pub fn absent() -> Self {
        Self::from_rows(Arc::from(Vec::new()), StoreVersion::INITIAL)
    }

    /// The rows a `loadouts-references` lease carries. A lease of another
    /// domain carries no rows.
    pub fn from_lease(lease: &DomainLease) -> Self {
        let rows = lease
            .snapshot()
            .shared_loadouts()
            .unwrap_or_else(|| Arc::from([]));
        Self::from_rows(rows, lease.version())
    }

    /// Rows a caller already owns (a harness scenario's fixture loadouts,
    /// a test), at `version`.
    pub fn from_rows(rows: Arc<[Loadout]>, version: StoreVersion) -> Self {
        struct Fingerprint(Sha256);
        impl std::io::Write for Fingerprint {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.update(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut fingerprint = Fingerprint(Sha256::new());
        serde_json::to_writer(&mut fingerprint, rows.as_ref()).expect("owned loadouts serialize");
        Self::from_committed(rows, version, fingerprint.0.finalize().into())
    }

    /// A durable snapshot whose canonical JSON digest the state writer computed.
    pub fn from_committed(rows: Arc<[Loadout]>, version: StoreVersion, digest: [u8; 32]) -> Self {
        Self {
            rows,
            version,
            digest,
        }
    }

    pub fn rows(&self) -> &[Loadout] {
        &self.rows
    }

    /// The rows, shared.
    pub fn shared(&self) -> Arc<[Loadout]> {
        Arc::clone(&self.rows)
    }

    pub fn version(&self) -> StoreVersion {
        self.version
    }

    /// The content digest of the rows: a compile-cache key component.
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }
}
