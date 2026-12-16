//! Deterministic sparse terrain raster and PNG pyramid. Base units decode only
//! a bounded mapsquare neighborhood; coarser units decode at most sixteen
//! child tiles and never construct a dense plane or client `World`.

mod bake;
mod codec;
mod plan;
mod render;
mod types;

pub use bake::{bake_images_into, bake_images_to_partial, ImageBakeCursor};
pub use plan::plan_images;
pub use types::{
    bake_policy, image_identity, ImageBakeError, ImageBakeOutcome, ImageBakeReport, ImagePlan,
    ImageTileSink, LodReceipt, PlanStats, RasterProgress, RasterStage, CHECKPOINT_BATCH_TILES,
};

use super::client_cache::{
    CacheReader, CacheReaderCursor, Definitions, FloorDefinition, LandSquare, RasterAssets,
    RasterLocDefinition, MAPSCENE_COUNT, MAX_JAG_ARCHIVE_RETAINED_BYTES, MAX_JAG_BYTES,
    MAX_JAG_INDEX_TRACKED_BYTES, MAX_JAG_MEMBER_PEAK_BYTES, MAX_JAG_UNPACKED_BYTES, TEXTURE_COUNT,
};
use super::formats::PlaneBounds;
use super::identity::ImageIdentity;
use super::producer::{ClientMapInput, OwnedClientMapInput, ProducerStep};
use super::spatial::{TileKey, WorldBounds};
use super::MapError;
use api::work::{Checkpoint as WorkCheckpoint, StepContext, WorkPhase};
use client_adapter::graphics::Pix8;
use client_adapter::io::JagFile;
use client_adapter::map_cache::{LocPlacement, MapIndexEntry};
use std::collections::BTreeSet;

const MAX_JAG_OPEN_PEAK_BYTES: u64 =
    2 * MAX_JAG_BYTES + 2 * MAX_JAG_UNPACKED_BYTES + MAX_JAG_INDEX_TRACKED_BYTES as u64;

struct RasterContext {
    definitions: Definitions,
    assets: RasterAssets,
    resources_bytes: u64,
    reader: CacheReader,
}

impl RasterContext {
    fn new(definitions: Definitions, assets: RasterAssets, reader: CacheReader) -> Self {
        let resources_bytes = raster_resources_bytes(&definitions, &assets);
        Self {
            definitions,
            assets,
            resources_bytes,
            reader,
        }
    }

    fn tracked_bytes(&self) -> u64 {
        self.resources_bytes + self.reader.tracked_bytes() as u64
    }
}

fn raster_resources_bytes(definitions: &Definitions, assets: &RasterAssets) -> u64 {
    let definitions = definitions.locs.capacity() * std::mem::size_of::<RasterLocDefinition>()
        + definitions.floors.capacity() * std::mem::size_of::<FloorDefinition>();
    let sprites = assets.mapscenes.capacity() * std::mem::size_of::<Option<Pix8>>()
        + assets
            .mapscenes
            .iter()
            .flatten()
            .map(|sprite| sprite.data.capacity() + sprite.bpal.capacity() * 4)
            .sum::<usize>();
    (definitions + sprites + std::mem::size_of_val(&assets.texture_colours)) as u64
}

enum RasterPlanPhase {
    Identity,
    OpenLocConfig,
    DecodeLocs,
    OpenFloorConfig,
    DecodeFloors,
    OpenMapsceneArchive { id: usize },
    DecodeMapscene { id: usize },
    OpenTextureArchive { id: usize },
    DecodeTexture { id: usize },
    ReaderInit,
    Reader,
    Extent,
    Land,
    TerrainCell,
    LocRecord,
    Placement,
    FinalizeSquare { plane: u8 },
    SeedTiles,
    Pyramid,
    PlaneBounds { plane: u8 },
    BuildResult,
    Complete,
}

struct RasterPrepared {
    context: RasterContext,
    plan: ImagePlan,
    stats: PlanStats,
}

enum RasterPlanAction {
    Transition,
    Unit,
    Completed,
}

/// Incremental preparation and sparse-plan construction shared by all raster
/// entry points. A step never retains a live file handle.
struct RasterPlanCursor {
    input: OwnedClientMapInput,
    identity: Option<ImageIdentity>,
    phase: RasterPlanPhase,
    config: Option<JagFile>,
    media: Option<JagFile>,
    textures: Option<JagFile>,
    definitions: Definitions,
    assets: RasterAssets,
    reader_cursor: Option<CacheReaderCursor>,
    context: Option<RasterContext>,
    extent_index: usize,
    extent: Option<WorldBounds>,
    entry_index: usize,
    land: Option<LandSquare>,
    terrain_cell_index: usize,
    present: [bool; 4],
    placements: Vec<LocPlacement>,
    placement_index: usize,
    base_tiles: BTreeSet<TileKey>,
    base_iter: Option<std::collections::btree_set::IntoIter<TileKey>>,
    base_output: Vec<TileKey>,
    tiles: BTreeSet<TileKey>,
    level: Vec<TileKey>,
    level_index: usize,
    next_level: BTreeSet<TileKey>,
    plane_counts: [u32; 4],
    next_plane_counts: [u32; 4],
    plane_bounds: [Option<(i32, i32, i32, i32)>; 4],
    pyramid_lod: u8,
    stats: PlanStats,
    peak_tracked_bytes: u64,
    result: Option<RasterPrepared>,
    completed: bool,
}

impl RasterPlanCursor {
    fn new(input: ClientMapInput<'_>) -> Result<Self, MapError> {
        Ok(Self {
            input: OwnedClientMapInput::copy(input)?,
            identity: None,
            phase: RasterPlanPhase::Identity,
            config: None,
            media: None,
            textures: None,
            definitions: Definitions {
                locs: Vec::new(),
                floors: Vec::new(),
            },
            assets: RasterAssets {
                mapscenes: Vec::with_capacity(MAPSCENE_COUNT),
                texture_colours: [0; TEXTURE_COUNT],
            },
            reader_cursor: None,
            context: None,
            extent_index: 0,
            extent: None,
            entry_index: 0,
            land: None,
            terrain_cell_index: 0,
            present: [false; 4],
            placements: Vec::new(),
            placement_index: 0,
            base_tiles: BTreeSet::new(),
            base_iter: None,
            base_output: Vec::new(),
            tiles: BTreeSet::new(),
            level: Vec::new(),
            level_index: 0,
            next_level: BTreeSet::new(),
            plane_counts: [0; 4],
            next_plane_counts: [0; 4],
            plane_bounds: [None; 4],
            pyramid_lod: 0,
            stats: PlanStats::default(),
            peak_tracked_bytes: 0,
            result: None,
            completed: false,
        })
    }

    fn step<P: WorkPhase>(
        &mut self,
        context: &mut StepContext<'_, P>,
    ) -> Result<ProducerStep<RasterPrepared>, MapError> {
        if self.completed {
            return Err(MapError::Invalid("raster plan cursor complete"));
        }
        if let Some(step) = gate_plan_checkpoint(context) {
            return Ok(step);
        }
        loop {
            if let Some(step) = self.step_iteration(context)? {
                return Ok(step);
            }
        }
    }

    fn step_iteration<P: WorkPhase>(
        &mut self,
        context: &mut StepContext<'_, P>,
    ) -> Result<Option<ProducerStep<RasterPrepared>>, MapError> {
        match self.advance()? {
            RasterPlanAction::Transition => Ok(gate_plan_checkpoint(context)),
            RasterPlanAction::Unit => {
                self.observe_memory();
                Ok(gate_plan_unit(context))
            }
            RasterPlanAction::Completed => Ok(Some(match context.checkpoint() {
                WorkCheckpoint::Continue => {
                    let result = self
                        .result
                        .take()
                        .ok_or(MapError::Invalid("missing completed raster plan"))?;
                    self.completed = true;
                    ProducerStep::Completed(result)
                }
                WorkCheckpoint::Yield => ProducerStep::Yielded,
                WorkCheckpoint::Cancel(_) => ProducerStep::Cancelled,
            })),
        }
    }

    fn planning_squares_progress(&self) -> Option<(u32, u32)> {
        let total = self.context.as_ref()?.reader.entries.len();
        Some((
            u32::try_from(self.entry_index.min(total)).ok()?,
            u32::try_from(total).ok()?,
        ))
    }

    fn current_entry(&self) -> Result<MapIndexEntry, MapError> {
        self.context
            .as_ref()
            .and_then(|context| context.reader.entries.get(self.entry_index).copied())
            .ok_or(MapError::Invalid("missing raster map square"))
    }

    fn observe_memory(&mut self) {
        let mut bytes = raster_resources_bytes(&self.definitions, &self.assets);
        if let Some(context) = &self.context {
            bytes += context.tracked_bytes();
        }
        if let Some(reader) = &self.reader_cursor {
            bytes += reader.tracked_bytes() as u64;
        }
        bytes += plan_jag_peak_bytes(self);
        bytes += plan_collection_bytes(self);
        if let Some(result) = &self.result {
            bytes += result.context.tracked_bytes();
            bytes += (result.plan.tiles.capacity() + result.plan.base_tiles.capacity()) as u64
                * std::mem::size_of::<TileKey>() as u64;
            bytes +=
                result.plan.planes.capacity() as u64 * std::mem::size_of::<PlaneBounds>() as u64;
        }
        self.peak_tracked_bytes = self.peak_tracked_bytes.max(bytes);
    }
}

fn gate_plan_checkpoint<P: WorkPhase>(
    context: &mut StepContext<'_, P>,
) -> Option<ProducerStep<RasterPrepared>> {
    match context.checkpoint() {
        WorkCheckpoint::Continue => None,
        WorkCheckpoint::Yield => Some(ProducerStep::Yielded),
        WorkCheckpoint::Cancel(_) => Some(ProducerStep::Cancelled),
    }
}

fn gate_plan_unit<P: WorkPhase>(
    context: &mut StepContext<'_, P>,
) -> Option<ProducerStep<RasterPrepared>> {
    match context.consume_unit() {
        WorkCheckpoint::Continue => None,
        WorkCheckpoint::Yield => Some(ProducerStep::Yielded),
        WorkCheckpoint::Cancel(_) => Some(ProducerStep::Cancelled),
    }
}

fn plan_jag_peak_bytes(cursor: &RasterPlanCursor) -> u64 {
    let mut bytes = 0;
    if cursor.config.is_some() || cursor.media.is_some() || cursor.textures.is_some() {
        bytes += MAX_JAG_ARCHIVE_RETAINED_BYTES;
    }
    if matches!(
        &cursor.phase,
        RasterPlanPhase::OpenLocConfig
            | RasterPlanPhase::OpenFloorConfig
            | RasterPlanPhase::OpenMapsceneArchive { .. }
            | RasterPlanPhase::OpenTextureArchive { .. }
            | RasterPlanPhase::Reader
    ) {
        bytes += MAX_JAG_OPEN_PEAK_BYTES;
    } else if matches!(
        &cursor.phase,
        RasterPlanPhase::DecodeLocs
            | RasterPlanPhase::DecodeFloors
            | RasterPlanPhase::DecodeMapscene { .. }
            | RasterPlanPhase::DecodeTexture { .. }
    ) {
        bytes += MAX_JAG_MEMBER_PEAK_BYTES;
    }
    bytes
}

fn plan_collection_bytes(cursor: &RasterPlanCursor) -> u64 {
    let mut bytes =
        cursor.placements.capacity() as u64 * std::mem::size_of::<LocPlacement>() as u64;
    bytes += cursor
        .land
        .as_ref()
        .map_or(0, |land| land.cells_capacity_bytes() as u64);
    bytes += (cursor.base_tiles.len() + cursor.tiles.len() + cursor.next_level.len()) as u64
        * (std::mem::size_of::<TileKey>() as u64 + 3 * std::mem::size_of::<usize>() as u64);
    bytes += (cursor.base_output.capacity() + cursor.level.capacity()) as u64
        * std::mem::size_of::<TileKey>() as u64;
    bytes
}
