//! Resolved map-cache root and artifact-root naming and identity checks.

use crate::map_cache::census::ArtifactRootId;
use crate::map_cache::error::MapCacheError;
#[cfg(test)]
use crate::map_cache::error::TestCleanup;
use crate::map_cache::lock::CapacityLock;
use crate::map_cache::profile::{cache_root_key, ArtifactKind};
use crate::map_cache::ready::{ready_lease, real_directory, ReadyCatalogue, ReadyImages};
use crate::map_cache::storage::{clear_ready_checkpoint, read_bounded, sync_directory};
use crate::map_cache::{CAPACITY_LOCK_FILE_NAME, PRUNE_MARKER_NAME, PUBLISH_LOCK_NAME};
use nav_planner::map::cache::{ArtifactIdentity, Checkpoint};
use nav_planner::map::formats::{CatalogueManifest, ImageManifest, MAX_JSON_BYTES};
use nav_planner::map::identity::{CatalogueIdentity, Digest, ImageIdentity};
use nav_planner::map::MapError;
use serde::Deserialize;
use std::cmp::Ordering;
use std::fs::{self, OpenOptions};
use std::io::{self};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Resolved `~/.274bot/map-cache` root.  Tests use [`Self::from_home`] so no
/// process environment mutation is needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapCacheRoot(PathBuf, #[cfg(test)] Arc<TestCleanup>);

impl MapCacheRoot {
    pub fn from_home(home: impl AsRef<Path>) -> Self {
        Self::from_root(home.as_ref().join(".274bot").join("map-cache"))
    }

    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        let path = root.into();
        #[cfg(test)]
        let cleanup = Arc::new(TestCleanup(Some(path.clone())));
        Self(
            path,
            #[cfg(test)]
            cleanup,
        )
    }

    pub fn current() -> Result<Self, MapCacheError> {
        let home = client::operator_home().map_err(|error| {
            MapCacheError::Message(format!(
                "cannot resolve operator home for map cache: {error}"
            ))
        })?;
        Ok(Self::from_home(home))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub(in crate::map_cache) fn try_acquire_capacity(
        &self,
    ) -> Result<Option<CapacityLock>, MapCacheError> {
        match fs::symlink_metadata(&self.0) {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => return Err(MapError::Invalid("map cache root is not a real directory").into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        CapacityLock::try_acquire(&self.0.join(CAPACITY_LOCK_FILE_NAME))
    }

    pub fn revision_dir(&self, revision: u16) -> PathBuf {
        self.0.join(revision.to_string())
    }

    pub(in crate::map_cache) fn kind_dir(&self, revision: u16, kind: ArtifactKind) -> PathBuf {
        self.revision_dir(revision).join(kind.directory_name())
    }

    pub fn catalogue_dir(&self, revision: u16) -> PathBuf {
        let kind = ArtifactKind::Catalogue;
        self.kind_dir(revision, kind)
            .join(cache_root_key(revision, kind).to_string())
    }

    pub fn image_dir(&self, revision: u16) -> PathBuf {
        let kind = ArtifactKind::Images;
        self.kind_dir(revision, kind)
            .join(cache_root_key(revision, kind).to_string())
    }

    pub fn partial_dir(&self, revision: u16, kind: ArtifactKind, key: Digest) -> PathBuf {
        self.kind_dir(revision, kind)
            .join(format!(".{key}.partial"))
    }

    pub(in crate::map_cache) fn artifact_root_path(&self, id: ArtifactRootId) -> PathBuf {
        if id.partial {
            self.partial_dir(id.revision, id.kind, id.key)
        } else {
            self.kind_dir(id.revision, id.kind).join(id.key.to_string())
        }
    }

    pub(in crate::map_cache) fn prune_marker_path(&self, id: ArtifactRootId) -> PathBuf {
        self.kind_dir(id.revision, id.kind)
            .join(format!(".{}{PRUNE_MARKER_NAME}", id.key))
    }

    pub(in crate::map_cache) fn lock_path(
        &self,
        revision: u16,
        kind: ArtifactKind,
        key: Digest,
    ) -> PathBuf {
        self.kind_dir(revision, kind)
            .join(format!(".{key}{PUBLISH_LOCK_NAME}"))
    }

    pub(in crate::map_cache) fn ensure_kind_dir(
        &self,
        revision: u16,
        kind: ArtifactKind,
    ) -> Result<bool, MapCacheError> {
        let revision_dir = self.revision_dir(revision);
        let kind_dir = self.kind_dir(revision, kind);
        let mut changed = false;
        for (path, parent) in [(&revision_dir, &self.0), (&kind_dir, &revision_dir)] {
            match fs::symlink_metadata(path) {
                Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                    return Err(MapCacheError::Map(MapError::Path));
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    match fs::create_dir(path) {
                        Ok(()) => {
                            sync_directory(parent)?;
                            changed = true;
                        }
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                            if !real_directory(path)? {
                                return Err(MapCacheError::Map(MapError::Path));
                            }
                        }
                        Err(error) => return Err(error.into()),
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(changed)
    }

    pub(in crate::map_cache) fn ensure_key_lock_file(
        &self,
        revision: u16,
        kind: ArtifactKind,
        key: Digest,
    ) -> Result<bool, MapCacheError> {
        let path = self.lock_path(revision, kind, key);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
                Err(MapCacheError::Map(MapError::Path))
            }
            Ok(_) => Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match OpenOptions::new().write(true).create_new(true).open(&path) {
                    // The empty key file coordinates live processes. It has
                    // no artifact data to preserve across a host restart.
                    Ok(_file) => Ok(true),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        let metadata = fs::symlink_metadata(&path)?;
                        if metadata.file_type().is_symlink() || !metadata.is_file() {
                            return Err(MapCacheError::Map(MapError::Path));
                        }
                        Ok(false)
                    }
                    Err(error) => Err(error.into()),
                }
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Open only after the admitted job's bounded census accepts this cache
    /// and requested artifact root.
    pub(in crate::map_cache) fn open_catalogue(
        &self,
        revision: u16,
        capacity: &mut CapacityLock,
    ) -> Result<Option<Arc<ReadyCatalogue>>, MapCacheError> {
        let kind = ArtifactKind::Catalogue;
        let path = self.catalogue_dir(revision);
        let key = cache_root_key(revision, kind);
        let lock_path = self.lock_path(revision, kind, key);
        let marker_path = self.prune_marker_path(ArtifactRootId {
            revision,
            kind,
            key,
            partial: false,
        });
        let Some(lock) = ready_lease(
            &lock_path,
            &path,
            &marker_path,
            ArtifactRootId {
                revision,
                kind,
                key,
                partial: false,
            },
        )?
        else {
            return Ok(None);
        };
        clear_ready_checkpoint(&path, capacity)?;
        match ReadyCatalogue::open(&path, lock) {
            Ok(value) => Ok(Some(Arc::new(value))),
            Err(MapCacheError::Map(MapError::Io(error)))
                if error.kind() == io::ErrorKind::NotFound =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// Open only after the admitted job's bounded census accepts this cache
    /// and requested artifact root; tile PNGs remain unopened until requested.
    pub(in crate::map_cache) fn open_images(
        &self,
        revision: u16,
        capacity: &mut CapacityLock,
    ) -> Result<Option<Arc<ReadyImages>>, MapCacheError> {
        let kind = ArtifactKind::Images;
        let path = self.image_dir(revision);
        let key = cache_root_key(revision, kind);
        let lock_path = self.lock_path(revision, kind, key);
        let marker_path = self.prune_marker_path(ArtifactRootId {
            revision,
            kind,
            key,
            partial: false,
        });
        let Some(lock) = ready_lease(
            &lock_path,
            &path,
            &marker_path,
            ArtifactRootId {
                revision,
                kind,
                key,
                partial: false,
            },
        )?
        else {
            return Ok(None);
        };
        clear_ready_checkpoint(&path, capacity)?;
        match ReadyImages::open(&path, lock) {
            Ok(value) => Ok(Some(Arc::new(value))),
            Err(MapCacheError::Map(MapError::Io(error)))
                if error.kind() == io::ErrorKind::NotFound =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

pub(super) fn compare_revision_path(a: u16, b: u16) -> Ordering {
    let digits = |value: u16| {
        if value >= 10_000 {
            5
        } else if value >= 1_000 {
            4
        } else if value >= 100 {
            3
        } else if value >= 10 {
            2
        } else {
            1
        }
    };
    digits(a).cmp(&digits(b)).then_with(|| a.cmp(&b))
}

pub(super) fn compare_root_id(a: ArtifactRootId, b: ArtifactRootId) -> Ordering {
    compare_revision_path(a.revision, b.revision)
        .then_with(|| a.kind.directory_name().cmp(b.kind.directory_name()))
        .then_with(|| b.partial.cmp(&a.partial))
        .then_with(|| a.key.cmp(&b.key))
}

pub(super) fn parse_revision_name(name: &std::ffi::OsStr) -> Option<u16> {
    let text = name.to_str()?;
    let revision = text.parse::<u16>().ok()?;
    (revision.to_string() == text).then_some(revision)
}

pub(in crate::map_cache) fn parse_digest_name(text: &str) -> Option<Digest> {
    (text.len() == 64)
        .then(|| Digest::from_hex(text).ok())
        .flatten()
}

pub(super) fn parse_artifact_root_name(
    name: &std::ffi::OsStr,
    revision: u16,
    kind: ArtifactKind,
) -> Option<ArtifactRootId> {
    let name = name.to_str()?;
    let (digest, partial) = match name.strip_prefix('.') {
        Some(rest) => (rest.strip_suffix(".partial")?, true),
        None => (name, false),
    };
    Some(ArtifactRootId {
        revision,
        kind,
        key: parse_digest_name(digest)?,
        partial,
    })
}

pub(super) fn parse_keyed_control_name(name: &std::ffi::OsStr, suffix: &str) -> Option<Digest> {
    let name = name.to_str()?;
    let digest = name.strip_prefix('.')?.strip_suffix(suffix)?;
    parse_digest_name(digest)
}

pub(super) fn root_metadata_matches(identity: ArtifactIdentity, root: ArtifactRootId) -> bool {
    let (revision, kind, identity_key) = match identity {
        ArtifactIdentity::Catalogue(identity) => (
            identity.revision,
            ArtifactKind::Catalogue,
            identity.key().ok().map(|key| key.0),
        ),
        ArtifactIdentity::Image(identity) => (
            identity.revision,
            ArtifactKind::Images,
            identity.key().ok().map(|key| key.0),
        ),
    };
    if revision != root.revision || kind != root.kind {
        return false;
    }
    // A root is named by the revision and cache format key; one named by its
    // own artifact identity key is recognized too.
    root.key == cache_root_key(root.revision, root.kind) || identity_key == Some(root.key)
}

pub(super) fn read_regular_bounded(
    path: &Path,
    limit: usize,
) -> Result<Option<Vec<u8>>, MapCacheError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(MapCacheError::Map(MapError::Path));
    }
    if metadata.len() > limit as u64 {
        return Ok(None);
    }
    read_bounded(path, limit).map(Some)
}

pub(super) fn read_root_identity(
    path: &Path,
    id: ArtifactRootId,
) -> Result<Option<ArtifactIdentity>, MapCacheError> {
    let Some(bytes) = read_regular_bounded(&path.join("manifest.json"), MAX_JSON_BYTES)? else {
        return if id.partial {
            read_partial_root_identity(path, id)
        } else {
            Ok(None)
        };
    };
    Ok(match id.kind {
        ArtifactKind::Catalogue => catalogue_root_identity(&bytes, id),
        ArtifactKind::Images => image_root_identity(&bytes, id),
    })
}

fn read_partial_root_identity(
    path: &Path,
    id: ArtifactRootId,
) -> Result<Option<ArtifactIdentity>, MapCacheError> {
    let Some(bytes) = read_regular_bounded(&path.join("checkpoint.json"), MAX_JSON_BYTES)? else {
        return Ok(None);
    };
    let Ok(checkpoint) = serde_json::from_slice::<Checkpoint>(&bytes) else {
        return Ok(None);
    };
    if !root_metadata_matches(checkpoint.identity, id) || Checkpoint::decode(&bytes).is_err() {
        return Ok(None);
    }
    Ok(Some(checkpoint.identity))
}

fn catalogue_root_identity(bytes: &[u8], id: ArtifactRootId) -> Option<ArtifactIdentity> {
    #[derive(Deserialize)]
    struct Header {
        identity: CatalogueIdentity,
    }
    let header = serde_json::from_slice::<Header>(bytes).ok()?;
    if !root_metadata_matches(ArtifactIdentity::Catalogue(header.identity), id)
        || CatalogueManifest::decode(bytes).is_err()
    {
        return None;
    }
    Some(ArtifactIdentity::Catalogue(header.identity))
}

fn image_root_identity(bytes: &[u8], id: ArtifactRootId) -> Option<ArtifactIdentity> {
    #[derive(Deserialize)]
    struct Header {
        identity: ImageIdentity,
    }
    let header = serde_json::from_slice::<Header>(bytes).ok()?;
    if !root_metadata_matches(ArtifactIdentity::Image(header.identity), id)
        || ImageManifest::decode(bytes).is_err()
    {
        return None;
    }
    Some(ArtifactIdentity::Image(header.identity))
}
