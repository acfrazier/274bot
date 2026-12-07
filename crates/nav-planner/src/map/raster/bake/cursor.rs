//! Image-bake cursor step machine: checkpoint gating, planner hand-off,
//! action dispatch, the phase dispatcher and bounded memory accounting.

use super::{ImageBakeCursor, RasterBakeAction, RasterBakePhase};
use crate::map::cache::{CompletedUnit, UnitKey};
use crate::map::formats::{PayloadReceipt, PlaneBounds, TileReceipt, MAX_IMAGE_BYTES};
use crate::map::producer::ProducerStep;
use crate::map::raster::types::{ImageBakeError, ImageBakeReport, ImagePlan, ImageTileSink};
use crate::map::raster::{LodReceipt, RasterProgress, RasterStage};
use crate::map::spatial::TileKey;
use crate::map::MapError;
use api_read::work::{Checkpoint as WorkCheckpoint, StepContext, WorkPhase};
use std::collections::BTreeMap;

impl ImageBakeCursor {
    pub(super) fn step_with<P: WorkPhase, S: ImageTileSink, K>(
        &mut self,
        context: &mut StepContext<'_, P>,
        sink: &mut S,
        keep_running: &mut K,
    ) -> Result<ProducerStep<ImageBakeReport>, ImageBakeError<S::Error>>
    where
        K: FnMut(RasterProgress) -> bool,
    {
        if self.completed_cursor {
            return Err(MapError::Invalid("image bake cursor complete").into());
        }
        self.paused_by_callback = false;
        if let Some(step) = gate_checkpoint(context) {
            return Ok(step);
        }
        loop {
            if let Some(step) = self.step_iteration(context, sink, keep_running)? {
                return Ok(step);
            }
        }
    }

    fn step_iteration<P: WorkPhase, S: ImageTileSink, K>(
        &mut self,
        context: &mut StepContext<'_, P>,
        sink: &mut S,
        keep_running: &mut K,
    ) -> Result<Option<ProducerStep<ImageBakeReport>>, ImageBakeError<S::Error>>
    where
        K: FnMut(RasterProgress) -> bool,
    {
        if matches!(&self.phase, RasterBakePhase::Plan) {
            match run_planner_phase(self, context)? {
                PlannerOutcome::Yielded => return Ok(Some(ProducerStep::Yielded)),
                PlannerOutcome::Cancelled => return Ok(Some(ProducerStep::Cancelled)),
                PlannerOutcome::Completed => {
                    return Ok(Some(planner_completed_step(context)));
                }
            }
        }
        let previous_stage = self.progress.stage;
        let action = self.advance(sink, keep_running)?;
        dispatch_action::<P, S>(self, context, action, previous_stage)
    }

    fn advance<S: ImageTileSink, K>(
        &mut self,
        sink: &mut S,
        keep_running: &mut K,
    ) -> Result<RasterBakeAction, ImageBakeError<S::Error>>
    where
        K: FnMut(RasterProgress) -> bool,
    {
        let phase = std::mem::replace(&mut self.phase, RasterBakePhase::Complete);
        match phase {
            RasterBakePhase::Plan => Err(MapError::Invalid("unexpected raster plan state").into()),
            RasterBakePhase::BuildGroups | RasterBakePhase::Adopt => {
                self.advance_groups(phase, sink)
            }
            RasterBakePhase::StartBaseGroup
            | RasterBakePhase::LoadNeighborLand
            | RasterBakePhase::LoadNeighborLocs
            | RasterBakePhase::RasterizeBase
            | RasterBakePhase::EncodeBase
            | RasterBakePhase::WriteBase => self.advance_base(phase, sink, keep_running),
            RasterBakePhase::DownsampleCheckpoint
            | RasterBakePhase::DownsampleScan
            | RasterBakePhase::LoadParentChild
            | RasterBakePhase::RasterizeParentRow
            | RasterBakePhase::EncodeParent
            | RasterBakePhase::WriteParent => self.advance_downsample(phase, sink, keep_running),
            RasterBakePhase::ManifestReceipts
            | RasterBakePhase::ManifestBuild
            | RasterBakePhase::ManifestWrite => self.advance_publish(phase, sink, keep_running),
            RasterBakePhase::PauseCheckpoint | RasterBakePhase::Complete => {
                self.advance_pause::<S>(phase)
            }
        }
    }

    fn advance_groups<S: ImageTileSink>(
        &mut self,
        phase: RasterBakePhase,
        _sink: &mut S,
    ) -> Result<RasterBakeAction, ImageBakeError<S::Error>> {
        match phase {
            RasterBakePhase::BuildGroups => {
                super::phase::advance_build_groups(self).map_err(Into::into)
            }
            RasterBakePhase::Adopt => super::phase::advance_adopt(self).map_err(Into::into),
            _ => unreachable!(),
        }
    }

    fn advance_base<S: ImageTileSink, K>(
        &mut self,
        phase: RasterBakePhase,
        sink: &mut S,
        keep_running: &mut K,
    ) -> Result<RasterBakeAction, ImageBakeError<S::Error>>
    where
        K: FnMut(RasterProgress) -> bool,
    {
        match phase {
            RasterBakePhase::StartBaseGroup => {
                super::phase::advance_start_base_group(self, keep_running).map_err(Into::into)
            }
            RasterBakePhase::LoadNeighborLand => {
                super::phase::advance_neighbor_land(self).map_err(Into::into)
            }
            RasterBakePhase::LoadNeighborLocs => {
                super::phase::advance_neighbor_locs(self).map_err(Into::into)
            }
            RasterBakePhase::RasterizeBase => {
                super::phase::advance_rasterize_base(self).map_err(Into::into)
            }
            RasterBakePhase::EncodeBase => {
                super::phase::advance_encode_base(self).map_err(Into::into)
            }
            RasterBakePhase::WriteBase => super::phase::advance_write_base(self, sink),
            _ => unreachable!(),
        }
    }

    fn advance_downsample<S: ImageTileSink, K>(
        &mut self,
        phase: RasterBakePhase,
        sink: &mut S,
        keep_running: &mut K,
    ) -> Result<RasterBakeAction, ImageBakeError<S::Error>>
    where
        K: FnMut(RasterProgress) -> bool,
    {
        match phase {
            RasterBakePhase::DownsampleCheckpoint => {
                super::phase::advance_downsample_checkpoint(self).map_err(Into::into)
            }
            RasterBakePhase::DownsampleScan => {
                super::phase::advance_downsample_scan(self, keep_running).map_err(Into::into)
            }
            RasterBakePhase::LoadParentChild => {
                super::phase::advance_load_parent_child(self).map_err(Into::into)
            }
            RasterBakePhase::RasterizeParentRow => {
                super::phase::advance_rasterize_parent_row(self).map_err(Into::into)
            }
            RasterBakePhase::EncodeParent => {
                super::phase::advance_encode_parent(self).map_err(Into::into)
            }
            RasterBakePhase::WriteParent => super::phase::advance_write_parent(self, sink),
            _ => unreachable!(),
        }
    }

    fn advance_publish<S: ImageTileSink, K>(
        &mut self,
        phase: RasterBakePhase,
        _sink: &mut S,
        keep_running: &mut K,
    ) -> Result<RasterBakeAction, ImageBakeError<S::Error>>
    where
        K: FnMut(RasterProgress) -> bool,
    {
        match phase {
            RasterBakePhase::ManifestReceipts => {
                super::publish::advance_manifest_receipts(self).map_err(Into::into)
            }
            RasterBakePhase::ManifestBuild => {
                super::publish::advance_manifest_build(self).map_err(Into::into)
            }
            RasterBakePhase::ManifestWrite => {
                super::publish::advance_manifest_write(self, keep_running).map_err(Into::into)
            }
            _ => unreachable!(),
        }
    }

    fn advance_pause<S: ImageTileSink>(
        &mut self,
        phase: RasterBakePhase,
    ) -> Result<RasterBakeAction, ImageBakeError<S::Error>> {
        match phase {
            RasterBakePhase::PauseCheckpoint => {
                super::publish::advance_pause_checkpoint(self).map_err(Into::into)
            }
            RasterBakePhase::Complete => Ok(RasterBakeAction::Completed),
            _ => unreachable!(),
        }
    }

    pub(super) fn observe_memory(&mut self) -> u64 {
        let mut bytes = bake_context_memory(self);
        bytes += bake_group_memory(self);
        bytes += bake_buffer_memory(self);
        bytes += bake_result_memory(self);
        self.tracker.observe(bytes);
        if let Some(result) = &mut self.result {
            result.metrics.peak_tracked_bytes = self.tracker.peak;
        }
        bytes
    }

    pub(super) fn resume_completed(
        &mut self,
        completed: Vec<CompletedUnit>,
    ) -> Result<BTreeMap<TileKey, PayloadReceipt>, MapError> {
        let plan = self.plan.as_ref().ok_or(MapError::NotReady)?;
        let planned = self.planned_units().ok_or(MapError::Limit("tile count"))?;
        if completed.len() > usize::try_from(planned).map_err(|_| MapError::Limit("tile count"))? {
            return Err(MapError::Invalid("checkpoint plan count"));
        }
        let (receipts, bytes) = checked_resume_units(&completed, plan)?;
        if bytes > MAX_IMAGE_BYTES {
            return Err(MapError::Limit("image bytes"));
        }
        self.completed_keys = receipts.keys().copied().collect();
        self.completed = completed;
        self.completed.sort_unstable_by_key(|unit| unit.key);
        self.completed_bytes = bytes;
        Ok(receipts)
    }
}

fn checked_resume_units(
    completed: &[CompletedUnit],
    plan: &ImagePlan,
) -> Result<(BTreeMap<TileKey, PayloadReceipt>, u64), MapError> {
    let mut receipts = BTreeMap::new();
    let mut bytes = 0u64;
    for unit in completed {
        let UnitKey::Terrain { tile } = unit.key else {
            return Err(MapError::Invalid("image checkpoint unit"));
        };
        if plan.tiles.binary_search(&tile).is_err() {
            return Err(MapError::Invalid("checkpoint unit plan"));
        }
        if receipts.insert(tile, unit.payload).is_some() {
            return Err(MapError::Duplicate("completed tile"));
        }
        bytes = bytes
            .checked_add(u64::from(unit.payload.bytes))
            .ok_or(MapError::Limit("image bytes"))?;
    }
    Ok((receipts, bytes))
}

fn gate_checkpoint<P: WorkPhase>(
    context: &mut StepContext<'_, P>,
) -> Option<ProducerStep<ImageBakeReport>> {
    match context.checkpoint() {
        WorkCheckpoint::Continue => None,
        WorkCheckpoint::Yield => Some(ProducerStep::Yielded),
        WorkCheckpoint::Cancel(_) => Some(ProducerStep::Cancelled),
    }
}

enum PlannerOutcome {
    Yielded,
    Cancelled,
    Completed,
}

fn run_planner_phase<P: WorkPhase>(
    cursor: &mut ImageBakeCursor,
    context: &mut StepContext<'_, P>,
) -> Result<PlannerOutcome, MapError> {
    let planner = cursor
        .planner
        .as_mut()
        .ok_or(MapError::Invalid("missing raster plan cursor"))?;
    let step = planner.step(context)?;
    if let Some((completed, total)) = planner.planning_squares_progress() {
        cursor.progress.planning_squares_completed = completed;
        cursor.progress.planning_squares_total = Some(total);
    }
    match step {
        ProducerStep::Yielded => {
            cursor.tracker.observe(planner.peak_tracked_bytes);
            Ok(PlannerOutcome::Yielded)
        }
        ProducerStep::Cancelled => Ok(PlannerOutcome::Cancelled),
        ProducerStep::Completed(prepared) => {
            cursor.tracker.observe(planner.peak_tracked_bytes);
            cursor.progress.planning_squares_completed = prepared.stats.map_squares;
            cursor.progress.planning_squares_total = Some(prepared.stats.map_squares);
            cursor.progress.total_tiles = u32::try_from(prepared.plan.tiles.len())
                .map_err(|_| MapError::Limit("tile count"))?;
            cursor.context = Some(prepared.context);
            cursor.plan = Some(prepared.plan);
            cursor.plan_stats = prepared.stats;
            cursor.planner = None;
            cursor.phase = RasterBakePhase::BuildGroups;
            cursor.observe_memory();
            Ok(PlannerOutcome::Completed)
        }
    }
}

fn planner_completed_step<P: WorkPhase>(
    context: &mut StepContext<'_, P>,
) -> ProducerStep<ImageBakeReport> {
    match context.checkpoint() {
        WorkCheckpoint::Continue | WorkCheckpoint::Yield => ProducerStep::Yielded,
        WorkCheckpoint::Cancel(_) => ProducerStep::Cancelled,
    }
}

fn dispatch_action<P: WorkPhase, S: ImageTileSink>(
    cursor: &mut ImageBakeCursor,
    context: &mut StepContext<'_, P>,
    action: RasterBakeAction,
    previous_stage: RasterStage,
) -> Result<Option<ProducerStep<ImageBakeReport>>, ImageBakeError<S::Error>> {
    let stage_changed = cursor.progress.stage != previous_stage;
    match action {
        RasterBakeAction::Transition => Ok(action_transition(context, stage_changed)),
        RasterBakeAction::Unit => Ok(action_unit(cursor, context, stage_changed)),
        RasterBakeAction::Backpressure => Ok(Some(ProducerStep::Yielded)),
        RasterBakeAction::Paused => Ok(action_paused(cursor, context)),
        RasterBakeAction::Completed => Ok(action_completed(cursor, context)?),
    }
}

fn action_transition<P: WorkPhase>(
    context: &mut StepContext<'_, P>,
    stage_changed: bool,
) -> Option<ProducerStep<ImageBakeReport>> {
    if stage_changed {
        return Some(match context.consume_unit() {
            WorkCheckpoint::Cancel(_) => ProducerStep::Cancelled,
            WorkCheckpoint::Continue | WorkCheckpoint::Yield => ProducerStep::Yielded,
        });
    }
    gate_checkpoint(context)
}

fn action_unit<P: WorkPhase>(
    cursor: &mut ImageBakeCursor,
    context: &mut StepContext<'_, P>,
    stage_changed: bool,
) -> Option<ProducerStep<ImageBakeReport>> {
    cursor.observe_memory();
    match context.consume_unit() {
        WorkCheckpoint::Continue => {
            if stage_changed || matches!(&cursor.phase, RasterBakePhase::ManifestWrite) {
                Some(ProducerStep::Yielded)
            } else {
                None
            }
        }
        WorkCheckpoint::Yield => Some(ProducerStep::Yielded),
        WorkCheckpoint::Cancel(_) => Some(ProducerStep::Cancelled),
    }
}

fn action_paused<P: WorkPhase>(
    cursor: &mut ImageBakeCursor,
    context: &mut StepContext<'_, P>,
) -> Option<ProducerStep<ImageBakeReport>> {
    cursor.paused_by_callback = true;
    cursor.observe_memory();
    Some(match context.consume_unit() {
        WorkCheckpoint::Cancel(_) => ProducerStep::Cancelled,
        WorkCheckpoint::Continue | WorkCheckpoint::Yield => ProducerStep::Yielded,
    })
}

fn action_completed<P: WorkPhase>(
    cursor: &mut ImageBakeCursor,
    context: &mut StepContext<'_, P>,
) -> Result<Option<ProducerStep<ImageBakeReport>>, MapError> {
    match context.checkpoint() {
        WorkCheckpoint::Continue => {
            let report = cursor
                .result
                .take()
                .ok_or(MapError::Invalid("missing completed image bake"))?;
            cursor.completed_cursor = true;
            Ok(Some(ProducerStep::Completed(report)))
        }
        WorkCheckpoint::Yield => Ok(Some(ProducerStep::Yielded)),
        WorkCheckpoint::Cancel(_) => Ok(Some(ProducerStep::Cancelled)),
    }
}

fn bake_context_memory(cursor: &ImageBakeCursor) -> u64 {
    let mut bytes = cursor
        .context
        .as_ref()
        .map_or(0, crate::map::raster::RasterContext::tracked_bytes);
    if let Some(plan) = &cursor.plan {
        bytes += (plan.tiles.capacity() + plan.base_tiles.capacity()) as u64
            * std::mem::size_of::<TileKey>() as u64;
        bytes += plan.planes.capacity() as u64 * std::mem::size_of::<PlaneBounds>() as u64;
    }
    bytes
}

fn bake_group_memory(cursor: &ImageBakeCursor) -> u64 {
    let mut bytes =
        cursor.completed.capacity() as u64 * std::mem::size_of::<CompletedUnit>() as u64;
    bytes +=
        cursor.reported_completed.capacity() as u64 * std::mem::size_of::<CompletedUnit>() as u64;
    bytes += cursor.completed_keys.len() as u64
        * (std::mem::size_of::<TileKey>() as u64 + 3 * std::mem::size_of::<usize>() as u64);
    bytes += cursor.groups.capacity() as u64 * std::mem::size_of::<(i32, i32, Vec<u8>)>() as u64;
    bytes += cursor.groups_builder.len() as u64
        * (std::mem::size_of::<(i32, i32)>() as u64
            + std::mem::size_of::<Vec<u8>>() as u64
            + 3 * std::mem::size_of::<usize>() as u64);
    bytes += cursor
        .groups
        .iter()
        .map(|(_, _, planes)| planes.capacity() as u64)
        .sum::<u64>();
    bytes += cursor
        .groups_builder
        .values()
        .map(|planes| planes.capacity() as u64)
        .sum::<u64>();
    bytes
}

fn bake_buffer_memory(cursor: &ImageBakeCursor) -> u64 {
    let mut bytes = cursor.rgba.capacity() as u64
        + cursor.png.capacity() as u64
        + cursor.compressed.capacity() as u64
        + cursor.pixels.capacity() as u64
        + cursor
            .parent_children
            .iter()
            .flatten()
            .map(|child| child.capacity() as u64)
            .sum::<u64>();
    bytes += cursor.receipts.capacity() as u64 * std::mem::size_of::<TileReceipt>() as u64;
    if let Some(neighborhood) = &cursor.neighborhood {
        bytes += neighborhood.tracked_bytes();
    }
    if let Some((_, _, _, land)) = &cursor.pending_neighbor {
        bytes += land.cells_capacity_bytes() as u64;
    }
    bytes
}

fn bake_result_memory(cursor: &ImageBakeCursor) -> u64 {
    let mut bytes = 0;
    if let Some(manifest) = &cursor.manifest {
        bytes += manifest.tiles.as_slice().len() as u64 * std::mem::size_of::<TileReceipt>() as u64;
        bytes +=
            manifest.planes.as_slice().len() as u64 * std::mem::size_of::<PlaneBounds>() as u64;
    }
    if let Some(result) = &cursor.result {
        bytes += result.manifest.tiles.as_slice().len() as u64
            * std::mem::size_of::<TileReceipt>() as u64;
        bytes += result.manifest.planes.as_slice().len() as u64
            * std::mem::size_of::<PlaneBounds>() as u64;
        bytes += result.metrics.lods.capacity() as u64 * std::mem::size_of::<LodReceipt>() as u64;
    }
    bytes
}
