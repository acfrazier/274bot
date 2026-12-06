//! Neutral local-state values: domain codes, durable account and content
//! identities, versions, read leases, typed edits, receipts, and refusal
//! classification. Behaviour (loadout selection, planning, store I/O, settings
//! merge) stays in `script`.
//!
//! Receipts key by [`DomainIdentity`], never by a [`SlotKey`](crate::identity::SlotKey)
//! alone, and carry only [`DurableTimestamp`](crate::identity::DurableTimestamp) time.
//! A durable write settles as a [`WriteSettlement`]: completed with its receipt
//! when durable, failed with its [`ErrorCode`] on conflict or failure, cancelled
//! when the submission was withdrawn.

use std::fmt;

use crate::bank_memory::check_hint_rows;
use crate::identity::{DurableTimestamp, RequestId, Settlement};
use crate::loadout::Loadout;

#[path = "catalogue_references.rs"]
mod catalogue_references;
pub use catalogue_references::{
    CatalogueComponent, CatalogueReferenceError, CatalogueReferenceStore, CatalogueReferences,
    FileCardReference, PendingCatalogueOp, MAX_CATALOGUE_FILE_BYTES, MAX_CATALOGUE_FILE_ROWS,
    MAX_CATALOGUE_ROOT_BYTES,
};

#[path = "local_state_identity.rs"]
mod local_state_identity;
pub use local_state_identity::{
    AccountKey, ContentScope, DomainIdentity, IdentityError, LocalStateDomain, MAX_CONTENT_CHARS,
    MAX_PROFILE_CHARS,
};

#[path = "local_state_errors.rs"]
mod local_state_errors;
pub use local_state_errors::{ErrorCode, FailureReason, ValidationReason};

#[path = "local_state_leases.rs"]
mod local_state_leases;
pub use local_state_leases::{
    DomainLease, LeaseSnapshot, PreferenceRow, MAX_PREF_KEY_CHARS, MAX_PREF_VALUE_BYTES,
};

#[path = "local_state_settings.rs"]
mod local_state_settings;
pub use local_state_settings::{
    PreferenceChange, PreferencesEdit, RuntimeSettingsEdit, RuntimeSettingsRow,
    MAX_PREF_EDIT_BYTES, MAX_PREF_EDIT_CHANGES, MAX_RUNTIME_SETTINGS_ROWS,
    MAX_RUNTIME_SETTING_NAME_BYTES, MAX_RUNTIME_SETTING_VALUE_BYTES,
};

#[path = "local_state_knowledge.rs"]
mod local_state_knowledge;
pub use local_state_knowledge::{
    validate_knowledge_payload, KnowledgeKey, KnowledgeProvenance, KnowledgeRecord,
    KnowledgeRevocation, KnowledgeStatus, KnowledgeTarget, ValidatedKnowledgePayload,
    KNOWLEDGE_SCHEMA_VERSION, MAX_KNOWLEDGE_BYTES, MAX_KNOWLEDGE_KEY_CHARS, MAX_KNOWLEDGE_RECORDS,
    MAX_KNOWLEDGE_STORES,
};

/// One domain's version: expected-version writes compare against it, and a
/// durable receipt carries the version that became durable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct StoreVersion(u64);

impl StoreVersion {
    /// The version before any write.
    pub const INITIAL: Self = Self(0);

    /// The raw version.
    pub const fn get(self) -> u64 {
        self.0
    }

    /// A version read back from the durable store that allocated it. Only a
    /// store backend decodes stored versions; every other caller receives them
    /// from leases and receipts.
    pub const fn from_durable(raw: u64) -> Self {
        Self(raw)
    }

    /// The next version, or `None` when the space is exhausted: versions
    /// refuse instead of wrapping or reusing a value.
    pub const fn checked_next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(next) => Some(Self(next)),
            None => None,
        }
    }
}

impl fmt::Display for StoreVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v{}", self.0)
    }
}

/// Proof that one domain write became durable. Keyed by [`DomainIdentity`]:
/// [`accepts`](Self::accepts) is exact equality over domain, account and scope, so a
/// receipt for one account never settles another's write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableReceipt {
    identity: DomainIdentity,
    version: StoreVersion,
    at: DurableTimestamp,
    request: Option<RequestId>,
}

impl DurableReceipt {
    /// Receipt `version` of `identity` durable `at`, settling `request`.
    pub fn new(
        identity: DomainIdentity,
        version: StoreVersion,
        at: DurableTimestamp,
        request: Option<RequestId>,
    ) -> Self {
        Self {
            identity,
            version,
            at,
            request,
        }
    }

    /// The identity this receipt settles.
    pub fn identity(&self) -> &DomainIdentity {
        &self.identity
    }

    /// The version that became durable.
    pub fn version(&self) -> StoreVersion {
        self.version
    }

    /// When it became durable, in durable time.
    pub fn at(&self) -> DurableTimestamp {
        self.at
    }

    /// The accepted request this receipt settles, if any.
    pub fn request(&self) -> Option<RequestId> {
        self.request
    }

    /// Whether this receipt settles `identity`: exact domain, account and
    /// scope equality. A different account, scope or domain is rejected,
    /// however the name was spelled.
    pub fn accepts(&self, identity: &DomainIdentity) -> bool {
        self.identity == *identity
    }
}

/// The terminal of one durable submission: completed with its receipt when durable;
/// failed with its [`ErrorCode`] on conflict or durable failure; cancelled when
/// withdrawn before completion. A superseded submission settles as
/// `Settlement::Cancelled` with
/// [`Cancellation::Superseded`](crate::identity::Cancellation::Superseded);
/// no fourth settlement variant exists.
pub type WriteSettlement = Settlement<DurableReceipt, ErrorCode>;

/// A nonblocking typed submission that was accepted (with its request id;
/// acceptance is not durability) or refused with its code. Accepted
/// requests settle exactly once through [`WriteSettlement`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitReceipt {
    /// Accepted under this request id; observe it for the terminal.
    Accepted {
        /// The accepted request.
        request: RequestId,
    },
    /// Refused before admission; nothing was queued and no terminal will
    /// arrive for it.
    Refused(ErrorCode),
}

impl SubmitReceipt {
    /// The accepted request, if accepted.
    pub const fn request(self) -> Option<RequestId> {
        match self {
            SubmitReceipt::Accepted { request } => Some(request),
            SubmitReceipt::Refused(_) => None,
        }
    }

    /// The refusal code, if refused.
    pub const fn refusal(self) -> Option<ErrorCode> {
        match self {
            SubmitReceipt::Refused(code) => Some(code),
            SubmitReceipt::Accepted { .. } => None,
        }
    }
}

/// The neutral domain-port shape: versioned read leases, nonblocking typed submission,
/// and request and receipt observation over explicit [`AccountKey`] and
/// [`ContentScope`] identity. Nothing here touches SQLite.
pub trait LocalStatePort {
    /// The current read lease for `identity`. A cold domain (nothing cached
    /// yet: cold start, import or readback pending) is
    /// [`NotReady`](ErrorCode::NotReady): never a synchronous disk read on
    /// a tick and never fabricated empty data. An empty domain that has
    /// been read is `Ok` with an empty [`LeaseSnapshot`] at a real version,
    /// never the same signal as cold.
    fn lease(&self, identity: &DomainIdentity) -> Result<DomainLease, ErrorCode>;
    /// The exact raw script setting visible in this store. Process services
    /// include accepted writes still in flight; the default reads its lease.
    fn runtime_setting_raw(
        &self,
        identity: &DomainIdentity,
        namespace: &str,
        key: &str,
    ) -> Result<Option<String>, ErrorCode> {
        let domain = identity.domain();
        if domain != LocalStateDomain::ScriptRuntimeSettings {
            return Err(ErrorCode::Validation {
                domain,
                reason: ValidationReason::Identity,
            });
        }
        let lease = self.lease(identity)?;
        let Some(rows) = lease.snapshot().as_script_runtime_settings() else {
            return Err(ErrorCode::Validation {
                domain,
                reason: ValidationReason::Identity,
            });
        };
        Ok(rows
            .iter()
            .find(|row| row.namespace() == namespace && row.key() == key)
            .map(|row| row.raw().to_owned()))
    }

    /// Submit `edit` without blocking: [`SubmitReceipt::Accepted`] carries
    /// the request to observe, [`SubmitReceipt::Refused`] carries `Busy`
    /// or `NotReady`. Acceptance is not durability.
    fn submit(&self, edit: DomainEdit) -> SubmitReceipt;

    /// The terminal of an accepted `request`, or `None` for an unknown or
    /// not-yet-settled request.
    fn observe(&self, request: RequestId) -> Option<WriteSettlement>;
}

/// One typed edit, by domain. Each variant carries its [`DomainIdentity`]
/// and the [`StoreVersion`] it was written against (`None` writes blind;
/// `Some` writes only when current, so a lost race is a typed conflict
/// instead of a silent overwrite).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainEdit {
    /// An operator preference write.
    Preferences(PreferencesEdit),
    /// An operator loadout write.
    Loadout(LoadoutEdit),
    /// An observed bank hint.
    Bank(BankHint),
    /// A source-proven knowledge fact.
    Knowledge(KnowledgeRecord),
    /// One raw script setting write.
    ScriptRuntimeSettings(RuntimeSettingsEdit),
}

impl DomainEdit {
    /// The identity this edit writes.
    pub fn identity(&self) -> &DomainIdentity {
        match self {
            DomainEdit::Preferences(edit) => edit.identity(),
            DomainEdit::Loadout(edit) => edit.identity(),
            DomainEdit::Bank(edit) => edit.identity(),
            DomainEdit::Knowledge(edit) => edit.identity(),
            DomainEdit::ScriptRuntimeSettings(edit) => edit.identity(),
        }
    }

    /// The version this edit was written against, if any.
    pub fn expected(&self) -> Option<StoreVersion> {
        match self {
            DomainEdit::Preferences(edit) => edit.expected(),
            DomainEdit::Loadout(edit) => edit.expected(),
            DomainEdit::Bank(edit) => edit.expected(),
            DomainEdit::Knowledge(edit) => Some(edit.expected()),
            DomainEdit::ScriptRuntimeSettings(edit) => edit.expected(),
        }
    }

    /// Whether this edit may write `current`: a blind write always may, a
    /// versioned write only when its expectation is current.
    pub fn applies_to(&self, current: StoreVersion) -> bool {
        match self {
            DomainEdit::Preferences(edit) => edit.applies_to(current),
            DomainEdit::Loadout(edit) => edit.applies_to(current),
            DomainEdit::Bank(edit) => edit.applies_to(current),
            DomainEdit::Knowledge(edit) => edit.applies_to(current),
            DomainEdit::ScriptRuntimeSettings(edit) => edit.applies_to(current),
        }
    }
}

/// The owner of a loadout list. A lease identity does not select its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadoutKey {
    /// The root-wide operator presets imported from `loadouts.json`.
    OperatorPresets,
    /// A separate account-owned list. Legacy operator presets never populate it.
    Account {
        /// The durable account that owns the list.
        account: AccountKey,
        /// The content under which the list is used.
        scope: ContentScope,
    },
}

/// What a loadout write does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadoutOp {
    /// Insert or replace the row called `loadout.name`.
    Upsert(Loadout),
    /// Remove the row called `name`.
    Remove {
        /// The row to remove.
        name: String,
    },
    /// Replace the row called `from`, in place at its position, with `loadout` under
    /// its new name, as one write. Refused when no row is called `from`
    /// ([`ErrorCode::Conflict`]: the row the edit was written against is gone; nothing
    /// is inserted) or when another row is already called `loadout.name`
    /// ([`ErrorCode::Validation`] with [`ValidationReason::DuplicateId`]: names key
    /// the rows).
    Rename {
        /// The row to replace.
        from: String,
        /// The row that takes its place.
        loadout: Loadout,
    },
}

/// One loadout write. Its default owner is the root-wide operator preset list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadoutEdit {
    identity: DomainIdentity,
    key: LoadoutKey,
    expected: Option<StoreVersion>,
    op: LoadoutOp,
}

impl LoadoutEdit {
    /// Insert or replace `loadout` for `identity`, expecting `expected`.
    pub fn upsert(
        identity: DomainIdentity,
        expected: Option<StoreVersion>,
        loadout: Loadout,
    ) -> Result<Self, ErrorCode> {
        if identity.domain() != LocalStateDomain::LoadoutsReferences {
            return Err(ErrorCode::Validation {
                domain: identity.domain(),
                reason: ValidationReason::Identity,
            });
        }
        Ok(Self {
            identity,
            expected,
            op: LoadoutOp::Upsert(loadout),
            key: LoadoutKey::OperatorPresets,
        })
    }

    /// Remove the row called `name` for `identity`, expecting `expected`.
    pub fn remove(
        identity: DomainIdentity,
        expected: Option<StoreVersion>,
        name: &str,
    ) -> Result<Self, ErrorCode> {
        if identity.domain() != LocalStateDomain::LoadoutsReferences {
            return Err(ErrorCode::Validation {
                domain: identity.domain(),
                reason: ValidationReason::Identity,
            });
        }
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(ErrorCode::Validation {
                domain: LocalStateDomain::LoadoutsReferences,
                reason: ValidationReason::Empty,
            });
        }
        if trimmed.len() > MAX_PREF_KEY_CHARS {
            return Err(ErrorCode::Validation {
                domain: LocalStateDomain::LoadoutsReferences,
                reason: ValidationReason::TooLong,
            });
        }
        Ok(Self {
            identity,
            key: LoadoutKey::OperatorPresets,
            expected,
            op: LoadoutOp::Remove {
                name: trimmed.to_string(),
            },
        })
    }

    /// Replace the row called `from` with `loadout` (renamed) for
    /// `identity`, expecting `expected`: one write that keeps the row's
    /// position ([`LoadoutOp::Rename`]). `from` is the row's exact name,
    /// under the removal bounds; `loadout.name` must not be empty and must
    /// differ from `from` (an unchanged name is an upsert).
    pub fn rename(
        identity: DomainIdentity,
        expected: Option<StoreVersion>,
        from: &str,
        loadout: Loadout,
    ) -> Result<Self, ErrorCode> {
        let domain = LocalStateDomain::LoadoutsReferences;
        if identity.domain() != domain {
            return Err(ErrorCode::Validation {
                domain: identity.domain(),
                reason: ValidationReason::Identity,
            });
        }
        let refuse = |reason| Err(ErrorCode::Validation { domain, reason });
        if from.trim().is_empty() || loadout.name.trim().is_empty() {
            return refuse(ValidationReason::Empty);
        }
        if from.trim().len() > MAX_PREF_KEY_CHARS {
            return refuse(ValidationReason::TooLong);
        }
        if loadout.name == from {
            return refuse(ValidationReason::DuplicateId);
        }
        Ok(Self {
            identity,
            key: LoadoutKey::OperatorPresets,
            expected,
            op: LoadoutOp::Rename {
                from: from.to_string(),
                loadout,
            },
        })
    }

    /// The identity this edit writes.
    pub fn identity(&self) -> &DomainIdentity {
        &self.identity
    }

    /// Select an explicit owner. Account ownership must match the submitting identity.
    pub fn with_key(mut self, key: LoadoutKey) -> Result<Self, ErrorCode> {
        if let LoadoutKey::Account { account, scope } = &key {
            if account != self.identity.account() || scope != self.identity.scope() {
                return Err(ErrorCode::Validation {
                    domain: LocalStateDomain::LoadoutsReferences,
                    reason: ValidationReason::Identity,
                });
            }
        }
        self.key = key;
        Ok(self)
    }

    /// The list this edit changes, independent of its lease identity.
    pub fn key(&self) -> &LoadoutKey {
        &self.key
    }

    /// The version this edit was written against, if any.
    pub fn expected(&self) -> Option<StoreVersion> {
        self.expected
    }

    /// What the write does.
    pub fn op(&self) -> &LoadoutOp {
        &self.op
    }

    /// Whether this edit may write `current`.
    pub fn applies_to(&self, current: StoreVersion) -> bool {
        self.expected.is_none_or(|next| next == current)
    }
}

/// Observed bank rows to persist in the `bank-hints` domain: `(obj id,
/// count)` sorted by id, unique, every count positive, at most
/// [`crate::bank_memory::MAX_HINT_ROWS`] — the same row rules the hint file checks
/// (`api::bank_memory`), so a persisted hint is always plannable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankHint {
    identity: DomainIdentity,
    expected: Option<StoreVersion>,
    rows: Vec<(i32, i32)>,
    observed_at: DurableTimestamp,
}

impl BankHint {
    /// Persist `rows` observed `observed_at` for `identity`, expecting
    /// `expected`. The identity must be a `bank-hints` identity and the
    /// rows must already be sorted, unique and positive within
    /// [`crate::bank_memory::MAX_HINT_ROWS`], or the hint is refused whole and nothing is
    /// staged.
    pub fn try_new(
        identity: DomainIdentity,
        expected: Option<StoreVersion>,
        rows: Vec<(i32, i32)>,
        observed_at: DurableTimestamp,
    ) -> Result<Self, ErrorCode> {
        if identity.domain() != LocalStateDomain::BankHints {
            return Err(ErrorCode::Validation {
                domain: identity.domain(),
                reason: ValidationReason::Identity,
            });
        }
        check_hint_rows(&rows).map_err(|error| ErrorCode::Validation {
            domain: LocalStateDomain::BankHints,
            reason: ValidationReason::from(error),
        })?;
        Ok(Self {
            identity,
            expected,
            rows,
            observed_at,
        })
    }

    /// The identity this hint writes.
    pub fn identity(&self) -> &DomainIdentity {
        &self.identity
    }

    /// The version this hint was written against, if any.
    pub fn expected(&self) -> Option<StoreVersion> {
        self.expected
    }

    /// The rows, sorted by id.
    pub fn rows(&self) -> &[(i32, i32)] {
        &self.rows
    }

    /// When the rows were observed, in durable time.
    pub fn observed_at(&self) -> DurableTimestamp {
        self.observed_at
    }

    /// Whether this hint may write `current`.
    pub fn applies_to(&self, current: StoreVersion) -> bool {
        self.expected.is_none_or(|next| next == current)
    }
}

/// Which domain operation an [`AuditCommit`] records: the op, never the
/// payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommitAction {
    /// An operator preference write.
    PreferencesWrite,
    /// An operator loadout write.
    LoadoutWrite,
    /// An observed bank hint.
    BankHintWrite,
    /// A source-proven knowledge fact.
    KnowledgeWrite,
    /// A raw script settings write.
    ScriptRuntimeSettingsWrite,
    /// A server roster write.
    ServersWrite,
}

impl CommitAction {
    /// The short action label the audit line carries.
    pub const fn code(self) -> &'static str {
        match self {
            CommitAction::PreferencesWrite => "preferences-write",
            CommitAction::LoadoutWrite => "loadout-write",
            CommitAction::BankHintWrite => "bank-hint-write",
            CommitAction::KnowledgeWrite => "knowledge-write",
            CommitAction::ScriptRuntimeSettingsWrite => "script-runtime-settings-write",
            CommitAction::ServersWrite => "servers-write",
        }
    }
}

impl fmt::Display for CommitAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Where an audited write came from: a submitted request carries its
/// operation id; an import carries the closed origin discriminant, never a
/// missing id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuditOrigin {
    /// The write settled a submitted request: this is its operation id.
    Submitted {
        /// The accepted request the write settles.
        request: RequestId,
    },
    /// The write came from a transactional import with no request.
    Import,
}

/// The post-commit audit record: one line per durable operator-state write. The
/// composition emits it through `host_log!` once the receipt is durable. Its
/// [`Display`](fmt::Display) is that one line, carrying domain, profile, account,
/// action, operation id and old → new version, and no secret or payload bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditCommit {
    identity: DomainIdentity,
    action: CommitAction,
    previous: StoreVersion,
    version: StoreVersion,
    origin: AuditOrigin,
    at: DurableTimestamp,
}

impl AuditCommit {
    /// Audit `version` of `identity` committed by `action` from `previous`,
    /// durable `at`, from `origin`. Construct only once the write it names
    /// is durable: the record is proof, never a pre-commit announcement.
    pub fn after_commit(
        identity: DomainIdentity,
        action: CommitAction,
        previous: StoreVersion,
        version: StoreVersion,
        origin: AuditOrigin,
        at: DurableTimestamp,
    ) -> Self {
        Self {
            identity,
            action,
            previous,
            version,
            origin,
            at,
        }
    }

    /// The audited identity.
    pub fn identity(&self) -> &DomainIdentity {
        &self.identity
    }

    /// The committed domain operation.
    pub fn action(&self) -> CommitAction {
        self.action
    }

    /// The version before the commit.
    pub fn previous(&self) -> StoreVersion {
        self.previous
    }

    /// The committed version.
    pub fn version(&self) -> StoreVersion {
        self.version
    }

    /// Where the write came from.
    pub fn origin(&self) -> AuditOrigin {
        self.origin
    }

    /// When the write became durable, in durable time.
    pub fn at(&self) -> DurableTimestamp {
        self.at
    }
}

impl fmt::Display for AuditCommit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "audit domain={} profile={} account={} action={} {}→{} at={}",
            self.identity.domain().code(),
            self.identity.account().profile(),
            self.identity.account().account(),
            self.action,
            self.previous.get(),
            self.version.get(),
            self.at.unix_seconds(),
        )?;
        match self.origin {
            AuditOrigin::Submitted { request } => write!(f, " request={}", request.get())?,
            AuditOrigin::Import => write!(f, " origin=import")?,
        }
        Ok(())
    }
}
