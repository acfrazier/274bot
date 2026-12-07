//! Owned resumable image bake: group building, tile adoption, base
//! rasterization, pyramid downsampling and manifest publication.

mod charge;
mod cursor;
mod phase;
mod publish;

use super::codec::{metrics_from, write_checkpoint, AtomicImageTileSink};
use super::types::{
    image_identity, ImageBakeError, ImageBakeOutcome, ImageBakeReport, ImagePlan, ImageTileSink,
    PlanStats, RasterProgress, RasterStage,
};
use super::MapError;
use crate::map::cache::{BakeStage, CompletedUnit, PartialEntry};
use crate::map::client_cache::LandSquare;
use crate::map::formats::{ImageManifest, TileReceipt};
use crate::map::identity::ImageIdentity;
use crate::map::producer::{drive_sync, ClientMapInput, ProducerStep};
use crate::map::spatial::TileKey;
use api_read::work::{StepContext, WorkPhase};
use client_data::map_cache::MapIndexEntry;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

pub(super) enum RasterBakePhase {
    Plan,
    BuildGroups,
    Adopt,
    StartBaseGroup,
    LoadNeighborLand,
    LoadNeighborLocs,
    RasterizeBase,
    EncodeBase,
    WriteBase,
    DownsampleCheckpoint,
    DownsampleScan,
    LoadParentChild,
    RasterizeParentRow,
    EncodeParent,
    WriteParent,
    ManifestReceipts,
    ManifestBuild,
    ManifestWrite,
    PauseCheckpoint,
    Complete,
}

enum RasterBakeAction {
    Transition,
    Unit,
    Backpressure,
    Paused,
    Completed,
}

/// Owned resumable image producer. It performs planning once, yields with the
/// complete plan before inspecting/adopting tiles, then publishes one tile at
/// a time. No operation file handle or borrowed input survives a yielded step.
pub struct ImageBakeCursor {
    pub(super) planner: Option<super::RasterPlanCursor>,
    pub(super) identity: ImageIdentity,
    pub(super) directory: Arc<PathBuf>,
    pub(super) phase: RasterBakePhase,
    pub(super) context: Option<super::RasterContext>,
    pub(super) plan: Option<ImagePlan>,
    pub(super) plan_stats: PlanStats,
    pub(super) progress: RasterProgress,
    pub(super) started: Instant,
    pub(super) groups_builder: BTreeMap<(i32, i32), Vec<u8>>,
    pub(super) groups: Vec<(i32, i32, Vec<u8>)>,
    pub(super) base_key_index: usize,
    pub(super) group_index: usize,
    pub(super) base_plane_index: usize,
    pub(super) neighbor_index: usize,
    pub(super) pending_neighbor: Option<(i32, i32, MapIndexEntry, LandSquare)>,
    pub(super) neighborhood: Option<super::render::Neighborhood>,
    pub(super) adoption_index: usize,
    pub(super) downsample_index: usize,
    pub(super) completed: Vec<CompletedUnit>,
    pub(super) completed_keys: BTreeSet<TileKey>,
    pub(super) completed_bytes: u64,
    pub(super) reported_completed: Vec<CompletedUnit>,
    pub(super) current_tile: Option<TileKey>,
    pub(super) rgba: Vec<u8>,
    pub(super) png: Vec<u8>,
    pub(super) compressed: Vec<u8>,
    pub(super) pixels: Vec<u8>,
    pub(super) parent_children: [Option<Vec<u8>>; 16],
    pub(super) parent_child_index: usize,
    pub(super) parent_row: usize,
    pub(super) receipts: Vec<TileReceipt>,
    pub(super) manifest: Option<ImageManifest>,
    pub(super) result: Option<ImageBakeReport>,
    pub(super) tracker: super::codec::MemoryTracker,
    pub(super) checkpoint_enabled: bool,
    pub(super) adopt_existing: bool,
    pub(super) checkpoint_stage: Option<BakeStage>,
    pub(super) paused_by_callback: bool,
    pub(super) completed_cursor: bool,
}

impl ImageBakeCursor {
    pub fn new(input: ClientMapInput<'_>, partial_dir: Arc<PathBuf>) -> Result<Self, MapError> {
        if partial_dir.as_os_str().is_empty() {
            return Err(MapError::Path);
        }
        let identity = image_identity(input)?;
        Ok(Self {
            planner: Some(super::RasterPlanCursor::new(input)?),
            identity,
            directory: partial_dir,
            phase: RasterBakePhase::Plan,
            context: None,
            plan: None,
            plan_stats: PlanStats::default(),
            progress: reading_cache_progress(),
            started: Instant::now(),
            groups_builder: BTreeMap::new(),
            groups: Vec::new(),
            base_key_index: 0,
            group_index: 0,
            base_plane_index: 0,
            neighbor_index: 0,
            pending_neighbor: None,
            neighborhood: None,
            adoption_index: 0,
            downsample_index: 0,
            completed: Vec::new(),
            completed_keys: BTreeSet::new(),
            completed_bytes: 0,
            reported_completed: Vec::new(),
            current_tile: None,
            rgba: Vec::new(),
            png: Vec::new(),
            compressed: Vec::new(),
            pixels: Vec::new(),
            parent_children: std::array::from_fn(|_| None),
            parent_child_index: 0,
            parent_row: 0,
            receipts: Vec::new(),
            manifest: None,
            result: None,
            tracker: super::codec::MemoryTracker::default(),
            checkpoint_enabled: false,
            adopt_existing: true,
            checkpoint_stage: None,
            paused_by_callback: false,
            completed_cursor: false,
        })
    }

    pub fn step<P: WorkPhase, S: ImageTileSink>(
        &mut self,
        context: &mut StepContext<'_, P>,
        sink: &mut S,
    ) -> Result<ProducerStep<ImageBakeReport>, ImageBakeError<S::Error>> {
        let mut keep_running = |_: RasterProgress| true;
        self.step_with(context, sink, &mut keep_running)
    }

    pub fn plan(&self) -> Option<&ImagePlan> {
        self.plan.as_ref()
    }

    pub fn planned_units(&self) -> Option<u32> {
        self.plan
            .as_ref()
            .and_then(|plan| u32::try_from(plan.tiles.len()).ok())
    }

    pub fn progress(&self) -> RasterProgress {
        self.progress
    }

    pub fn take_completed_units(&mut self) -> Vec<CompletedUnit> {
        std::mem::take(&mut self.reported_completed)
    }

    pub(super) fn enable_checkpointing(&mut self) {
        self.checkpoint_enabled = true;
        self.adopt_existing = false;
    }

    pub(super) fn was_paused_by_callback(&self) -> bool {
        self.paused_by_callback
    }
}

fn check_partial_image(partial: &PartialEntry, identity: &ImageIdentity) -> Result<(), MapError> {
    let crate::map::cache::ArtifactIdentity::Image(partial_identity) = partial.identity() else {
        return Err(MapError::Invalid("image cache artifact"));
    };
    if partial_identity.revision != identity.revision {
        return Err(MapError::Invalid("image cache revision"));
    }
    Ok(())
}

fn paused_if_stopped(
    keep_running: &mut impl FnMut(RasterProgress) -> bool,
    started: Instant,
) -> Option<ImageBakeOutcome> {
    if keep_running(reading_cache_progress()) {
        None
    } else {
        Some(paused_outcome(
            &[],
            PlanStats::default(),
            0,
            started.elapsed(),
        ))
    }
}

pub fn bake_images_to_partial(
    input: ClientMapInput<'_>,
    partial: &PartialEntry,
    mut keep_running: impl FnMut(RasterProgress) -> bool,
) -> Result<ImageBakeOutcome, MapError> {
    let started = Instant::now();
    let identity = image_identity(input)?;
    check_partial_image(partial, &identity)?;
    if let Some(outcome) = paused_if_stopped(&mut keep_running, started) {
        return Ok(outcome);
    }
    fs::create_dir_all(partial.directory())?;
    let mut cursor = ImageBakeCursor::new(input, Arc::new(partial.directory().to_owned()))?;
    let mut sink = AtomicImageTileSink::new(partial.directory());
    let mut restored = false;
    drive_sync(|context| {
        let step = cursor
            .step_with(context, &mut sink, &mut keep_running)
            .map_err(ImageBakeError::into_map_error)?;
        if cursor.plan().is_some() && !restored {
            let completed = restored_units(partial, identity, cursor.planned_units())?;
            cursor.resume_completed(completed)?;
            cursor.enable_checkpointing();
            restored = true;
        }
        map_bake_step(&cursor, step)
    })
}

pub fn bake_images_into(
    input: ClientMapInput<'_>,
    tile_dir: &Path,
    mut keep_running: impl FnMut(RasterProgress) -> bool,
) -> Result<ImageBakeOutcome, MapError> {
    let started = Instant::now();
    if !keep_running(reading_cache_progress()) {
        return Ok(paused_outcome(
            &[],
            PlanStats::default(),
            0,
            started.elapsed(),
        ));
    }
    fs::create_dir_all(tile_dir)?;
    let mut sink = AtomicImageTileSink::new(tile_dir);
    let mut cursor = ImageBakeCursor::new(input, Arc::new(tile_dir.to_owned()))?;
    drive_sync(|context| {
        let step = cursor
            .step_with(context, &mut sink, &mut keep_running)
            .map_err(ImageBakeError::into_map_error)?;
        map_bake_step(&cursor, step)
    })
}

fn map_bake_step(
    cursor: &ImageBakeCursor,
    step: ProducerStep<ImageBakeReport>,
) -> Result<ProducerStep<ImageBakeOutcome>, MapError> {
    match step {
        ProducerStep::Yielded if cursor.was_paused_by_callback() => {
            Ok(ProducerStep::Completed(paused_outcome(
                &cursor.completed,
                cursor.plan_stats,
                cursor.tracker.peak,
                cursor.started.elapsed(),
            )))
        }
        ProducerStep::Yielded => Ok(ProducerStep::Yielded),
        ProducerStep::Completed(report) => {
            Ok(ProducerStep::Completed(ImageBakeOutcome::Complete(report)))
        }
        ProducerStep::Cancelled => Ok(ProducerStep::Cancelled),
    }
}

pub(super) fn reading_cache_progress() -> RasterProgress {
    RasterProgress {
        stage: RasterStage::ReadingCache,
        completed_tiles: 0,
        total_tiles: 0,
        planning_squares_completed: 0,
        planning_squares_total: None,
    }
}

fn paused_outcome(
    completed: &[CompletedUnit],
    plan_stats: PlanStats,
    peak: u64,
    elapsed: std::time::Duration,
) -> ImageBakeOutcome {
    ImageBakeOutcome::Paused(metrics_from(completed, plan_stats, peak, elapsed))
}

fn restored_units(
    partial: &PartialEntry,
    identity: ImageIdentity,
    planned: Option<u32>,
) -> Result<Vec<CompletedUnit>, MapError> {
    let total_tiles = planned.ok_or(MapError::Limit("tile count"))?;
    let checkpoint_path = partial.directory().join("checkpoint.json");
    if !checkpoint_path.exists() {
        write_checkpoint(
            partial.directory(),
            identity,
            BakeStage::BaseTerrain,
            total_tiles,
            &[],
        )?;
        return Ok(Vec::new());
    }
    let checkpoint = partial.load_checkpoint()?;
    if checkpoint.planned_units != total_tiles {
        return Err(MapError::Invalid("checkpoint plan count"));
    }
    Ok(checkpoint.completed.as_slice().to_vec())
}
