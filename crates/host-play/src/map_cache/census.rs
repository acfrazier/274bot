//! Bounded census of cache artifact roots for pruning and admission.

use crate::map_cache::error::MapCacheError;
use crate::map_cache::layout::{
    compare_revision_path, compare_root_id, parse_artifact_root_name, parse_keyed_control_name,
    parse_revision_name, read_root_identity, MapCacheRoot,
};
use crate::map_cache::lock::PublishLock;
use crate::map_cache::profile::ArtifactKind;
use crate::map_cache::prune::read_prune_marker;
use crate::map_cache::{
    MAX_ARTIFACT_ROOT_ENTRIES, MAX_CACHE_ARTIFACT_ROOTS, MAX_CACHE_SCAN_ENTRIES,
    MAX_CENSUS_NAME_BYTES, MAX_CENSUS_PATH_BYTES, PRUNE_MARKER_NAME,
};
use nav_planner::map::cache::ArtifactIdentity;
use nav_planner::map::identity::Digest;
use nav_planner::map::MapError;
use std::ffi::OsString;
use std::fs::{self};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ArtifactRootId {
    pub(in crate::map_cache) revision: u16,
    pub(in crate::map_cache) kind: ArtifactKind,
    pub(in crate::map_cache) key: Digest,
    pub(in crate::map_cache) partial: bool,
}

#[derive(Debug, Clone)]
pub(super) struct ArtifactRootSummary {
    pub(in crate::map_cache) id: ArtifactRootId,
    pub(in crate::map_cache) bytes: u64,
    pub(in crate::map_cache) entries: usize,
    pub(in crate::map_cache) lru: SystemTime,
    pub(in crate::map_cache) identity: Option<ArtifactIdentity>,
    pub(in crate::map_cache) fully_censused: bool,
    pub(in crate::map_cache) safe_to_prune: bool,
    /// Publication custody observed during this census. Pruning rechecks it.
    pub(in crate::map_cache) publication_busy: bool,
    pub(in crate::map_cache) marked_for_prune: bool,
    pub(in crate::map_cache) root_exists: bool,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct KindDirectoryEntry {
    pub(in crate::map_cache) id: ArtifactRootId,
    pub(in crate::map_cache) root_directory: bool,
    pub(in crate::map_cache) prune_marker: bool,
    pub(in crate::map_cache) lru: SystemTime,
    pub(in crate::map_cache) identity: Option<ArtifactIdentity>,
}

#[derive(Debug)]
pub(super) struct CacheCensusResult {
    pub(in crate::map_cache) generation: u64,
    pub(in crate::map_cache) bytes: u64,
    pub(in crate::map_cache) entries: u64,
    pub(in crate::map_cache) product_entries: u64,
    pub(in crate::map_cache) roots: Vec<ArtifactRootSummary>,
    pub(in crate::map_cache) overrun: Option<CacheCensusOverrun>,
    pub(in crate::map_cache) foreign_tree: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::map_cache) enum CacheCensusOverrun {
    RootSummaryCapacity,
    ArtifactRootEntries,
}

#[derive(Debug)]
pub(super) struct CensusDirectory {
    pub(in crate::map_cache) parent: Option<usize>,
    pub(in crate::map_cache) name: OsString,
}

#[derive(Debug)]
pub(in crate::map_cache) struct ArtifactTreeCursor {
    pub(in crate::map_cache) directories: Vec<CensusDirectory>,
    pub(in crate::map_cache) pending: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::map_cache) enum CacheCensusPhase {
    CacheRoot,
    Revision(usize),
    Kind(usize),
    Artifact(usize),
    Complete,
}

pub(super) struct CacheCensusCursor {
    pub(in crate::map_cache) root: MapCacheRoot,
    pub(in crate::map_cache) expected_generation: Option<u64>,
    pub(in crate::map_cache) phase: CacheCensusPhase,
    pub(in crate::map_cache) revisions: Vec<u16>,
    pub(in crate::map_cache) kind_directories: Vec<(u16, ArtifactKind)>,
    pub(in crate::map_cache) kind_entries: Vec<KindDirectoryEntry>,
    pub(in crate::map_cache) roots: Vec<ArtifactRootSummary>,
    pub(in crate::map_cache) tree: Option<ArtifactTreeCursor>,
    pub(in crate::map_cache) bytes: u64,
    pub(in crate::map_cache) entries: u64,
    pub(in crate::map_cache) product_entries: u64,
    pub(in crate::map_cache) overrun: Option<CacheCensusOverrun>,
    pub(in crate::map_cache) foreign_tree: bool,
}

#[derive(Debug, Clone, Copy)]
pub(in crate::map_cache) enum CensusEntryKind {
    Directory,
    File,
    Unsafe,
}

fn kind_directory_order(a: &(u16, ArtifactKind), b: &(u16, ArtifactKind)) -> std::cmp::Ordering {
    compare_revision_path(a.0, b.0).then_with(|| a.1.directory_name().cmp(b.1.directory_name()))
}

impl CacheCensusCursor {
    pub(in crate::map_cache) fn new(root: MapCacheRoot) -> Self {
        Self {
            root,
            expected_generation: None,
            phase: CacheCensusPhase::CacheRoot,
            revisions: Vec::with_capacity(MAX_CACHE_ARTIFACT_ROOTS),
            kind_directories: Vec::with_capacity(2 * MAX_CACHE_ARTIFACT_ROOTS),
            kind_entries: Vec::with_capacity(MAX_ARTIFACT_ROOT_ENTRIES),
            roots: Vec::with_capacity(MAX_CACHE_ARTIFACT_ROOTS),
            tree: None,
            bytes: 0,
            entries: 0,
            product_entries: 0,
            overrun: None,
            foreign_tree: false,
        }
    }

    pub(in crate::map_cache) fn reset(&mut self) {
        self.phase = CacheCensusPhase::CacheRoot;
        self.revisions.clear();
        self.kind_directories.clear();
        self.kind_entries.clear();
        self.roots.clear();
        self.tree = None;
        self.bytes = 0;
        self.entries = 0;
        self.product_entries = 0;
        self.overrun = None;
        self.foreign_tree = false;
    }

    pub(in crate::map_cache) fn advance(
        &mut self,
    ) -> Result<Option<CacheCensusResult>, MapCacheError> {
        let Some(capacity) = self.root.try_acquire_capacity()? else {
            return Ok(None);
        };
        let generation = capacity.generation();
        if self
            .expected_generation
            .is_some_and(|current| current != generation)
        {
            self.reset();
        }
        self.expected_generation = Some(generation);
        self.advance_locked()?;
        if self.phase != CacheCensusPhase::Complete {
            return Ok(None);
        }
        Ok(Some(CacheCensusResult {
            generation,
            bytes: self.bytes,
            entries: self.entries,
            product_entries: self.product_entries,
            roots: std::mem::take(&mut self.roots),
            overrun: self.overrun,
            foreign_tree: self.foreign_tree,
        }))
    }

    pub(in crate::map_cache) fn advance_locked(&mut self) -> Result<(), MapCacheError> {
        loop {
            match self.phase {
                CacheCensusPhase::CacheRoot => {
                    self.scan_cache_root()?;
                    self.phase = self.phase_after_revision(0);
                    return Ok(());
                }
                CacheCensusPhase::Revision(index) if index < self.revisions.len() => {
                    let revision = self.revisions[index];
                    self.scan_revision(revision)?;
                    self.phase = self.phase_after_revision(index + 1);
                    return Ok(());
                }
                CacheCensusPhase::Revision(_) => {
                    self.kind_directories.sort_by(kind_directory_order);
                    self.phase = CacheCensusPhase::Kind(0);
                }
                CacheCensusPhase::Kind(index)
                    if index < self.kind_directories.len() && self.overrun.is_none() =>
                {
                    let (revision, kind) = self.kind_directories[index];
                    self.scan_kind_directory(revision, kind)?;
                    self.phase = self.phase_after_kind(index);
                    return Ok(());
                }
                CacheCensusPhase::Kind(_) => {
                    self.phase = CacheCensusPhase::Artifact(0);
                }
                CacheCensusPhase::Artifact(index) if index < self.roots.len() => {
                    self.scan_artifact_root(index)?;
                    return Ok(());
                }
                CacheCensusPhase::Artifact(_) => {
                    self.phase = CacheCensusPhase::Complete;
                }
                CacheCensusPhase::Complete => return Ok(()),
            }
        }
    }

    fn phase_after_revision(&self, next: usize) -> CacheCensusPhase {
        if self.foreign_tree {
            CacheCensusPhase::Complete
        } else {
            CacheCensusPhase::Revision(next)
        }
    }

    fn phase_after_kind(&self, index: usize) -> CacheCensusPhase {
        if self.foreign_tree || self.overrun.is_some() {
            CacheCensusPhase::Artifact(0)
        } else {
            CacheCensusPhase::Kind(index + 1)
        }
    }

    pub(in crate::map_cache) fn observe_global(
        &mut self,
        metadata: &fs::Metadata,
    ) -> Result<CensusEntryKind, MapCacheError> {
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            self.foreign_tree = true;
            return Ok(CensusEntryKind::Unsafe);
        }
        if metadata.is_dir() {
            self.entries =
                self.entries
                    .checked_add(1)
                    .ok_or(MapCacheError::Map(MapError::Limit(
                        "map-cache census entries",
                    )))?;
            Ok(CensusEntryKind::Directory)
        } else if metadata.is_file() {
            self.entries =
                self.entries
                    .checked_add(1)
                    .ok_or(MapCacheError::Map(MapError::Limit(
                        "map-cache census entries",
                    )))?;
            self.bytes = self
                .bytes
                .checked_add(metadata.len())
                .ok_or(MapCacheError::Map(MapError::Limit(
                    "map-cache census bytes",
                )))?;
            Ok(CensusEntryKind::File)
        } else {
            self.foreign_tree = true;
            Ok(CensusEntryKind::Unsafe)
        }
    }

    pub(in crate::map_cache) fn scan_cache_root(&mut self) -> Result<(), MapCacheError> {
        let metadata = fs::symlink_metadata(self.root.path())?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(MapCacheError::Map(MapError::Path));
        }
        self.entries = 1;
        let mut scanned = 0usize;
        for entry in fs::read_dir(self.root.path())? {
            scanned += 1;
            if scanned > MAX_ARTIFACT_ROOT_ENTRIES {
                self.overrun = Some(CacheCensusOverrun::RootSummaryCapacity);
                break;
            }
            let entry = entry?;
            let name = entry.file_name();
            let metadata = fs::symlink_metadata(entry.path())?;
            match self.observe_global(&metadata)? {
                CensusEntryKind::Directory => {
                    if let Some(revision) = parse_revision_name(&name) {
                        if !matches!(revision, 274 | 289 | 377)
                            || self.revisions.len() == MAX_CACHE_ARTIFACT_ROOTS
                        {
                            self.foreign_tree = true;
                            break;
                        }
                        self.revisions.push(revision);
                    } else {
                        self.foreign_tree = true;
                        break;
                    }
                }
                CensusEntryKind::File => {}
                CensusEntryKind::Unsafe => break,
            }
        }
        self.revisions.sort_by(|a, b| compare_revision_path(*a, *b));
        Ok(())
    }

    pub(in crate::map_cache) fn scan_revision(
        &mut self,
        revision: u16,
    ) -> Result<(), MapCacheError> {
        let mut scanned = 0usize;
        for entry in fs::read_dir(self.root.revision_dir(revision))? {
            scanned += 1;
            if scanned > MAX_ARTIFACT_ROOT_ENTRIES {
                self.overrun = Some(CacheCensusOverrun::RootSummaryCapacity);
                break;
            }
            let entry = entry?;
            let name = entry.file_name();
            let metadata = fs::symlink_metadata(entry.path())?;
            match self.observe_global(&metadata)? {
                CensusEntryKind::Directory => match name.to_str() {
                    Some("catalogues") => {
                        self.kind_directories
                            .push((revision, ArtifactKind::Catalogue));
                    }
                    Some("images") => {
                        self.kind_directories.push((revision, ArtifactKind::Images));
                    }
                    _ => {
                        self.foreign_tree = true;
                        break;
                    }
                },
                CensusEntryKind::File => {}
                CensusEntryKind::Unsafe => break,
            }
        }
        Ok(())
    }

    pub(in crate::map_cache) fn scan_kind_directory(
        &mut self,
        revision: u16,
        kind: ArtifactKind,
    ) -> Result<(), MapCacheError> {
        self.kind_entries.clear();
        self.collect_kind_entries(revision, kind)?;
        self.group_kind_entries()
    }

    fn collect_kind_entries(
        &mut self,
        revision: u16,
        kind: ArtifactKind,
    ) -> Result<(), MapCacheError> {
        let mut scanned = 0usize;
        for entry in fs::read_dir(self.root.kind_dir(revision, kind))? {
            scanned += 1;
            if scanned > MAX_ARTIFACT_ROOT_ENTRIES {
                self.overrun = Some(CacheCensusOverrun::RootSummaryCapacity);
                break;
            }
            if !self.observe_kind_entry(revision, kind, entry?)? {
                break;
            }
        }
        Ok(())
    }

    fn observe_kind_entry(
        &mut self,
        revision: u16,
        kind: ArtifactKind,
        entry: fs::DirEntry,
    ) -> Result<bool, MapCacheError> {
        let name = entry.file_name();
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        Ok(match self.observe_global(&metadata)? {
            CensusEntryKind::Directory => {
                self.record_root_directory(revision, kind, &name, &metadata)
            }
            CensusEntryKind::File => {
                self.record_control_file(revision, kind, &name, &path, &metadata)?
            }
            CensusEntryKind::Unsafe => false,
        })
    }

    fn record_root_directory(
        &mut self,
        revision: u16,
        kind: ArtifactKind,
        name: &std::ffi::OsStr,
        metadata: &fs::Metadata,
    ) -> bool {
        let Some(id) = parse_artifact_root_name(name, revision, kind) else {
            self.foreign_tree = true;
            return false;
        };
        if self.kind_entries.len() == MAX_ARTIFACT_ROOT_ENTRIES {
            self.overrun = Some(CacheCensusOverrun::RootSummaryCapacity);
            return false;
        }
        self.kind_entries.push(KindDirectoryEntry {
            id,
            root_directory: true,
            prune_marker: false,
            lru: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            identity: None,
        });
        true
    }

    fn record_control_file(
        &mut self,
        revision: u16,
        kind: ArtifactKind,
        name: &std::ffi::OsStr,
        path: &Path,
        metadata: &fs::Metadata,
    ) -> Result<bool, MapCacheError> {
        let Some(key) = parse_keyed_control_name(name, PRUNE_MARKER_NAME) else {
            // Foreign regular files are charged but never deleted.
            return Ok(true);
        };
        let Some((id, identity)) = read_prune_marker(path, revision, kind, key)? else {
            self.foreign_tree = true;
            return Ok(false);
        };
        if self.kind_entries.len() == MAX_ARTIFACT_ROOT_ENTRIES {
            self.overrun = Some(CacheCensusOverrun::RootSummaryCapacity);
            return Ok(false);
        }
        self.kind_entries.push(KindDirectoryEntry {
            id,
            root_directory: false,
            prune_marker: true,
            lru: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            identity: Some(identity),
        });
        Ok(true)
    }

    fn group_kind_entries(&mut self) -> Result<(), MapCacheError> {
        self.kind_entries
            .sort_by(|a, b| compare_root_id(a.id, b.id));
        let mut index = 0;
        while index < self.kind_entries.len() {
            let id = self.kind_entries[index].id;
            let mut end = index + 1;
            while end < self.kind_entries.len() && self.kind_entries[end].id == id {
                end += 1;
            }
            if self.roots.len() == MAX_CACHE_ARTIFACT_ROOTS {
                self.overrun = Some(CacheCensusOverrun::RootSummaryCapacity);
                break;
            }
            let group = &self.kind_entries[index..end];
            let root_entry = group.iter().find(|entry| entry.root_directory);
            let marker_entry = group.iter().find(|entry| entry.prune_marker);
            let root_exists = root_entry.is_some();
            let lru = root_entry
                .or(marker_entry)
                .map_or(SystemTime::UNIX_EPOCH, |entry| entry.lru);
            self.roots.push(ArtifactRootSummary {
                id,
                bytes: 0,
                entries: usize::from(root_exists),
                lru,
                identity: marker_entry.and_then(|entry| entry.identity),
                fully_censused: false,
                safe_to_prune: marker_entry.is_some(),
                publication_busy: false,
                marked_for_prune: marker_entry.is_some(),
                root_exists,
            });
            if root_exists {
                self.product_entries =
                    self.product_entries
                        .checked_add(1)
                        .ok_or(MapCacheError::Map(MapError::Limit(
                            "map-cache census entries",
                        )))?;
            }
            index = end;
        }
        Ok(())
    }

    pub(in crate::map_cache) fn scan_artifact_root(
        &mut self,
        root_index: usize,
    ) -> Result<(), MapCacheError> {
        if self.tree.is_none() && !self.start_artifact_tree(root_index)? {
            return Ok(());
        }
        let mut tree = self.tree.take().expect("artifact tree initialized");
        let Some(directory) = tree.pending.pop() else {
            self.roots[root_index].fully_censused = true;
            self.phase = CacheCensusPhase::Artifact(root_index + 1);
            return Ok(());
        };
        let root_id = self.roots[root_index].id;
        let root_path = self.root.artifact_root_path(root_id);
        let directory_path = census_directory_path(&root_path, &tree.directories, directory)?;
        self.scan_artifact_directory(root_index, &mut tree, directory, &directory_path)?;
        if self.overrun.is_some() || self.foreign_tree {
            self.phase = CacheCensusPhase::Complete;
        } else if tree.pending.is_empty() {
            self.roots[root_index].fully_censused = true;
            self.phase = CacheCensusPhase::Artifact(root_index + 1);
        } else {
            self.tree = Some(tree);
        }
        Ok(())
    }

    fn start_artifact_tree(&mut self, root_index: usize) -> Result<bool, MapCacheError> {
        let (id, root_exists, marked_for_prune) = {
            let summary = &self.roots[root_index];
            (summary.id, summary.root_exists, summary.marked_for_prune)
        };
        if !root_exists {
            self.roots[root_index].fully_censused = true;
            self.phase = CacheCensusPhase::Artifact(root_index + 1);
            return Ok(false);
        }
        let path = self.root.artifact_root_path(id);
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            self.roots[root_index].safe_to_prune = false;
            self.foreign_tree = true;
            self.phase = CacheCensusPhase::Complete;
            return Ok(false);
        }
        if !marked_for_prune {
            match read_root_identity(&path, id) {
                Ok(identity) => {
                    let summary = &mut self.roots[root_index];
                    summary.identity = identity;
                    summary.safe_to_prune = summary.identity.is_some();
                }
                Err(MapCacheError::Map(MapError::Path)) => {
                    self.roots[root_index].safe_to_prune = false;
                }
                Err(error) => return Err(error),
            }
        }
        if self.roots[root_index].safe_to_prune {
            let lock_path = self.root.lock_path(id.revision, id.kind, id.key);
            self.roots[root_index].publication_busy = PublishLock::is_busy(&lock_path)?;
        }
        let mut directories = Vec::with_capacity(MAX_ARTIFACT_ROOT_ENTRIES);
        directories.push(CensusDirectory {
            parent: None,
            name: OsString::new(),
        });
        let mut pending = Vec::with_capacity(MAX_ARTIFACT_ROOT_ENTRIES);
        pending.push(0);
        self.tree = Some(ArtifactTreeCursor {
            directories,
            pending,
        });
        Ok(true)
    }

    fn scan_artifact_directory(
        &mut self,
        root_index: usize,
        tree: &mut ArtifactTreeCursor,
        directory: usize,
        directory_path: &Path,
    ) -> Result<(), MapCacheError> {
        for entry in fs::read_dir(directory_path)? {
            if !self.observe_artifact_entry(root_index, tree, directory, entry?)? {
                break;
            }
        }
        Ok(())
    }

    fn observe_artifact_entry(
        &mut self,
        root_index: usize,
        tree: &mut ArtifactTreeCursor,
        directory: usize,
        entry: fs::DirEntry,
    ) -> Result<bool, MapCacheError> {
        let metadata = fs::symlink_metadata(entry.path())?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            self.roots[root_index].safe_to_prune = false;
            self.add_product_entry(root_index, 0, false)?;
            return Ok(self.overrun.is_none());
        }
        if metadata.is_dir() {
            self.add_product_entry(root_index, 0, false)?;
            if self.overrun.is_some() {
                return Ok(false);
            }
            let name = entry.file_name();
            if name.len() > MAX_CENSUS_NAME_BYTES
                || tree.directories.len() == MAX_ARTIFACT_ROOT_ENTRIES
            {
                self.roots[root_index].safe_to_prune = false;
                self.foreign_tree = true;
                self.overrun = Some(CacheCensusOverrun::ArtifactRootEntries);
                return Ok(false);
            }
            let child = tree.directories.len();
            tree.directories.push(CensusDirectory {
                parent: Some(directory),
                name,
            });
            tree.pending.push(child);
            return Ok(true);
        }
        if metadata.is_file() {
            self.add_product_entry(root_index, metadata.len(), true)?;
            return Ok(self.overrun.is_none());
        }
        self.roots[root_index].safe_to_prune = false;
        self.foreign_tree = true;
        Ok(false)
    }

    pub(in crate::map_cache) fn add_product_entry(
        &mut self,
        root_index: usize,
        bytes: u64,
        regular_file: bool,
    ) -> Result<(), MapCacheError> {
        self.entries = self
            .entries
            .checked_add(1)
            .ok_or(MapCacheError::Map(MapError::Limit(
                "map-cache census entries",
            )))?;
        self.product_entries = self
            .product_entries
            .checked_add(1)
            .ok_or(MapCacheError::Map(MapError::Limit(
                "map-cache census entries",
            )))?;
        let summary = &mut self.roots[root_index];
        summary.entries =
            summary
                .entries
                .checked_add(1)
                .ok_or(MapCacheError::Map(MapError::Limit(
                    "map-cache census entries",
                )))?;
        if regular_file {
            self.bytes =
                self.bytes
                    .checked_add(bytes)
                    .ok_or(MapCacheError::Map(MapError::Limit(
                        "map-cache census bytes",
                    )))?;
            summary.bytes =
                summary
                    .bytes
                    .checked_add(bytes)
                    .ok_or(MapCacheError::Map(MapError::Limit(
                        "map-cache census bytes",
                    )))?;
        }
        if summary.entries > MAX_ARTIFACT_ROOT_ENTRIES
            || self.product_entries > MAX_CACHE_SCAN_ENTRIES
        {
            self.overrun = Some(CacheCensusOverrun::ArtifactRootEntries);
        }
        Ok(())
    }
}

pub(super) fn census_directory_path(
    root: &Path,
    directories: &[CensusDirectory],
    mut index: usize,
) -> Result<PathBuf, MapCacheError> {
    let mut components = Vec::with_capacity(directories.len().min(MAX_ARTIFACT_ROOT_ENTRIES));
    while let Some(parent) = directories[index].parent {
        components.push(index);
        index = parent;
    }
    let mut path = root.to_path_buf();
    for component in components.into_iter().rev() {
        path.push(&directories[component].name);
        if path.as_os_str().len() > MAX_CENSUS_PATH_BYTES {
            return Err(MapCacheError::Map(MapError::Limit(
                "map-cache census path bytes",
            )));
        }
    }
    Ok(path)
}
