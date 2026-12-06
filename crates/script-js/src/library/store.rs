//! JS card library: picker cards, catalog apply, and prepare/commit.

use std::collections::HashMap;
#[path = "library/catalog.rs"]
mod catalog;

pub use catalog::{
    CatalogApplyReport, CatalogDiff, CatalogPreparationResult, CatalogPreparationSnapshot,
};

pub use catalog::{CatalogSnapshotError, CatalogWorkerError};

mod card_commit;
mod card_loading;
mod card_prepare;
mod card_task;
pub use card_prepare::*;
pub(crate) use card_task::*;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::library::js_cache::{default_js_cache_root, CacheMeta, CacheRole, CachedJs, JsCache};
use crate::library::prepare::{check_origin, CheckedLoad, CheckedOrigin};

use api::local_state::{
    CatalogueComponent, CatalogueReferenceError, CatalogueReferenceStore, FileCardReference,
    PendingCatalogueOp, StoreVersion,
};
use parking_lot::Mutex;

use crate::library::rs2b0t_registry::{
    absolute_clean, parse_registry_with_sources, script_file_path,
};
use script::card::{ScriptKind, ScriptSource, SettingDef};

use super::shape::{
    first_unloadable_for_card, first_unloadable_for_card_bounded, is_reserved,
    raw_content_fingerprint, raw_content_fingerprint_bounded, resolve_sibling_modules_bounded,
    FirstUnloadableWork, LoadShape, PreparationFingerprintWork, SiblingCompilationWork,
    UnloadReason, MAX_PREPARATION_RESULT_BYTES, MAX_PREPARATION_SIBLINGS,
    MAX_PREPARATION_SOURCE_BYTES, MAX_SOURCE_BYTES,
};

/// A loaded JS bot: picker name, origin path, checked load identity, origin
/// text, cached execution JS (SHA object), execution kind, provenance, and
/// content hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsCard {
    pub name: String,
    pub path: PathBuf,
    /// Shape and declared capabilities from static preparation.
    pub checked: CheckedLoad,
    pub origin: String,
    pub js: String,
    pub kind: ScriptKind,
    pub source: ScriptSource,
    pub sha256: String,
    pub description: String,
    pub category: String,
    pub tags: Vec<String>,
    pub settings_schema: Vec<SettingDef>,
    /// Why the card cannot Start. Only an unresolved import sets this.
    pub unloadable: Option<UnloadReason>,
}

/// Stage of a retained per-source load failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadStage {
    Read,
    ParseTranspile,
    ImportResolution,
    RuntimeLoad,
}

impl LoadStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::ParseTranspile => "parse/transpile",
            Self::ImportResolution => "import",
            Self::RuntimeLoad => "runtime-load",
        }
    }
}

/// One inspectable load/transpile/import/runtime-load failure.
/// Keyed by stable identity (path for files, register name for catalog).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadFailure {
    pub identity_key: String,
    pub name: String,
    pub path: PathBuf,
    pub stage: LoadStage,
    pub diagnostic: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub sibling: Option<String>,
    pub fingerprint: String,
}

impl LoadFailure {
    pub fn capture(
        source: ScriptSource,
        path: &Path,
        name: &str,
        diagnostic: &str,
        origin: Option<&str>,
    ) -> Self {
        let fingerprint = origin
            .map(|text| raw_content_fingerprint(path, text))
            .unwrap_or_default();
        Self::capture_with_fingerprint(source, path, name, diagnostic, fingerprint)
    }

    fn capture_bounded(
        source: ScriptSource,
        path: &Path,
        name: &str,
        diagnostic: &str,
        origin: &str,
        source_limit: usize,
    ) -> Self {
        let fingerprint =
            raw_content_fingerprint_bounded(path, origin, source_limit).unwrap_or_default();
        Self::capture_with_fingerprint(source, path, name, diagnostic, fingerprint)
    }

    fn capture_with_fingerprint(
        source: ScriptSource,
        path: &Path,
        name: &str,
        diagnostic: &str,
        fingerprint: String,
    ) -> Self {
        let (line, column) = extract_line_column(diagnostic);
        let sibling = extract_sibling(diagnostic);
        let stage = classify_stage(diagnostic, sibling.as_deref());
        Self {
            identity_key: script::identity::card_identity_key(source, path, name),
            name: name.to_string(),
            path: path.to_path_buf(),
            stage,
            diagnostic: diagnostic.to_string(),
            line,
            column,
            sibling,
            fingerprint,
        }
    }

    pub fn named_line(&self) -> String {
        let loc = match (self.line, self.column) {
            (Some(line), Some(column)) => format!(":{line}:{column}"),
            (Some(line), None) => format!(":{line}"),
            _ => String::new(),
        };
        let sibling = self
            .sibling
            .as_deref()
            .map(|s| format!(" sibling {s}"))
            .unwrap_or_default();
        format!(
            "{} ({}) {}{}{}: {}",
            self.name,
            self.path.display(),
            self.stage.as_str(),
            loc,
            sibling,
            self.diagnostic
        )
    }

    pub fn copyable_text(&self) -> String {
        let mut out = self.named_line();
        out.push_str(&format!("\nidentity: {}", self.identity_key));
        if !self.fingerprint.is_empty() {
            out.push_str(&format!("\nfingerprint: {}", self.fingerprint));
        }
        out
    }
}

/// Readable/copyable named list for panel and TUI.
pub fn format_load_failures<'a, I>(failures: I) -> String
where
    I: IntoIterator<Item = &'a LoadFailure>,
{
    failures
        .into_iter()
        .map(LoadFailure::named_line)
        .collect::<Vec<_>>()
        .join("\n")
}

impl JsCard {
    pub fn identity_id(&self) -> String {
        script::identity::card_identity_id(self.source, &self.path, &self.name)
    }

    pub fn identity_key(&self) -> String {
        script::identity::card_identity_key(self.source, &self.path, &self.name)
    }

    pub fn assignment(&self) -> vault::ScriptAssignment {
        script::identity::card_assignment(self.source, &self.path, &self.name)
    }

    /// The checked loader shape.
    pub fn shape(&self) -> LoadShape {
        self.checked.shape()
    }
}

/// One checked entry origin and its cached execution JavaScript.
struct CompiledEntry {
    origin: CheckedOrigin,
    cached: CachedJs,
}

impl CompiledEntry {
    fn checked(&self) -> CheckedLoad {
        self.origin.checked()
    }
}

/// Why an entry origin did not compile.
enum EntryRefusal {
    Origin(crate::library::prepare::OriginRefusal),
    Cache(String),
}
const _: () = assert!(std::mem::size_of::<EntryRefusal>() <= 112);

impl EntryRefusal {
    /// The text of the refusal, prefixed by the card name.
    fn message(&self, name: &str) -> String {
        match self {
            Self::Origin(crate::library::prepare::OriginRefusal::NotBotShape) => {
                format!("not a bot shape: {name}")
            }
            Self::Origin(other) => format!("{name}: {other}"),
            Self::Cache(error) => format!("{name}: {error}"),
        }
    }

    fn is_declaration(&self) -> bool {
        matches!(
            self,
            Self::Origin(crate::library::prepare::OriginRefusal::Declaration(_))
        )
    }
}

/// Check `origin` and fetch its entry-role execution JavaScript.
fn compile_entry(
    cache: &JsCache,
    path: &Path,
    origin: &str,
    source: ScriptSource,
) -> Result<CompiledEntry, EntryRefusal> {
    let checked = check_origin(path, origin).map_err(EntryRefusal::Origin)?;
    let cached = cache
        .get_or_compile(
            CacheRole::Entry,
            path,
            origin,
            checked.execution(origin),
            cache_meta(checked.checked(), source),
        )
        .map_err(EntryRefusal::Cache)?;
    Ok(CompiledEntry {
        origin: checked,
        cached,
    })
}

/// A File card's settings schema from the compat `SETTINGS` export.
fn file_settings_schema(origin: &str) -> Result<Vec<SettingDef>, String> {
    crate::library::rs2b0t_registry::try_settings_schema_from_source(origin)
}

#[derive(Clone)]
struct StoredFileCardReference {
    reference: FileCardReference,
    resolved: bool,
}

#[derive(Default)]
struct FileCardState {
    version: Option<StoreVersion>,
    references: Vec<StoredFileCardReference>,
    refusal: Option<String>,
}

/// Prepared in-memory file-card references ready for non-blocking persistence.
pub struct PlannedFileCardsSave {
    expected: StoreVersion,
    next: Vec<StoredFileCardReference>,
    rows: Arc<[FileCardReference]>,
}

/// Outcome of planning a non-blocking file-card save against hydrated state.
pub enum FileCardsSavePlan {
    /// File-card references are hydrated; submit this plan on the owner.
    Ready(PlannedFileCardsSave),
    /// File-card references have not been hydrated yet; submit a read first.
    NeedsHydration,
}

/// Clean and absolutize an operator-selected catalog root path.
pub fn canonical_catalog_root(root: &Path) -> Result<PathBuf, String> {
    absolute_clean(root).map_err(|e| format!("rs2b0t-path: {}: {e}", root.display()))
}

fn merge_file_card_references(
    stored_references: &[StoredFileCardReference],
    cards: &[JsCard],
) -> (Vec<StoredFileCardReference>, Arc<[FileCardReference]>) {
    let file_cards: Vec<&JsCard> = cards
        .iter()
        .filter(|card| card.source == ScriptSource::File)
        .collect();
    let mut matched = vec![false; file_cards.len()];
    let mut next = Vec::with_capacity(stored_references.len() + file_cards.len());
    for stored in stored_references {
        let matching = file_cards.iter().enumerate().find_map(|(index, card)| {
            (!matched[index] && script::identity::paths_match(&stored.reference.path, &card.path))
                .then_some(index)
        });
        if let Some(index) = matching {
            matched[index] = true;
            let card = file_cards[index];
            next.push(StoredFileCardReference {
                reference: FileCardReference {
                    name: card.name.clone(),
                    path: card.path.to_string_lossy().into_owned(),
                },
                resolved: true,
            });
        } else if !stored.resolved {
            next.push(stored.clone());
        }
    }
    for (index, card) in file_cards.iter().enumerate() {
        if !matched[index] {
            next.push(StoredFileCardReference {
                reference: FileCardReference {
                    name: card.name.clone(),
                    path: card.path.to_string_lossy().into_owned(),
                },
                resolved: true,
            });
        }
    }
    let rows: Arc<[FileCardReference]> = next
        .iter()
        .map(|stored| stored.reference.clone())
        .collect::<Vec<_>>()
        .into();
    (next, rows)
}

/// A stored entry path is restorable only when absolute (a relative one would
/// resolve against wherever the host happens to be started) and free of `..`.
fn restorable_path(stored: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(stored);
    if !path.is_absolute() {
        return Err("not an absolute path".into());
    }
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("the path contains `..`".into());
    }
    Ok(path)
}

enum StoredSource {
    Text(String),
    /// Missing or unreadable: dropped quietly, as before.
    Gone,
    Refused(String),
}

/// Reads a script source the store names. Symlinks are followed and the checks
/// apply to what they resolve to, on one open file ([`vault::read_regular_file`]):
/// a regular file within [`MAX_SOURCE_BYTES`] (a FIFO or device would hang the
/// read or never end). There is no permission check on purpose: sources live
/// wherever the operator keeps them, including filesystems that report every
/// file world-writable.
fn read_stored_source(path: &Path) -> StoredSource {
    match vault::read_regular_file(path, MAX_SOURCE_BYTES) {
        Ok(text) => StoredSource::Text(text),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            StoredSource::Refused(e.to_string())
        }
        Err(_) => StoredSource::Gone,
    }
}

/// The out-of-tree JS library: picker cards for loaded files and the
/// `$RS2B0T` catalog, with ordered file references stored by the host and
/// origin bytes cached under `cache`. Same `(source, name)` overwrites; only
/// WalkTo is reserved; non-bot shapes are rejected at Load.
pub struct JsLibrary {
    references: Arc<dyn CatalogueReferenceStore>,
    file_references: Mutex<FileCardState>,
    cache: JsCache,
    cards: Vec<JsCard>,
    /// Registry root used to re-resolve catalog-selected schema exports.
    catalog_root: Option<PathBuf>,
    /// Combined raw entry+sibling hashes keyed by identity, used to skip
    /// no-op reloads without transpiling.
    fingerprints: HashMap<String, String>,
    /// Retained per-identity load failures. One card's success does not
    /// clear another identity's record.
    failures: HashMap<String, LoadFailure>,
}

fn add_capacity(total: &mut usize, bytes: usize) -> Option<()> {
    *total = total.checked_add(bytes)?;
    Some(())
}

fn add_optional_capacity(total: &mut usize, value: Option<&String>) -> Option<()> {
    if let Some(value) = value {
        add_capacity(total, value.capacity())?;
    }
    Some(())
}

fn add_setting_bytes(total: &mut usize, setting: &SettingDef) -> Option<()> {
    add_capacity(total, setting.id.capacity())?;
    add_capacity(total, setting.ty.capacity())?;
    for value in [
        &setting.default,
        &setting.label,
        &setting.min,
        &setting.max,
        &setting.step,
        &setting.group,
        &setting.show_if,
        &setting.options_from,
        &setting.csv_toggle,
        &setting.help,
    ] {
        add_optional_capacity(total, value.as_ref())?;
    }
    for values in [&setting.options, &setting.option_labels] {
        add_capacity(
            total,
            values
                .capacity()
                .checked_mul(std::mem::size_of::<String>())?,
        )?;
        for value in values {
            add_capacity(total, value.capacity())?;
        }
    }
    if let Some(spec) = &setting.item_option_spec {
        add_capacity(
            total,
            spec.prefix
                .capacity()
                .checked_mul(std::mem::size_of::<String>())?,
        )?;
        for prefix in &spec.prefix {
            add_capacity(total, prefix.capacity())?;
        }
        add_capacity(
            total,
            spec.candidates
                .capacity()
                .checked_mul(std::mem::size_of::<script::card::ItemOptionCandidate>())?,
        )?;
        for candidate in &spec.candidates {
            add_capacity(total, candidate.key.capacity())?;
            add_optional_capacity(total, candidate.label.as_ref())?;
        }
    }
    Some(())
}

fn add_schema_bytes(total: &mut usize, schema: &[SettingDef], capacity: usize) -> Option<()> {
    add_capacity(
        total,
        capacity.checked_mul(std::mem::size_of::<SettingDef>())?,
    )?;
    for setting in schema {
        add_setting_bytes(total, setting)?;
    }
    Some(())
}

/// Candidate prepared while old library cards and isolates stay intact.
#[derive(Debug, Clone)]
pub struct PreparedCard {
    pub card: JsCard,
    pub siblings: Vec<(String, String)>,
    pub fingerprint: String,
}

fn shape_to_kind(shape: LoadShape) -> ScriptKind {
    match shape {
        LoadShape::CompatDefineBot | LoadShape::CompatClass | LoadShape::Reject => {
            ScriptKind::Compat
        }
    }
}

fn shape_label(shape: LoadShape) -> &'static str {
    match shape {
        LoadShape::CompatDefineBot => "CompatDefineBot",
        LoadShape::CompatClass => "CompatClass",
        LoadShape::Reject => "Reject",
    }
}

fn cache_meta(checked: CheckedLoad, source: ScriptSource) -> CacheMeta {
    CacheMeta {
        kind: shape_to_kind(checked.shape()),
        source,
        shape: Some(shape_label(checked.shape()).into()),
    }
}

fn missing_compat_api_export(source: ScriptSource, diagnostic: &str) -> Option<&str> {
    if source != ScriptSource::Catalog {
        return None;
    }
    let (_, diagnostic) = diagnostic.split_once("The requested module '")?;
    let (module, diagnostic) = diagnostic.split_once("' does not provide an export named '")?;
    let export = diagnostic.split_once('\'')?.0;
    if export.is_empty() || export == "default" || !is_compat_api_module(module) {
        return None;
    }
    Some(export)
}

fn is_compat_api_module(module: &str) -> bool {
    if module == "@rs2b0t/api" {
        return true;
    }
    let Some(path) = module
        .strip_prefix("./../../")
        .or_else(|| module.strip_prefix("../../"))
        .or_else(|| module.strip_prefix("#/bot/"))
        .or_else(|| module.strip_prefix("/rs2b0t/bot/"))
    else {
        return false;
    };
    let Some(path) = path.strip_prefix("api/") else {
        return false;
    };
    !path.is_empty()
        && path
            .split('/')
            .all(|component| !component.is_empty() && component != "." && component != "..")
}

fn classify_stage(diagnostic: &str, sibling: Option<&str>) -> LoadStage {
    let d = diagnostic.to_ascii_lowercase();
    if sibling.is_some()
        || d.contains("unloadable")
        || d.contains("sibling ")
        || d.contains("unresolvable")
    {
        return LoadStage::ImportResolution;
    }
    if d.contains("missing export")
        || d.contains("js engine")
        || d.contains("top-level")
        || d.contains("validate")
    {
        return LoadStage::RuntimeLoad;
    }
    if d.contains("no such file")
        || d.contains("unreadable")
        || d.contains("not utf-8")
        || d.contains("permission denied")
        || d.contains("os error")
        || d.contains("missing ")
    {
        return LoadStage::Read;
    }
    LoadStage::ParseTranspile
}

fn extract_line_column(diagnostic: &str) -> (Option<u32>, Option<u32>) {
    for token in
        diagnostic.split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')' | '[' | ']'))
    {
        let mut parts = token.rsplitn(3, ':');
        let col = parts.next();
        let line = parts.next();
        let rest = parts.next();
        if rest.is_none() {
            continue;
        }
        if let (Some(line), Some(col)) = (line, col) {
            if let (Ok(line), Ok(col)) = (line.parse::<u32>(), col.parse::<u32>()) {
                if line > 0 {
                    return (Some(line), Some(col));
                }
            }
        }
    }
    (None, None)
}

fn extract_sibling(diagnostic: &str) -> Option<String> {
    const MARK: &str = "unloadable import: ";
    let idx = diagnostic.find(MARK)?;
    let rest = diagnostic[idx + MARK.len()..].trim();
    if rest.is_empty() {
        None
    } else {
        Some(rest.to_string())
    }
}
