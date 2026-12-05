//! Parsing the export file: as strictly as rs2b0t's own parser, and no
//! error ever quotes the file.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Map, Value};
use vault::Secret;

use super::read::WipeOnDrop;
#[cfg(feature = "js")]
use super::PROFILE_FILE_NAME;
use super::{CREDS_KEY, MAIN_TAB, PROFILE_FILE_KIND, PROFILE_FILE_VERSION};

#[cfg(feature = "js")]
use crate::command::OperatorCommand;

/// The type of a JSON value an error found where another was expected.
/// Errors carry this, never the value: a malformed header may hold
/// anything, a password included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JsonType {
    Missing,
    Null,
    Boolean,
    Number,
    String,
    Array,
    Object,
}

impl JsonType {
    fn of(value: Option<&Value>) -> Self {
        match value {
            None => Self::Missing,
            Some(Value::Null) => Self::Null,
            Some(Value::Bool(_)) => Self::Boolean,
            Some(Value::Number(_)) => Self::Number,
            Some(Value::String(_)) => Self::String,
            Some(Value::Array(_)) => Self::Array,
            Some(Value::Object(_)) => Self::Object,
        }
    }

    /// How a found `kind` reads in its error (a string is a different one).
    fn as_kind(self) -> &'static str {
        match self {
            Self::String => "a different string",
            other => other.article(),
        }
    }

    /// How a found `v` reads in its error (a number is a different one).
    fn as_version(self) -> &'static str {
        match self {
            Self::Number => "a number other than 1",
            other => other.article(),
        }
    }

    fn article(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Null => "null",
            Self::Boolean => "true or false",
            Self::Number => "a number",
            Self::String => "a string",
            Self::Array => "a list",
            Self::Object => "an object",
        }
    }
}

/// Why a profile file was refused. Details remain private, and the original
/// I/O cause is available through [`std::error::Error::source`].
pub struct ImportError(ImportFailure);

impl std::fmt::Debug for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.0, f)
    }
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for ImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.0 {
            ImportFailure::Read { source, .. } => Some(source.as_ref()),
            #[cfg(feature = "js")]
            ImportFailure::Delete { source, .. } => Some(source.as_ref()),
            _ => None,
        }
    }
}

impl From<ImportFailure> for ImportError {
    fn from(failure: ImportFailure) -> Self {
        Self(failure)
    }
}

/// Why an import failed. No variant carries a password or the file's text:
/// a malformed export can hold anything, so errors name only paths, entry
/// numbers and JSON types.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ImportFailure {
    #[error("cannot read {}: {source}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: Box<std::io::Error>,
    },
    #[error("{} is not a regular file, so it is not an rs2b0t profile export", path.display())]
    NotAFile { path: PathBuf },
    #[error("{} is larger than 16 MiB, so it is not an rs2b0t profile export", path.display())]
    TooLarge { path: PathBuf },
    #[error("the profile file is not JSON")]
    NotJson,
    #[error("the profile file has an unrecognized shape")]
    Shape,
    #[error("the profile file's kind is {}, expected the string '{PROFILE_FILE_KIND}': this is not an rs2b0t profile export", .found.as_kind())]
    Kind { found: JsonType },
    #[error("the profile file's version (v) is {}, expected {PROFILE_FILE_VERSION}: this export comes from an rs2b0t version this importer does not read", .found.as_version())]
    Version { found: JsonType },
    #[error("the profile file is missing profiles, tabs, or activeTab")]
    MissingLists,
    #[error("the profile file tabs must be strings")]
    TabsNotStrings,
    #[error("profile entry {index} is invalid: {reason}")]
    Entry { index: usize, reason: &'static str },
    #[error("profile entry {index} has an invalid world: expected 1, 2 or 3")]
    World { index: usize },
    #[error("profile entry {index} has an invalid tab")]
    Tab { index: usize },
    #[error("the profile file storage must be an object")]
    Storage,
    #[error("the profile file storage has an empty username")]
    StorageUser,
    #[error("the profile file storage for {owner} must be an object")]
    StorageBox { owner: StorageOwner },
    #[error("the profile file storage for {owner} has a value that is not a string")]
    StorageValue { owner: StorageOwner },
    #[cfg(feature = "js")]
    #[error("the vault is locked: unlock it before importing")]
    VaultLocked,
    #[cfg(feature = "js")]
    #[error("type the path of the {PROFILE_FILE_NAME} file rs2b0t exported")]
    EmptyPath,
    #[cfg(feature = "js")]
    #[error("the export file was not confirmed for deletion")]
    DeleteNotConfirmed,
    #[cfg(feature = "js")]
    #[error("the export file is no longer available for deletion")]
    DeleteUnavailable,
    #[cfg(feature = "js")]
    #[error("there is no parsed profile preview to confirm")]
    NoPreview,
    #[cfg(feature = "js")]
    #[error("an imported profile account is already staged")]
    AccountAlreadyStaged,
    #[cfg(feature = "js")]
    #[error("profile import account {index} is not a pending write")]
    AccountNotPending { index: usize },
    #[cfg(feature = "js")]
    #[error("profile import account {index} was not submitted")]
    AccountNotSubmitted { index: usize },
    #[cfg(feature = "js")]
    #[error("profile import account {index} requires {expected:?}, not {actual:?}")]
    WrongWriter {
        index: usize,
        expected: OperatorCommand,
        actual: OperatorCommand,
    },
    #[cfg(feature = "js")]
    #[error("cannot delete {}: {source}", path.display())]
    Delete {
        path: PathBuf,
        #[source]
        source: Box<std::io::Error>,
    },
}

/// Whose storage a storage error is about: an account the file lists (its
/// 1-based number in the list) or another key. Neither shows the key: a
/// damaged file can put any text there, a password included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StorageOwner {
    Listed(usize),
    Unlisted,
}

impl std::fmt::Display for StorageOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Listed(number) => write!(f, "account {number}"),
            Self::Unlisted => f.write_str("an account the file does not list"),
        }
    }
}

/// One account from the file. The password stays in a [`Secret`].
pub struct ExportAccount {
    pub(crate) username: String,
    pub(crate) password: Secret,
    pub(crate) tab: Option<String>,
    pub(crate) world: Option<u8>,
}

impl ExportAccount {
    pub fn username(&self) -> &str {
        &self.username
    }

    /// rs2b0t tab; `None` is its Main tab.
    pub fn tab(&self) -> Option<&str> {
        self.tab.as_deref()
    }

    pub fn world(&self) -> Option<u8> {
        self.world
    }
}

/// File text stays out of `Debug`: a damaged file can put a password in
/// any field, so only the shape is shown.
impl std::fmt::Debug for ExportAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExportAccount")
            .field("username", &"<hidden>")
            .field("password", &"<redacted>")
            .field("tab", &self.tab.as_ref().map(|_| "<hidden>"))
            .field("world", &self.world)
            .finish()
    }
}

/// One account's rs2b0t box storage: key suffix (after `rs2b0t:<user>:`)
/// to the stored string. The `creds` value (rs2b0t's per-tab login copy,
/// which holds the password) is never kept: its key maps to an empty value.
pub type BoxStorage = BTreeMap<String, String>;

/// A parsed rs2b0t profile export.
pub struct ExportFile {
    pub(crate) accounts: Vec<ExportAccount>,
    pub(crate) tabs: Vec<String>,
    pub(crate) active_tab: String,
    pub(crate) storage: BTreeMap<String, BoxStorage>,
}

impl std::fmt::Debug for ExportFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExportFile")
            .field("accounts", &self.accounts)
            .field("tabs", &self.tabs.len())
            .field("storage_boxes", &self.storage.len())
            .finish_non_exhaustive()
    }
}

impl ExportFile {
    pub fn accounts(&self) -> &[ExportAccount] {
        &self.accounts
    }

    pub fn tabs(&self) -> &[String] {
        &self.tabs
    }

    pub fn active_tab(&self) -> &str {
        &self.active_tab
    }

    pub fn storage(&self) -> &BTreeMap<String, BoxStorage> {
        &self.storage
    }
}

/// Parse an rs2b0t profile export, with the checks of rs2b0t's
/// `parseProfileFile`. No error quotes the file: entries are named by
/// index, header values by their JSON type. A file that parses has every
/// password registered for log redaction before it is returned, so no
/// text built from it later (preview, report, log line) can show one,
/// whichever account it came from and whichever field repeats it.
pub fn parse_profile_file(text: &str) -> Result<ExportFile, ImportError> {
    parse_profile_file_inner(text).map_err(ImportError::from)
}

pub(crate) fn parse_profile_file_inner(text: &str) -> Result<ExportFile, ImportFailure> {
    serde_json::from_str::<serde::de::IgnoredAny>(text).map_err(|_| ImportFailure::NotJson)?;
    let parsed = WipeOnDrop(serde_json::from_str(text).map_err(|_| ImportFailure::NotJson)?);
    let obj = parsed.0.as_object().ok_or(ImportFailure::Shape)?;
    check_kind(obj)?;
    check_version(obj)?;
    let (profiles, tabs, active_tab) = lists(obj)?;
    let accounts = profiles
        .iter()
        .enumerate()
        .map(|(index, raw)| parse_account(index + 1, raw))
        .collect::<Result<Vec<_>, _>>()?;
    let storage = parse_storage(obj.get("storage"), &accounts)?;
    for account in &accounts {
        api::hostlog::register_secret(account.password.as_str());
    }
    Ok(ExportFile {
        accounts,
        tabs,
        active_tab: active_tab.to_owned(),
        storage,
    })
}

fn check_kind(obj: &Map<String, Value>) -> Result<(), ImportFailure> {
    let kind = obj.get("kind");
    if kind.and_then(Value::as_str) != Some(PROFILE_FILE_KIND) {
        return Err(ImportFailure::Kind {
            found: JsonType::of(kind),
        });
    }
    Ok(())
}

fn check_version(obj: &Map<String, Value>) -> Result<(), ImportFailure> {
    let version = obj.get("v");
    if version.and_then(Value::as_f64) != Some(PROFILE_FILE_VERSION as f64) {
        return Err(ImportFailure::Version {
            found: JsonType::of(version),
        });
    }
    Ok(())
}

fn lists(obj: &Map<String, Value>) -> Result<(&[Value], Vec<String>, &str), ImportFailure> {
    let (Some(profiles), Some(tabs), Some(active_tab)) = (
        obj.get("profiles").and_then(Value::as_array),
        obj.get("tabs").and_then(Value::as_array),
        obj.get("activeTab").and_then(Value::as_str),
    ) else {
        return Err(ImportFailure::MissingLists);
    };
    let tabs = tabs
        .iter()
        .map(|tab| tab.as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()
        .ok_or(ImportFailure::TabsNotStrings)?;
    Ok((profiles.as_slice(), tabs, active_tab))
}

fn parse_account(index: usize, raw: &Value) -> Result<ExportAccount, ImportFailure> {
    let entry = |reason| ImportFailure::Entry { index, reason };
    let p = raw.as_object().ok_or(entry("not an object"))?;
    let username = p
        .get("username")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or(entry("username must be a non-empty string"))?;
    let password = p
        .get("password")
        .and_then(Value::as_str)
        .ok_or(entry("password must be a string"))?;
    let world = match p.get("world") {
        None => None,
        Some(world) => match world.as_f64() {
            Some(n) if n == 1.0 || n == 2.0 || n == 3.0 => Some(n as u8),
            _ => return Err(ImportFailure::World { index }),
        },
    };
    let tab = match p.get("tab") {
        None => None,
        Some(Value::String(tab)) if tab == MAIN_TAB => None,
        Some(Value::String(tab)) => Some(tab.clone()),
        Some(_) => return Err(ImportFailure::Tab { index }),
    };
    Ok(ExportAccount {
        username: username.to_owned(),
        password: Secret::from(password),
        tab,
        world,
    })
}

fn parse_storage(
    raw: Option<&Value>,
    accounts: &[ExportAccount],
) -> Result<BTreeMap<String, BoxStorage>, ImportFailure> {
    let Some(raw) = raw else {
        return Ok(BTreeMap::new());
    };
    let users = raw.as_object().ok_or(ImportFailure::Storage)?;
    let mut out = BTreeMap::new();
    for (user, entries) in users {
        if user.is_empty() {
            return Err(ImportFailure::StorageUser);
        }
        let entries = entries
            .as_object()
            .ok_or_else(|| ImportFailure::StorageBox {
                owner: storage_owner(accounts, user),
            })?;
        let mut storage = BoxStorage::new();
        for (key, value) in entries {
            let value = value.as_str().ok_or_else(|| ImportFailure::StorageValue {
                owner: storage_owner(accounts, user),
            })?;
            let kept = if key == CREDS_KEY {
                String::new()
            } else {
                value.to_owned()
            };
            storage.insert(key.clone(), kept);
        }
        out.insert(user.clone(), storage);
    }
    Ok(out)
}

fn storage_owner(accounts: &[ExportAccount], user: &str) -> StorageOwner {
    match accounts.iter().position(|a| a.username == user) {
        Some(index) => StorageOwner::Listed(index + 1),
        None => StorageOwner::Unlisted,
    }
}
