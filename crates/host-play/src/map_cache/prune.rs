//! Bounded pruning of unused cache artifact roots.

use crate::map_cache::census::{
    census_directory_path, ArtifactRootId, ArtifactRootSummary, CensusDirectory,
};
use crate::map_cache::error::MapCacheError;
use crate::map_cache::layout::{read_root_identity, root_metadata_matches, MapCacheRoot};
use crate::map_cache::lock::{CapacityLock, PublishLock};
use crate::map_cache::profile::ArtifactKind;
use crate::map_cache::storage::{atomic_write, read_bounded, sync_directory};
use crate::map_cache::{MAX_ARTIFACT_ROOT_ENTRIES, MAX_CENSUS_NAME_BYTES};
use nav_planner::map::cache::ArtifactIdentity;
use nav_planner::map::identity::Digest;
use nav_planner::map::MapError;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs::{self};
use std::io::{self};
use std::path::Path;

pub(in crate::map_cache) const PRUNE_MARKER_SCHEMA: u16 = 1;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::map_cache) struct PruneMarker {
    pub(in crate::map_cache) schema: u16,
    pub(in crate::map_cache) identity: ArtifactIdentity,
    pub(in crate::map_cache) partial: bool,
}

pub(super) fn read_prune_marker(
    path: &Path,
    revision: u16,
    kind: ArtifactKind,
    key: Digest,
) -> Result<Option<(ArtifactRootId, ArtifactIdentity)>, MapCacheError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() > 256 {
        return Err(MapCacheError::Map(MapError::Path));
    }
    let bytes = read_bounded(path, 256)?;
    let marker: PruneMarker =
        serde_json::from_slice(&bytes).map_err(|_| MapCacheError::Map(MapError::Path))?;
    let id = ArtifactRootId {
        revision,
        kind,
        key,
        partial: marker.partial,
    };
    if marker.schema != PRUNE_MARKER_SCHEMA || !root_metadata_matches(marker.identity, id) {
        return Err(MapCacheError::Map(MapError::Path));
    }
    Ok(Some((id, marker.identity)))
}

#[derive(Debug)]
pub(in crate::map_cache) struct PruneTreeCursor {
    pub(in crate::map_cache) directories: Vec<CensusDirectory>,
    pub(in crate::map_cache) pending: Vec<usize>,
    pub(in crate::map_cache) postorder: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PruneAdvance {
    Pending,
    Complete,
    Stale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::map_cache) enum PrunePhase {
    Marker,
    Scan,
    RemoveDirectories,
    Finish,
    Complete,
}

pub(super) struct PruneCursor {
    pub(in crate::map_cache) root: MapCacheRoot,
    pub(in crate::map_cache) id: ArtifactRootId,
    pub(in crate::map_cache) identity: ArtifactIdentity,
    pub(in crate::map_cache) expected_generation: u64,
    pub(in crate::map_cache) marker_created: bool,
    pub(in crate::map_cache) phase: PrunePhase,
    pub(in crate::map_cache) tree: Option<PruneTreeCursor>,
    pub(in crate::map_cache) visited_entries: usize,
}

impl PruneCursor {
    pub(in crate::map_cache) fn new(
        root: MapCacheRoot,
        summary: &ArtifactRootSummary,
        generation: u64,
    ) -> Result<Self, MapCacheError> {
        if !summary.fully_censused
            || !summary.safe_to_prune
            || summary.identity.is_none()
            || summary.entries > MAX_ARTIFACT_ROOT_ENTRIES
        {
            return Err(MapCacheError::Map(MapError::Path));
        }
        Ok(Self {
            root,
            id: summary.id,
            identity: summary.identity.ok_or(MapCacheError::Map(MapError::Path))?,
            expected_generation: generation,
            marker_created: summary.marked_for_prune,
            phase: PrunePhase::Marker,
            tree: None,
            visited_entries: 0,
        })
    }

    pub(in crate::map_cache) fn reset_tree(&mut self) {
        self.tree = None;
        self.visited_entries = 1;
        self.phase = PrunePhase::Scan;
    }

    pub(in crate::map_cache) fn advance(&mut self) -> Result<PruneAdvance, MapCacheError> {
        if self.phase == PrunePhase::Complete {
            return Ok(PruneAdvance::Complete);
        }
        let Some(mut capacity) = self.root.try_acquire_capacity()? else {
            return Ok(PruneAdvance::Pending);
        };
        let generation = capacity.generation();
        if generation != self.expected_generation {
            if !self.marker_created {
                return Ok(PruneAdvance::Stale);
            }
            self.expected_generation = generation;
            self.reset_tree();
        }
        let lock_path = self
            .root
            .lock_path(self.id.revision, self.id.kind, self.id.key);
        let Some(_key_lock) = PublishLock::try_acquire(&lock_path)? else {
            // A new ready owner can arrive after the census. Recheck all
            // candidates instead of waiting on that owner's lifetime.
            return Ok(if self.marker_created {
                PruneAdvance::Pending
            } else {
                PruneAdvance::Stale
            });
        };
        let marker_path = self.root.prune_marker_path(self.id);
        if let Some(advance) = self.ensure_prune_marker(&mut capacity, &marker_path)? {
            return Ok(advance);
        }
        self.advance_phase(&mut capacity)
    }

    /// Confirms the prune marker or creates it; `Some` ends this advance.
    fn ensure_prune_marker(
        &mut self,
        capacity: &mut CapacityLock,
        marker_path: &Path,
    ) -> Result<Option<PruneAdvance>, MapCacheError> {
        match read_prune_marker(marker_path, self.id.revision, self.id.kind, self.id.key)? {
            Some((id, identity)) if id == self.id && identity == self.identity => {
                self.marker_created = true;
                Ok(None)
            }
            Some(_) => Err(MapCacheError::Map(MapError::Path)),
            None if self.marker_created => Ok(Some(PruneAdvance::Stale)),
            None => self.create_prune_marker(capacity, marker_path).map(Some),
        }
    }

    fn create_prune_marker(
        &mut self,
        capacity: &mut CapacityLock,
        marker_path: &Path,
    ) -> Result<PruneAdvance, MapCacheError> {
        let root_path = self.root.artifact_root_path(self.id);
        let metadata = match fs::symlink_metadata(&root_path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(PruneAdvance::Stale)
            }
            Err(error) => return Err(error.into()),
        };
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(MapCacheError::Map(MapError::Path));
        }
        if read_root_identity(&root_path, self.id)? != Some(self.identity) {
            return Err(MapCacheError::Map(MapError::Path));
        }
        let bytes = self.encode_prune_marker()?;
        self.expected_generation = capacity.bump()?;
        atomic_write(marker_path, &bytes)?;
        self.marker_created = true;
        self.phase = PrunePhase::Scan;
        Ok(PruneAdvance::Pending)
    }

    fn encode_prune_marker(&self) -> Result<Vec<u8>, MapCacheError> {
        let bytes = serde_json::to_vec(&PruneMarker {
            schema: PRUNE_MARKER_SCHEMA,
            identity: self.identity,
            partial: self.id.partial,
        })
        .map_err(MapError::Schema)?;
        if bytes.len() > 256 {
            return Err(MapCacheError::Map(MapError::Limit(
                "map-cache prune marker",
            )));
        }
        Ok(bytes)
    }

    fn advance_phase(
        &mut self,
        capacity: &mut CapacityLock,
    ) -> Result<PruneAdvance, MapCacheError> {
        match self.phase {
            PrunePhase::Marker => {
                self.phase = PrunePhase::Scan;
                Ok(PruneAdvance::Pending)
            }
            PrunePhase::Scan => self.scan_one_directory(capacity),
            PrunePhase::RemoveDirectories => self.remove_one_directory(capacity),
            PrunePhase::Finish => self.remove_marker(capacity),
            PrunePhase::Complete => Ok(PruneAdvance::Complete),
        }
    }

    pub(in crate::map_cache) fn scan_one_directory(
        &mut self,
        capacity: &mut CapacityLock,
    ) -> Result<PruneAdvance, MapCacheError> {
        let root_path = self.root.artifact_root_path(self.id);
        let root_metadata = match fs::symlink_metadata(&root_path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.phase = PrunePhase::Finish;
                return Ok(PruneAdvance::Pending);
            }
            Err(error) => return Err(error.into()),
        };
        if root_metadata.file_type().is_symlink() || !root_metadata.is_dir() {
            return Err(MapCacheError::Map(MapError::Path));
        }
        if self.tree.is_none() {
            self.visited_entries = 1;
            self.tree = Some(PruneTreeCursor {
                directories: vec![CensusDirectory {
                    parent: None,
                    name: OsString::new(),
                }],
                pending: vec![0],
                postorder: Vec::with_capacity(MAX_ARTIFACT_ROOT_ENTRIES),
            });
        }
        let mut tree = self.tree.take().expect("prune tree initialized");
        let Some(directory) = tree.pending.pop() else {
            self.tree = Some(tree);
            self.phase = PrunePhase::RemoveDirectories;
            return Ok(PruneAdvance::Pending);
        };
        let path = census_directory_path(&root_path, &tree.directories, directory)?;
        let (files, child_directories) = self.classify_prune_entries(&path)?;
        self.remove_prune_files(capacity, &path, files)?;
        tree.postorder.push(directory);
        Self::push_prune_children(&mut tree, directory, child_directories)?;
        if tree.pending.is_empty() {
            self.phase = PrunePhase::RemoveDirectories;
        }
        self.tree = Some(tree);
        Ok(PruneAdvance::Pending)
    }

    fn classify_prune_entries(
        &mut self,
        path: &Path,
    ) -> Result<(Vec<OsString>, Vec<OsString>), MapCacheError> {
        let mut files = Vec::with_capacity(MAX_ARTIFACT_ROOT_ENTRIES);
        let mut child_directories = Vec::with_capacity(MAX_ARTIFACT_ROOT_ENTRIES);
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            self.visited_entries =
                self.visited_entries
                    .checked_add(1)
                    .ok_or(MapCacheError::Map(MapError::Limit(
                        "map-cache prune entries",
                    )))?;
            if self.visited_entries > MAX_ARTIFACT_ROOT_ENTRIES {
                return Err(MapCacheError::Map(MapError::Limit(
                    "map-cache prune entries",
                )));
            }
            let metadata = fs::symlink_metadata(entry.path())?;
            if metadata.file_type().is_symlink() {
                return Err(MapCacheError::Map(MapError::Path));
            }
            let name = entry.file_name();
            if name.len() > MAX_CENSUS_NAME_BYTES {
                return Err(MapCacheError::Map(MapError::Path));
            }
            if metadata.is_dir() {
                child_directories.push(name);
            } else if metadata.is_file() {
                files.push(name);
            } else {
                return Err(MapCacheError::Map(MapError::Path));
            }
        }
        Ok((files, child_directories))
    }

    fn remove_prune_files(
        &mut self,
        capacity: &mut CapacityLock,
        path: &Path,
        files: Vec<OsString>,
    ) -> Result<(), MapCacheError> {
        if files.is_empty() {
            return Ok(());
        }
        self.expected_generation = capacity.bump()?;
        for name in files {
            fs::remove_file(path.join(name))?;
        }
        sync_directory(path)?;
        Ok(())
    }

    fn push_prune_children(
        tree: &mut PruneTreeCursor,
        directory: usize,
        child_directories: Vec<OsString>,
    ) -> Result<(), MapCacheError> {
        for name in child_directories {
            if tree.directories.len() == MAX_ARTIFACT_ROOT_ENTRIES {
                return Err(MapCacheError::Map(MapError::Limit(
                    "map-cache prune entries",
                )));
            }
            let child = tree.directories.len();
            tree.directories.push(CensusDirectory {
                parent: Some(directory),
                name,
            });
            tree.pending.push(child);
        }
        Ok(())
    }

    pub(in crate::map_cache) fn remove_one_directory(
        &mut self,
        capacity: &mut CapacityLock,
    ) -> Result<PruneAdvance, MapCacheError> {
        let root_path = self.root.artifact_root_path(self.id);
        let (directory, path) = {
            let tree = self.tree.as_mut().expect("prune tree initialized");
            let Some(directory) = tree.postorder.pop() else {
                self.phase = PrunePhase::Finish;
                return Ok(PruneAdvance::Pending);
            };
            (
                directory,
                census_directory_path(&root_path, &tree.directories, directory)?,
            )
        };
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(MapCacheError::Map(MapError::Path));
        }
        self.expected_generation = capacity.bump()?;
        fs::remove_dir(&path)?;
        if let Some(parent) = path.parent() {
            sync_directory(parent)?;
        }
        if directory == 0 {
            self.tree = None;
            self.phase = PrunePhase::Finish;
        }
        Ok(PruneAdvance::Pending)
    }

    pub(in crate::map_cache) fn remove_marker(
        &mut self,
        capacity: &mut CapacityLock,
    ) -> Result<PruneAdvance, MapCacheError> {
        let marker_path = self.root.prune_marker_path(self.id);
        let Some((id, identity)) =
            read_prune_marker(&marker_path, self.id.revision, self.id.kind, self.id.key)?
        else {
            return Err(MapCacheError::Map(MapError::Path));
        };
        if id != self.id || identity != self.identity {
            return Err(MapCacheError::Map(MapError::Path));
        }
        let root_path = self.root.artifact_root_path(self.id);
        match fs::symlink_metadata(&root_path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => return Ok(PruneAdvance::Pending),
            Err(error) => return Err(error.into()),
        }
        self.expected_generation = capacity.bump()?;
        fs::remove_file(&marker_path)?;
        sync_directory(
            marker_path
                .parent()
                .ok_or(MapCacheError::Map(MapError::Path))?,
        )?;
        self.phase = PrunePhase::Complete;
        Ok(PruneAdvance::Complete)
    }
}
