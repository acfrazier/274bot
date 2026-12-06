//! Bake writer publication, checkpoint persistence and finish.

use crate::map_cache::demand::{MapProgress, MapStage};
use crate::map_cache::error::MapCacheError;
use crate::map_cache::profile::{max_artifact_bytes, ArtifactKind};
use crate::map_cache::request::{stage_to_progress, BakeOutput};
use crate::map_cache::storage::{
    atomic_write_file, encode_json_bounded, read_bounded, read_receipt, regular_file_length,
    sync_directory, unit_relative_path,
};
use crate::map_cache::writer::BakeWriter;
use crate::map_cache::{
    MAX_ARTIFACT_ROOT_ENTRIES, MAX_CACHE_SCAN_ENTRIES, MAX_GENERATED_CACHE_BYTES,
};
use client::map_cache::MAP_PLANES;
use nav_planner::map::cache::{ArtifactIdentity, BakeStage, Checkpoint, CompletedUnit, UnitKey};
use nav_planner::map::formats::{
    CatalogueManifest, ClientPois, PayloadReceipt, TileReceipt, MAX_JSON_BYTES,
};
use nav_planner::map::identity::Digest;
use nav_planner::map::raster::CHECKPOINT_BATCH_TILES;
use nav_planner::map::MapError;
use std::fs::{self, OpenOptions};
use std::io::{self};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering as AtomicOrdering;
use std::sync::Arc;

impl BakeWriter {
    pub fn artifact(&self) -> ArtifactKind {
        match self.identity {
            ArtifactIdentity::Catalogue(_) => ArtifactKind::Catalogue,
            ArtifactIdentity::Image(_) => ArtifactKind::Images,
        }
    }

    /// Partial directory this writer publishes into. Producers may write
    /// intermediate child tiles here for downsample; `publish_unit` remains
    /// the publication path.
    pub fn directory(&self) -> &Path {
        &self.partial
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(AtomicOrdering::Acquire)
    }

    pub fn checkpoint(&self) -> &Checkpoint {
        &self.checkpoint
    }

    pub fn should_skip(&self, key: UnitKey) -> bool {
        self.completed_receipt(key).is_some()
    }

    /// Receipt the checkpoint recorded for `key`, if it is complete.
    pub fn completed_receipt(&self, key: UnitKey) -> Option<PayloadReceipt> {
        // Verified completed units remain sorted as holes are regenerated.
        let completed = self.checkpoint.completed.as_slice();
        completed
            .binary_search_by(|unit| unit.key.cmp(&key))
            .ok()
            .map(|index| completed[index].payload)
    }

    pub fn set_stage(
        &mut self,
        stage: BakeStage,
        message: impl Into<String>,
    ) -> Result<(), MapCacheError> {
        if self.is_cancelled() {
            return Err(MapCacheError::Cancelled);
        }
        self.checkpoint.stage = stage;
        self.checkpoint_dirty = true;
        self.persist_checkpoint()?;
        self.report(stage_to_progress(stage), message.into());
        Ok(())
    }

    /// Write one complete output unit. Image receipts share a durable batch;
    /// a verified completed unit needs no second write or raster operation.
    pub fn publish_unit(&mut self, key: UnitKey, payload: &[u8]) -> Result<bool, MapCacheError> {
        let Some((next_bytes, index)) = self.admit_unit(key, payload.len() as u64)? else {
            return Ok(false);
        };
        self.validate_unit(key, payload)?;
        // The manifest parent sync commits the catalogue payload rename after
        // the payload file-data sync.
        self.write_counted(
            &self.partial.join(unit_relative_path(key)?),
            payload,
            !matches!(key, UnitKey::ClientPois),
        )?;
        let receipt = PayloadReceipt {
            bytes: payload.len() as u32,
            sha256: Digest::of(payload),
        };
        self.complete_unit(key, receipt, next_bytes, index)?;
        self.report(
            stage_to_progress(self.checkpoint.stage),
            format!(
                "completed {}/{} units",
                self.checkpoint.completed.as_slice().len(),
                self.checkpoint.planned_units
            ),
        );
        Ok(true)
    }

    /// Sync one validated PNG file and retain its receipt until the next
    /// checkpoint batch also makes its directory entry durable.
    pub(crate) fn write_image_tile(
        &mut self,
        key: UnitKey,
        png: &[u8],
    ) -> Result<PayloadReceipt, MapCacheError> {
        let Some((next_bytes, index)) = self.admit_unit(key, png.len() as u64)? else {
            return Err(MapCacheError::Map(MapError::Invalid(
                "image tile is already checkpointed",
            )));
        };
        self.validate_unit(key, png)?;
        self.write_counted(&self.partial.join(unit_relative_path(key)?), png, false)?;
        let receipt = PayloadReceipt {
            bytes: png.len() as u32,
            sha256: Digest::of(png),
        };
        self.complete_unit(key, receipt, next_bytes, index)?;
        Ok(receipt)
    }

    /// Adopt a completed payload already present in the partial artifact.
    /// The cursor has validated its contents; this records its receipt in the
    /// host checkpoint without reopening or comparing the payload.
    pub fn record_unit(
        &mut self,
        key: UnitKey,
        receipt: PayloadReceipt,
    ) -> Result<bool, MapCacheError> {
        let Some((next_bytes, index)) = self.admit_unit(key, u64::from(receipt.bytes))? else {
            return Ok(false);
        };
        if matches!(key, UnitKey::Terrain { .. }) {
            // Windows requires a writable handle to flush file buffers.
            OpenOptions::new()
                .write(true)
                .open(self.partial.join(unit_relative_path(key)?))?
                .sync_all()?;
        }
        self.complete_unit(key, receipt, next_bytes, index)?;
        Ok(true)
    }

    /// Ordering, per-key and generated-cache limits for one more unit of
    /// `payload_bytes`. `None` when the unit is already checkpointed.
    pub(in crate::map_cache) fn admit_unit(
        &mut self,
        key: UnitKey,
        payload_bytes: u64,
    ) -> Result<Option<(u64, usize)>, MapCacheError> {
        if self.is_cancelled() {
            return Err(MapCacheError::Cancelled);
        }
        let index = match self
            .checkpoint
            .completed
            .as_slice()
            .binary_search_by_key(&key, |unit| unit.key)
        {
            Ok(_) => return Ok(None),
            Err(index) => index,
        };
        let next_bytes = self
            .bytes
            .checked_add(payload_bytes)
            .ok_or(MapCacheError::Map(MapError::Limit("artifact bytes")))?;
        if next_bytes > max_artifact_bytes(self.artifact()) {
            return Err(MapCacheError::Map(MapError::Limit("artifact bytes")));
        }
        Ok(Some((next_bytes, index)))
    }

    pub(in crate::map_cache) fn complete_unit(
        &mut self,
        key: UnitKey,
        receipt: PayloadReceipt,
        next_bytes: u64,
        index: usize,
    ) -> Result<(), MapCacheError> {
        self.checkpoint.completed.insert(
            index,
            CompletedUnit {
                key,
                payload: receipt,
            },
        )?;
        self.bytes = next_bytes;
        self.checkpoint_dirty = true;
        if let UnitKey::Terrain { tile } = key {
            self.pending_image_directories[usize::from(tile.plane)] |= 1 << tile.lod;
            self.pending_image_tiles += 1;
            if self.pending_image_tiles >= CHECKPOINT_BATCH_TILES {
                self.persist_checkpoint()?;
            }
        }
        Ok(())
    }

    pub(in crate::map_cache) fn validate_unit(
        &self,
        key: UnitKey,
        payload: &[u8],
    ) -> Result<(), MapCacheError> {
        match (self.artifact(), key) {
            (ArtifactKind::Catalogue, UnitKey::ClientPois) => {
                ClientPois::decode(payload)?;
            }
            (ArtifactKind::Images, UnitKey::Terrain { tile }) => {
                TileReceipt::validate_png_bytes(tile, payload)?;
            }
            _ => return Err(MapCacheError::Map(MapError::Invalid("artifact unit"))),
        }
        Ok(())
    }

    pub(in crate::map_cache) fn ensure_parent_dirs(
        &mut self,
        path: &Path,
    ) -> Result<(), MapCacheError> {
        let parent = path.parent().ok_or(MapCacheError::Map(MapError::Path))?;
        let relative = parent
            .strip_prefix(self.partial.as_path())
            .map_err(|_| MapCacheError::Map(MapError::Path))?;
        let mut current = self.partial.as_ref().clone();
        for component in relative.components() {
            match component {
                Component::Normal(name) => current.push(name),
                Component::CurDir => continue,
                _ => return Err(MapCacheError::Map(MapError::Path)),
            }
            match fs::symlink_metadata(&current) {
                Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                    return Err(MapCacheError::Map(MapError::Path));
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    self.check_new_entry_capacity()?;
                    fs::create_dir(&current)?;
                    self.account_new_entry();
                    self.defer_created_parent(
                        current.parent().ok_or(MapCacheError::Map(MapError::Path))?,
                    )?;
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    pub(in crate::map_cache) fn defer_created_parent(
        &mut self,
        parent: &Path,
    ) -> Result<(), MapCacheError> {
        let relative = parent
            .strip_prefix(self.partial.as_path())
            .map_err(|_| MapCacheError::Map(MapError::Path))?;
        let mut components = relative.components();
        match (components.next(), components.next(), components.next()) {
            (None, None, None) => {
                // The checkpoint parent sync commits the new terrain directory.
            }
            (Some(Component::Normal(name)), None, None) if name == "terrain" => {
                self.pending_image_terrain_parent = true;
            }
            (Some(Component::Normal(terrain)), Some(Component::Normal(plane)), None)
                if terrain == "terrain" =>
            {
                let bytes = plane.as_encoded_bytes();
                let [b'p', digit] = bytes else {
                    return Err(MapCacheError::Map(MapError::Path));
                };
                let index = digit.wrapping_sub(b'0');
                if index >= MAP_PLANES {
                    return Err(MapCacheError::Map(MapError::Path));
                }
                self.pending_image_plane_parents |= 1 << index;
            }
            _ => return Err(MapCacheError::Map(MapError::Path)),
        }
        Ok(())
    }

    pub(in crate::map_cache) fn check_new_entry_capacity(&self) -> Result<(), MapCacheError> {
        if self.artifact_entries >= MAX_ARTIFACT_ROOT_ENTRIES
            || self.cache_entries >= MAX_CACHE_SCAN_ENTRIES
            || self.cache_product_entries >= MAX_CACHE_SCAN_ENTRIES
        {
            return Err(MapCacheError::Map(MapError::Limit(
                "map-cache artifact entries",
            )));
        }
        Ok(())
    }

    pub(in crate::map_cache) fn account_new_entry(&mut self) {
        self.artifact_entries += 1;
        self.cache_entries += 1;
        self.cache_product_entries += 1;
    }

    pub(in crate::map_cache) fn write_counted(
        &mut self,
        path: &Path,
        bytes: &[u8],
        sync_parent: bool,
    ) -> Result<(), MapCacheError> {
        self.ensure_parent_dirs(path)?;
        let old_bytes = regular_file_length(path)?;
        let temporary_bytes =
            self.cache_bytes
                .checked_add(bytes.len() as u64)
                .ok_or(MapCacheError::Map(MapError::Limit(
                    "generated map cache bytes",
                )))?;
        if temporary_bytes > MAX_GENERATED_CACHE_BYTES {
            return Err(MapCacheError::Map(MapError::Limit(
                "generated map cache bytes",
            )));
        }
        self.check_new_entry_capacity()?;
        let next_cache_bytes = self
            .cache_bytes
            .checked_sub(old_bytes.unwrap_or(0))
            .and_then(|total| total.checked_add(bytes.len() as u64))
            .ok_or(MapCacheError::Map(MapError::Limit(
                "generated map cache bytes",
            )))?;
        if next_cache_bytes > MAX_GENERATED_CACHE_BYTES {
            return Err(MapCacheError::Map(MapError::Limit(
                "generated map cache bytes",
            )));
        }
        atomic_write_file(path, bytes, sync_parent)?;
        self.cache_bytes = next_cache_bytes;
        if old_bytes.is_none() {
            self.account_new_entry();
        }
        Ok(())
    }

    pub(in crate::map_cache) fn sync_image_directories(&mut self) -> Result<(), MapCacheError> {
        if self.pending_image_directories.iter().all(|mask| *mask == 0)
            && self.pending_image_plane_parents == 0
            && !self.pending_image_terrain_parent
        {
            return Ok(());
        }
        let mut path = self.partial.join("terrain");
        for (plane, mask) in self.pending_image_directories.iter_mut().enumerate() {
            if *mask == 0 && self.pending_image_plane_parents & (1 << plane) == 0 {
                continue;
            }
            let plane_name = [b'p', b'0' + plane as u8];
            path.push(std::str::from_utf8(&plane_name).expect("ASCII terrain plane"));
            while *mask != 0 {
                let lod = mask.trailing_zeros() as u8;
                let mut lod_name = [b'l', b'0' + lod / 10, b'0' + lod % 10];
                let name = if lod < 10 {
                    lod_name[1] = lod_name[2];
                    &lod_name[..2]
                } else {
                    &lod_name[..]
                };
                path.push(std::str::from_utf8(name).expect("ASCII terrain LOD"));
                sync_directory(&path)?;
                path.pop();
                *mask &= !(1 << lod);
            }
            if self.pending_image_plane_parents & (1 << plane) != 0 {
                sync_directory(&path)?;
                self.pending_image_plane_parents &= !(1 << plane);
            }
            path.pop();
        }
        if self.pending_image_terrain_parent {
            sync_directory(&path)?;
            self.pending_image_terrain_parent = false;
        }
        Ok(())
    }

    pub(in crate::map_cache) fn persist_checkpoint(&mut self) -> Result<(), MapCacheError> {
        if !self.checkpoint_dirty {
            return Ok(());
        }
        // Each PNG file is synced before complete_unit records its receipt.
        // Sync changed tile directories and new parents from children upward.
        // The checkpoint parent sync also commits the new terrain directory.
        // A queued cancellation can drop the cursor without another step.
        // Treat it like a crash: resume verifies this durable batch, then
        // verifies or regenerates every uncheckpointed tile before publication.
        self.sync_image_directories()?;
        let bytes = self.checkpoint.encode()?;
        self.write_counted(&self.partial.join("checkpoint.json"), &bytes, true)?;
        self.checkpoint_dirty = false;
        self.pending_image_tiles = 0;
        Ok(())
    }

    pub(in crate::map_cache) fn report(&self, stage: MapStage, message: String) {
        self.report_progress(
            stage,
            self.checkpoint.completed.as_slice().len() as u32,
            self.checkpoint.planned_units,
            message,
        );
    }

    /// Producer-facing stage update. `completed`/`total` are the raster
    /// units, which may lead the published checkpoint during a neighborhood bake.
    pub fn report_progress(
        &self,
        stage: MapStage,
        completed: u32,
        total: u32,
        message: impl Into<String>,
    ) {
        (self.progress)(MapProgress {
            stage,
            completed,
            total,
            message: message.into(),
        });
    }

    pub(in crate::map_cache) fn finish(
        mut self,
        output: BakeOutput,
    ) -> Result<Arc<PathBuf>, MapCacheError> {
        if self.is_cancelled() {
            if self.checkpoint_dirty {
                self.persist_checkpoint()?;
            }
            return Err(MapCacheError::Cancelled);
        }
        if self.checkpoint.completed.as_slice().len() != self.checkpoint.planned_units as usize {
            if self.checkpoint_dirty {
                self.persist_checkpoint()?;
            }
            return Err(MapCacheError::Map(MapError::Invalid(
                "incomplete map artifact",
            )));
        }
        // A catalogue's completion manifest commits its single payload in this
        // invocation. A publishing checkpoint would be immediately superseded.
        // Cancellation and incomplete work still persist their checkpoint above.
        if matches!(self.identity, ArtifactIdentity::Image(_)) {
            self.checkpoint.stage = BakeStage::Publishing;
            self.checkpoint_dirty = true;
            self.persist_checkpoint()?;
        }
        self.report(MapStage::Publishing, "writing completion receipt".into());
        let manifest = match (self.identity, output) {
            (ArtifactIdentity::Catalogue(_), BakeOutput::Catalogue(mut manifest)) => {
                manifest.payload =
                    read_receipt(&self.partial.join("client-pois.json"), MAX_JSON_BYTES)?;
                let bytes = encode_json_bounded(&manifest)?;
                let checked = CatalogueManifest::decode(&bytes)?;
                let payload = read_bounded(&self.partial.join("client-pois.json"), MAX_JSON_BYTES)?;
                checked.read_payload(&payload)?;
                bytes
            }
            (ArtifactIdentity::Image(_), BakeOutput::Images(manifest)) => manifest.encode()?,
            _ => return Err(MapCacheError::Map(MapError::Invalid("artifact manifest"))),
        };
        self.write_counted(&self.partial.join("manifest.json"), &manifest, true)?;
        Ok(self.partial)
    }
}
