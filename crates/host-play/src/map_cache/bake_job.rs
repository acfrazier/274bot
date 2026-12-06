//! The cooperative map bake job: census, preparation and setup.

use crate::map_cache::census::{
    ArtifactRootId, ArtifactRootSummary, CacheCensusCursor, CacheCensusResult,
};
use crate::map_cache::demand::DEMAND_BAKE_IMAGES;
use crate::map_cache::error::MapCacheError;
use crate::map_cache::job::{JobKey, MapBakeJobStage, OpenReady};
use crate::map_cache::layout::{compare_root_id, MapCacheRoot};
use crate::map_cache::profile::{cache_root_key, ArtifactKind, MapProfileDescriptor};
use crate::map_cache::prune::PruneCursor;
use crate::map_cache::ready::{real_directory, ReadyMap};
use crate::map_cache::request::{
    BakeOutput, BakeRequest, MapBakeCursor, MapBakeCursorOutput, MapBakeInput, MapBakeProducer,
    MapProgressSnapshot,
};
use crate::map_cache::writer::BakeWriter;
use crate::map_cache::ShippedSource;
#[cfg(test)]
use crate::map_cache::{
    MAP_BAKE_TEST_DISPATCHES, MAP_BAKE_TEST_DISPATCH_NANOS, MAP_BAKE_TEST_MAX_DISPATCH_NANOS,
};
use crate::map_cache::{MAX_ARTIFACT_ROOT_ENTRIES, MAX_GENERATED_CACHE_BYTES};
use nav_planner::map::formats::{ShippedCatalogue, ShippedImages};
use nav_planner::map::MapError;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::Arc;

mod cursor;
mod step;

#[cfg(test)]
pub(in crate::map_cache) struct MapBakeTestStepTimer(std::time::Instant);

#[cfg(test)]
impl MapBakeTestStepTimer {
    pub(in crate::map_cache) fn start() -> Self {
        Self(std::time::Instant::now())
    }
}

#[cfg(test)]
impl Drop for MapBakeTestStepTimer {
    fn drop(&mut self) {
        let elapsed_nanos = self.0.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
        MAP_BAKE_TEST_DISPATCHES.fetch_add(1, AtomicOrdering::Relaxed);
        MAP_BAKE_TEST_DISPATCH_NANOS.fetch_add(elapsed_nanos, AtomicOrdering::Relaxed);
        MAP_BAKE_TEST_MAX_DISPATCH_NANOS.fetch_max(elapsed_nanos, AtomicOrdering::Relaxed);
    }
}

pub(super) struct MapBakeJob {
    pub(in crate::map_cache) input: MapBakeInput,
    pub(in crate::map_cache) root: MapCacheRoot,
    pub(in crate::map_cache) producer: Arc<dyn MapBakeProducer>,
    pub(in crate::map_cache) shipped: Option<Arc<ShippedSource>>,
    pub(in crate::map_cache) descriptor: MapProfileDescriptor,
    pub(in crate::map_cache) request: BakeRequest,
    pub(in crate::map_cache) demand: Arc<AtomicUsize>,
    pub(in crate::map_cache) cancel: Arc<AtomicBool>,
    pub(in crate::map_cache) lock_path: PathBuf,
    pub(in crate::map_cache) ready_path: Arc<PathBuf>,
    pub(in crate::map_cache) stage: MapBakeJobStage,
    pub(in crate::map_cache) paths_prepared: bool,
    pub(in crate::map_cache) after_census: MapBakeJobStage,
    pub(in crate::map_cache) cursor: Option<Box<dyn MapBakeCursor>>,
    pub(in crate::map_cache) cursor_is_shipped: bool,
    pub(in crate::map_cache) shipped_checked: bool,
    pub(in crate::map_cache) shipped_bundle: Option<ShippedImages>,
    pub(in crate::map_cache) shipped_catalogue_bundle: Option<ShippedCatalogue>,
    pub(in crate::map_cache) local_bake_started: bool,
    pub(in crate::map_cache) writer: Option<BakeWriter>,
    pub(in crate::map_cache) cursor_output: Option<MapBakeCursorOutput>,
    pub(in crate::map_cache) bake_output: Option<BakeOutput>,
    pub(in crate::map_cache) ready_result: Option<ReadyMap>,
    pub(in crate::map_cache) census_cursor: Option<CacheCensusCursor>,
    pub(in crate::map_cache) census_result: Option<CacheCensusResult>,
    pub(in crate::map_cache) prune_cursor: Option<PruneCursor>,
    pub(in crate::map_cache) recovery_passes: u32,
    pub(in crate::map_cache) roots_pruned: u32,
    pub(in crate::map_cache) last_cursor_progress: Option<MapProgressSnapshot>,
    pub(in crate::map_cache) progress_boundary: bool,
}

impl MapBakeJob {
    pub(in crate::map_cache) fn new(
        input: MapBakeInput,
        root: MapCacheRoot,
        producer: Arc<dyn MapBakeProducer>,
        shipped: Option<Arc<ShippedSource>>,
        request: BakeRequest,
        demand: Arc<AtomicUsize>,
    ) -> Result<Self, MapCacheError> {
        let descriptor = request.descriptor.clone();
        let key = cache_root_key(descriptor.revision(), input.artifact);
        let expected_job = JobKey::for_revision(descriptor.revision());
        if input.key != expected_job
            || request.artifact != input.artifact
            || request.partial_dir.as_os_str().is_empty()
        {
            return Err(MapCacheError::Map(MapError::Identity));
        }
        let ready_path = Arc::new(match input.artifact {
            ArtifactKind::Catalogue => root.catalogue_dir(descriptor.revision()),
            ArtifactKind::Images => root.image_dir(descriptor.revision()),
        });
        let lock_path = root.lock_path(descriptor.revision(), input.artifact, key);
        let census_cursor = CacheCensusCursor::new(root.clone());
        Ok(Self {
            input,
            root,
            producer,
            shipped,
            descriptor,
            request,
            demand,
            cancel: Arc::new(AtomicBool::new(false)),
            lock_path,
            ready_path,
            stage: MapBakeJobStage::PreparePaths,
            paths_prepared: false,
            after_census: MapBakeJobStage::OpenExisting,
            cursor: None,
            cursor_is_shipped: false,
            shipped_checked: false,
            shipped_bundle: None,
            shipped_catalogue_bundle: None,
            local_bake_started: false,
            writer: None,
            cursor_output: None,
            bake_output: None,
            ready_result: None,
            census_cursor: Some(census_cursor),
            census_result: None,
            prune_cursor: None,
            recovery_passes: 0,
            roots_pruned: 0,
            last_cursor_progress: None,
            progress_boundary: false,
        })
    }

    pub(in crate::map_cache) fn open_ready(&self) -> Result<OpenReady, MapCacheError> {
        let census = self
            .census_result
            .as_ref()
            .ok_or(MapCacheError::Map(MapError::Path))?;
        let Some(mut capacity) = self.root.try_acquire_capacity()? else {
            return Ok(OpenReady::Busy);
        };
        if capacity.generation() != census.generation {
            return Ok(OpenReady::Stale);
        }
        let Some(catalogue) = self
            .root
            .open_catalogue(self.descriptor.revision(), &mut capacity)?
        else {
            return Ok(OpenReady::Ready(None));
        };
        let images = if self.input.artifact == ArtifactKind::Images {
            self.root
                .open_images(self.descriptor.revision(), &mut capacity)?
        } else {
            None
        };
        Ok(OpenReady::Ready(Some(ReadyMap { catalogue, images })))
    }

    pub(in crate::map_cache) fn prepare_paths(&mut self) -> Result<bool, MapCacheError> {
        if self.input.artifact == ArtifactKind::Images
            && self.demand.load(AtomicOrdering::Acquire) != DEMAND_BAKE_IMAGES
            && !real_directory(&self.ready_path)?
        {
            self.ensure_shipped_images_bundle();
            if self.shipped_bundle.is_none() {
                return Ok(true);
            }
        }
        let Some(mut capacity) = self.root.try_acquire_capacity()? else {
            return Ok(false);
        };
        let kinds = [
            Some(ArtifactKind::Catalogue),
            (self.input.artifact == ArtifactKind::Images).then_some(ArtifactKind::Images),
        ];
        let mut changed = false;
        for kind in kinds.into_iter().flatten() {
            let key = cache_root_key(self.descriptor.revision(), kind);
            changed |= self
                .root
                .ensure_kind_dir(self.descriptor.revision(), kind)?;
            changed |= self
                .root
                .ensure_key_lock_file(self.descriptor.revision(), kind, key)?;
        }
        if changed {
            capacity.bump()?;
        }
        self.paths_prepared = true;
        Ok(true)
    }

    pub(in crate::map_cache) fn start_census(&mut self) {
        if !matches!(
            self.stage,
            MapBakeJobStage::PreparePaths | MapBakeJobStage::Census | MapBakeJobStage::Prune
        ) {
            self.after_census = self.stage;
        }
        self.census_result = None;
        self.census_cursor = None;
        self.census_cursor = Some(CacheCensusCursor::new(self.root.clone()));
        self.stage = MapBakeJobStage::Census;
    }

    pub(in crate::map_cache) fn start_prune(
        &mut self,
        census: &CacheCensusResult,
        root_index: usize,
    ) -> Result<(), MapCacheError> {
        self.prune_cursor = Some(PruneCursor::new(
            self.root.clone(),
            &census.roots[root_index],
            census.generation,
        )?);
        self.recovery_passes = self
            .recovery_passes
            .checked_add(1)
            .ok_or(MapCacheError::Map(MapError::Limit(
                "map-cache recovery passes",
            )))?;
        self.census_result = None;
        self.census_cursor = None;
        self.stage = MapBakeJobStage::Prune;
        Ok(())
    }

    pub(in crate::map_cache) fn accept_census(
        &mut self,
        census: CacheCensusResult,
    ) -> Result<(), MapCacheError> {
        if census.foreign_tree {
            return Err(MapCacheError::Map(MapError::Path));
        }
        if let Some(index) = census.roots.iter().position(|root| root.marked_for_prune) {
            return self.start_prune(&census, index);
        }
        if census.overrun.is_some() || census.bytes > MAX_GENERATED_CACHE_BYTES {
            if let Some(index) = Self::lru_prune_candidate(&census) {
                return self.start_prune(&census, index);
            }
            return Err(MapCacheError::Map(MapError::Limit(
                if census.overrun.is_some() {
                    "map-cache census bounds"
                } else {
                    "generated map cache bytes"
                },
            )));
        }
        self.validate_census_targets(&census)?;
        self.report_recovery_passes(&census);
        self.census_cursor = None;
        self.census_result = Some(census);
        let usage = self.writer_usage()?;
        if usage.artifact_entries == 0
            && (self.writer.is_some()
                || matches!(
                    self.after_census,
                    MapBakeJobStage::Serialize | MapBakeJobStage::Finish | MapBakeJobStage::Publish
                ))
        {
            self.reset_after_concurrent_prune();
        } else if let Some(writer) = &mut self.writer {
            // Other keys can change while this job yields. Its next write must
            // use the refreshed whole-cache totals, not its original census.
            writer.cache_bytes = usage.bytes;
            writer.cache_entries = usage.entries;
            writer.cache_product_entries = usage.product_entries;
            writer.artifact_entries = usage.artifact_entries;
        }
        self.stage = self.after_census;
        Ok(())
    }

    fn lru_prune_candidate(census: &CacheCensusResult) -> Option<usize> {
        census
            .roots
            .iter()
            .enumerate()
            .filter(|(_, root)| {
                root.fully_censused
                    && root.safe_to_prune
                    && !root.publication_busy
                    && root.identity.is_some()
                    && root.entries <= MAX_ARTIFACT_ROOT_ENTRIES
            })
            .min_by(|(_, a), (_, b)| Self::prune_order(a, b))
            .map(|(index, _)| index)
    }

    fn prune_order(a: &ArtifactRootSummary, b: &ArtifactRootSummary) -> std::cmp::Ordering {
        a.lru.cmp(&b.lru).then_with(|| compare_root_id(a.id, b.id))
    }

    fn report_recovery_passes(&mut self, census: &CacheCensusResult) {
        if self.recovery_passes == 0 {
            return;
        }
        api::host_log!(
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Info,
            "map cache recovery passes={} roots_pruned={} entries={} bytes={}",
            self.recovery_passes,
            self.roots_pruned,
            census.entries,
            census.bytes
        );
        self.recovery_passes = 0;
        self.roots_pruned = 0;
    }

    fn reset_after_concurrent_prune(&mut self) {
        // A completed concurrent prune removed this unpublished partial.
        // Rebuild from its now-empty durable state, never from stale tile
        // receipts retained by the old cursor.
        self.writer = None;
        self.cursor = None;
        self.cursor_output = None;
        self.bake_output = None;
        self.cursor_is_shipped = false;
        self.shipped_checked = false;
        self.shipped_bundle = None;
        self.shipped_catalogue_bundle = None;
        self.after_census = MapBakeJobStage::OpenExisting;
    }

    pub(in crate::map_cache) fn validate_census_targets(
        &self,
        census: &CacheCensusResult,
    ) -> Result<(), MapCacheError> {
        let kinds = [
            Some(ArtifactKind::Catalogue),
            (self.input.artifact == ArtifactKind::Images).then_some(ArtifactKind::Images),
        ];
        for kind in kinds.into_iter().flatten() {
            let id = ArtifactRootId {
                revision: self.descriptor.revision(),
                kind,
                key: cache_root_key(self.descriptor.revision(), kind),
                partial: false,
            };
            for partial in [false, true] {
                let root_id = ArtifactRootId { partial, ..id };
                if let Some(root) = census
                    .roots
                    .iter()
                    .find(|root| root.id == root_id && root.root_exists)
                {
                    if !root.fully_censused
                        || (!partial && (!root.safe_to_prune || root.identity.is_none()))
                    {
                        return Err(MapCacheError::Map(MapError::Path));
                    }
                }
            }
        }
        Ok(())
    }

    pub(in crate::map_cache) fn ensure_shipped_images_bundle(&mut self) {
        if self.shipped_checked {
            return;
        }
        self.shipped_checked = true;
        self.shipped_bundle = self
            .shipped
            .as_ref()
            .and_then(|source| source.images_bundle(self.descriptor.revision()));
    }

    pub(in crate::map_cache) fn ensure_shipped_catalogue_bundle(&mut self) {
        if self.shipped_checked {
            return;
        }
        self.shipped_checked = true;
        self.shipped_catalogue_bundle = self
            .shipped
            .as_ref()
            .and_then(|source| source.catalogue_bundle(self.descriptor.revision()));
    }

    pub(in crate::map_cache) fn ready_satisfies(&mut self, ready: &ReadyMap) -> bool {
        match self.input.artifact {
            ArtifactKind::Catalogue => true,
            ArtifactKind::Images if ready.images.is_some() => true,
            ArtifactKind::Images
                if self.demand.load(AtomicOrdering::Acquire) == DEMAND_BAKE_IMAGES =>
            {
                false
            }
            ArtifactKind::Images => {
                self.ensure_shipped_images_bundle();
                self.shipped_bundle.is_none()
            }
        }
    }
}
