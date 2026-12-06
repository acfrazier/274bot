use super::compile::{self, CompileError};
use super::path::PathDocument;
use super::queue::{ReleaseIndex, ReleasePath, ReleasePathStatus};
use api::game_data::SelectedGameData;
use api::gather_methods::GatherCatalog;
use api::identity::WorkIdentity;
use api::quest_facts::QuestCatalog;
use api::selected::{ClientRevision, FamilyPreparation};
use nav_planner::contract::{NavLease, ZoneTableView};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{File, ReadDir};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

mod preparation;
pub use preparation::{RegistryPreparation, RegistryPreparationPhase, RegistryPreparationProgress};
mod bundled;
use bundled::bundled_for_revision;
pub use bundled::bundled_path;
pub(super) use bundled::bundled_path_for;
mod bounded_read;
use bounded_read::{open_bounded, BoundedRead};

pub const MAX_PATH_BYTES: u64 = 1024 * 1024;

/// Maximum raw bytes from successfully validated folder documents retained
/// in one registry snapshot.
///
/// This is the document-byte contribution to the cooperative job's result
/// reservation; other registry rows, diagnostics, and report bytes are
/// additional bounded result state.
pub const MAX_RETAINED_FOLDER_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum source bytes read for any single index or Path document.
pub const MAX_REGISTRY_FILE_BYTES: usize = MAX_PATH_BYTES as usize;
/// Maximum rows in the combined release registry and scanned file candidates.
pub const MAX_REGISTRY_ROWS: usize = 256;
/// Maximum candidates retained after adding every validated index entry.
pub const MAX_REGISTRY_CANDIDATES: usize = 2 * MAX_REGISTRY_ROWS;
/// Maximum observed entries in the optional folder before scanning fails closed.
pub const MAX_FOLDER_ENTRIES: usize = 4096;
const MAX_DIAGNOSTIC_LINES: usize = 32;
const MAX_LISTED_DIAGNOSTICS: usize = MAX_DIAGNOSTIC_LINES - 1;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderSource {
    pub enabled: bool,
    pub folder: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum PathSource {
    Bundled,
    Folder,
    Draft,
}
impl PathSource {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bundled => "bundled",
            Self::Folder => "folder",
            Self::Draft => "draft",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PathRow {
    pub id: String,
    pub label: String,
    pub unavailable: Option<String>,
    pub source: PathSource,
    /// Release-roster status, independent of an optional folder override.
    pub status: Option<ReleasePathStatus>,
}

#[derive(Clone, Debug)]
pub struct PathDiagnostic {
    pub file: PathBuf,
    pub error: CompileError,
}
impl std::fmt::Display for PathDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} step={} code={} detail={}",
            self.file.display(),
            self.error.step.as_ref().map_or("-", |step| step.0.as_ref()),
            self.error.code,
            self.error
                .detail
                .as_deref()
                .unwrap_or("Path validation failed")
        )
    }
}

#[derive(Default)]
struct Diagnostics {
    lines: Vec<PathDiagnostic>,
    total: usize,
    omitted: usize,
}

impl Diagnostics {
    fn push(&mut self, diagnostic: impl FnOnce() -> PathDiagnostic) {
        self.total += 1;
        if self.lines.len() < MAX_LISTED_DIAGNOSTICS {
            self.lines.push(diagnostic());
        } else {
            self.omitted += 1;
        }
    }

    fn finish(mut self, folder: &Path) -> (Vec<PathDiagnostic>, usize) {
        if self.omitted > 0 {
            self.lines.push(diagnostic(
                folder,
                "more-diagnostics",
                format!("{} more validation diagnostics omitted", self.omitted),
            ));
        }
        (self.lines, self.total)
    }
}

#[derive(Debug)]
struct FolderDocument {
    bytes: Arc<Vec<u8>>,
    display: String,
}

#[derive(Debug)]
pub struct FolderPaths {
    base_revision: ClientRevision,
    index: ReleaseIndex,
    documents: HashMap<String, FolderDocument>,
    rows: Vec<PathRow>,
    diagnostics: Vec<PathDiagnostic>,
    report: Option<Arc<str>>,
}

/// The default 289 bundle is allocation-free. Prepared snapshots also carry
/// process-shared revision-specific bundles with static document bytes.
#[derive(Clone, Debug, Default)]
pub enum PathRegistry {
    #[default]
    Bundled,
    /// A prepared registry, from a folder or another revision's shared bundle.
    Folder(Arc<FolderPaths>),
}

impl std::ops::Deref for PathRegistry {
    type Target = ReleaseIndex;
    fn deref(&self) -> &Self::Target {
        self.index()
    }
}

pub static BUNDLED_INDEX: LazyLock<ReleaseIndex> =
    LazyLock::new(|| serde_json::from_str(compile::INDEX_JSON).expect("bundled Path index"));

static BUNDLED_377_INDEX: LazyLock<ReleaseIndex> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../paths/377/index.json"))
        .expect("bundled revision-377 Path index")
});

pub(super) fn bundled_index_for(revision: ClientRevision) -> &'static ReleaseIndex {
    match revision {
        ClientRevision::R377 => &BUNDLED_377_INDEX,
        ClientRevision::R274 | ClientRevision::R289 => &BUNDLED_INDEX,
    }
}

fn bundled_row(entry: &ReleasePath) -> PathRow {
    bundled_row_for(ClientRevision::R289, entry)
}

fn bundled_row_for(revision: ClientRevision, entry: &ReleasePath) -> PathRow {
    let display = entry.name.clone().unwrap_or_else(|| {
        let document: PathDocument = serde_json::from_slice(
            bundled_path_for(revision, &entry.id).expect("bundled roster document"),
        )
        .expect("bundled Path document");
        document.display_name
    });
    let mut label = entry
        .unavailable
        .as_ref()
        .map_or_else(|| display.clone(), |reason| format!("{display} — {reason}"));
    if entry.status == Some(ReleasePathStatus::Draft) {
        label.push_str(" [draft]");
    }
    PathRow {
        id: entry.id.clone(),
        label,
        unavailable: entry.unavailable.clone(),
        source: PathSource::Bundled,
        status: entry.status,
    }
}

fn bundled_rows() -> &'static [PathRow] {
    static ROWS: LazyLock<Vec<PathRow>> =
        LazyLock::new(|| BUNDLED_INDEX.paths.iter().map(bundled_row).collect());
    &ROWS
}

#[derive(Default)]
struct State {
    source: FolderSource,
    snapshot: PathRegistry,
}
static STATE: Mutex<State> = Mutex::new(State {
    source: FolderSource {
        enabled: false,
        folder: PathBuf::new(),
    },
    snapshot: PathRegistry::Bundled,
});
static REGISTRY_REVISION: AtomicU64 = AtomicU64::new(0);

pub fn set_source(source: FolderSource) {
    let mut state = STATE.lock().unwrap_or_else(|error| error.into_inner());
    if state.source != source {
        state.source = source;
        state.snapshot = PathRegistry::Bundled;
        advance_revision();
    }
}

/// Version of the published registry and its source settings.
/// Consumers can poll this without cloning the active snapshot.
pub fn revision() -> u64 {
    REGISTRY_REVISION.load(Ordering::Acquire)
}

fn advance_revision() {
    REGISTRY_REVISION.fetch_add(1, Ordering::Release);
}
pub fn source() -> FolderSource {
    STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .source
        .clone()
}

/// Capture the setting a worker will prepare. A disabled folder needs no
/// path clone; publication still rejects a later enable or source change.
pub fn source_for_preparation() -> FolderSource {
    let state = STATE.lock().unwrap_or_else(|error| error.into_inner());
    if state.source.enabled {
        state.source.clone()
    } else {
        FolderSource::default()
    }
}

pub fn snapshot() -> PathRegistry {
    STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .snapshot
        .clone()
}

/// Capture the active snapshot and its version under the same registry lock.
pub fn snapshot_with_revision() -> (PathRegistry, u64) {
    let state = STATE.lock().unwrap_or_else(|error| error.into_inner());
    (
        state.snapshot.clone(),
        REGISTRY_REVISION.load(Ordering::Acquire),
    )
}

/// A prepared Path snapshot holds no registry lock and publishes nothing.
/// Its exact source is checked again when the current WorkAdmission ticket
/// consumes the result; a stale/cancelled worker cannot replace the registry.
pub struct PreparedRegistry {
    source: FolderSource,
    registry: PathRegistry,
}

impl PreparedRegistry {
    pub fn registry(&self) -> &PathRegistry {
        &self.registry
    }
}

/// Publish only the exact current, successfully consumed worker ticket and
/// only while the source is still the source that was prepared.
pub fn commit_snapshot(
    prepared: PreparedRegistry,
    completed: WorkIdentity,
    current: WorkIdentity,
) -> Result<PathRegistry, CompileError> {
    if completed != current {
        return Err(CompileError::code("stale-preparation")
            .with_detail("Path preparation no longer belongs to the current reload"));
    }
    commit_prepared(prepared)
}

fn commit_prepared(prepared: PreparedRegistry) -> Result<PathRegistry, CompileError> {
    let PreparedRegistry { source, registry } = prepared;
    let mut state = STATE.lock().unwrap_or_else(|error| error.into_inner());
    if state.source != source && (source.enabled || state.source.enabled) {
        return Err(CompileError::code("stale-folder-source")
            .with_detail("Path folder setting changed during Reload; reload again"));
    }
    state.snapshot = registry.clone();
    advance_revision();
    drop(state);
    for diagnostic in registry.diagnostics() {
        api::host_log!(
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Warn,
            "Quester Path validation: {diagnostic}"
        );
    }
    Ok(registry)
}

/// Called for Reload and every Start. Disabled reads never clone the folder path.
pub fn reload(
    selected: &SelectedGameData,
    worker: &mut FamilyPreparation,
) -> Result<PathRegistry, CompileError> {
    reload_with_catalog(selected, None, None, worker)
}

pub(super) fn reload_with_catalog(
    selected: &SelectedGameData,
    provided: Option<&QuestCatalog>,
    zones: Option<ZoneTableView<'_>>,
    worker: &mut FamilyPreparation,
) -> Result<PathRegistry, CompileError> {
    let source = {
        let state = STATE.lock().unwrap_or_else(|error| error.into_inner());
        if !state.source.enabled {
            return Ok(bundled_for_revision(selected.revision()));
        }
        state.source.clone()
    };
    let mut preparation = if let Some(quests) = provided {
        RegistryPreparation::from_refs(source, selected, quests, zones)?
    } else {
        RegistryPreparation::from_refs_without_catalog(source, selected, zones)?
    };
    let prepared = loop {
        if let Some(prepared) = preparation.step(worker)? {
            break prepared;
        }
    };
    commit_prepared(prepared)
}

/// Owned bytes are shared with a run, never copied per bot.
#[derive(Clone)]
pub enum PathBytes {
    Bundled(&'static [u8]),
    Folder(Arc<Vec<u8>>),
}
impl AsRef<[u8]> for PathBytes {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Bundled(bytes) => bytes,
            Self::Folder(bytes) => bytes.as_slice(),
        }
    }
}

impl PathRegistry {
    pub fn index(&self) -> &ReleaseIndex {
        match self {
            Self::Bundled => &BUNDLED_INDEX,
            Self::Folder(folder) => &folder.index,
        }
    }
    pub fn rows(&self) -> &[PathRow] {
        match self {
            Self::Bundled => bundled_rows(),
            Self::Folder(folder) => &folder.rows,
        }
    }
    pub fn path_source(&self, id: &str) -> PathSource {
        match self {
            Self::Bundled => PathSource::Bundled,
            Self::Folder(folder) => {
                classify_source(folder.base_revision, id, &folder.index, &folder.documents)
            }
        }
    }
    pub fn bytes(&self, id: &str) -> Option<PathBytes> {
        if self
            .index()
            .paths
            .iter()
            .find(|row| row.id == id)?
            .unavailable
            .is_some()
        {
            return None;
        }
        if let Self::Folder(folder) = self {
            if let Some(document) = folder.documents.get(id) {
                return Some(PathBytes::Folder(Arc::clone(&document.bytes)));
            }
        }
        let revision = match self {
            Self::Bundled => ClientRevision::R289,
            Self::Folder(folder) => folder.base_revision,
        };
        bundled_path_for(revision, id).map(PathBytes::Bundled)
    }
    pub fn report(&self) -> Option<&Arc<str>> {
        match self {
            Self::Bundled => None,
            Self::Folder(folder) => folder.report.as_ref(),
        }
    }
    pub fn diagnostics(&self) -> &[PathDiagnostic] {
        match self {
            Self::Bundled => &[],
            Self::Folder(folder) => &folder.diagnostics,
        }
    }

    pub fn load<'a>(
        source: &FolderSource,
        selected: &'a SelectedGameData,
        quests: &'a QuestCatalog,
        worker: &mut FamilyPreparation,
        zones: Option<ZoneTableView<'a>>,
    ) -> Result<Self, CompileError> {
        let mut preparation =
            RegistryPreparation::from_refs(source.clone(), selected, quests, zones)?;
        loop {
            if let Some(prepared) = preparation.step(worker)? {
                return Ok(prepared.registry);
            }
        }
    }
}

fn classify_source(
    revision: ClientRevision,
    id: &str,
    index: &ReleaseIndex,
    documents: &HashMap<String, FolderDocument>,
) -> PathSource {
    if bundled_index_for(revision)
        .paths
        .iter()
        .any(|row| row.id == id)
    {
        if documents.contains_key(id) {
            PathSource::Folder
        } else {
            PathSource::Bundled
        }
    } else if index.paths.iter().any(|row| row.id == id) {
        PathSource::Draft
    } else {
        PathSource::Bundled
    }
}

pub fn digest_text(digest: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(64);
    for &byte in digest {
        text.push(HEX[usize::from(byte >> 4)] as char);
        text.push(HEX[usize::from(byte & 15)] as char);
    }
    text
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}
fn insert_candidate(
    candidates: &mut BTreeMap<String, PathBuf>,
    id: &str,
    path: PathBuf,
    omitted: &mut usize,
) {
    if candidates.contains_key(id) {
        return;
    }
    if candidates.len() < MAX_REGISTRY_ROWS {
        candidates.insert(id.to_owned(), path);
        return;
    }

    *omitted += 1;
    if candidates
        .last_key_value()
        .is_some_and(|(last_id, _)| id < last_id.as_str())
    {
        let last_id = candidates
            .last_key_value()
            .expect("the full candidate set has a last filename")
            .0
            .clone();
        candidates.remove(&last_id);
        candidates.insert(id.to_owned(), path);
    }
}
fn diagnostic(path: &Path, code: &'static str, detail: impl Into<Arc<str>>) -> PathDiagnostic {
    PathDiagnostic {
        file: path.to_owned(),
        error: CompileError::code(code).with_detail(detail),
    }
}
fn document_uses_gathering(document: &PathDocument) -> bool {
    document.roles.iter().any(role_uses_gathering)
        || document.quest.as_ref().is_some_and(quest_uses_gathering)
}

fn role_uses_gathering(role: &super::path::PathRoleDocument) -> bool {
    role.prelude
        .iter()
        .chain(role.sequences.iter().flat_map(|sequence| &sequence.steps))
        .chain(role.progress_reader.iter())
        .any(is_gather_step)
}

fn quest_uses_gathering(header: &super::path::QuestHeaderDocument) -> bool {
    header.acquire.values().flatten().any(is_gather_step)
}

fn is_gather_step(step: &super::path::StepDocument) -> bool {
    step.kind == "gather"
}
