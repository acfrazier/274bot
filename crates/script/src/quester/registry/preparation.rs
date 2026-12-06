//! Resumable folder-registry preparation. Each `step` performs one bounded
//! unit; the phase methods live in the `index` and `documents` submodules.

use super::*;
use RegistryPreparationPhase as Phase;

mod documents;
mod index;

/// The bounded unit that the next cooperative registry call will perform.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RegistryPreparationPhase {
    BuildQuestCatalog,
    CheckRevision,
    ScanFolder,
    ReadIndex,
    ParseIndex,
    MergeIndex,
    CollectCandidates,
    OrderCandidates,
    BuildBaseIndex,
    PrepareDocument,
    ReadDocument,
    ParseDocument,
    PrepareGatheringFamily,
    CompileDocument,
    BuildBaseRows,
    ReduceRows,
    BuildReport,
    Complete,
}

/// Observable bounded progress and raw document retention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegistryPreparationProgress {
    pub phase: RegistryPreparationPhase,
    pub completed_documents: usize,
    pub total_documents: Option<usize>,
    /// Successful folder-document bytes retained in the eventual snapshot.
    pub retained_document_bytes: usize,
    /// Bytes read for the current index or Path file, when one is in progress.
    pub pending_file_bytes: usize,
}

enum SelectedOwner<'a> {
    Borrowed(&'a SelectedGameData),
    Shared(Arc<SelectedGameData>),
}
impl SelectedOwner<'_> {
    fn get(&self) -> &SelectedGameData {
        match self {
            Self::Borrowed(value) => value,
            Self::Shared(value) => value,
        }
    }
}

enum QuestOwner<'a> {
    Borrowed(&'a QuestCatalog),
    Shared(Arc<QuestCatalog>),
    Deferred,
}
impl QuestOwner<'_> {
    fn get(&self) -> &QuestCatalog {
        match self {
            Self::Borrowed(value) => value,
            Self::Shared(value) => value,
            Self::Deferred => unreachable!("quest catalog is built before document compilation"),
        }
    }
}

struct PendingDocument {
    id: String,
    path: PathBuf,
    bundled: bool,
    draft: ReleasePath,
    authored_unavailable: Option<String>,
    reader: Option<BoundedRead>,
    bytes: Option<Arc<Vec<u8>>>,
    document: Option<PathDocument>,
    gathering: Option<Arc<GatherCatalog>>,
}

/// A resumable folder-registry reducer. The source and selected owners are
/// captured once; each call performs one scan, read, parse, compile, or
/// reduction unit and retains bounded state for the next call.
pub struct RegistryPreparation<'a> {
    source: FolderSource,
    base_revision: ClientRevision,
    selected: SelectedOwner<'a>,
    quests: QuestOwner<'a>,
    zones: Option<ZoneTableView<'a>>,
    nav: Option<NavLease>,
    phase: RegistryPreparationPhase,
    registry: Option<PathRegistry>,
    scan_started: bool,
    scanned_entries: usize,
    entries: Option<ReadDir>,
    candidates: BTreeMap<String, PathBuf>,
    omitted_candidates: usize,
    omitted_indexed: HashSet<String>,
    diagnostics: Diagnostics,
    final_diagnostics: Vec<PathDiagnostic>,
    diagnostic_count: usize,
    index_opened: bool,
    index_reader: Option<BoundedRead>,
    index_bytes: Option<Vec<u8>>,
    folder_index: Option<ReleaseIndex>,
    index_row_position: usize,
    candidate_ids: Vec<String>,
    candidate_copy_position: usize,
    candidate_position: usize,
    ordered: Vec<String>,
    total_documents: Option<usize>,
    document_position: usize,
    completed_documents: usize,
    index: Option<ReleaseIndex>,
    base_index_position: usize,
    documents: HashMap<String, FolderDocument>,
    base_row_position: usize,
    retained_document_bytes: usize,
    pending: Option<PendingDocument>,
    rows: Vec<PathRow>,
    row_position: usize,
    report: String,
    report_position: usize,
}

impl RegistryPreparation<'static> {
    /// Capture an explicit folder source and shared immutable input owners.
    pub fn from_source(
        source: FolderSource,
        selected: Arc<SelectedGameData>,
        quests: Arc<QuestCatalog>,
        nav: Option<NavLease>,
    ) -> Result<Self, CompileError> {
        Ok(Self::new(
            source,
            SelectedOwner::Shared(selected),
            QuestOwner::Shared(quests),
            None,
            nav,
        ))
    }

    /// Capture an explicit source, defer quest-catalog construction, and
    /// retain the optional nav lease for deferred work.
    pub fn from_source_without_catalog(
        source: FolderSource,
        selected: Arc<SelectedGameData>,
        nav: Option<NavLease>,
    ) -> Result<Self, CompileError> {
        Ok(Self::new(
            source,
            SelectedOwner::Shared(selected),
            QuestOwner::Deferred,
            None,
            nav,
        ))
    }

    /// Capture the process-current folder source once, before the first step.
    pub fn from_current_source(
        selected: Arc<SelectedGameData>,
        quests: Arc<QuestCatalog>,
    ) -> Result<Self, CompileError> {
        Self::from_source(source(), selected, quests, None)
    }

    /// Capture the process-current folder source and selected owner. No
    /// filesystem I/O or quest-catalog decoding occurs before `step`.
    pub fn from_current(selected: Arc<SelectedGameData>) -> Result<Self, CompileError> {
        Self::from_source_without_catalog(source(), selected, None)
    }
}

impl<'a> RegistryPreparation<'a> {
    pub(super) fn from_refs(
        source: FolderSource,
        selected: &'a SelectedGameData,
        quests: &'a QuestCatalog,
        zones: Option<ZoneTableView<'a>>,
    ) -> Result<Self, CompileError> {
        Ok(Self::new(
            source,
            SelectedOwner::Borrowed(selected),
            QuestOwner::Borrowed(quests),
            zones,
            None,
        ))
    }

    pub(super) fn from_refs_without_catalog(
        source: FolderSource,
        selected: &'a SelectedGameData,
        zones: Option<ZoneTableView<'a>>,
    ) -> Result<Self, CompileError> {
        Ok(Self::new(
            source,
            SelectedOwner::Borrowed(selected),
            QuestOwner::Deferred,
            zones,
            None,
        ))
    }

    fn new(
        source: FolderSource,
        selected: SelectedOwner<'a>,
        quests: QuestOwner<'a>,
        zones: Option<ZoneTableView<'a>>,
        nav: Option<NavLease>,
    ) -> Self {
        let source = if source.enabled {
            source
        } else {
            FolderSource::default()
        };
        let enabled = source.enabled;
        let base_revision = if selected.get().revision() == 377 {
            ClientRevision::R377
        } else {
            ClientRevision::R289
        };
        let registry = (!enabled).then(|| bundled_for_revision(selected.get().revision()));
        let phase = if !enabled {
            RegistryPreparationPhase::Complete
        } else if matches!(&quests, QuestOwner::Deferred) {
            RegistryPreparationPhase::BuildQuestCatalog
        } else {
            RegistryPreparationPhase::CheckRevision
        };
        Self {
            source,
            base_revision,
            selected,
            quests,
            zones,
            nav,
            phase,
            registry,
            scan_started: false,
            scanned_entries: 0,
            entries: None,
            candidates: BTreeMap::new(),
            omitted_candidates: 0,
            omitted_indexed: HashSet::new(),
            diagnostics: Diagnostics::default(),
            final_diagnostics: Vec::new(),
            diagnostic_count: 0,
            index_opened: false,
            index_reader: None,
            index_bytes: None,
            folder_index: None,
            index_row_position: 0,
            candidate_ids: Vec::new(),
            candidate_copy_position: 0,
            candidate_position: 0,
            ordered: Vec::new(),
            total_documents: None,
            document_position: 0,
            completed_documents: 0,
            index: None,
            documents: HashMap::new(),
            retained_document_bytes: 0,
            pending: None,
            base_index_position: 0,
            base_row_position: 0,
            rows: Vec::new(),
            row_position: 0,
            report: String::new(),
            report_position: 0,
        }
    }

    /// Report the next bounded unit before calling [`Self::step`].
    pub fn phase(&self) -> RegistryPreparationPhase {
        self.phase
    }

    /// Progress suitable for WorkAdmission progress publication.
    pub fn progress(&self) -> RegistryPreparationProgress {
        RegistryPreparationProgress {
            phase: self.phase,
            completed_documents: self.completed_documents,
            total_documents: self.total_documents,
            retained_document_bytes: self.retained_document_bytes,
            pending_file_bytes: self.pending_file_bytes(),
        }
    }

    /// The largest pending read, whether the index or the Path file in progress.
    fn pending_file_bytes(&self) -> usize {
        self.index_reader
            .as_ref()
            .map_or(0, BoundedRead::len)
            .max(self.index_bytes.as_ref().map_or(0, Vec::len))
            .max(
                self.pending
                    .as_ref()
                    .and_then(|pending| pending.reader.as_ref())
                    .map_or_else(|| self.pending_bytes_len(), BoundedRead::len),
            )
    }

    fn pending_bytes_len(&self) -> usize {
        self.pending
            .as_ref()
            .and_then(|pending| pending.bytes.as_ref())
            .map_or(0, |bytes| bytes.len())
    }

    /// Perform one bounded preparation unit. `Some` is the unpublished
    /// snapshot; the caller must still pass it through `commit_snapshot`.
    pub fn step(
        &mut self,
        worker: &mut FamilyPreparation,
    ) -> Result<Option<PreparedRegistry>, CompileError> {
        match self.phase {
            Phase::Complete => return self.take_prepared().map(Some),
            Phase::PrepareDocument
            | Phase::BuildBaseRows
            | Phase::ReadDocument
            | Phase::ParseDocument
            | Phase::PrepareGatheringFamily
            | Phase::CompileDocument
            | Phase::ReduceRows
            | Phase::BuildReport => self.step_document(worker)?,
            _ => self.step_index()?,
        }
        Ok(None)
    }

    fn build_quest_catalog(&mut self) -> Result<(), CompileError> {
        let quests = QuestCatalog::from_identity(self.selected.get().quest_identity())
            .map_err(|error| CompileError::code("quest-facts").with_detail(format!("{error:?}")))?;
        self.quests = QuestOwner::Shared(Arc::new(quests));
        self.phase = Phase::CheckRevision;
        Ok(())
    }

    fn check_revision(&mut self) -> Result<(), CompileError> {
        if !matches!(self.selected.get().revision(), 289 | 377) {
            return Err(CompileError::code("unsupported-revision")
                .with_detail("Folder Paths support revisions 289 and 377 only"));
        }
        self.phase = Phase::ScanFolder;
        Ok(())
    }

    fn scan_folder(&mut self) -> Result<(), CompileError> {
        if !self.scan_started {
            self.start_folder_scan();
            return Ok(());
        }
        let next = self.entries.as_mut().and_then(|entries| entries.next());
        if next.is_some() {
            if self.scanned_entries == MAX_FOLDER_ENTRIES {
                return Err(
                    CompileError::code("too-many-folder-entries").with_detail(format!(
                        "Folder contains more than {MAX_FOLDER_ENTRIES} entries"
                    )),
                );
            }
            self.scanned_entries += 1;
        }
        match next {
            Some(Ok(entry)) => self.consider_folder_entry(entry.path()),
            Some(Err(error)) => {
                let folder = self.source.folder.clone();
                self.diagnostics
                    .push(|| diagnostic(&folder, "read-folder", error.to_string()));
            }
            None => self.finish_scan(),
        }
        Ok(())
    }

    fn start_folder_scan(&mut self) {
        self.scan_started = true;
        match std::fs::read_dir(&self.source.folder) {
            Ok(entries) => self.entries = Some(entries),
            Err(error) => {
                let folder = self.source.folder.clone();
                self.diagnostics
                    .push(|| diagnostic(&folder, "read-folder", error.to_string()));
                self.finish_scan();
            }
        }
    }

    fn consider_folder_entry(&mut self, path: PathBuf) {
        if path.extension().is_none_or(|extension| extension != "json")
            || path.file_name().is_some_and(|name| name == "index.json")
        {
            return;
        }
        let Some(id) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_owned)
        else {
            self.diagnostics
                .push(|| diagnostic(&path, "invalid-filename", "Path filename must be UTF-8"));
            return;
        };
        if !valid_id(&id) {
            self.diagnostics.push(|| {
                diagnostic(
                    &path,
                    "invalid-filename",
                    "Use a quest id containing letters, digits, '-' or '_'",
                )
            });
            return;
        }
        insert_candidate(
            &mut self.candidates,
            &id,
            path,
            &mut self.omitted_candidates,
        );
    }

    fn finish_scan(&mut self) {
        self.entries = None;
        if self.omitted_candidates > 0 {
            let omitted = self.omitted_candidates;
            let folder = self.source.folder.clone();
            self.diagnostics.push(|| {
                diagnostic(
                    &folder,
                    "too-many-paths",
                    format!(
                        "{omitted} more filename-sorted Path files omitted after the 256-file cap"
                    ),
                )
            });
        }
        self.phase = RegistryPreparationPhase::ReadIndex;
    }

    fn push_index_diagnostic(&mut self, error: CompileError) {
        let path = self.source.folder.join("index.json");
        self.diagnostics
            .push(|| PathDiagnostic { file: path, error });
    }

    fn take_prepared(&mut self) -> Result<PreparedRegistry, CompileError> {
        let registry = self.registry.take().ok_or_else(|| {
            CompileError::code("preparation-complete")
                .with_detail("Path registry preparation was already consumed")
        })?;
        Ok(PreparedRegistry {
            source: self.source.clone(),
            registry,
        })
    }
}
