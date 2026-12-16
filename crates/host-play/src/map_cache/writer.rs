//! Bake writer: opens or resumes a partial artifact and verifies it.

use crate::map_cache::census::{ArtifactRootId, CacheCensusResult};
use crate::map_cache::demand::{BakePlan, MapProgress};
use crate::map_cache::error::MapCacheError;
use crate::map_cache::layout::{read_regular_bounded, MapCacheRoot};
use crate::map_cache::profile::{cache_root_key, max_artifact_bytes, ArtifactKind};
use crate::map_cache::request::BakeRequest;
use crate::map_cache::storage::{regular_file_length, sync_directory, unit_relative_path};
use crate::map_cache::{
    MAX_ARTIFACT_ROOT_ENTRIES, MAX_CACHE_ARTIFACT_ROOTS, MAX_CACHE_SCAN_ENTRIES,
};
use client_adapter::map_cache::MAP_PLANES;
use nav_planner::map::cache::{
    ArtifactIdentity, Checkpoint, CompletedUnit, UnitKey, CHECKPOINT_SCHEMA,
};
use nav_planner::map::formats::{PayloadReceipt, MAX_JSON_BYTES, MAX_PNG_BYTES};
use nav_planner::map::identity::Digest;
use nav_planner::map::MapError;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

mod persist;

/// Stateful persistence helper used by a producer.  Existing units are
/// verified through A's `PartialEntry` before this object is constructed, so
/// `publish_unit` can safely skip their raster work on resume.
#[derive(Debug, Clone, Copy)]
pub(super) struct CacheUsage {
    pub(in crate::map_cache) bytes: u64,
    pub(in crate::map_cache) entries: u64,
    pub(in crate::map_cache) product_entries: u64,
    pub(in crate::map_cache) root_count: usize,
    pub(in crate::map_cache) root_known: bool,
    pub(in crate::map_cache) artifact_entries: usize,
}

impl CacheUsage {
    pub(in crate::map_cache) fn for_root(census: &CacheCensusResult, id: ArtifactRootId) -> Self {
        let root = census.roots.iter().find(|root| root.id == id);
        Self {
            entries: census.entries,
            bytes: census.bytes,
            product_entries: census.product_entries,
            root_count: census.roots.len(),
            root_known: root.is_some(),
            artifact_entries: root
                .filter(|root| root.root_exists)
                .map_or(0, |root| root.entries),
        }
    }
}

pub(in crate::map_cache) struct CheckpointVerification {
    pub(in crate::map_cache) next: usize,
    pub(in crate::map_cache) completed: Vec<CompletedUnit>,
    pub(in crate::map_cache) bytes: u64,
    pub(in crate::map_cache) payload: Vec<u8>,
}

pub struct BakeWriter {
    pub(in crate::map_cache) partial: Arc<PathBuf>,
    pub(in crate::map_cache) identity: ArtifactIdentity,
    pub(in crate::map_cache) checkpoint: Checkpoint,
    pub(in crate::map_cache) cancel: Arc<AtomicBool>,
    pub(in crate::map_cache) progress: Arc<dyn Fn(MapProgress) + Send + Sync>,
    pub(in crate::map_cache) bytes: u64,
    pub(in crate::map_cache) cache_bytes: u64,
    pub(in crate::map_cache) cache_entries: u64,
    pub(in crate::map_cache) cache_product_entries: u64,
    pub(in crate::map_cache) artifact_entries: usize,
    pub(in crate::map_cache) checkpoint_dirty: bool,
    pub(in crate::map_cache) pending_image_directories: [u32; MAP_PLANES as usize],
    pub(in crate::map_cache) pending_image_plane_parents: u8,
    pub(in crate::map_cache) pending_image_terrain_parent: bool,
    pub(in crate::map_cache) pending_image_tiles: usize,
    pub(in crate::map_cache) verification: Option<CheckpointVerification>,
}

impl fmt::Debug for BakeWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BakeWriter")
            .field("partial", &self.partial)
            .field("identity", &self.identity)
            .field("completed", &self.checkpoint.completed.as_slice().len())
            .field("planned", &self.checkpoint.planned_units)
            .finish()
    }
}
impl BakeWriter {
    pub(in crate::map_cache) fn open_at(
        root: &MapCacheRoot,
        request: &BakeRequest,
        plan: BakePlan,
        cancel: Arc<AtomicBool>,
        progress: Arc<dyn Fn(MapProgress) + Send + Sync>,
        mut usage: CacheUsage,
    ) -> Result<Self, MapCacheError> {
        let partial = Arc::clone(&request.partial_dir);
        let identity = request.identity();
        let key = cache_root_key(request.descriptor.revision(), request.artifact);
        let partial_expected =
            root.partial_dir(request.descriptor.revision(), request.artifact, key);
        if partial.as_path() != partial_expected.as_path() {
            return Err(MapCacheError::Map(MapError::Path));
        }
        let partial_exists = Self::partial_directory_exists(partial.as_path())?;
        if partial_exists != (usage.artifact_entries != 0)
            || (partial_exists && !usage.root_known)
            || (!partial_exists && usage.root_known)
        {
            return Err(MapCacheError::Map(MapError::Path));
        }
        let checkpoint = if partial_exists {
            Self::read_resumable_checkpoint(partial.as_path(), request, plan)?
        } else {
            None
        };
        let checkpoint_dirty = checkpoint.is_none();
        if !partial_exists {
            Self::reserve_new_partial(partial.as_path(), &mut usage)?;
        }
        if usage.artifact_entries > MAX_ARTIFACT_ROOT_ENTRIES {
            return Err(MapCacheError::Map(MapError::Limit(
                "map-cache artifact entries",
            )));
        }
        let checkpoint = checkpoint.unwrap_or(Checkpoint {
            schema: CHECKPOINT_SCHEMA,
            identity,
            stage: plan.stage,
            planned_units: plan.planned_units,
            completed: nav_planner::map::Rows::new(Vec::new())?,
        });
        let bytes = 0;
        let verification = Self::initial_verification(&checkpoint);
        Ok(Self {
            partial,
            identity,
            checkpoint,
            cancel,
            progress,
            bytes,
            cache_bytes: usage.bytes,
            cache_entries: usage.entries,
            cache_product_entries: usage.product_entries,
            artifact_entries: usage.artifact_entries,
            checkpoint_dirty,
            pending_image_directories: [0; MAP_PLANES as usize],
            pending_image_plane_parents: 0,
            pending_image_terrain_parent: false,
            pending_image_tiles: 0,
            verification,
        })
    }

    fn initial_verification(checkpoint: &Checkpoint) -> Option<CheckpointVerification> {
        (!checkpoint.completed.as_slice().is_empty()).then(|| CheckpointVerification {
            next: 0,
            completed: Vec::with_capacity(checkpoint.completed.as_slice().len()),
            bytes: 0,
            payload: Vec::with_capacity(MAX_JSON_BYTES.max(MAX_PNG_BYTES as usize) + 1),
        })
    }

    /// Verify at most one resumed unit before exposing receipts to the cursor.
    /// Corrupt or absent owned payloads remain work to regenerate.
    pub(in crate::map_cache) fn verify_next_checkpoint_unit(
        &mut self,
    ) -> Result<bool, MapCacheError> {
        let Some(mut verification) = self.verification.take() else {
            return Ok(false);
        };
        let unit = self.checkpoint.completed.as_slice()[verification.next];
        let limit = match unit.key {
            UnitKey::ClientPois => MAX_JSON_BYTES,
            UnitKey::Terrain { .. } => MAX_PNG_BYTES as usize,
        };
        let path = self.partial.join(unit_relative_path(unit.key)?);
        let existing_bytes = regular_file_length(&path)?;
        let valid = match existing_bytes {
            Some(length) if length <= limit as u64 => {
                Self::read_unit_payload(&path, limit, &mut verification.payload)?
                    && self.unit_payload_is_valid(unit.key, &verification.payload)?
            }
            _ => false,
        };
        if valid {
            self.accept_verified_unit(&mut verification, unit.key)?;
        } else {
            self.discard_invalid_unit(&path, existing_bytes)?;
        }
        verification.next += 1;
        if verification.next == self.checkpoint.completed.as_slice().len() {
            self.checkpoint.completed = nav_planner::map::Rows::new(verification.completed)?;
            self.bytes = verification.bytes;
        } else {
            self.verification = Some(verification);
        }
        Ok(true)
    }

    fn unit_payload_is_valid(&self, key: UnitKey, payload: &[u8]) -> Result<bool, MapCacheError> {
        match self.validate_unit(key, payload) {
            Ok(()) => Ok(true),
            Err(MapCacheError::Map(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn accept_verified_unit(
        &self,
        verification: &mut CheckpointVerification,
        key: UnitKey,
    ) -> Result<(), MapCacheError> {
        let receipt = PayloadReceipt {
            bytes: u32::try_from(verification.payload.len())
                .map_err(|_| MapCacheError::Map(MapError::Limit("checkpoint unit bytes")))?,
            sha256: Digest::of(&verification.payload),
        };
        verification.bytes = verification
            .bytes
            .checked_add(u64::from(receipt.bytes))
            .ok_or(MapCacheError::Map(MapError::Limit("artifact bytes")))?;
        if verification.bytes > max_artifact_bytes(self.artifact()) {
            return Err(MapCacheError::Map(MapError::Limit("artifact bytes")));
        }
        verification.completed.push(CompletedUnit {
            key,
            payload: receipt,
        });
        Ok(())
    }

    fn discard_invalid_unit(
        &mut self,
        path: &Path,
        existing_bytes: Option<u64>,
    ) -> Result<(), MapCacheError> {
        self.checkpoint_dirty = true;
        let Some(length) = existing_bytes else {
            return Ok(());
        };
        let cache_bytes = self
            .cache_bytes
            .checked_sub(length)
            .ok_or(MapCacheError::Map(MapError::Path))?;
        let cache_entries = self
            .cache_entries
            .checked_sub(1)
            .ok_or(MapCacheError::Map(MapError::Path))?;
        let product_entries = self
            .cache_product_entries
            .checked_sub(1)
            .ok_or(MapCacheError::Map(MapError::Path))?;
        let artifact_entries = self
            .artifact_entries
            .checked_sub(1)
            .ok_or(MapCacheError::Map(MapError::Path))?;
        fs::remove_file(path)?;
        sync_directory(path.parent().ok_or(MapCacheError::Map(MapError::Path))?)?;
        self.cache_bytes = cache_bytes;
        self.cache_entries = cache_entries;
        self.cache_product_entries = product_entries;
        self.artifact_entries = artifact_entries;
        Ok(())
    }

    fn partial_directory_exists(partial: &Path) -> Result<bool, MapCacheError> {
        match fs::symlink_metadata(partial) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                Err(MapCacheError::Map(MapError::Path))
            }
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    fn read_resumable_checkpoint(
        partial: &Path,
        request: &BakeRequest,
        plan: BakePlan,
    ) -> Result<Option<Checkpoint>, MapCacheError> {
        Ok(
            read_regular_bounded(&partial.join("checkpoint.json"), MAX_JSON_BYTES)?
                .and_then(|bytes| Checkpoint::decode(&bytes).ok())
                .filter(|checkpoint| {
                    checkpoint.planned_units == plan.planned_units
                        && checkpoint.identity.revision() == request.descriptor.revision()
                        && matches!(
                            (request.artifact, checkpoint.identity),
                            (ArtifactKind::Catalogue, ArtifactIdentity::Catalogue(_))
                                | (ArtifactKind::Images, ArtifactIdentity::Image(_))
                        )
                }),
        )
    }

    fn reserve_new_partial(partial: &Path, usage: &mut CacheUsage) -> Result<(), MapCacheError> {
        if usage.root_count == MAX_CACHE_ARTIFACT_ROOTS {
            return Err(MapCacheError::Map(MapError::Limit(
                "map-cache root summary capacity",
            )));
        }
        let next_product_entries =
            usage
                .product_entries
                .checked_add(1)
                .ok_or(MapCacheError::Map(MapError::Limit(
                    "map-cache census entries",
                )))?;
        let next_entries =
            usage
                .entries
                .checked_add(1)
                .ok_or(MapCacheError::Map(MapError::Limit(
                    "map-cache census entries",
                )))?;
        if next_product_entries > MAX_CACHE_SCAN_ENTRIES || next_entries > MAX_CACHE_SCAN_ENTRIES {
            return Err(MapCacheError::Map(MapError::Limit(
                "map-cache census entries",
            )));
        }
        fs::create_dir(partial)?;
        sync_directory(partial.parent().ok_or(MapCacheError::Map(MapError::Path))?)?;
        usage.entries = next_entries;
        usage.product_entries = next_product_entries;
        usage.root_count += 1;
        usage.artifact_entries = 1;
        Ok(())
    }

    fn read_unit_payload(
        path: &Path,
        limit: usize,
        payload: &mut Vec<u8>,
    ) -> Result<bool, MapCacheError> {
        payload.clear();
        File::open(path)?
            .take(limit as u64 + 1)
            .read_to_end(payload)?;
        Ok(payload.len() <= limit)
    }
}
