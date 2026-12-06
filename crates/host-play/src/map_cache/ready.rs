//! Ready catalogue and terrain handles with their cross-process leases.

use crate::map_cache::census::ArtifactRootId;
use crate::map_cache::error::MapCacheError;
use crate::map_cache::job::ManagerInner;
use crate::map_cache::lock::PublishLock;
use crate::map_cache::manager::MapDemandManager;
use crate::map_cache::prune::read_prune_marker;
use nav_planner::map::cache::{ReadyCatalogue as NavReadyCatalogue, ReadyImages as NavReadyImages};
use nav_planner::map::formats::{CatalogueManifest, ClientPois, ImageManifest};
use nav_planner::map::MapError;
use std::fmt;
use std::fs::{self};
use std::io::{self};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::Arc;

pub(in crate::map_cache) static NEXT_READY_CATALOGUE_PUBLICATION: AtomicU64 = AtomicU64::new(1);

/// Ready catalogue data plus the shared lock that protects its directory from
/// cross-process pruning while any consumer retains the Arc.
#[derive(Debug)]
pub struct ReadyCatalogue {
    pub(in crate::map_cache) inner: NavReadyCatalogue,
    pub(in crate::map_cache) _lock: PublishLock,
    pub(in crate::map_cache) serial: u64,
}

impl ReadyCatalogue {
    pub(in crate::map_cache) fn open(
        directory: &Path,
        lock: PublishLock,
    ) -> Result<Self, MapCacheError> {
        let inner = NavReadyCatalogue::open(directory)?;
        Ok(Self {
            inner,
            _lock: lock,
            serial: NEXT_READY_CATALOGUE_PUBLICATION.fetch_add(1, AtomicOrdering::Relaxed),
        })
    }
    /// Unique per opened publication in this process, never reused.
    pub fn publication(&self) -> u64 {
        self.serial
    }

    pub fn manifest(&self) -> &CatalogueManifest {
        self.inner.manifest()
    }

    pub fn pois(&self) -> &ClientPois {
        self.inner.pois()
    }
}

/// Ready terrain metadata plus the shared lock that protects its directory
/// from cross-process pruning while any consumer retains the Arc.
#[derive(Debug)]
pub struct ReadyImages {
    pub(in crate::map_cache) inner: NavReadyImages,
    pub(in crate::map_cache) _lock: PublishLock,
}

impl ReadyImages {
    pub(in crate::map_cache) fn open(
        directory: &Path,
        lock: PublishLock,
    ) -> Result<Self, MapCacheError> {
        Ok(Self {
            inner: NavReadyImages::open(directory)?,
            _lock: lock,
        })
    }

    pub fn manifest(&self) -> &ImageManifest {
        self.inner.manifest()
    }

    pub fn read_tile_into(
        &self,
        key: nav_planner::map::spatial::TileKey,
        buffer: &mut Vec<u8>,
    ) -> Result<Option<usize>, MapCacheError> {
        Ok(self.inner.read_tile_into(key, buffer)?)
    }
    /// Read and verify one listed PNG into immutable shared custody.
    ///
    /// An unlisted tile is absent (`None`); a listed tile that cannot be read
    /// or fails its manifest receipt is an error.
    pub fn read_tile_arc(
        &self,
        key: nav_planner::map::spatial::TileKey,
    ) -> Result<Option<Arc<[u8]>>, MapCacheError> {
        Ok(self.inner.read_tile_arc(key)?)
    }
}

/// Runs `op` once. WorkAdmission-owned map work retries a transient Windows
/// refusal only on a later ordinary demand or capacity publication; it never
/// sleeps inside a worker dispatch.
pub(super) fn run_once<T>(op: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    op()
}

/// Shared lease on an accepted ready directory; a valid prune marker denies it.
pub(super) fn ready_lease(
    lock_path: &Path,
    ready: &Path,
    marker_path: &Path,
    root_id: ArtifactRootId,
) -> Result<Option<PublishLock>, MapCacheError> {
    // An absent ready root needs no lease and must not create a key file
    // or its parent directories during a read-only terrain probe.
    if !real_directory(ready)? {
        return Ok(None);
    }
    let Some(lease) = PublishLock::try_acquire_shared(lock_path)? else {
        return Ok(None);
    };
    if read_prune_marker(marker_path, root_id.revision, root_id.kind, root_id.key)?.is_some() {
        return Ok(None);
    }
    Ok(real_directory(ready)?.then_some(lease))
}

pub(super) fn real_directory(path: &Path) -> Result<bool, MapCacheError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(MapCacheError::Map(MapError::Path))
        }
        Ok(metadata) => {
            if metadata.is_dir() {
                Ok(true)
            } else {
                Err(MapCacheError::Map(MapError::Path))
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Ready immutable handles shared by both UI frontends.  The image handle is
/// optional for a TUI catalogue-only demand.
#[derive(Clone)]
pub struct ReadyMap {
    pub catalogue: Arc<ReadyCatalogue>,
    pub images: Option<Arc<ReadyImages>>,
}

impl fmt::Debug for ReadyMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadyMap")
            .field("catalogue", &self.catalogue.manifest())
            .field("has_images", &self.images.is_some())
            .finish()
    }
}

pub(super) struct ConsumerLease {
    pub(in crate::map_cache) manager: Arc<ManagerInner>,
    pub(in crate::map_cache) generation: u64,
    pub(in crate::map_cache) released: AtomicBool,
}
impl ConsumerLease {
    pub(in crate::map_cache) fn release(&self) {
        if !self.released.swap(true, AtomicOrdering::AcqRel) {
            MapDemandManager {
                inner: Arc::clone(&self.manager),
            }
            .release(self.generation);
        }
    }
}
impl Drop for ConsumerLease {
    fn drop(&mut self) {
        self.release();
    }
}
