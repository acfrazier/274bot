//! Local-state reads: the bounded preference row contract, the owned snapshot
//! rows a lease hands out, and the immutable versioned lease itself.

use std::sync::Arc;

use crate::bank_memory::{check_hint_rows, HintRowsError};
use crate::identity::DurableTimestamp;
use crate::loadout::Loadout;

use super::local_state_knowledge::{KnowledgeRecord, MAX_KNOWLEDGE_RECORDS};
use super::local_state_settings::RuntimeSettingsRow;
use super::{DomainIdentity, ErrorCode, LocalStateDomain, StoreVersion, ValidationReason};

/// Longest preference key.
pub const MAX_PREF_KEY_CHARS: usize = 128;

/// Longest preference value, in bytes.
pub const MAX_PREF_VALUE_BYTES: usize = 4096;

/// One preference row in a [`LeaseSnapshot`]: a key within
/// [`MAX_PREF_KEY_CHARS`] and a value within [`MAX_PREF_VALUE_BYTES`],
/// checked by the same rule an admitted [`PreferencesEdit`](super::PreferencesEdit) meets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreferenceRow {
    key: String,
    value: String,
}

impl PreferenceRow {
    /// A `key` to `value` row. Refused exactly as a preference write is.
    pub fn try_new(key: &str, value: &str) -> Result<Self, ErrorCode> {
        check_preference_row(key, value)?;
        Ok(Self {
            key: key.to_string(),
            value: value.to_string(),
        })
    }

    /// The preference key.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The preference value.
    pub fn value(&self) -> &str {
        &self.value
    }
}

/// Whether `key` to `value` meets the `preferences` row contract: a
/// non-empty safe key within its bound and a value within its byte bound.
pub(crate) fn check_preference_row(key: &str, value: &str) -> Result<(), ErrorCode> {
    if key.is_empty() {
        return Err(ErrorCode::Validation {
            domain: LocalStateDomain::Preferences,
            reason: ValidationReason::Empty,
        });
    }
    if key.len() > MAX_PREF_KEY_CHARS
        || !key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(ErrorCode::Validation {
            domain: LocalStateDomain::Preferences,
            reason: if key.len() > MAX_PREF_KEY_CHARS {
                ValidationReason::TooLong
            } else {
                ValidationReason::BadChars
            },
        });
    }
    if value.len() > MAX_PREF_VALUE_BYTES {
        return Err(ErrorCode::Validation {
            domain: LocalStateDomain::Preferences,
            reason: ValidationReason::TooLong,
        });
    }
    Ok(())
}

/// The owned, bounded rows a [`DomainLease`] hands out for reads: a closed enum over
/// the frozen value types, one variant per domain. No generic bag and no I/O. A
/// snapshot is handed out by value, so a newer commit never mutates a lease already
/// handed out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseSnapshot {
    /// Preference rows, each within the key/value caps.
    Preferences(Vec<PreferenceRow>),
    /// Bank rows within [`crate::bank_memory::MAX_HINT_ROWS`], under the same row contract an
    /// admitted [`BankHint`](super::BankHint) meets.
    BankHints(Vec<(i32, i32)>),
    /// Shared immutable loadout rows. Clones retain the same generation.
    LoadoutsReferences(Arc<[Loadout]>),
    /// Knowledge records, each within the key, schema and payload caps.
    Knowledge(Vec<KnowledgeRecord>),
    /// Raw script settings across namespaces.
    ScriptRuntimeSettings(Vec<RuntimeSettingsRow>),
}

impl LeaseSnapshot {
    /// Snapshot preference `rows`. Each row already meets the caps
    /// ([`PreferenceRow::try_new`]); the snapshot keeps them in order.
    pub fn preferences(rows: Vec<PreferenceRow>) -> Self {
        Self::Preferences(rows)
    }

    /// Snapshot bank `rows`: sorted, unique and positive within
    /// [`crate::bank_memory::MAX_HINT_ROWS`] — the same row rules the hint file checks — or
    /// the snapshot is refused whole.
    pub fn bank_hints(rows: Vec<(i32, i32)>) -> Result<Self, HintRowsError> {
        check_hint_rows(&rows)?;
        Ok(Self::BankHints(rows))
    }

    /// Snapshot loadout `rows`.
    pub fn loadouts(rows: Vec<Loadout>) -> Self {
        Self::LoadoutsReferences(Arc::from(rows))
    }

    /// Snapshot knowledge `rows`. Each record already met the key, schema
    /// and payload checks ([`validate_knowledge_payload`](super::validate_knowledge_payload)). The snapshot
    /// refuses more than [`MAX_KNOWLEDGE_RECORDS`] records.
    pub fn knowledge(rows: Vec<KnowledgeRecord>) -> Result<Self, ErrorCode> {
        if rows.len() > MAX_KNOWLEDGE_RECORDS {
            return Err(ErrorCode::Validation {
                domain: LocalStateDomain::Knowledge,
                reason: ValidationReason::TooManyRows,
            });
        }
        Ok(Self::Knowledge(rows))
    }

    /// Snapshot raw script settings `rows`.
    pub fn script_runtime_settings(rows: Vec<RuntimeSettingsRow>) -> Self {
        Self::ScriptRuntimeSettings(rows)
    }

    /// The domain this snapshot reads.
    pub const fn domain(&self) -> LocalStateDomain {
        match self {
            LeaseSnapshot::Preferences(_) => LocalStateDomain::Preferences,
            LeaseSnapshot::BankHints(_) => LocalStateDomain::BankHints,
            LeaseSnapshot::LoadoutsReferences(_) => LocalStateDomain::LoadoutsReferences,
            LeaseSnapshot::Knowledge(_) => LocalStateDomain::Knowledge,
            LeaseSnapshot::ScriptRuntimeSettings(_) => LocalStateDomain::ScriptRuntimeSettings,
        }
    }

    /// The preference rows, if this is a `preferences` snapshot.
    pub fn as_preferences(&self) -> Option<&[PreferenceRow]> {
        match self {
            LeaseSnapshot::Preferences(rows) => Some(rows),
            _ => None,
        }
    }

    /// The bank rows, if this is a `bank-hints` snapshot.
    pub fn as_bank_hints(&self) -> Option<&[(i32, i32)]> {
        match self {
            LeaseSnapshot::BankHints(rows) => Some(rows),
            _ => None,
        }
    }
    /// The loadout rows, if this is a `loadouts-references` snapshot.
    pub fn as_loadouts(&self) -> Option<&[Loadout]> {
        match self {
            LeaseSnapshot::LoadoutsReferences(rows) => Some(rows),
            _ => None,
        }
    }

    /// Share immutable loadout rows without copying the list.
    pub fn shared_loadouts(&self) -> Option<Arc<[Loadout]>> {
        match self {
            Self::LoadoutsReferences(rows) => Some(Arc::clone(rows)),
            _ => None,
        }
    }

    /// The knowledge records, if this is a `knowledge` snapshot.
    pub fn as_knowledge(&self) -> Option<&[KnowledgeRecord]> {
        match self {
            LeaseSnapshot::Knowledge(rows) => Some(rows),
            _ => None,
        }
    }

    /// The raw settings rows, if this is a `script-runtime-settings` snapshot.
    pub fn as_script_runtime_settings(&self) -> Option<&[RuntimeSettingsRow]> {
        match self {
            LeaseSnapshot::ScriptRuntimeSettings(rows) => Some(rows),
            _ => None,
        }
    }
}

/// An immutable, bounded, versioned read-cache lease. It is an owned snapshot: a
/// newer commit never mutates a lease already handed out. An empty domain that has
/// been read is an empty [`LeaseSnapshot`] at a real version, never the cold signal
/// ([`NotReady`](ErrorCode::NotReady)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainLease {
    identity: DomainIdentity,
    version: StoreVersion,
    at: DurableTimestamp,
    snapshot: LeaseSnapshot,
}

impl DomainLease {
    /// Lease `identity` at `version`, observed `at`, carrying `snapshot`.
    /// The snapshot must read the leased domain, or the lease is an
    /// identity mismatch and nothing is leased. Knowledge and script-settings
    /// snapshots carry only the leased identity's own records.
    pub fn try_new(
        identity: DomainIdentity,
        version: StoreVersion,
        at: DurableTimestamp,
        snapshot: LeaseSnapshot,
    ) -> Result<Self, ErrorCode> {
        if snapshot.domain() != identity.domain() {
            return Err(ErrorCode::Validation {
                domain: identity.domain(),
                reason: ValidationReason::Identity,
            });
        }
        if let LeaseSnapshot::Knowledge(records) = &snapshot {
            if records.iter().any(|record| record.identity() != &identity) {
                return Err(ErrorCode::Validation {
                    domain: identity.domain(),
                    reason: ValidationReason::Identity,
                });
            }
        }
        if let LeaseSnapshot::ScriptRuntimeSettings(rows) = &snapshot {
            if rows.iter().any(|row| !row.matches_identity(&identity)) {
                return Err(ErrorCode::Validation {
                    domain: identity.domain(),
                    reason: ValidationReason::Identity,
                });
            }
        }
        Ok(Self {
            identity,
            version,
            at,
            snapshot,
        })
    }

    /// The leased identity.
    pub fn identity(&self) -> &DomainIdentity {
        &self.identity
    }

    /// The leased version.
    pub fn version(&self) -> StoreVersion {
        self.version
    }

    /// When the leased rows were observed, in durable time.
    pub fn at(&self) -> DurableTimestamp {
        self.at
    }

    /// The owned rows this lease hands out for reads.
    pub fn snapshot(&self) -> &LeaseSnapshot {
        &self.snapshot
    }
}
