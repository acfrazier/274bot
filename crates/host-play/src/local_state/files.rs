//! Legacy import codecs and the state writer's filesystem guard.
//!
//! Paths come only from the explicit [`StateRoot`] and durable identities.
//! Ordinary writes use SQLite; legacy sources are read once and retained as
//! evidence. Duplicate JSON members and loadout names refuse the complete
//! import. Supported loadout mappings remain writable; extra loss produces a
//! read-only projection until the operator accepts it.

use std::collections::HashSet;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::walk_permissions::WalkGlobals;
use api::bank_memory::HintRowsError;
use api::identity::DurableTimestamp;
use api::loadout::{parse_loadout, Loadout};
use api::local_state::{
    AccountKey, ContentScope, DomainIdentity, ErrorCode, FailureReason, LeaseSnapshot, LoadoutEdit,
    LoadoutOp, LocalStateDomain, PreferenceChange, PreferenceRow, RuntimeSettingsEdit,
    RuntimeSettingsRow, ValidationReason, MAX_RUNTIME_SETTINGS_ROWS,
};
use script::native::PvpGlobals;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use vault::read_private_file;
/// The explicit state root, `<home>/.274bot`, resolved once by the
/// composition root and handed to the service. Nothing below it is
/// discovered: the service derives every path from this root and a
/// durable identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateRoot(PathBuf);

impl StateRoot {
    /// The root at `dir`.
    pub fn new(dir: PathBuf) -> Self {
        Self(dir)
    }

    /// The root directory.
    pub fn path(&self) -> &Path {
        &self.0
    }

    /// `<root>/loadouts.json`: the one operator loadouts file.
    pub fn loadouts_file(&self) -> PathBuf {
        self.0.join("loadouts.json")
    }

    /// `<root>/panel-ui.json`: the one operator preferences file the panel
    /// and the TUI share.
    pub fn preferences_file(&self) -> PathBuf {
        self.0.join("panel-ui.json")
    }

    /// `<root>/state`: the private directory of the state database.
    pub fn state_dir(&self) -> PathBuf {
        self.0.join("state")
    }

    /// `<root>/state/state.sqlite3`: the one state database of this root
    /// (T5.3: the operator preferences). SQLite keeps its `-wal` and
    /// `-shm` files beside it.
    pub fn database_file(&self) -> PathBuf {
        self.state_dir().join("state.sqlite3")
    }

    /// `<root>/instance.lock`: the exclusive product-startup and
    /// maintenance lock. Library contention tests can hold shared leases.
    pub fn instance_lock_file(&self) -> PathBuf {
        self.0.join("instance.lock")
    }

    /// `<root>/bank-hints/<profile>/<account>.json`: the legacy source for
    /// the account's one-time bank-hint import.
    pub fn bank_hint_file(&self, profile: &str, account: &str) -> PathBuf {
        self.0
            .join("bank-hints")
            .join(profile)
            .join(format!("{account}.json"))
    }

    /// `<root>/script-runtime-settings/<profile>/<account>/<revision>-<content>.json`.
    pub fn script_runtime_settings_file(
        &self,
        profile: &str,
        account: &str,
        revision: i32,
        content: &str,
    ) -> PathBuf {
        self.0
            .join("script-runtime-settings")
            .join(profile)
            .join(account)
            .join(format!("{revision}-{content}.json"))
    }
}

/// The schema-1 hint format this build writes and reads. Documents carry
/// the content scope they were observed under (`revision`, `content`);
/// unstamped pre-scope documents are unsupported.
pub const HINT_SCHEMA_VERSION: u32 = 1;

/// The largest hint file read: the row cap at the widest JSON a row takes
/// plus the header, with room to spare.
pub const MAX_HINT_BYTES: u64 = 64 * 1024;

/// The largest loadouts file read, and the largest the service writes.
pub const MAX_LOADOUTS_BYTES: u64 = 4 * 1024 * 1024;

/// The most loadout rows an edit may leave in the file.
pub(super) const MAX_LOADOUT_ROWS: usize = 512;

/// The largest one loadout row may be, as it is written in the file.
pub(super) const MAX_LOADOUT_ROW_BYTES: usize = 64 * 1024;

/// The largest preferences file read, and the largest the service writes.
pub const MAX_PREFERENCES_BYTES: u64 = 1024 * 1024;

/// The on-disk script settings format this build writes and reads.
pub const SCRIPT_RUNTIME_SETTINGS_SCHEMA_VERSION: u32 = 1;

/// The largest script runtime settings file read, and the largest written.
pub const MAX_SCRIPT_RUNTIME_SETTINGS_BYTES: u64 = 1024 * 1024;

/// The fields a schema-1 hint document carries. Any other field is content
/// the service cannot write back, so a document carrying one is read but
/// never rewritten.
const HINT_FIELDS: [&str; 7] = [
    "schema_version",
    "profile",
    "account",
    "revision",
    "content",
    "observed_at_unix",
    "rows",
];

const SCRIPT_RUNTIME_SETTINGS_FIELDS: [&str; 6] = [
    "schema_version",
    "profile",
    "account",
    "revision",
    "content",
    "rows",
];
const SCRIPT_RUNTIME_SETTING_ROW_FIELDS: [&str; 3] = ["namespace", "key", "raw"];

/// Which logical local-state store a durable identity addresses.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum StoreKey {
    /// The root-wide operator presets. A lease identity never gives an account
    /// ownership of this list.
    Loadouts,
    /// A list explicitly owned by one account and content scope.
    AccountLoadouts {
        profile: String,
        account: String,
        revision: i32,
        content: String,
    },
    /// The one operator preferences file (`panel-ui.json`): every
    /// `preferences` identity maps to it, for the same reason.
    Preferences,
    /// One account and content-scoped bank-hint store. Its legacy file is
    /// read only by the first-import path in `bank.rs`.
    BankHint {
        profile: String,
        account: String,
        revision: i32,
        content: String,
    },
    /// One box-scoped settings file under its account and content identity.
    ScriptRuntimeSettings {
        profile: String,
        account: String,
        revision: i32,
        content: String,
    },
}

impl StoreKey {
    /// The store `identity` addresses, or `None` for a domain with no
    /// resident state store (knowledge).
    pub(super) fn of(identity: &DomainIdentity) -> Option<Self> {
        match identity.domain() {
            LocalStateDomain::LoadoutsReferences => Some(StoreKey::Loadouts),
            LocalStateDomain::Preferences => Some(StoreKey::Preferences),
            LocalStateDomain::BankHints => Some(StoreKey::BankHint {
                profile: identity.account().profile().to_string(),
                account: identity.account().account().to_string(),
                revision: identity.scope().revision().as_i32(),
                content: identity.scope().content().to_string(),
            }),
            LocalStateDomain::Knowledge
            | LocalStateDomain::OperatorScriptSettings
            | LocalStateDomain::Servers => None,
            LocalStateDomain::ScriptRuntimeSettings => Some(StoreKey::ScriptRuntimeSettings {
                profile: identity.account().profile().to_string(),
                account: identity.account().account().to_string(),
                revision: identity.scope().revision().as_i32(),
                content: identity.scope().content().to_string(),
            }),
        }
    }

    pub(super) fn domain(&self) -> LocalStateDomain {
        match self {
            StoreKey::Loadouts | StoreKey::AccountLoadouts { .. } => {
                LocalStateDomain::LoadoutsReferences
            }
            StoreKey::Preferences => LocalStateDomain::Preferences,
            StoreKey::BankHint { .. } => LocalStateDomain::BankHints,
            StoreKey::ScriptRuntimeSettings { .. } => LocalStateDomain::ScriptRuntimeSettings,
        }
    }

    /// Whether every identity of the domain shares this one store (the
    /// operator files), rather than one store per account and scope.
    pub(super) fn operator_wide(&self) -> bool {
        matches!(self, StoreKey::Loadouts | StoreKey::Preferences)
    }
}

/// The digest of a file's bytes: what a write's precondition compares
/// against the cache to see a change made since the service last read or
/// wrote the file, and what an idempotent write compares against.
pub(super) type ContentDigest = [u8; 32];

pub(super) fn digest(bytes: &[u8]) -> ContentDigest {
    Sha256::digest(bytes).into()
}

/// Whether the service may rewrite a file it read: only when the rows it
/// holds are everything the file holds, so a rewrite loses nothing. The
/// rule is the same in every domain: content the service cannot hold as
/// rows (a loadout it cannot parse or write back as read, a hint field it
/// does not know, a preference it cannot represent as a row) makes the file
/// read-only to the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rewrite {
    /// Every row was read and writes back as it was read.
    Lossless,
    /// Some rows could not be read (`unreadable`) or would not write back
    /// as they were read (`lossy`: unknown fields or current values that do
    /// not round-trip); the rows read are leased, but the service never
    /// rewrites the file.
    Refused { unreadable: usize, lossy: usize },
}

/// The worker-owned preference projections used by cache-only readers.
#[derive(Debug, Clone)]
pub(super) struct PreferenceProjection {
    pub(super) document: Arc<Map<String, Value>>,
    pub(super) walk_globals: Result<WalkGlobals, Arc<str>>,
    /// The `pvp` member (`pvp.start_fights`): a non-object member or a
    /// non-boolean value is a projection error, which readers treat as off.
    pub(super) pvp_globals: Result<PvpGlobals, Arc<str>>,
}

impl Default for PreferenceProjection {
    fn default() -> Self {
        Self {
            document: Arc::default(),
            walk_globals: Ok(WalkGlobals::default()),
            pvp_globals: Ok(PvpGlobals::default()),
        }
    }
}

pub(super) fn project_preferences(document: Map<String, Value>) -> PreferenceProjection {
    let walk_globals = match document.get("nav") {
        Some(value) => project_walk_globals(value).map_err(Arc::<str>::from),
        None => Ok(WalkGlobals::default()),
    };
    let pvp_globals = match document.get("pvp") {
        Some(value) => project_pvp_globals(value).map_err(Arc::<str>::from),
        None => Ok(PvpGlobals::default()),
    };
    PreferenceProjection {
        document: Arc::new(document),
        walk_globals,
        pvp_globals,
    }
}

fn project_pvp_globals(value: &Value) -> Result<PvpGlobals, &'static str> {
    let Some(pvp) = value.as_object() else {
        return Err("pvp preferences must be an object");
    };
    Ok(PvpGlobals {
        start_fights: walk_boolean(
            pvp,
            "start_fights",
            PvpGlobals::default().start_fights,
            "pvp.start_fights must be a boolean",
        )?,
    })
}

fn project_walk_globals(value: &Value) -> Result<WalkGlobals, &'static str> {
    let Some(nav) = value.as_object() else {
        return Err("nav preferences must be an object");
    };
    let defaults = WalkGlobals::default();
    Ok(WalkGlobals {
        allow_teleports: walk_boolean(
            nav,
            "allow_teleports",
            defaults.allow_teleports,
            "nav.allow_teleports must be a boolean",
        )?,
        allow_wilderness: walk_boolean(
            nav,
            "allow_wilderness",
            defaults.allow_wilderness,
            "nav.allow_wilderness must be a boolean",
        )?,
        allow_bank_fetch: walk_boolean(
            nav,
            "allow_bank_fetch",
            defaults.allow_bank_fetch,
            "nav.allow_bank_fetch must be a boolean",
        )?,
        allow_danger_zones: walk_boolean(
            nav,
            "allow_danger_zones",
            defaults.allow_danger_zones,
            "nav.allow_danger_zones must be a boolean",
        )?,
        survivable_routing: walk_boolean(
            nav,
            "survivable_routing",
            defaults.survivable_routing,
            "nav.survivable_routing must be a boolean",
        )?,
        allow_prereq_dialogue: walk_boolean(
            nav,
            "allow_prereq_dialogue",
            defaults.allow_prereq_dialogue,
            "nav.allow_prereq_dialogue must be a boolean",
        )?,
        allow_quest_start: walk_boolean(
            nav,
            "allow_quest_start",
            defaults.allow_quest_start,
            "nav.allow_quest_start must be a boolean",
        )?,
    })
}

fn walk_boolean(
    nav: &Map<String, Value>,
    key: &str,
    default: bool,
    error: &'static str,
) -> Result<bool, &'static str> {
    match nav.get(key) {
        None => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(error),
    }
}

/// What a read found.
#[derive(Debug)]
pub(super) struct ReadDocument {
    /// The rows, under the domain's row contract.
    pub(super) snapshot: LeaseSnapshot,
    /// When the rows were observed: the hint's own stamp, or `read_at`
    /// for the operator files (which carry none).
    pub(super) at: DurableTimestamp,
    /// The digest of the bytes read.
    pub(super) digest: ContentDigest,
    /// How many bytes the rows take as this service writes them: the
    /// pretty-printed array for loadouts (what the size budget projects
    /// from, whatever formatting the file on disk had), the file's length
    /// for a hint or the preferences.
    pub(super) written_len: usize,
    /// Whether a write may replace the file.
    pub(super) rewrite: Rewrite,
}

/// Why a current file was refused. A refused file is never an empty store:
/// leases and writes refuse with [`ReadError::reason`] until a later read
/// accepts the file, and the file is never overwritten meanwhile.
#[derive(Debug, thiserror::Error)]
pub(super) enum ReadError {
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("not a JSON array of loadouts")]
    NotAnArray,
    #[error("not a JSON object of preferences")]
    NotAnObject,
    #[error("not a JSON object of script runtime settings")]
    NotScriptSettingsObject,
    #[error("saved data is in a format from before 0.2.8")]
    UnsupportedSavedFormat,
    #[error("schema_version {found} (this build reads {HINT_SCHEMA_VERSION})")]
    Schema { found: u32 },
    #[error("script runtime settings schema_version {found}")]
    ScriptSettingsSchema { found: u32 },
    #[error("file names profile {profile:?} account {account:?}")]
    Identity { profile: String, account: String },
    #[error(
        "file records a content scope with only one of its two parts (revision {revision:?}, \
         content {content:?})"
    )]
    Scope {
        revision: Option<i32>,
        content: Option<String>,
    },
    #[error("script runtime settings file identity is invalid")]
    ScriptSettingsIdentity,
    #[error("script runtime settings file scope is invalid")]
    ScriptSettingsScope,
    #[error("script runtime settings has {rows} rows (maximum {MAX_RUNTIME_SETTINGS_ROWS})")]
    TooManyScriptSettings { rows: usize },
    #[error("script runtime settings row {index} is invalid")]
    ScriptSettingsRow { index: usize },
    #[error("script runtime settings contains a duplicate namespace/key")]
    DuplicateScriptSetting,
    /// A field named twice in one object of the document, at any level:
    /// `object` is that object as the refusal names it (`the top level`,
    /// `the object "nav"`) and `field` is the name named twice. Which of
    /// the two values was meant is unknown, so the file is refused whole.
    /// It is reported only for a document that parses whole: a file whose
    /// content is not JSON is refused as that JSON error, even when it
    /// also names a field twice.
    #[error("field {field:?} is named twice in {object}; edit the file to remove one of them")]
    DuplicateField { object: String, field: String },
    #[error("rows: {0}")]
    Rows(#[from] HintRowsError),
    /// Loadout names key the rows, so no edit can safely identify a row in
    /// a file whose loadouts share a name. The file remains refused whole.
    #[error("{rows} loadout row(s) share a name with an earlier row")]
    SharedNames { rows: usize },
}

impl ReadError {
    /// The bounded failure classification a lease or write of the refused
    /// file reports.
    pub(super) fn reason(&self) -> FailureReason {
        match self {
            ReadError::Io(_) => FailureReason::Io,
            ReadError::UnsupportedSavedFormat => FailureReason::UnsupportedSavedFormat,
            ReadError::Json(_)
            | ReadError::NotAnArray
            | ReadError::NotAnObject
            | ReadError::NotScriptSettingsObject
            | ReadError::Schema { .. }
            | ReadError::ScriptSettingsSchema { .. }
            | ReadError::TooManyScriptSettings { .. }
            | ReadError::ScriptSettingsRow { .. }
            | ReadError::DuplicateScriptSetting
            | ReadError::DuplicateField { .. }
            | ReadError::Rows(_)
            | ReadError::SharedNames { .. } => FailureReason::Schema,
            ReadError::Identity { .. }
            | ReadError::Scope { .. }
            | ReadError::ScriptSettingsIdentity
            | ReadError::ScriptSettingsScope => FailureReason::Identity,
        }
    }
}

/// The persisted hint document, schema 1:
///
/// ```json
/// {"schema_version":1,"profile":"local-289","account":"alice",
///  "revision":289,"content":"lostcity-289",
///  "observed_at_unix":1759700000,"rows":[[379,12],[995,3400]]}
/// ```
///
/// A schema 1 document without `revision` and `content` is also in the
/// 0.2.8 format: 0.2.8 read it under the scope that asks and stamped the
/// scope on its next write. This build does the same.
#[derive(Debug, Deserialize)]
struct HintDocument {
    schema_version: u32,
    profile: String,
    account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revision: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content: Option<String>,
    observed_at_unix: u64,
    rows: Vec<(i32, i32)>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ScriptRuntimeSettingsDocument {
    schema_version: u32,
    profile: String,
    account: String,
    revision: i32,
    content: String,
    rows: Vec<ScriptRuntimeSettingDocumentRow>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ScriptRuntimeSettingDocumentRow {
    namespace: String,
    key: String,
    raw: String,
}

#[derive(Serialize)]
struct ScriptRuntimeSettingsWriteDocument<'a> {
    schema_version: u32,
    profile: &'a str,
    account: &'a str,
    revision: i32,
    content: &'a str,
    rows: Vec<ScriptRuntimeSettingsWriteRow<'a>>,
}

#[derive(Serialize)]
struct ScriptRuntimeSettingsWriteRow<'a> {
    namespace: &'a str,
    key: &'a str,
    raw: &'a str,
}

fn script_runtime_settings_identity(
    profile: &str,
    account: &str,
    revision: i32,
    content: &str,
) -> Result<DomainIdentity, ReadError> {
    let account =
        AccountKey::try_new(profile, account).map_err(|_| ReadError::ScriptSettingsIdentity)?;
    let revision = match revision {
        274 => client::io::ClientRevision::R274,
        289 => client::io::ClientRevision::R289,
        377 => client::io::ClientRevision::R377,
        _ => return Err(ReadError::ScriptSettingsScope),
    };
    let scope =
        ContentScope::try_new(revision, content).map_err(|_| ReadError::ScriptSettingsScope)?;
    Ok(DomainIdentity::new(
        LocalStateDomain::ScriptRuntimeSettings,
        account,
        scope,
    ))
}

/// Uses the shared JSON parser and maps its duplicate finding into this
/// store's refusal category.
fn value_and_duplicate_fields(raw: &str) -> Result<(Value, Option<ReadError>), ReadError> {
    let (document, duplicate) = api::json::value_and_duplicate_fields(raw)?;
    let duplicate = duplicate.map(|duplicate| ReadError::DuplicateField {
        object: duplicate.object,
        field: duplicate.field,
    });
    Ok((document, duplicate))
}

/// Parses `raw` into a JSON object, refusing a file that names a field
/// twice in one object at any level. JSON and root-shape errors win over
/// duplicates, so invalid JSON or a non-object root keeps its existing
/// refusal. The legacy preferences import (`sql::read_legacy`) reads this.
pub(super) fn object_without_duplicate_fields(raw: &str) -> Result<Map<String, Value>, ReadError> {
    let (document, duplicate) = value_and_duplicate_fields(raw)?;
    let Value::Object(document) = document else {
        return Err(ReadError::NotAnObject);
    };
    if let Some(duplicate) = duplicate {
        return Err(duplicate);
    }
    Ok(document)
}

/// Decode a complete legacy source before the importer publishes any SQL rows.
pub(super) fn decode_loadouts(raw: &str) -> Result<(Vec<Loadout>, Rewrite), ReadError> {
    let (rows, rewrite) = loadout_rows(raw)?;
    let shared = shared_names(&rows);
    if shared > 0 {
        return Err(ReadError::SharedNames { rows: shared });
    }
    Ok((rows, rewrite))
}

/// Decode the bounded legacy body or its verbatim SQLite copy. Raw values are strings, not JSON.
pub(super) fn decode_runtime_settings(
    key: &StoreKey,
    raw: &str,
    read_at: DurableTimestamp,
) -> Result<ReadDocument, ReadError> {
    let StoreKey::ScriptRuntimeSettings {
        profile,
        account,
        revision,
        content,
    } = key
    else {
        unreachable!("runtime settings key");
    };
    let (profile, account, revision, content) = (
        profile.as_str(),
        account.as_str(),
        *revision,
        content.as_str(),
    );
    let (value, duplicate) = value_and_duplicate_fields(raw)?;
    let Some(fields) = value.as_object() else {
        return Err(ReadError::NotScriptSettingsObject);
    };
    if let Some(duplicate) = duplicate {
        return Err(duplicate);
    }
    let unknown = fields
        .keys()
        .filter(|field| !SCRIPT_RUNTIME_SETTINGS_FIELDS.contains(&field.as_str()))
        .count();
    let unknown_rows = value
        .get("rows")
        .and_then(Value::as_array)
        .map_or(0, |rows| {
            rows.iter()
                .map(|row| {
                    row.as_object().map_or(0, |fields| {
                        fields
                            .keys()
                            .filter(|field| {
                                !SCRIPT_RUNTIME_SETTING_ROW_FIELDS.contains(&field.as_str())
                            })
                            .count()
                    })
                })
                .sum()
        });
    let document: ScriptRuntimeSettingsDocument = serde_json::from_value(value)?;
    if document.schema_version != SCRIPT_RUNTIME_SETTINGS_SCHEMA_VERSION {
        return Err(ReadError::ScriptSettingsSchema {
            found: document.schema_version,
        });
    }
    if document.profile != profile || document.account != account {
        return Err(ReadError::Identity {
            profile: document.profile,
            account: document.account,
        });
    }
    if document.revision != revision || document.content != content {
        return Err(ReadError::ScriptSettingsScope);
    }
    if document.rows.len() > MAX_RUNTIME_SETTINGS_ROWS {
        return Err(ReadError::TooManyScriptSettings {
            rows: document.rows.len(),
        });
    }
    let identity = script_runtime_settings_identity(profile, account, revision, content)?;
    let mut rows = Vec::with_capacity(document.rows.len());
    for (index, row) in document.rows.into_iter().enumerate() {
        let row = RuntimeSettingsRow::try_new(&identity, &row.namespace, &row.key, &row.raw)
            .map_err(|_| ReadError::ScriptSettingsRow { index })?;
        rows.push(row);
    }
    rows.sort_by(|left: &RuntimeSettingsRow, right| {
        left.namespace()
            .cmp(right.namespace())
            .then_with(|| left.key().cmp(right.key()))
    });
    if rows
        .windows(2)
        .any(|pair| pair[0].namespace() == pair[1].namespace() && pair[0].key() == pair[1].key())
    {
        return Err(ReadError::DuplicateScriptSetting);
    }
    Ok(ReadDocument {
        snapshot: LeaseSnapshot::script_runtime_settings(rows),
        at: read_at,
        digest: digest(raw.as_bytes()),
        written_len: raw.len(),
        rewrite: if unknown == 0 && unknown_rows == 0 {
            Rewrite::Lossless
        } else {
            Rewrite::Refused {
                unreadable: 0,
                lossy: unknown + unknown_rows,
            }
        },
    })
}

/// A schema-1 hint file as the first import reads it, whole.
pub(super) struct HintSource {
    /// The rows, under the row contract of a bank hint.
    pub(super) snapshot: LeaseSnapshot,
    /// The scope the file records. `None` for a schema-1 file from before
    /// scopes: 0.2.8 read it under the scope that asked and stamped it on
    /// its next write, and the import does the same.
    pub(super) scope: Option<(i32, String)>,
    /// When the rows were observed: the hint's own stamp.
    pub(super) observed_at_unix: u64,
    /// How many fields this build does not know: content a stored hint
    /// cannot hold, so the hint is stored read-only.
    pub(super) omitted_fields: usize,
    /// The digest of the bytes read.
    pub(super) digest: ContentDigest,
}

/// Read the hint file of `profile` and `account` at `path` for the first
/// import: `Ok(None)` only for a file that is confirmed absent. A file that
/// names a field twice, another account, another schema, a scope with one
/// half, rows that break the row contract, or a shape from before schema 1,
/// is refused whole, never read as absent and never changed.
pub(super) fn read_hint_source(
    path: &Path,
    profile: &str,
    account: &str,
) -> Result<Option<HintSource>, ReadError> {
    let raw = match read_private_file(path, MAX_HINT_BYTES) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let digest = digest(raw.as_bytes());
    let (value, duplicate) = value_and_duplicate_fields(&raw)?;
    // Keep strict rejection limited to recognized hint documents so
    // malformed legacy data retains its existing classification.
    if value.is_object() {
        if let Some(duplicate) = duplicate {
            return Err(duplicate);
        }
    }
    if let Some((found_profile, found_account)) = unversioned_hint_identity(&value) {
        if found_profile != profile || found_account != account {
            return Err(ReadError::Identity {
                profile: found_profile.to_owned(),
                account: found_account.to_owned(),
            });
        }
        return Err(ReadError::UnsupportedSavedFormat);
    }
    let unknown = value.as_object().map_or(0, |fields| {
        fields
            .keys()
            .filter(|field| !HINT_FIELDS.contains(&field.as_str()))
            .count()
    });
    let document: HintDocument = serde_json::from_value(value)?;
    if document.schema_version != HINT_SCHEMA_VERSION {
        return Err(ReadError::Schema {
            found: document.schema_version,
        });
    }
    if document.profile != profile || document.account != account {
        return Err(ReadError::Identity {
            profile: document.profile,
            account: document.account,
        });
    }
    let scope = match (document.revision, document.content) {
        (Some(revision), Some(content)) => Some((revision, content)),
        (None, None) => None,
        (revision, content) => return Err(ReadError::Scope { revision, content }),
    };
    Ok(Some(HintSource {
        snapshot: LeaseSnapshot::bank_hints(document.rows)?,
        scope,
        observed_at_unix: document.observed_at_unix,
        omitted_fields: unknown,
        digest,
    }))
}

/// Whether `raw` is a complete hint document from before schema 1: the
/// shape [`read`] refuses as [`ReadError::UnsupportedSavedFormat`]. The
/// startup probe uses this same strict check, so duplicate fields are not
/// treated as an old-format move-aside request.
pub(crate) fn hint_has_pre_0_2_8_shape(raw: &str) -> bool {
    let Ok(fields) = object_without_duplicate_fields(raw) else {
        return false;
    };
    unversioned_hint_identity(&Value::Object(fields)).is_some()
}

/// Profile and account from a complete pre-schema hint document. This
/// recognizes the old envelope without copying the JSON tree, so identity
/// mismatches still take precedence over its unsupported format.
fn unversioned_hint_identity(value: &Value) -> Option<(&str, &str)> {
    let fields = value.as_object()?;
    if fields.contains_key("schema_version")
        || fields.contains_key("revision")
        || fields.contains_key("content")
    {
        return None;
    }
    let profile = fields.get("profile")?.as_str()?;
    let account = fields.get("account")?.as_str()?;
    fields.get("observed_at_unix")?.as_u64()?;
    fields.get("rows")?.as_array()?;
    Some((profile, account))
}

/// Supported older shapes use the existing parser without inventing equipment slots.
fn loadout_rows(raw: &str) -> Result<(Vec<Loadout>, Rewrite), ReadError> {
    let (document, duplicate) = value_and_duplicate_fields(raw)?;
    let Value::Array(elements) = document else {
        return Err(ReadError::NotAnArray);
    };
    if let Some(duplicate) = duplicate {
        return Err(duplicate);
    }
    let mut rows = Vec::with_capacity(elements.len());
    let (mut unreadable, mut lossy) = (0, 0);
    for element in &elements {
        match parse_loadout(element) {
            Some(row) => {
                if loadout_extra_loss(element) {
                    lossy += 1;
                }
                rows.push(row);
            }
            None => unreadable += 1,
        }
    }
    let rewrite = if unreadable == 0 && lossy == 0 {
        Rewrite::Lossless
    } else {
        Rewrite::Refused { unreadable, lossy }
    };
    Ok((rows, rewrite))
}

fn loadout_extra_loss(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return true;
    };
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "name" | "worn" | "carry" | "unassigned"))
    {
        return true;
    }
    let item = |value: &Value| value.as_str().is_some_and(|item| !item.trim().is_empty());
    if let Some(worn) = object.get("worn") {
        let valid = match worn {
            Value::Array(rows) => rows.iter().all(&item),
            Value::Object(slots) => slots.values().all(&item),
            _ => false,
        };
        if !valid {
            return true;
        }
    }
    if let Some(unassigned) = object.get("unassigned") {
        if !unassigned
            .as_array()
            .is_some_and(|rows| rows.iter().all(&item))
        {
            return true;
        }
    }
    if let Some(carry) = object.get("carry") {
        let Some(rows) = carry.as_array() else {
            return true;
        };
        if rows.iter().any(|row| {
            !item(row)
                && !row.as_object().is_some_and(|entry| {
                    entry
                        .keys()
                        .all(|key| matches!(key.as_str(), "item" | "qty"))
                        && entry.get("item").is_some_and(&item)
                })
        }) {
            return true;
        }
    }
    false
}

/// How many of `rows` have a name an earlier row already has.
fn shared_names(rows: &[Loadout]) -> usize {
    let mut seen = HashSet::with_capacity(rows.len());
    rows.iter()
        .filter(|row| !seen.insert(row.name.as_str()))
        .count()
}

/// The bytes of the preferences file at `path` when its content is
/// malformed (not UTF-8, not JSON, or JSON that is not an object): the
/// file a reader may move aside. `None` when there is no file or it reads
/// as preferences. A file refused for its owner, its mode or its size is
/// an error here too, as it is to the reader: it is never moved.
pub(super) fn corrupt_preferences(path: &Path) -> io::Result<Option<Vec<u8>>> {
    corrupt_json_object(path, MAX_PREFERENCES_BYTES)
}

fn corrupt_json_object(path: &Path, max_bytes: u64) -> io::Result<Option<Vec<u8>>> {
    match read_private_file(path, max_bytes) {
        Ok(text) => Ok(match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(_)) => None,
            _ => Some(text.into_bytes()),
        }),
        // Not UTF-8. The owner, mode and size checks passed before the
        // bytes were read (they refuse as `PermissionDenied`), so these
        // are the bytes to keep: read them as they are, from a regular
        // file, within the bound.
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            let mut options = OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
            }
            let file = options.open(path)?;
            let refused = |what: &str| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("{}: {what}", path.display()),
                )
            };
            if !file.metadata()?.is_file() {
                return Err(refused("not a regular file"));
            }
            let mut bytes = Vec::new();
            file.take(max_bytes.saturating_add(1))
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 > max_bytes {
                return Err(refused(&format!("larger than {max_bytes} bytes")));
            }
            Ok(Some(bytes))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// How many quarantine names one second offers before giving up.
const QUARANTINE_NAMES: u32 = 100;

/// Keep `bytes`, what `path` holds, in a new file beside it,
/// `<name>.<kind>-<unix seconds>` (`-<n>` added while that name is taken):
/// never over an existing file, read back to be sure it holds exactly
/// `bytes`, and flushed. The caller flushes the directory entry before it
/// replaces `path`. The quarantine's path.
pub(super) fn quarantine_copy(path: &Path, bytes: &[u8], kind: &str) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a file path"))?
        .to_string_lossy()
        .into_owned();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    for attempt in 0..QUARANTINE_NAMES {
        let candidate = path.with_file_name(match attempt {
            0 => format!("{name}.{kind}-{stamp}"),
            n => format!("{name}.{kind}-{stamp}-{n}"),
        });
        match vault::create_private_file(&candidate, bytes) {
            Ok(()) => {
                let mut file = OpenOptions::new().read(true).write(true).open(&candidate)?;
                let mut held = Vec::with_capacity(bytes.len());
                (&mut file)
                    .take(bytes.len() as u64 + 1)
                    .read_to_end(&mut held)?;
                if held != bytes {
                    return Err(io::Error::other(format!(
                        "{}: the copy does not hold the file's bytes",
                        candidate.display()
                    )));
                }
                file.sync_all()?;
                return Ok(candidate);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("{name}.{kind}-{stamp}: no free name"),
    ))
}

/// The bytes a script settings write publishes in canonical namespace/key order.
pub(super) fn script_runtime_settings_bytes(
    key: &StoreKey,
    rows: &[RuntimeSettingsRow],
) -> io::Result<Vec<u8>> {
    let StoreKey::ScriptRuntimeSettings {
        profile,
        account,
        revision,
        content,
    } = key
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "script settings write used a different store",
        ));
    };
    if rows.len() > MAX_RUNTIME_SETTINGS_ROWS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "script settings row limit exceeded",
        ));
    }
    let mut seen = HashSet::with_capacity(rows.len());
    let mut write_rows = Vec::with_capacity(rows.len());
    for row in rows {
        let identity = row.identity();
        if identity.domain() != LocalStateDomain::ScriptRuntimeSettings
            || identity.account().profile() != profile
            || identity.account().account() != account
            || identity.scope().revision().as_i32() != *revision
            || identity.scope().content() != content
            || !seen.insert((row.namespace(), row.key()))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "script settings rows do not match their store",
            ));
        }
        write_rows.push(ScriptRuntimeSettingsWriteRow {
            namespace: row.namespace(),
            key: row.key(),
            raw: row.raw(),
        });
    }
    let document = ScriptRuntimeSettingsWriteDocument {
        schema_version: SCRIPT_RUNTIME_SETTINGS_SCHEMA_VERSION,
        profile,
        account,
        revision: *revision,
        content,
        rows: write_rows,
    };
    serde_json::to_vec_pretty(&document).map_err(io::Error::other)
}

/// The public pretty-printed array, exactly as the old file store serialized it.
#[cfg(test)]
pub(super) fn loadouts_bytes(rows: &[Loadout]) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_string_pretty(rows).map(String::into_bytes)
}

/// Count the public pretty form and hash compact canonical JSON without an expanded buffer.
pub(super) fn loadouts_fingerprint(
    rows: &[Loadout],
) -> Result<(usize, ContentDigest), serde_json::Error> {
    struct Fingerprint {
        hash: Sha256,
    }
    impl io::Write for Fingerprint {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.hash.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let written_len = rows
        .iter()
        .try_fold(2usize, |bytes, row| row_bytes(row).map(|row| bytes + row))?;
    let mut fingerprint = Fingerprint {
        hash: Sha256::new(),
    };
    {
        let mut writer = io::BufWriter::with_capacity(64 * 1024, &mut fingerprint);
        serde_json::to_writer(&mut writer, rows)?;
        io::Write::flush(&mut writer).map_err(serde_json::Error::io)?;
    }
    Ok((written_len, fingerprint.hash.finalize().into()))
}

/// How many bytes `row` adds to the pretty-printed loadouts array: the row
/// as it is printed one level deep, plus its indentation and separator.
/// The array's own brackets take two bytes whatever it holds, so a file of
/// rows `r` is exactly `2 + Σ row_bytes(r)` bytes long.
pub(super) fn row_bytes(row: &Loadout) -> Result<usize, serde_json::Error> {
    // A one-row array prints as `[\n  ` + the row one level deep + `\n]`,
    // the row plus six bytes. In any array a row costs itself plus four
    // (its `[\n  ` or `,\n  ` lead-in), and the closing `\n]` with nothing
    // before it is the two the brackets take: so the one-row array minus
    // two is the row's share.
    struct Count(usize);
    impl io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    // The public layout is fixed by Loadout's serializer. Count its punctuation
    // directly, but let serde encode strings so all JSON escapes and UTF-8 agree.
    let mut count = Count(b",\n  {\n    \"name\": ,\n    \"worn\": ,\n    \"carry\": \n  }".len());
    serde_json::to_writer(&mut count, &row.name)?;
    if row.worn.is_empty() {
        count.0 += b"{}".len();
    } else {
        count.0 += b"{\n    }".len();
        for (index, (slot, item)) in row.worn.iter().enumerate() {
            count.0 += usize::from(index != 0) + b"\n      ".len() + b": ".len();
            serde_json::to_writer(&mut count, slot)?;
            serde_json::to_writer(&mut count, item)?;
        }
    }
    if row.carry.is_empty() {
        count.0 += b"[]".len();
    } else {
        count.0 += b"[\n    ]".len();
        for (index, entry) in row.carry.iter().enumerate() {
            count.0 += usize::from(index != 0)
                + b"\n      {\n        \"item\": ".len()
                + b",\n        \"qty\": \n      }".len()
                + if entry.qty < 10 {
                    1
                } else {
                    entry.qty.ilog10() as usize + 1
                };
            serde_json::to_writer(&mut count, &entry.item)?;
        }
    }
    if !row.unassigned.is_empty() {
        count.0 += b",\n    \"unassigned\": [\n    ]".len();
        for (index, item) in row.unassigned.iter().enumerate() {
            count.0 += usize::from(index != 0) + b"\n      ".len();
            serde_json::to_writer(&mut count, item)?;
        }
    }
    Ok(count.0)
}

/// Why [`apply_loadout_edit`] refused a rename.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RenameRefusal {
    /// No row is called the rename's `from`.
    MissingSource,
    /// Another row already has the new name.
    NameTaken,
}

/// Apply `edit` to `rows`: an upsert replaces the row of the same name or
/// appends; a removal drops the row of that name; a rename replaces the
/// row called `from` where it stands. A removal that names no row leaves
/// the rows as they are, and the write settles as the idempotent no-op it
/// is. A rename never inserts a row: one whose source is gone, or whose
/// new name another row has, is refused and nothing changes. The rows'
/// names are their own (a read refuses a file whose rows share a name
/// until the service has renamed them apart, and no edit gives two rows
/// one name), so every edit names at most one row.
pub(super) fn apply_loadout_edit(
    rows: &[Loadout],
    edit: &LoadoutEdit,
) -> Result<Vec<Loadout>, RenameRefusal> {
    match edit.op() {
        LoadoutOp::Upsert(loadout) => {
            let at = rows.iter().position(|row| row.name == loadout.name);
            let mut next = Vec::with_capacity(rows.len() + usize::from(at.is_none()));
            next.extend(
                rows.iter()
                    .enumerate()
                    .map(|(index, row)| if Some(index) == at { loadout } else { row })
                    .cloned(),
            );
            if at.is_none() {
                next.push(loadout.clone());
            }
            Ok(next)
        }
        LoadoutOp::Remove { name } => Ok(rows
            .iter()
            .filter(|row| row.name != *name)
            .cloned()
            .collect()),
        LoadoutOp::Rename { from, loadout } => {
            let at = rows
                .iter()
                .position(|row| row.name == *from)
                .ok_or(RenameRefusal::MissingSource)?;
            if rows.iter().any(|row| row.name == loadout.name) {
                return Err(RenameRefusal::NameTaken);
            }
            Ok(rows
                .iter()
                .enumerate()
                .map(|(index, row)| if index == at { loadout } else { row })
                .cloned()
                .collect())
        }
    }
}

/// A test's hand inside the lease-row build ([`preference_rows`]): the
/// writer thread of a service carries the named point of that service's
/// seams (the job loop installs it), so a test sees every build on that
/// thread, wherever it runs and whatever lock its caller holds. No other
/// thread has one.
#[cfg(test)]
pub(super) type RowsPoint = std::sync::Arc<dyn Fn(&'static str) + Send + Sync>;

#[cfg(test)]
thread_local! {
    static ROWS_POINT: std::cell::RefCell<Option<RowsPoint>> = const { std::cell::RefCell::new(None) };
}

/// Install (or clear) the calling thread's hand in the lease-row build.
#[cfg(test)]
pub(super) fn set_rows_point(point: Option<RowsPoint>) {
    ROWS_POINT.with(|slot| *slot.borrow_mut() = point);
}

/// One preferences document (`panel-ui.json`, a JSON object) as rows. Each
/// top-level member is one row: its name, and its value as compact JSON
/// text. A member whose value is too long for one row and is an object is
/// held as one row per nested member, `<member>.<nested>` (a member name
/// carries no `.`, so the first `.` splits the key). A member that fits
/// neither way (a name outside the row alphabet or carrying a `.`, a nested
/// value still too long) cannot be held: it is counted, and a file with any
/// is read but never rewritten.
pub(super) fn preference_rows(document: &Map<String, Value>) -> (Vec<PreferenceRow>, usize) {
    #[cfg(test)]
    if let Some(point) = ROWS_POINT.with(|slot| slot.borrow().clone()) {
        point("lease-rows");
    }
    let mut rows = Vec::with_capacity(document.len());
    let mut unrepresentable = 0;
    for (name, value) in document {
        if name.contains('.') {
            unrepresentable += 1;
            continue;
        }
        if let Ok(row) = PreferenceRow::try_new(name, &value.to_string()) {
            rows.push(row);
            continue;
        }
        let nested = match value {
            Value::Object(members) if !members.is_empty() => members
                .iter()
                .map(|(member, value)| {
                    PreferenceRow::try_new(&format!("{name}.{member}"), &value.to_string())
                })
                .collect::<Result<Vec<_>, _>>()
                .ok(),
            _ => None,
        };
        match nested {
            Some(nested) => rows.extend(nested),
            None => unrepresentable += 1,
        }
    }
    (rows, unrepresentable)
}

/// The preferences document `rows` hold: the inverse of
/// [`preference_rows`]. `None` when a row's value is not JSON, or a member
/// is both one row and nested rows (never produced by a read or a write).
pub(super) fn preference_document(rows: &[PreferenceRow]) -> Option<Map<String, Value>> {
    let mut document = Map::new();
    for row in rows {
        let value: Value = serde_json::from_str(row.value()).ok()?;
        match row.key().split_once('.') {
            Some((name, member)) => {
                let Value::Object(members) = document
                    .entry(name.to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                else {
                    return None;
                };
                members.insert(member.to_string(), value);
            }
            None => {
                if document.insert(row.key().to_string(), value).is_some() {
                    return None;
                }
            }
        }
    }
    Some(document)
}

/// Apply one preferences write's `changes` to `document`, in order: key
/// `<member>` sets or removes that member; key `<member>.<nested>` sets or
/// removes one member of the object `<member>` (a set creates the object
/// when absent). `None` when a value is not JSON or `<member>` is not an
/// object: `document` is then partly changed and must be dropped, so the
/// write applies every change or none.
pub(super) fn apply_preferences_edit(
    document: &mut Map<String, Value>,
    changes: &[PreferenceChange],
) -> Option<()> {
    for change in changes {
        let value = match change.value() {
            Some(value) => Some(serde_json::from_str::<Value>(value).ok()?),
            None => None,
        };
        match (change.key().split_once('.'), value) {
            (Some((name, member)), Some(value)) => {
                let Value::Object(members) = document
                    .entry(name.to_string())
                    .or_insert_with(|| Value::Object(Map::new()))
                else {
                    return None;
                };
                members.insert(member.to_string(), value);
            }
            (Some((name, member)), None) => match document.get_mut(name) {
                None => {}
                Some(Value::Object(members)) => {
                    members.shift_remove(member);
                }
                Some(_) => return None,
            },
            (None, Some(value)) => {
                document.insert(change.key().to_string(), value);
            }
            (None, None) => {
                document.shift_remove(change.key());
            }
        }
    }
    Some(())
}

pub(super) fn runtime_setting_index(
    rows: &[RuntimeSettingsRow],
    namespace: &str,
    key: &str,
) -> Result<usize, usize> {
    rows.binary_search_by(|row| (row.namespace(), row.key()).cmp(&(namespace, key)))
}

/// Apply one exact raw setting write in canonical key order.
pub(super) fn apply_script_runtime_setting(
    rows: &[RuntimeSettingsRow],
    edit: &RuntimeSettingsEdit,
) -> Result<Vec<RuntimeSettingsRow>, ErrorCode> {
    let index = runtime_setting_index(rows, edit.namespace(), edit.key());
    if index.is_err() && rows.len() >= MAX_RUNTIME_SETTINGS_ROWS {
        return Err(ErrorCode::Validation {
            domain: LocalStateDomain::ScriptRuntimeSettings,
            reason: ValidationReason::TooManyRows,
        });
    }
    let next =
        RuntimeSettingsRow::try_new(edit.identity(), edit.namespace(), edit.key(), edit.raw())?;
    let mut updated = Vec::with_capacity(rows.len() + usize::from(index.is_err()));
    let i = match index {
        Ok(i) | Err(i) => i,
    };
    updated.extend_from_slice(&rows[..i]);
    updated.push(next);
    updated.extend_from_slice(&rows[i + usize::from(index.is_ok())..]);
    Ok(updated)
}

/// The bytes a preferences write publishes: the pretty-printed object,
/// exactly as the old shared writer serialized it.
pub(super) fn preferences_bytes(
    document: &Map<String, Value>,
) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec_pretty(document)
}

/// The advisory cross-process product guard. It uses a separate lock file,
/// never removed while other processes can hold it. SQLite writers acquire it
/// without waiting and retain it across their transaction.
pub(super) struct WriteLock {
    _file: File,
}

/// `<file>.lock`, beside `path`.
pub(super) fn lock_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    PathBuf::from(name)
}

/// Take `path`'s [`WriteLock`] without waiting: `Ok(None)` while another
/// writer holds it. The preferences database uses this as its product
/// guard (T5.3 §4.3): a contended guard requeues the job, never sleeps on
/// the writer thread. The directory is created (`0o700`) when missing.
pub(super) fn try_lock_for_write(path: &Path) -> io::Result<Option<WriteLock>> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        vault::create_private_dir(parent)?;
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(lock_path(path))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(WriteLock { _file: file })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// The directories whose entries make `path` reachable after a crash,
/// innermost first: its parent up to the state root, and the root's own
/// parent (where the root's entry lives when this write created it).
pub(super) fn entry_chain(path: &Path, root: &StateRoot) -> Vec<PathBuf> {
    let mut chain = Vec::new();
    let mut dir = path.parent();
    while let Some(current) = dir {
        chain.push(current.to_path_buf());
        if current == root.path() {
            if let Some(parent) = current.parent().filter(|p| !p.as_os_str().is_empty()) {
                chain.push(parent.to_path_buf());
            }
            break;
        }
        dir = current.parent();
    }
    chain
}

/// Flush `dir`'s entries to disk, so a name just renamed into it survives a
/// crash. A filesystem that cannot sync a directory says so with
/// `Unsupported`/`InvalidInput`; its renames are as durable as it makes
/// them, and that is not an error (the map cache's rule, `map_cache.rs`).
#[cfg(not(windows))]
pub(super) fn sync_directory(dir: &Path) -> io::Result<()> {
    match std::fs::File::open(dir).and_then(|file| file.sync_all()) {
        Ok(()) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
pub(super) fn sync_directory(_dir: &Path) -> io::Result<()> {
    // Rust's std directory open lacks FILE_FLAG_BACKUP_SEMANTICS; the staged
    // file is synced before the rename, and NTFS journals the rename itself.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_runtime_settings_revision_377_identity_and_file_round_trip() {
        let identity = script_runtime_settings_identity("main", "alice", 377, "world")
            .expect("valid identity");
        assert_eq!(
            identity.scope().revision(),
            client::io::ClientRevision::R377
        );
        assert_eq!(identity.scope().content(), "world");

        let key = StoreKey::of(&identity).expect("script runtime settings store");
        let row = RuntimeSettingsRow::try_new(&identity, "script", "option", "{\"enabled\":true}")
            .expect("valid runtime setting");
        let bytes = script_runtime_settings_bytes(&key, std::slice::from_ref(&row))
            .expect("serialize runtime settings");
        let raw = std::str::from_utf8(&bytes).expect("UTF-8 settings document");
        let document =
            decode_runtime_settings(&key, raw, DurableTimestamp::now()).expect("decode settings");

        assert_eq!(document.rewrite, Rewrite::Lossless);
        assert_eq!(
            document
                .snapshot
                .as_script_runtime_settings()
                .expect("settings snapshot"),
            &[row]
        );
        assert_eq!(
            StateRoot::new(PathBuf::from("state"))
                .script_runtime_settings_file("main", "alice", 377, "world")
                .file_name()
                .and_then(|name| name.to_str()),
            Some("377-world.json")
        );
    }
}
