//! Bounded work-charge arithmetic for the image bake cursor: typed upper
//! bounds for input, scratch and result bytes before any file is opened.

use crate::map::cache::CompletedUnit;
use crate::map::client_cache::{
    FloorDefinition, GroundCell, RasterLocDefinition, MAPSCENE_COUNT,
    MAX_JAG_ARCHIVE_RETAINED_BYTES, MAX_JAG_MEMBER_PEAK_BYTES, MAX_JAG_UNPACKED_BYTES,
    MAX_MAP_INDEX_ROWS, TEXTURE_COUNT,
};
use crate::map::formats::{
    PlaneBounds, TileReceipt, MAX_IMAGE_TILES, MAX_JSON_BYTES, MAX_PNG_BYTES,
};
use crate::map::producer::{charge_product, charge_sum, make_work_charge, ClientMapInput};
use crate::map::raster::render::{MinimapCell, SquareData, GRID_MARGIN};
use crate::map::raster::MAX_JAG_OPEN_PEAK_BYTES;
use crate::map::raster::{ImageBakeCursor, ImageBakeReport, LodReceipt, MapError};
use crate::map::records::{
    RecordOffset, MAX_MAP_LOC_PLACEMENTS_PER_RECORD, MAX_MAP_RECORDS, MAX_MAP_RECORD_BYTES,
};
use crate::map::spatial::{TileKey, MAX_LOD, TILE_RGBA_BYTES};
use api::work::WorkCharge;
use client_adapter::graphics::Pix8;
use client_adapter::map_cache::{LocPlacement, MapIndexEntry, MAP_PLANES};
use std::path::PathBuf;
use std::sync::Arc;

const MAX_TILE_RELATIVE_PATH_BYTES: usize = "terrain/p3/l26/-2147483648_-2147483648.png".len();
const MAX_TEMP_TILE_FILE_NAME_BYTES: usize = ".-2147483648_-2147483648.png.tmp".len();
const MAX_TEMP_TILE_RELATIVE_PATH_BYTES: usize =
    "terrain/p3/l26/.-2147483648_-2147483648.png.tmp".len();

impl ImageBakeCursor {
    /// Pure upper bound for the cursor charge. It reads only typed limits and
    /// the paths that the cursor will own; it does not open or decode inputs.
    pub fn work_charge(
        input: ClientMapInput<'_>,
        partial_dir: &Arc<PathBuf>,
    ) -> Result<WorkCharge, MapError> {
        if partial_dir.as_os_str().is_empty() {
            return Err(MapError::Path);
        }
        let input_bytes = charge_input_bytes(input, partial_dir)?;
        let scratch_bytes = charge_scratch_bytes(partial_dir)?;
        let result_bytes = charge_result_bytes()?;
        make_work_charge(input_bytes, scratch_bytes, result_bytes)
    }
}

fn charge_input_bytes(
    input: ClientMapInput<'_>,
    partial_dir: &Arc<PathBuf>,
) -> Result<usize, MapError> {
    let max_definitions = u16::MAX as usize;
    let input_paths = charge_input_paths(input, partial_dir)?;
    charge_sum([
        std::mem::size_of::<ImageBakeCursor>(),
        input_paths,
        charge_scene_bytes()?,
        charge_product(max_definitions, std::mem::size_of::<RasterLocDefinition>())?,
        charge_product(max_definitions, std::mem::size_of::<FloorDefinition>())?,
        MAX_JAG_ARCHIVE_RETAINED_BYTES as usize,
        charge_cache_bytes()?,
        charge_plan_bytes()?,
        charge_neighborhood_bytes()?,
        charge_neighborhood_map_nodes()?,
        charge_square_bytes()?,
        charge_bake_buffers()?,
    ])
}

fn charge_input_paths(
    input: ClientMapInput<'_>,
    partial_dir: &Arc<PathBuf>,
) -> Result<usize, MapError> {
    let partial_owner_bytes = charge_sum([
        partial_dir.capacity(),
        std::mem::size_of::<PathBuf>(),
        charge_product(2, std::mem::size_of::<usize>())?,
    ])?;
    charge_sum([
        charge_product(2, input.jag_dir.as_os_str().len())?,
        charge_product(2, input.snapshot_dir.as_os_str().len())?,
        "maps.bin".len(),
        partial_owner_bytes,
    ])
}

fn charge_square_bytes() -> Result<usize, MapError> {
    let placement_bytes = charge_product(
        charge_product(MAX_MAP_LOC_PLACEMENTS_PER_RECORD, 2)?,
        std::mem::size_of::<LocPlacement>(),
    )?;
    let land_bytes = charge_product(4 * 64 * 64, std::mem::size_of::<GroundCell>())?;
    charge_sum([land_bytes, placement_bytes])
}

fn charge_neighborhood_bytes() -> Result<usize, MapError> {
    charge_product(9, charge_square_bytes()?)
}

fn charge_neighborhood_map_nodes() -> Result<usize, MapError> {
    charge_product(
        9,
        std::mem::size_of::<((i32, i32), SquareData)>() + 3 * std::mem::size_of::<usize>(),
    )
}

fn charge_bake_buffers() -> Result<usize, MapError> {
    charge_sum([
        charge_product(18, TILE_RGBA_BYTES)?,
        charge_product(2, MAX_PNG_BYTES as usize)?,
    ])
}

fn charge_scene_bytes() -> Result<usize, MapError> {
    charge_sum([
        MAX_JAG_UNPACKED_BYTES as usize,
        charge_product(MAPSCENE_COUNT, 255 * std::mem::size_of::<i32>())?,
        charge_product(MAPSCENE_COUNT, std::mem::size_of::<Option<Pix8>>())?,
        charge_product(TEXTURE_COUNT, std::mem::size_of::<u32>())?,
    ])
}

fn charge_cache_bytes() -> Result<usize, MapError> {
    charge_sum([
        charge_product(MAX_MAP_INDEX_ROWS, std::mem::size_of::<MapIndexEntry>())?,
        charge_product(MAX_MAP_RECORDS, std::mem::size_of::<RecordOffset>())?,
        MAX_MAP_RECORD_BYTES,
        MAX_MAP_INDEX_ROWS * client_adapter::map_cache::MAP_INDEX_ROW_BYTES,
    ])
}

fn charge_plan_bytes() -> Result<usize, MapError> {
    let plan_node_bytes = std::mem::size_of::<TileKey>() + 3 * std::mem::size_of::<usize>();
    charge_sum([
        charge_product(2 * MAX_IMAGE_TILES, std::mem::size_of::<TileKey>())?,
        charge_product(3 * MAX_IMAGE_TILES, plan_node_bytes)?,
        charge_product(2 * MAX_IMAGE_TILES, std::mem::size_of::<TileKey>())?,
        charge_product(MAX_IMAGE_TILES, std::mem::size_of::<(i32, i32, Vec<u8>)>())?,
        charge_product(
            2 * MAX_IMAGE_TILES * usize::from(MAP_PLANES),
            std::mem::size_of::<u8>(),
        )?,
        charge_product(
            3 * MAX_IMAGE_TILES,
            2 * std::mem::size_of::<CompletedUnit>(),
        )?,
        charge_product(MAX_IMAGE_TILES, std::mem::size_of::<TileReceipt>())?,
    ])
}

fn charge_scratch_bytes(partial_dir: &Arc<PathBuf>) -> Result<usize, MapError> {
    let jag_open_scratch = (MAX_JAG_OPEN_PEAK_BYTES - MAX_JAG_ARCHIVE_RETAINED_BYTES) as usize;
    let jag_member_scratch = (MAX_JAG_MEMBER_PEAK_BYTES - MAX_JAG_ARCHIVE_RETAINED_BYTES) as usize;
    let path_scratch = charge_path_bytes(partial_dir)?;
    let checkpoint_scratch = charge_sum([
        charge_product(MAX_IMAGE_TILES, std::mem::size_of::<CompletedUnit>())?,
        charge_product(2, MAX_JSON_BYTES)?,
        path_scratch,
    ])?;
    let raster_scratch = charge_sum([
        TILE_RGBA_BYTES,
        charge_grid_bytes()?,
        MAX_PNG_BYTES as usize,
        path_scratch,
    ])?;
    let png_decode_scratch = charge_sum([MAX_PNG_BYTES as usize, TILE_RGBA_BYTES, path_scratch])?;
    [
        jag_open_scratch,
        jag_member_scratch,
        checkpoint_scratch,
        raster_scratch,
        png_decode_scratch,
    ]
    .into_iter()
    .max()
    .ok_or(MapError::Limit("producer work charge"))
}

fn charge_path_bytes(partial_dir: &Arc<PathBuf>) -> Result<usize, MapError> {
    let relative_path_capacity = charge_product(2, MAX_TILE_RELATIVE_PATH_BYTES)?;
    let target_path_capacity = charge_product(
        2,
        charge_sum([partial_dir.capacity(), MAX_TILE_RELATIVE_PATH_BYTES])?,
    )?;
    let temporary_filename_capacity = charge_product(2, MAX_TEMP_TILE_FILE_NAME_BYTES)?;
    let temporary_path_capacity = charge_product(
        2,
        charge_sum([partial_dir.capacity(), MAX_TEMP_TILE_RELATIVE_PATH_BYTES])?,
    )?;
    let path_values = charge_product(2, std::mem::size_of::<PathBuf>())?;
    let path_build_scratch =
        charge_sum([relative_path_capacity, target_path_capacity, path_values])?;
    let atomic_write_path_scratch = charge_sum([
        target_path_capacity,
        temporary_filename_capacity,
        temporary_path_capacity,
        path_values,
    ])?;
    Ok(path_build_scratch.max(atomic_write_path_scratch))
}

fn charge_grid_bytes() -> Result<usize, MapError> {
    charge_product(
        (66 + 2 * GRID_MARGIN) as usize * (66 + 2 * GRID_MARGIN) as usize,
        std::mem::size_of::<Option<MinimapCell>>(),
    )
}

fn charge_result_bytes() -> Result<usize, MapError> {
    charge_sum([
        std::mem::size_of::<ImageBakeReport>(),
        charge_product(2 * MAX_IMAGE_TILES, std::mem::size_of::<TileReceipt>())?,
        charge_product(8, std::mem::size_of::<PlaneBounds>())?,
        charge_product(
            2 * usize::from(MAP_PLANES) * (usize::from(MAX_LOD) + 1),
            std::mem::size_of::<LodReceipt>(),
        )?,
    ])
}
