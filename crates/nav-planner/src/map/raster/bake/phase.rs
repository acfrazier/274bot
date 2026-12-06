//! One helper per image-bake phase: group building, tile adoption, base
//! rasterization and pyramid downsampling. Each helper advances the cursor by
//! exactly one unit of work and returns the scheduling action.

use super::{ImageBakeCursor, RasterBakeAction, RasterBakePhase};
use crate::map::cache::{BakeStage, CompletedUnit, UnitKey};
use crate::map::formats::{PayloadReceipt, TileReceipt, MAX_IMAGE_BYTES, MAX_PNG_BYTES};
use crate::map::identity::Digest;
use crate::map::raster::codec::{
    complete_tile, decode_png, decode_png_into, encode_png, ensure_tile_can_write, read_bounded,
    write_checkpoint, write_checkpoint_if_batch,
};
use crate::map::raster::render::{render_base, render_parent_row, Neighborhood, SquareData};
use crate::map::raster::types::{ImageBakeError, ImageTileSink};
use crate::map::raster::{RasterProgress, RasterStage};
use crate::map::spatial::{TileKey, TILE_PIXELS, TILE_RGBA_BYTES};
use crate::map::MapError;
use std::collections::BTreeMap;
use std::path::Path;

pub(super) fn advance_build_groups(
    cursor: &mut ImageBakeCursor,
) -> Result<RasterBakeAction, MapError> {
    let plan = cursor.plan.as_ref().ok_or(MapError::NotReady)?;
    if cursor.base_key_index < plan.base_tiles.len() {
        let tile = plan.base_tiles[cursor.base_key_index];
        cursor.base_key_index += 1;
        cursor
            .groups_builder
            .entry((tile.x, tile.z))
            .or_default()
            .push(tile.plane);
        cursor.phase = RasterBakePhase::BuildGroups;
        return Ok(RasterBakeAction::Unit);
    }
    cursor.groups = std::mem::take(&mut cursor.groups_builder)
        .into_iter()
        .map(|((x, z), planes)| (x, z, planes))
        .collect();
    cursor.phase = if cursor.adopt_existing {
        RasterBakePhase::Adopt
    } else {
        RasterBakePhase::StartBaseGroup
    };
    Ok(RasterBakeAction::Unit)
}

pub(super) fn advance_adopt(cursor: &mut ImageBakeCursor) -> Result<RasterBakeAction, MapError> {
    let plan = cursor.plan.as_ref().ok_or(MapError::NotReady)?;
    if cursor.adoption_index >= plan.tiles.len() {
        cursor.phase = RasterBakePhase::StartBaseGroup;
        return Ok(RasterBakeAction::Transition);
    }
    let key = plan.tiles[cursor.adoption_index];
    cursor.adoption_index += 1;
    if let Ok(unit) = completed_from_disk(
        &cursor.directory,
        key,
        &mut cursor.compressed,
        &mut cursor.pixels,
    ) {
        if !cursor.completed_keys.contains(&key) {
            let bytes = cursor
                .completed_bytes
                .checked_add(u64::from(unit.payload.bytes))
                .ok_or(MapError::Limit("image bytes"))?;
            if bytes > MAX_IMAGE_BYTES {
                return Err(MapError::Limit("image bytes"));
            }
            cursor.completed.push(unit);
            cursor.completed.sort_unstable_by_key(|unit| unit.key);
            cursor.completed_keys.insert(key);
            cursor.completed_bytes = bytes;
            cursor.reported_completed.push(unit);
        }
    }
    cursor.phase = RasterBakePhase::Adopt;
    Ok(RasterBakeAction::Unit)
}

pub(super) fn advance_start_base_group<K>(
    cursor: &mut ImageBakeCursor,
    keep_running: &mut K,
) -> Result<RasterBakeAction, MapError>
where
    K: FnMut(RasterProgress) -> bool,
{
    if cursor.group_index >= cursor.groups.len() {
        cursor.phase = RasterBakePhase::DownsampleCheckpoint;
        return Ok(RasterBakeAction::Transition);
    }
    let (square_x, square_z) = {
        let group = &cursor.groups[cursor.group_index];
        (group.0, group.1)
    };
    let Some((plane_index, plane)) = cursor
        .groups
        .get(cursor.group_index)
        .ok_or(MapError::Invalid("missing base tile group"))?
        .2
        .iter()
        .copied()
        .enumerate()
        .find(|(_, plane)| {
            !cursor.completed_keys.contains(&TileKey {
                plane: *plane,
                lod: 0,
                x: square_x,
                z: square_z,
            })
        })
    else {
        cursor.group_index += 1;
        cursor.phase = RasterBakePhase::StartBaseGroup;
        return Ok(RasterBakeAction::Unit);
    };
    cursor.base_plane_index = plane_index;
    cursor.progress = RasterProgress {
        stage: RasterStage::BaseTerrain { plane },
        completed_tiles: cursor.completed_keys.len() as u32,
        total_tiles: cursor.progress.total_tiles,
        planning_squares_completed: 0,
        planning_squares_total: None,
    };
    if !keep_running(cursor.progress) {
        cursor.checkpoint_stage = Some(BakeStage::BaseTerrain);
        cursor.phase = RasterBakePhase::PauseCheckpoint;
        return Ok(RasterBakeAction::Transition);
    }
    cursor.neighborhood = Some(Neighborhood {
        squares: BTreeMap::new(),
    });
    cursor.neighbor_index = 0;
    cursor.phase = RasterBakePhase::LoadNeighborLand;
    Ok(RasterBakeAction::Transition)
}

pub(super) fn advance_neighbor_land(
    cursor: &mut ImageBakeCursor,
) -> Result<RasterBakeAction, MapError> {
    if cursor.neighbor_index >= 9 {
        cursor.phase = RasterBakePhase::RasterizeBase;
        return Ok(RasterBakeAction::Transition);
    }
    let (square_x, square_z, _) = cursor
        .groups
        .get(cursor.group_index)
        .ok_or(MapError::Invalid("missing base tile group"))?;
    let x = *square_x - 1 + (cursor.neighbor_index / 3) as i32;
    let z = *square_z - 1 + (cursor.neighbor_index % 3) as i32;
    let context = cursor
        .context
        .as_mut()
        .ok_or(MapError::Invalid("missing raster context"))?;
    let Some(entry) = context.reader.entry(x, z) else {
        cursor.neighbor_index += 1;
        cursor.phase = RasterBakePhase::LoadNeighborLand;
        return Ok(RasterBakeAction::Transition);
    };
    let land = context.reader.read_land(entry)?;
    cursor.pending_neighbor = Some((x, z, entry, land));
    cursor.phase = RasterBakePhase::LoadNeighborLocs;
    Ok(RasterBakeAction::Unit)
}

pub(super) fn advance_neighbor_locs(
    cursor: &mut ImageBakeCursor,
) -> Result<RasterBakeAction, MapError> {
    let (x, z, entry, land) = cursor
        .pending_neighbor
        .take()
        .ok_or(MapError::Invalid("missing raster neighbor"))?;
    let locs = cursor
        .context
        .as_mut()
        .ok_or(MapError::Invalid("missing raster context"))?
        .reader
        .read_locs(entry)?;
    cursor
        .neighborhood
        .as_mut()
        .ok_or(MapError::Invalid("missing raster neighborhood"))?
        .squares
        .insert((x, z), SquareData { land, locs });
    cursor.neighbor_index += 1;
    cursor.phase = RasterBakePhase::LoadNeighborLand;
    Ok(RasterBakeAction::Unit)
}

pub(super) fn advance_rasterize_base(
    cursor: &mut ImageBakeCursor,
) -> Result<RasterBakeAction, MapError> {
    let (_, _, planes) = cursor
        .groups
        .get(cursor.group_index)
        .ok_or(MapError::Invalid("missing base tile group"))?;
    if cursor.base_plane_index >= planes.len() {
        cursor.neighborhood = None;
        cursor.group_index += 1;
        cursor.phase = RasterBakePhase::StartBaseGroup;
        return Ok(RasterBakeAction::Transition);
    }
    let (x, z, _) = cursor.groups[cursor.group_index];
    let key = TileKey {
        plane: planes[cursor.base_plane_index],
        lod: 0,
        x,
        z,
    };
    if cursor.completed_keys.contains(&key) {
        cursor.base_plane_index += 1;
        cursor.phase = RasterBakePhase::RasterizeBase;
        return Ok(RasterBakeAction::Transition);
    }
    let scratch_bytes = render_base_tile(cursor, key)?;
    let context_bytes = cursor
        .context
        .as_ref()
        .ok_or(MapError::Invalid("missing raster context"))?
        .tracked_bytes();
    let neighborhood_bytes = cursor
        .neighborhood
        .as_ref()
        .ok_or(MapError::Invalid("missing raster neighborhood"))?
        .tracked_bytes();
    cursor.tracker.observe(
        context_bytes + neighborhood_bytes + cursor.rgba.capacity() as u64 + scratch_bytes as u64,
    );
    cursor.progress.stage = RasterStage::BaseTerrain { plane: key.plane };
    cursor.phase = RasterBakePhase::EncodeBase;
    Ok(RasterBakeAction::Unit)
}

fn render_base_tile(cursor: &mut ImageBakeCursor, key: TileKey) -> Result<usize, MapError> {
    let (rgba, scratch_bytes) = render_base(
        cursor
            .context
            .as_ref()
            .ok_or(MapError::Invalid("missing raster context"))?,
        cursor
            .neighborhood
            .as_ref()
            .ok_or(MapError::Invalid("missing raster neighborhood"))?,
        key,
    )?;
    cursor.current_tile = Some(key);
    cursor.rgba = rgba;
    Ok(scratch_bytes)
}

pub(super) fn advance_encode_base(
    cursor: &mut ImageBakeCursor,
) -> Result<RasterBakeAction, MapError> {
    cursor.png = encode_png(&cursor.rgba)?;
    cursor.phase = RasterBakePhase::WriteBase;
    Ok(RasterBakeAction::Unit)
}

enum WriteOutcome {
    Written,
    Backpressure,
}

fn write_tile_via_sink<S: ImageTileSink>(
    cursor: &mut ImageBakeCursor,
    sink: &mut S,
) -> Result<WriteOutcome, ImageBakeError<S::Error>> {
    let key = cursor
        .current_tile
        .ok_or(MapError::Invalid("missing tile"))?;
    ensure_tile_can_write(
        key,
        &cursor.png,
        &cursor.completed_keys,
        cursor.completed_bytes,
    )?;
    match sink.write_tile(key, &cursor.png) {
        Ok(true) => {}
        Ok(false) => return Ok(WriteOutcome::Backpressure),
        Err(error) => return Err(ImageBakeError::Sink(error)),
    }
    complete_tile(
        key,
        &cursor.png,
        &mut cursor.completed,
        &mut cursor.completed_keys,
        &mut cursor.completed_bytes,
    )?;
    cursor.current_tile = None;
    if let Ok(index) = cursor
        .completed
        .binary_search_by_key(&UnitKey::Terrain { tile: key }, |unit| unit.key)
    {
        cursor.reported_completed.push(cursor.completed[index]);
    }
    cursor.png.clear();
    cursor.rgba.clear();
    Ok(WriteOutcome::Written)
}

pub(super) fn advance_write_base<S: ImageTileSink>(
    cursor: &mut ImageBakeCursor,
    sink: &mut S,
) -> Result<RasterBakeAction, ImageBakeError<S::Error>> {
    cursor.phase = RasterBakePhase::WriteBase;
    match write_tile_via_sink(cursor, sink)? {
        WriteOutcome::Backpressure => return Ok(RasterBakeAction::Backpressure),
        WriteOutcome::Written => {}
    }
    cursor.base_plane_index += 1;
    if cursor.checkpoint_enabled {
        write_checkpoint_if_batch(
            &cursor.directory,
            cursor.identity,
            BakeStage::BaseTerrain,
            cursor.progress.total_tiles,
            &cursor.completed,
        )?;
    }
    cursor.progress.completed_tiles = cursor.completed_keys.len() as u32;
    cursor.phase = RasterBakePhase::RasterizeBase;
    Ok(RasterBakeAction::Unit)
}

pub(super) fn advance_downsample_checkpoint(
    cursor: &mut ImageBakeCursor,
) -> Result<RasterBakeAction, MapError> {
    if cursor.checkpoint_enabled {
        write_checkpoint(
            &cursor.directory,
            cursor.identity,
            BakeStage::Downsample,
            cursor.progress.total_tiles,
            &cursor.completed,
        )?;
    }
    cursor.phase = RasterBakePhase::DownsampleScan;
    Ok(RasterBakeAction::Unit)
}

pub(super) fn advance_downsample_scan<K>(
    cursor: &mut ImageBakeCursor,
    keep_running: &mut K,
) -> Result<RasterBakeAction, MapError>
where
    K: FnMut(RasterProgress) -> bool,
{
    let plan = cursor.plan.as_ref().ok_or(MapError::NotReady)?;
    if cursor.downsample_index >= plan.tiles.len() {
        cursor.phase = RasterBakePhase::ManifestReceipts;
        cursor.receipts = Vec::with_capacity(cursor.completed.len());
        return Ok(RasterBakeAction::Transition);
    }
    let key = plan.tiles[cursor.downsample_index];
    cursor.downsample_index += 1;
    if key.lod == 0 || cursor.completed_keys.contains(&key) {
        cursor.phase = RasterBakePhase::DownsampleScan;
        return Ok(RasterBakeAction::Unit);
    }
    cursor.progress = RasterProgress {
        stage: RasterStage::Downsample {
            plane: key.plane,
            lod: key.lod,
        },
        completed_tiles: cursor.completed_keys.len() as u32,
        total_tiles: cursor.progress.total_tiles,
        planning_squares_completed: 0,
        planning_squares_total: None,
    };
    if !keep_running(cursor.progress) {
        cursor.checkpoint_stage = Some(BakeStage::Downsample);
        cursor.phase = RasterBakePhase::PauseCheckpoint;
        return Ok(RasterBakeAction::Transition);
    }
    cursor.current_tile = Some(key);
    cursor.rgba.resize(TILE_RGBA_BYTES, 0);
    cursor.parent_children = std::array::from_fn(|_| None);
    cursor.parent_child_index = 0;
    cursor.parent_row = 0;
    cursor.phase = RasterBakePhase::LoadParentChild;
    Ok(RasterBakeAction::Unit)
}

pub(super) fn advance_load_parent_child(
    cursor: &mut ImageBakeCursor,
) -> Result<RasterBakeAction, MapError> {
    if cursor.parent_child_index >= cursor.parent_children.len() {
        cursor.phase = RasterBakePhase::RasterizeParentRow;
        return Ok(RasterBakeAction::Transition);
    }
    let parent = cursor
        .current_tile
        .ok_or(MapError::Invalid("missing parent tile"))?;
    let child_index = cursor.parent_child_index;
    cursor.parent_child_index += 1;
    let qx = (child_index / 4) as i32 - 1;
    let qy = (child_index % 4) as i32 - 1;
    let child = TileKey {
        plane: parent.plane,
        lod: parent.lod - 1,
        x: parent.x * 2 + qx,
        z: parent.z * 2 + 1 - qy,
    };
    let plan = cursor.plan.as_ref().ok_or(MapError::NotReady)?;
    if plan.tiles.binary_search(&child).is_ok() {
        if !cursor.completed_keys.contains(&child) {
            return Err(MapError::Invalid("missing completed child"));
        }
        read_bounded(
            &cursor.directory.join(child.relative_path()?),
            MAX_PNG_BYTES as usize,
            &mut cursor.compressed,
        )?;
        cursor.parent_children[child_index] = Some(decode_png(&cursor.compressed)?);
    }
    cursor.phase = RasterBakePhase::LoadParentChild;
    Ok(RasterBakeAction::Unit)
}

pub(super) fn advance_rasterize_parent_row(
    cursor: &mut ImageBakeCursor,
) -> Result<RasterBakeAction, MapError> {
    if cursor.parent_row >= TILE_PIXELS as usize {
        cursor.phase = RasterBakePhase::EncodeParent;
        return Ok(RasterBakeAction::Transition);
    }
    render_parent_row(
        &cursor.parent_children,
        &mut cursor.rgba,
        cursor.parent_row as i32,
    );
    cursor.parent_row += 1;
    cursor.phase = RasterBakePhase::RasterizeParentRow;
    Ok(RasterBakeAction::Unit)
}

pub(super) fn advance_encode_parent(
    cursor: &mut ImageBakeCursor,
) -> Result<RasterBakeAction, MapError> {
    cursor.png = encode_png(&cursor.rgba)?;
    cursor.phase = RasterBakePhase::WriteParent;
    Ok(RasterBakeAction::Unit)
}

pub(super) fn advance_write_parent<S: ImageTileSink>(
    cursor: &mut ImageBakeCursor,
    sink: &mut S,
) -> Result<RasterBakeAction, ImageBakeError<S::Error>> {
    cursor.phase = RasterBakePhase::WriteParent;
    match write_tile_via_sink(cursor, sink)? {
        WriteOutcome::Backpressure => return Ok(RasterBakeAction::Backpressure),
        WriteOutcome::Written => {}
    }
    cursor.parent_children.fill(None);
    cursor.parent_child_index = 0;
    cursor.parent_row = 0;
    if cursor.checkpoint_enabled {
        write_checkpoint_if_batch(
            &cursor.directory,
            cursor.identity,
            BakeStage::Downsample,
            cursor.progress.total_tiles,
            &cursor.completed,
        )?;
    }
    cursor.progress.completed_tiles = cursor.completed_keys.len() as u32;
    cursor.phase = RasterBakePhase::DownsampleScan;
    Ok(RasterBakeAction::Unit)
}

/// Receipt for a tile file on disk. The receipt comes from the file itself,
/// so the header check alone would accept a file damaged after its IHDR;
/// the tile is fully decoded (chunk CRCs, zlib stream, 258×258 RGBA8).
fn completed_from_disk(
    directory: &Path,
    key: TileKey,
    compressed: &mut Vec<u8>,
    pixels: &mut Vec<u8>,
) -> Result<CompletedUnit, MapError> {
    read_bounded(
        &directory.join(key.relative_path()?),
        MAX_PNG_BYTES as usize,
        compressed,
    )?;
    let payload = PayloadReceipt {
        bytes: compressed.len() as u32,
        sha256: Digest::of(compressed),
    };
    TileReceipt::validate_png_bytes(key, compressed)?;
    decode_png_into(compressed, pixels)?;
    Ok(CompletedUnit {
        key: UnitKey::Terrain { tile: key },
        payload,
    })
}
