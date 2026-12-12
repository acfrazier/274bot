//! SQLite row codecs and the state writer’s filesystem guard.

use std::collections::HashSet;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::walk_permissions::WalkGlobals;
use api::identity::DurableTimestamp;
use api::loadout::Loadout;
use api::local_state::{
    AccountKey, ContentScope, DomainIdentity, ErrorCode, LeaseSnapshot, LoadoutEdit, LoadoutOp,
    LocalStateDomain, PreferenceChange, PreferenceRow, RuntimeSettingsEdit, RuntimeSettingsRow,
    ValidationReason, MAX_RUNTIME_SETTINGS_ROWS,
};
use script::native::PvpGlobals;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

mod loadout_codec;
mod runtime_settings;
pub(super) use loadout_codec::{
    apply_loadout_edit, loadouts_fingerprint, row_bytes, RenameRefusal,
};
pub(super) use runtime_settings::{
    decode_runtime_settings, object_without_duplicate_fields, script_runtime_settings_bytes,
};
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
    /// The `friendly_targets` member (`treat_vault_profiles_as_friendly`, `extra_friendly_names`).
    pub(super) friendly_targets: Result<crate::friendly::FriendlyTargetConfig, Arc<str>>,
    /// The `combat_engine` member; a malformed member is a projection error, which readers
    /// treat as the legacy default.
    pub(super) combat_engine: Result<Arc<crate::combat_engine::CombatEnginePreference>, Arc<str>>,
}

impl Default for PreferenceProjection {
    fn default() -> Self {
        Self {
            document: Arc::default(),
            walk_globals: Ok(WalkGlobals::default()),
            pvp_globals: Ok(PvpGlobals::default()),
            friendly_targets: Ok(crate::friendly::FriendlyTargetConfig::default()),
            combat_engine: Ok(Arc::default()),
        }
    }
}

impl PreferenceProjection {
    /// The projected combat engine choice as an owned value.
    pub(super) fn combat_engine_owned(
        &self,
    ) -> Result<crate::combat_engine::CombatEnginePreference, Arc<str>> {
        self.combat_engine
            .as_ref()
            .map(|engine| engine.as_ref().clone())
            .map_err(Arc::clone)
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
    let friendly_targets = match document.get(crate::friendly::FRIENDLY_TARGETS_KEY) {
        Some(value) => project_friendly_targets(value).map_err(Arc::<str>::from),
        None => Ok(crate::friendly::FriendlyTargetConfig::default()),
    };
    let combat_engine = match document.get(crate::combat_engine::COMBAT_ENGINE_KEY) {
        Some(value) => serde_json::from_value(value.clone())
            .map(Arc::new)
            .map_err(|error| Arc::<str>::from(format!("combat_engine preferences: {error}"))),
        None => Ok(Arc::default()),
    };
    PreferenceProjection {
        document: Arc::new(document),
        walk_globals,
        pvp_globals,
        friendly_targets,
        combat_engine,
    }
}

fn project_friendly_targets(
    value: &Value,
) -> Result<crate::friendly::FriendlyTargetConfig, &'static str> {
    let Some(obj) = value.as_object() else {
        return Err("friendly_targets preferences must be an object");
    };
    let treat_vault = walk_boolean(
        obj,
        "treat_vault_profiles_as_friendly",
        true,
        "friendly_targets.treat_vault_profiles_as_friendly must be a boolean",
    )?;
    let extra = match obj.get("extra_friendly_names") {
        None => Vec::new(),
        Some(Value::Array(items)) => {
            let mut raw = Vec::with_capacity(items.len());
            for item in items {
                let Some(name) = item.as_str() else {
                    return Err("friendly_targets.extra_friendly_names entries must be strings");
                };
                raw.push(name);
            }
            raw
        }
        Some(_) => return Err("friendly_targets.extra_friendly_names must be an array"),
    };
    Ok(crate::friendly::FriendlyTargetConfig::new(
        treat_vault,
        extra,
    ))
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

/// Why a saved SQLite body or explicit recovery source was refused.
#[derive(Debug, thiserror::Error)]
pub(super) enum ReadError {
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("not a JSON object of preferences")]
    NotAnObject,
    #[error("not a JSON object of script runtime settings")]
    NotScriptSettingsObject,
    #[error("script runtime settings schema_version {found}")]
    ScriptSettingsSchema { found: u32 },
    #[error("file names profile {profile:?} account {account:?}")]
    Identity { profile: String, account: String },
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

/// Apply a setting edit in canonical key order, or return `None` for no change.
pub(super) fn apply_script_runtime_setting(
    rows: &[RuntimeSettingsRow],
    edit: &RuntimeSettingsEdit,
) -> Result<Option<Vec<RuntimeSettingsRow>>, ErrorCode> {
    let position = runtime_setting_index(rows, edit.namespace(), edit.key());
    let value = edit.value();
    if position.ok().map(|index| rows[index].raw()) == value {
        return Ok(None);
    }
    if position.is_err() && rows.len() >= MAX_RUNTIME_SETTINGS_ROWS {
        return Err(ErrorCode::Validation {
            domain: LocalStateDomain::ScriptRuntimeSettings,
            reason: ValidationReason::TooManyRows,
        });
    }
    let index = position.unwrap_or_else(|index| index);
    let skip = usize::from(position.is_ok());
    let mut updated = Vec::with_capacity(rows.len() - skip + usize::from(value.is_some()));
    updated.extend_from_slice(&rows[..index]);
    if let Some(raw) = value {
        updated.push(RuntimeSettingsRow::try_new(
            edit.identity(),
            edit.namespace(),
            edit.key(),
            raw,
        )?);
    }
    updated.extend_from_slice(&rows[index + skip..]);
    Ok(Some(updated))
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
    Ok(())
}
