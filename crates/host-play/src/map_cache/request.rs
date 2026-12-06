//! Bake requests, producer and cursor contracts, and their charges.

use crate::map_cache::demand::{BakePlan, MapStage};
use crate::map_cache::error::MapCacheError;
use crate::map_cache::job::JobKey;
use crate::map_cache::layout::MapCacheRoot;
use crate::map_cache::profile::{
    cache_root_key, ArtifactKind, MapProfileDescriptor, PreparedMapInput,
};
use crate::map_cache::ready::ReadyMap;
use crate::map_cache::writer::BakeWriter;
use crate::map_cache::MAP_PROGRESS_UNKNOWN_STEP;
use api::work::{MapBakePhase, WorkCharge};
use nav_planner::map::cache::{ArtifactIdentity, BakeStage, CompletedUnit};
use nav_planner::map::formats::{CatalogueManifest, ClientPois, ImageManifest};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A worker request passed to B's decoder/raster producer.  `input` owns the
/// profile's second Arc lease for the complete worker lifetime.
#[derive(Clone)]
pub struct BakeRequest {
    pub(in crate::map_cache) artifact: ArtifactKind,
    pub(in crate::map_cache) descriptor: MapProfileDescriptor,
    pub(in crate::map_cache) partial_dir: Arc<PathBuf>,
}

impl fmt::Debug for BakeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BakeRequest")
            .field("artifact", &self.artifact)
            .field("descriptor", &self.descriptor)
            .field("partial_dir", &self.partial_dir)
            .finish()
    }
}

impl BakeRequest {
    pub fn artifact(&self) -> ArtifactKind {
        self.artifact
    }
    pub fn descriptor(&self) -> &MapProfileDescriptor {
        &self.descriptor
    }
    pub fn partial_dir(&self) -> &Path {
        self.partial_dir.as_path()
    }
    pub(crate) fn partial_dir_arc(&self) -> &Arc<PathBuf> {
        &self.partial_dir
    }
    pub fn input(&self) -> Option<&PreparedMapInput> {
        self.descriptor.input()
    }
    /// Borrow the verified client snapshot for one producer call. The
    /// descriptor's prepared-cache Arc remains owned by the worker request,
    /// so the returned paths cannot outlive that lease.
    pub fn client_input<'a>(
        &'a self,
    ) -> Result<nav_planner::map::producer::ClientMapInput<'a>, MapCacheError> {
        let input = self
            .descriptor
            .input()
            .ok_or(MapCacheError::NoPreparedCache)?;
        nav_planner::map::producer::ClientMapInput::new(
            input.revision(),
            input.jag_dir(),
            input.snapshot_dir(),
        )
        .map_err(MapCacheError::Map)
    }
    pub fn identity(&self) -> ArtifactIdentity {
        match self.artifact {
            ArtifactKind::Catalogue => {
                ArtifactIdentity::Catalogue(self.descriptor.catalogue_identity())
            }
            ArtifactKind::Images => ArtifactIdentity::Image(self.descriptor.image_identity()),
        }
    }
}

pub(super) fn bake_request(
    root: &MapCacheRoot,
    descriptor: MapProfileDescriptor,
    artifact: ArtifactKind,
) -> BakeRequest {
    let key = cache_root_key(descriptor.revision(), artifact);
    BakeRequest {
        artifact,
        partial_dir: Arc::new(root.partial_dir(descriptor.revision(), artifact, key)),
        descriptor,
    }
}

/// B owns format decoding/raster policy; D owns demand, persistence and
/// publication. A cursor performs bounded units and retains only resumable
/// state; the host records each verified unit and owns the final publication.
pub trait MapBakeProducer: Send + Sync + 'static {
    /// Conservative retained/scratch/result reservation from identities and
    /// path metadata only. Must not open files or construct a cursor.
    fn charge(&self, request: &BakeRequest) -> Result<WorkCharge, MapCacheError>;
    fn cursor(
        &self,
        request: &BakeRequest,
        partial_dir: Arc<PathBuf>,
    ) -> Result<Box<dyn MapBakeCursor>, MapCacheError>;
}

#[derive(Debug, Clone, Copy)]
pub struct MapProgressSnapshot {
    pub stage: MapStage,
    pub completed: u32,
    pub total: Option<u32>,
}

pub(super) fn normalize_cursor_progress(progress: MapProgressSnapshot) -> MapProgressSnapshot {
    MapProgressSnapshot {
        total: progress.total.filter(|total| *total != 0),
        ..progress
    }
}

pub(in crate::map_cache) fn cursor_progress_bucket(progress: MapProgressSnapshot) -> u32 {
    match progress.total {
        Some(total) if total != 0 => {
            (u64::from(progress.completed.min(total)) * 100 / u64::from(total)) as u32
        }
        _ => progress.completed / MAP_PROGRESS_UNKNOWN_STEP,
    }
}

pub(super) fn should_publish_cursor_progress(
    previous: Option<MapProgressSnapshot>,
    progress: MapProgressSnapshot,
    final_progress: bool,
) -> bool {
    if final_progress {
        return true;
    }
    let Some(previous) = previous else {
        return true;
    };
    previous.stage != progress.stage
        || previous.total != progress.total
        || cursor_progress_bucket(previous) != cursor_progress_bucket(progress)
}

pub(super) fn cursor_progress_boundary(
    previous: Option<MapProgressSnapshot>,
    progress: MapProgressSnapshot,
    final_progress: bool,
) -> bool {
    final_progress
        || previous.is_none_or(|previous| {
            previous.stage != progress.stage || previous.total != progress.total
        })
}

pub trait MapBakeCursor: Send + 'static {
    /// Exact artifact plan once all incremental preflight is complete.
    fn plan(&self) -> Option<BakePlan>;
    /// The writer remains absent only while a cursor is still discovering its plan.
    /// Without a writer, preflight uses only immutable inputs, not cache output.
    /// Yield when the plan becomes available so the job can acquire cache ownership.
    fn step(
        &mut self,
        context: &mut api::work::StepContext<'_, api::work::MapBakePhase>,
        writer: Option<&mut BakeWriter>,
    ) -> Result<MapBakeCursorStep, MapCacheError>;
    fn progress(&self) -> MapProgressSnapshot;
    /// Receipts completed or adopted by the cursor since the preceding step.
    /// The job persists full image batches and flushes the remainder at completion.
    fn take_completed_units(&mut self) -> Vec<CompletedUnit>;
}

pub enum MapBakeCursorOutput {
    Catalogue(ClientPois),
    Images(ImageManifest),
}

pub enum MapBakeCursorStep {
    Yielded,
    Completed(MapBakeCursorOutput),
    Cancelled,
    Rejected(MapCacheError),
}

#[derive(Debug, Clone, Copy)]
pub(super) struct MapBakeInput {
    pub(in crate::map_cache) key: JobKey,
    pub(in crate::map_cache) generation: u64,
    pub(in crate::map_cache) artifact: ArtifactKind,
    pub(in crate::map_cache) charge: WorkCharge,
}

pub(super) struct MapBakeResult {
    pub(in crate::map_cache) key: JobKey,
    pub(in crate::map_cache) generation: u64,
    pub(in crate::map_cache) artifact: ArtifactKind,
    pub(in crate::map_cache) ready: ReadyMap,
}

pub enum BakeOutput {
    Catalogue(CatalogueManifest),
    Images(ImageManifest),
}

impl fmt::Debug for BakeOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Catalogue(manifest) => f.debug_tuple("Catalogue").field(manifest).finish(),
            Self::Images(manifest) => f.debug_tuple("Images").field(manifest).finish(),
        }
    }
}

pub(super) fn stage_to_progress(stage: BakeStage) -> MapStage {
    match stage {
        BakeStage::Catalogue => MapStage::DerivingPois,
        BakeStage::BaseTerrain => MapStage::BakingPlane,
        BakeStage::Downsample => MapStage::BuildingZoomLevels,
        BakeStage::Publishing => MapStage::Publishing,
    }
}

pub(super) fn map_stage_from_progress(phase: u16) -> Option<MapStage> {
    match MapBakePhase::ALL.get(usize::from(phase))? {
        MapBakePhase::ReadingCache => Some(MapStage::ReadingCache),
        MapBakePhase::DerivingPois => Some(MapStage::DerivingPois),
        MapBakePhase::BakingPlane => Some(MapStage::BakingPlane),
        MapBakePhase::BuildingZoomLevels => Some(MapStage::BuildingZoomLevels),
        MapBakePhase::Publishing => Some(MapStage::Publishing),
    }
}
