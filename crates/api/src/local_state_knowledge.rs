//! Local-state knowledge: the provenance and status of one account fact, its
//! validated key and payload shapes, and the record itself.

use crate::identity::DurableTimestamp;

use super::local_state_identity::{AccountKey, ContentScope, LocalStateDomain};
use super::{DomainIdentity, ErrorCode, StoreVersion, ValidationReason};

/// Where a [`KnowledgeRecord`] fact came from. Quest-list and journal
/// provenance retain their source detail. `Observed` marks other
/// source-proven observations. Attempted routes are not observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KnowledgeProvenance {
    /// Typed observed quest-list output (`slot/progress.rs`).
    QuestList,
    /// An examined quest journal (`quester/progress.rs`).
    Journal,
    /// A source-proven observation from another producer.
    Observed,
    /// The operator invalidated the fact.
    Operator,
}

/// How well a [`KnowledgeRecord`] fact is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KnowledgeStatus {
    /// Proven by its evidence.
    Known,
    /// Partially evidenced; usable with care, never as new-session action
    /// authority without revalidation.
    Partial,
    /// Not known or explicitly invalidated. Never action authority.
    Unknown,
}

/// Why a knowledge fact was revoked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KnowledgeRevocation {
    /// The operator invalidated the fact.
    Operator,
    /// The source refused or withdrew its observation.
    ObservationRefused,
    /// The observed content changed.
    ContentChanged,
}

/// Longest knowledge key, in ASCII bytes.
pub const MAX_KNOWLEDGE_KEY_CHARS: usize = 128;

/// Maximum records retained in one knowledge store.
pub const MAX_KNOWLEDGE_RECORDS: usize = 64;

/// Maximum resident knowledge stores.
pub const MAX_KNOWLEDGE_STORES: usize = 256;

/// Largest knowledge payload, in bytes.
pub const MAX_KNOWLEDGE_BYTES: usize = 4096;

/// A validated key for one knowledge fact.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KnowledgeKey(String);

impl KnowledgeKey {
    /// Validate a lower-case ASCII dotted namespace key.
    ///
    /// Each segment must be non-empty and contain only `a-z`, `0-9` or `_`.
    pub fn try_new(key: &str) -> Result<Self, ErrorCode> {
        if key.is_empty() {
            return Err(ErrorCode::Validation {
                domain: LocalStateDomain::Knowledge,
                reason: ValidationReason::Empty,
            });
        }
        if key.len() > MAX_KNOWLEDGE_KEY_CHARS {
            return Err(ErrorCode::Validation {
                domain: LocalStateDomain::Knowledge,
                reason: ValidationReason::TooLong,
            });
        }
        if key.split('.').any(invalid_key_segment) {
            return Err(ErrorCode::Validation {
                domain: LocalStateDomain::Knowledge,
                reason: ValidationReason::BadChars,
            });
        }
        Ok(Self(key.to_owned()))
    }

    /// The validated key text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The key for the observed Upass grid route.
    pub fn upass_grid_route() -> Self {
        Self("upass.grid_route".to_owned())
    }
}

/// Whether one dotted key segment is invalid: empty, or carrying a byte
/// outside `a-z`, `0-9` and `_`.
fn invalid_key_segment(segment: &str) -> bool {
    segment.is_empty()
        || !segment
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

/// The current knowledge payload schema. Facts retain their schema at rest.
pub const KNOWLEDGE_SCHEMA_VERSION: u32 = 1;

/// A knowledge payload validated against its schema version: the only way
/// to build the bytes a [`KnowledgeRecord`] stores. `Known` and `Partial`
/// facts are never constructed from raw bytes; only this per-fact check
/// can mint the token. Revocation tombstones carry no payload.
#[derive(Debug, PartialEq, Eq)]
pub struct ValidatedKnowledgePayload {
    schema_version: u32,
    bytes: Vec<u8>,
}

impl ValidatedKnowledgePayload {
    /// The schema the bytes were checked against.
    pub const fn schema_version(&self) -> u32 {
        self.schema_version
    }

    /// The checked bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Check `payload` against `schema_version` for the `knowledge` domain. An unknown
/// schema is [`Schema`](ValidationReason::Schema), an oversize payload
/// [`TooLong`](ValidationReason::TooLong). Schema `1` is the only accepted version
/// until per-fact schemas are frozen, and it accepts any bytes within
/// [`MAX_KNOWLEDGE_BYTES`]: the cap is a size bound, not content validation. Keeping
/// attempted routes from becoming stored observations is the job of
/// [`KnowledgeProvenance`], not this check.
pub fn validate_knowledge_payload(
    schema_version: u32,
    payload: &[u8],
) -> Result<ValidatedKnowledgePayload, ErrorCode> {
    if schema_version != KNOWLEDGE_SCHEMA_VERSION {
        return Err(ErrorCode::Validation {
            domain: LocalStateDomain::Knowledge,
            reason: ValidationReason::Schema,
        });
    }
    if payload.len() > MAX_KNOWLEDGE_BYTES {
        return Err(ErrorCode::Validation {
            domain: LocalStateDomain::Knowledge,
            reason: ValidationReason::TooLong,
        });
    }
    Ok(ValidatedKnowledgePayload {
        schema_version,
        bytes: payload.to_vec(),
    })
}

/// Where one knowledge fact is published: the account, the content scope and
/// the store version the fact replaces.
pub struct KnowledgeTarget {
    pub account: AccountKey,
    pub scope: ContentScope,
    pub expected: StoreVersion,
}

/// One account fact in the `knowledge` domain: a general key with a per-fact payload
/// that passed [`validate_knowledge_payload`] before publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnowledgeRecord {
    identity: DomainIdentity,
    expected: StoreVersion,
    key: KnowledgeKey,
    provenance: KnowledgeProvenance,
    status: KnowledgeStatus,
    schema_version: u32,
    payload: Vec<u8>,
    observed_at: DurableTimestamp,
    revocation: Option<KnowledgeRevocation>,
}

impl KnowledgeRecord {
    /// Record `key` for `account` under `scope` from `provenance` with
    /// `status`, carrying `payload` (checked by
    /// [`validate_knowledge_payload`] before publication) and observed
    /// `observed_at`. The identity domain is always
    /// [`LocalStateDomain::Knowledge`].
    pub fn try_new(
        target: KnowledgeTarget,
        key: &str,
        provenance: KnowledgeProvenance,
        status: KnowledgeStatus,
        payload: ValidatedKnowledgePayload,
        observed_at: DurableTimestamp,
    ) -> Result<Self, ErrorCode> {
        let KnowledgeTarget {
            account,
            scope,
            expected,
        } = target;
        let key = KnowledgeKey::try_new(key)?;
        let ValidatedKnowledgePayload {
            schema_version,
            bytes: payload,
        } = payload;
        Ok(Self {
            identity: DomainIdentity::new(LocalStateDomain::Knowledge, account, scope),
            expected,
            key,
            provenance,
            status,
            schema_version,
            payload,
            observed_at,
            revocation: None,
        })
    }

    /// The identity this fact writes.
    pub fn identity(&self) -> &DomainIdentity {
        &self.identity
    }

    /// The version this fact was written against.
    pub fn expected(&self) -> StoreVersion {
        self.expected
    }

    /// The fact key.
    pub fn key(&self) -> &str {
        self.key.as_str()
    }

    /// The validated fact key.
    pub fn typed_key(&self) -> &KnowledgeKey {
        &self.key
    }

    /// Where the fact came from.
    pub fn provenance(&self) -> KnowledgeProvenance {
        self.provenance
    }

    /// How well the fact is known.
    pub fn status(&self) -> KnowledgeStatus {
        self.status
    }

    /// The schema the payload was validated against.
    pub fn schema_version(&self) -> u32 {
        self.schema_version
    }

    /// The validated payload.
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// When the fact was observed, in durable time.
    pub fn observed_at(&self) -> DurableTimestamp {
        self.observed_at
    }

    /// Why the fact was revoked, if it is a revocation tombstone.
    pub fn revocation(&self) -> Option<KnowledgeRevocation> {
        self.revocation
    }

    /// Whether this fact may write `current`.
    pub fn applies_to(&self, current: StoreVersion) -> bool {
        self.expected == current
    }

    /// Make an operator invalidation at `at`. It sets `Unknown` status,
    /// `Operator` provenance and `Operator` revocation. It preserves the
    /// expected version, schema and key, and clears the payload.
    pub fn invalidated(&self, at: DurableTimestamp) -> Self {
        self.invalidated_with(self.expected, at, KnowledgeRevocation::Operator)
    }

    /// Make a revocation tombstone with explicit `expected`, `at` and
    /// `reason`. It sets `Unknown` status, clears the payload and stores
    /// `Some(reason)`. `Operator` provenance is used only for an operator
    /// invalidation. Other reasons keep this fact's original provenance.
    pub fn invalidated_with(
        &self,
        expected: StoreVersion,
        at: DurableTimestamp,
        reason: KnowledgeRevocation,
    ) -> Self {
        let provenance = match reason {
            KnowledgeRevocation::Operator => KnowledgeProvenance::Operator,
            KnowledgeRevocation::ObservationRefused | KnowledgeRevocation::ContentChanged => {
                self.provenance
            }
        };
        Self {
            identity: self.identity.clone(),
            expected,
            key: self.key.clone(),
            provenance,
            status: KnowledgeStatus::Unknown,
            schema_version: self.schema_version,
            payload: Vec::new(),
            observed_at: at,
            revocation: Some(reason),
        }
    }
}
