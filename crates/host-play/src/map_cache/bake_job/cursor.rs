//! Cursor creation and checkpoint progress for the bake job.

use crate::map_cache::bake_job::MapBakeJob;
use crate::map_cache::census::ArtifactRootId;
use crate::map_cache::demand::{BakePlan, MapProgress, DEMAND_BAKE_IMAGES};
use crate::map_cache::error::MapCacheError;
use crate::map_cache::job::{map_bake_phase, ExclusiveAcquire, MutationLock};
use crate::map_cache::lock::PublishLock;
use crate::map_cache::profile::{cache_root_key, ArtifactKind};
use crate::map_cache::prune::read_prune_marker;
use crate::map_cache::ready::ReadyMap;
use crate::map_cache::request::{
    cursor_progress_boundary, normalize_cursor_progress, should_publish_cursor_progress,
    BakeOutput, MapBakeCursorOutput, MapBakeResult, MapProgressSnapshot,
};
use crate::map_cache::writer::{BakeWriter, CacheUsage};
#[cfg(test)]
use crate::map_cache::MAP_BAKE_TEST_UNITS;
use api::work::{Checkpoint as WorkCheckpoint, MapBakePhase, StepContext, StepOutcome};
use nav_planner::map::cache::{CompletedUnit, UnitKey};
use nav_planner::map::formats::{CatalogueManifest, PayloadReceipt};
use nav_planner::map::identity::{Digest, CATALOGUE_SCHEMA};
use nav_planner::map::MapError;
use std::path::PathBuf;
use std::sync::atomic::Ordering as AtomicOrdering;
use std::sync::Arc;

impl MapBakeJob {
    pub(in crate::map_cache) fn begin_cursor(&mut self) -> Result<bool, MapCacheError> {
        if self.cursor.is_some() {
            return Ok(true);
        }
        let partial_dir = Arc::clone(&self.request.partial_dir);
        if !self.local_bake_started {
            if self.install_shipped_cursor(&partial_dir)? {
                return Ok(true);
            }
            if self.input.artifact == ArtifactKind::Images
                && self.demand.load(AtomicOrdering::Acquire) != DEMAND_BAKE_IMAGES
            {
                return Ok(false);
            }
            self.local_bake_started = true;
        }
        self.cursor = Some(self.producer.cursor(&self.request, partial_dir)?);
        self.cursor_is_shipped = false;
        Ok(true)
    }

    fn install_shipped_cursor(
        &mut self,
        partial_dir: &Arc<PathBuf>,
    ) -> Result<bool, MapCacheError> {
        match self.input.artifact {
            ArtifactKind::Catalogue => {
                self.ensure_shipped_catalogue_bundle();
                let Some(bundle) = self.shipped_catalogue_bundle.take() else {
                    return Ok(false);
                };
                let Some(source) = &self.shipped else {
                    return Err(MapCacheError::Map(MapError::Invalid(
                        "shipped source absent",
                    )));
                };
                self.cursor = Some(source.catalogue_cursor(bundle)?);
            }
            ArtifactKind::Images => {
                self.ensure_shipped_images_bundle();
                let Some(bundle) = self.shipped_bundle.take() else {
                    return Ok(false);
                };
                let Some(source) = &self.shipped else {
                    return Err(MapCacheError::Map(MapError::Invalid(
                        "shipped source absent",
                    )));
                };
                self.cursor = Some(source.images_cursor(bundle, Arc::clone(partial_dir))?);
            }
        }
        self.cursor_is_shipped = true;
        Ok(true)
    }
    pub(in crate::map_cache) fn writer_usage(&self) -> Result<CacheUsage, MapCacheError> {
        let census = self
            .census_result
            .as_ref()
            .ok_or(MapCacheError::Map(MapError::Path))?;
        let id = ArtifactRootId {
            revision: self.descriptor.revision(),
            kind: self.input.artifact,
            key: cache_root_key(self.descriptor.revision(), self.input.artifact),
            partial: true,
        };
        Ok(CacheUsage::for_root(census, id))
    }

    pub(in crate::map_cache) fn open_writer(
        &mut self,
        plan: BakePlan,
    ) -> Result<(), MapCacheError> {
        let progress: Arc<dyn Fn(MapProgress) + Send + Sync> = Arc::new(|_| {});
        let mut writer = BakeWriter::open_at(
            &self.root,
            &self.request,
            plan,
            Arc::clone(&self.cancel),
            progress,
            self.writer_usage()?,
        )?;
        if self.input.artifact == ArtifactKind::Images {
            writer.set_stage(plan.stage, "preparing map artifact")?;
        }
        self.writer = Some(writer);
        Ok(())
    }

    pub(in crate::map_cache) fn acquire_exclusive(
        &mut self,
    ) -> Result<ExclusiveAcquire, MapCacheError> {
        let census = self
            .census_result
            .as_ref()
            .ok_or(MapCacheError::Map(MapError::Path))?;
        let Some(mut capacity) = self.root.try_acquire_capacity()? else {
            return Ok(ExclusiveAcquire::Busy);
        };
        if capacity.generation() != census.generation {
            return Ok(ExclusiveAcquire::Stale);
        }
        let Some(key) = PublishLock::try_acquire(&self.lock_path)? else {
            return Ok(ExclusiveAcquire::Busy);
        };
        let root_id = ArtifactRootId {
            revision: self.descriptor.revision(),
            kind: self.input.artifact,
            key: cache_root_key(self.descriptor.revision(), self.input.artifact),
            partial: false,
        };
        let marker_path = self.root.prune_marker_path(root_id);
        if read_prune_marker(&marker_path, root_id.revision, root_id.kind, root_id.key)?.is_some() {
            return Ok(ExclusiveAcquire::Busy);
        }
        let generation = capacity.bump()?;
        self.census_result
            .as_mut()
            .ok_or(MapCacheError::Map(MapError::Path))?
            .generation = generation;
        Ok(ExclusiveAcquire::Locked(MutationLock {
            _capacity: capacity,
            _key: key,
        }))
    }
    pub(in crate::map_cache) fn record_completed_units(
        &mut self,
        units: Vec<CompletedUnit>,
    ) -> Result<(), MapCacheError> {
        if units.is_empty() {
            return Ok(());
        }
        let writer = self
            .writer
            .as_mut()
            .ok_or(MapCacheError::Map(MapError::Invalid(
                "producer completed units before plan",
            )))?;
        // New writes are already recorded; sorting lets the writer adopt
        // uncheckpointed resume files in canonical unit order.
        let mut units = units;
        units.sort_unstable_by_key(|unit| unit.key);
        for unit in units {
            writer.record_unit(unit.key, unit.payload)?;
        }
        Ok(())
    }

    pub(in crate::map_cache) fn publish_cursor_progress(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
        progress: MapProgressSnapshot,
        final_progress: bool,
    ) {
        let progress = normalize_cursor_progress(progress);
        let previous = self.last_cursor_progress;
        if !should_publish_cursor_progress(previous, progress, final_progress) {
            return;
        }
        context.publish_progress(
            map_bake_phase(progress.stage),
            progress.completed,
            progress.total,
        );
        self.last_cursor_progress = Some(progress);
        self.progress_boundary |= cursor_progress_boundary(previous, progress, final_progress);
    }

    pub(in crate::map_cache) fn persist_checkpoint(&mut self) -> Result<(), MapCacheError> {
        if let Some(writer) = &mut self.writer {
            // A catalogue has one all-or-nothing payload. Before that
            // payload exists, an empty checkpoint preserves no work.
            if writer.artifact() == ArtifactKind::Catalogue
                && writer.checkpoint.completed.as_slice().is_empty()
            {
                return Ok(());
            }
            writer.persist_checkpoint()?;
        }
        Ok(())
    }

    pub(in crate::map_cache) fn fail(
        &mut self,
        error: MapCacheError,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        StepOutcome::Failed(error)
    }

    pub(in crate::map_cache) fn cancel(&mut self) -> StepOutcome<MapBakeResult, MapCacheError> {
        self.cancel.store(true, AtomicOrdering::Release);
        StepOutcome::Yielded
    }

    pub(in crate::map_cache) fn finish_cancel(
        &mut self,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        if self
            .writer
            .as_ref()
            .is_some_and(|writer| writer.checkpoint_dirty)
        {
            match self.acquire_exclusive() {
                Ok(ExclusiveAcquire::Locked(_lock)) => {
                    if let Err(error) = self.persist_checkpoint() {
                        return self.fail(error);
                    }
                }
                // Without custody, retain the last durable batch for resume.
                Ok(ExclusiveAcquire::Busy | ExclusiveAcquire::Stale) => {}
                Err(error) => return self.fail(error),
            }
        }
        self.cancel()
    }

    pub(in crate::map_cache) fn consume_host_unit(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        let checkpoint = context.consume_unit();
        #[cfg(test)]
        MAP_BAKE_TEST_UNITS.fetch_add(1, AtomicOrdering::Relaxed);
        match checkpoint {
            WorkCheckpoint::Continue | WorkCheckpoint::Yield => StepOutcome::Yielded,
            WorkCheckpoint::Cancel(_) => self.cancel(),
        }
    }

    pub(in crate::map_cache) fn serialize_output(&mut self) -> Result<(), MapCacheError> {
        let output = self
            .cursor_output
            .take()
            .ok_or(MapCacheError::Map(MapError::Invalid(
                "map producer result absent",
            )))?;
        match output {
            MapBakeCursorOutput::Catalogue(pois) => {
                let identity = pois.identity;
                let payload = pois.encode()?;
                let payload_bytes = u32::try_from(payload.len())
                    .map_err(|_| MapCacheError::Map(MapError::Limit("catalogue payload")))?;
                self.writer
                    .as_mut()
                    .ok_or(MapCacheError::Map(MapError::Invalid(
                        "catalogue writer absent",
                    )))?
                    .publish_unit(UnitKey::ClientPois, &payload)?;
                self.bake_output = Some(BakeOutput::Catalogue(CatalogueManifest {
                    schema: CATALOGUE_SCHEMA,
                    identity,
                    key: identity.key()?,
                    record_count: u32::try_from(pois.records.as_slice().len())
                        .map_err(|_| MapCacheError::Map(MapError::Limit("POI count")))?,
                    payload: PayloadReceipt {
                        bytes: payload_bytes,
                        sha256: Digest::of(&payload),
                    },
                }));
            }
            MapBakeCursorOutput::Images(manifest) => {
                self.bake_output = Some(BakeOutput::Images(manifest));
            }
        }
        Ok(())
    }

    pub(in crate::map_cache) fn work_result(&self, ready: ReadyMap) -> MapBakeResult {
        MapBakeResult {
            key: self.input.key,
            generation: self.input.generation,
            artifact: self.input.artifact,
            ready,
        }
    }

    pub(in crate::map_cache) fn take_work_result(
        &mut self,
    ) -> Result<MapBakeResult, MapCacheError> {
        self.ready_result
            .take()
            .map(|ready| self.work_result(ready))
            .ok_or(MapCacheError::Map(MapError::Invalid("ready result absent")))
    }
}
