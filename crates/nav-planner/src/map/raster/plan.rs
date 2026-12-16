//! Incremental raster plan construction: the cursor phase machine, one helper
//! per phase group, and the synchronous plan entry point.

use super::render::{
    draws_native_detail, effective_plane, mark_mapscene_tiles, minimap_plane, MapsceneMark,
};
use super::types::{ImagePlan, PlanStats};
use super::{
    MapError, RasterContext, RasterPlanAction, RasterPlanCursor, RasterPlanPhase, RasterPrepared,
};
use crate::map::cache_revision::{load_floor_definitions, load_raster_locs};
use crate::map::client_cache::{
    average_texture, depack_mapscene, depack_texture, load_config, read_jag, CacheReaderCursor,
    Definitions, RasterAssets, MAPSCENE_COUNT, TEXTURE_COUNT,
};
use crate::map::formats::{PlaneBounds, MAX_IMAGE_TILES};
use crate::map::producer::{drive_sync, ClientMapInput};
use crate::map::spatial::{TileKey, WorldBounds, MAX_LOD};
use client_adapter::map_cache::{LocPlacement, MAP_SQUARE_SIZE};

/// Incremental preparation and sparse-plan construction shared by all raster
/// entry points. A step never retains a live file handle.
impl RasterPlanCursor {
    pub(super) fn advance(&mut self) -> Result<RasterPlanAction, MapError> {
        let phase = std::mem::replace(&mut self.phase, RasterPlanPhase::Complete);
        match phase {
            RasterPlanPhase::Identity
            | RasterPlanPhase::OpenLocConfig
            | RasterPlanPhase::DecodeLocs
            | RasterPlanPhase::OpenFloorConfig
            | RasterPlanPhase::DecodeFloors => advance_definitions(self, phase),
            RasterPlanPhase::OpenMapsceneArchive { .. }
            | RasterPlanPhase::DecodeMapscene { .. }
            | RasterPlanPhase::OpenTextureArchive { .. }
            | RasterPlanPhase::DecodeTexture { .. } => advance_media(self, phase),
            RasterPlanPhase::ReaderInit | RasterPlanPhase::Reader => advance_reader(self, phase),
            RasterPlanPhase::Extent => advance_extent(self),
            RasterPlanPhase::Land | RasterPlanPhase::TerrainCell => advance_square(self, phase),
            RasterPlanPhase::LocRecord | RasterPlanPhase::Placement => {
                advance_placements(self, phase)
            }
            _ => advance_tail(self, phase),
        }
    }
}

fn advance_tail(
    cursor: &mut RasterPlanCursor,
    phase: RasterPlanPhase,
) -> Result<RasterPlanAction, MapError> {
    match phase {
        RasterPlanPhase::FinalizeSquare { plane } => advance_finalize_square(cursor, plane),
        RasterPlanPhase::SeedTiles => advance_seed_tiles(cursor),
        RasterPlanPhase::Pyramid => advance_pyramid(cursor),
        RasterPlanPhase::PlaneBounds { plane } => advance_plane_bounds(cursor, plane),
        RasterPlanPhase::BuildResult => advance_build_result(cursor),
        RasterPlanPhase::Complete => Ok(RasterPlanAction::Completed),
        _ => Err(MapError::Invalid("raster plan phase")),
    }
}

fn advance_definitions(
    cursor: &mut RasterPlanCursor,
    phase: RasterPlanPhase,
) -> Result<RasterPlanAction, MapError> {
    match phase {
        RasterPlanPhase::Identity => advance_identity(cursor),
        RasterPlanPhase::OpenLocConfig => advance_open_loc_config(cursor),
        RasterPlanPhase::DecodeLocs => advance_decode_locs(cursor),
        RasterPlanPhase::OpenFloorConfig => advance_open_floor_config(cursor),
        RasterPlanPhase::DecodeFloors => advance_decode_floors(cursor),
        _ => Err(MapError::Invalid("raster plan phase")),
    }
}

fn advance_identity(cursor: &mut RasterPlanCursor) -> Result<RasterPlanAction, MapError> {
    let identity = super::types::image_identity(cursor.input.view())?;
    cursor.identity = Some(identity);
    cursor.phase = RasterPlanPhase::OpenLocConfig;
    Ok(RasterPlanAction::Unit)
}

fn advance_open_loc_config(cursor: &mut RasterPlanCursor) -> Result<RasterPlanAction, MapError> {
    cursor.config = Some(load_config(cursor.input.view())?);
    cursor.phase = RasterPlanPhase::DecodeLocs;
    Ok(RasterPlanAction::Unit)
}

fn advance_decode_locs(cursor: &mut RasterPlanCursor) -> Result<RasterPlanAction, MapError> {
    let jag = cursor
        .config
        .as_ref()
        .ok_or(MapError::Invalid("missing location config JAG"))?;
    cursor.definitions.locs = load_raster_locs(cursor.input.revision(), jag)?;
    cursor.config = None;
    cursor.phase = RasterPlanPhase::OpenFloorConfig;
    Ok(RasterPlanAction::Unit)
}

fn advance_open_floor_config(cursor: &mut RasterPlanCursor) -> Result<RasterPlanAction, MapError> {
    cursor.config = Some(load_config(cursor.input.view())?);
    cursor.phase = RasterPlanPhase::DecodeFloors;
    Ok(RasterPlanAction::Unit)
}

fn advance_decode_floors(cursor: &mut RasterPlanCursor) -> Result<RasterPlanAction, MapError> {
    let jag = cursor
        .config
        .as_ref()
        .ok_or(MapError::Invalid("missing floor config JAG"))?;
    cursor.definitions.floors = load_floor_definitions(cursor.input.revision(), jag)?;
    cursor.config = None;
    cursor.phase = RasterPlanPhase::OpenMapsceneArchive { id: 0 };
    Ok(RasterPlanAction::Unit)
}

fn advance_media(
    cursor: &mut RasterPlanCursor,
    phase: RasterPlanPhase,
) -> Result<RasterPlanAction, MapError> {
    match phase {
        RasterPlanPhase::OpenMapsceneArchive { id } => {
            cursor.media = Some(read_jag(
                &cursor.input.view().jag_dir.join("media"),
                "media JAG",
            )?);
            cursor.phase = RasterPlanPhase::DecodeMapscene { id };
            Ok(RasterPlanAction::Unit)
        }
        RasterPlanPhase::DecodeMapscene { id } => {
            let media = cursor
                .media
                .as_ref()
                .ok_or(MapError::Invalid("missing media JAG"))?;
            cursor.assets.mapscenes.push(depack_mapscene(media, id)?);
            cursor.media = None;
            if id + 1 == MAPSCENE_COUNT {
                cursor.phase = RasterPlanPhase::OpenTextureArchive { id: 0 };
            } else {
                cursor.phase = RasterPlanPhase::OpenMapsceneArchive { id: id + 1 };
            }
            Ok(RasterPlanAction::Unit)
        }
        RasterPlanPhase::OpenTextureArchive { id } => {
            cursor.textures = Some(read_jag(
                &cursor.input.view().jag_dir.join("textures"),
                "textures JAG",
            )?);
            cursor.phase = RasterPlanPhase::DecodeTexture { id };
            Ok(RasterPlanAction::Unit)
        }
        RasterPlanPhase::DecodeTexture { id } => {
            let textures = cursor
                .textures
                .as_ref()
                .ok_or(MapError::Invalid("missing textures JAG"))?;
            if let Some(texture) = depack_texture(textures, id)? {
                cursor.assets.texture_colours[id] = average_texture(&texture);
            }
            if id + 1 == TEXTURE_COUNT {
                cursor.textures = None;
                cursor.phase = RasterPlanPhase::ReaderInit;
            } else {
                cursor.phase = RasterPlanPhase::OpenTextureArchive { id: id + 1 };
            }
            Ok(RasterPlanAction::Unit)
        }
        _ => Err(MapError::Invalid("raster plan phase")),
    }
}

fn advance_reader(
    cursor: &mut RasterPlanCursor,
    phase: RasterPlanPhase,
) -> Result<RasterPlanAction, MapError> {
    match phase {
        RasterPlanPhase::ReaderInit => {
            cursor.reader_cursor = Some(CacheReaderCursor::new(cursor.input.view()));
            cursor.phase = RasterPlanPhase::Reader;
            Ok(RasterPlanAction::Transition)
        }
        RasterPlanPhase::Reader => advance_reader_step(cursor),
        _ => Err(MapError::Invalid("raster plan phase")),
    }
}

fn advance_reader_step(cursor: &mut RasterPlanCursor) -> Result<RasterPlanAction, MapError> {
    let reader_cursor = cursor
        .reader_cursor
        .as_mut()
        .ok_or(MapError::Invalid("missing cache reader cursor"))?;
    if let Some(reader) = reader_cursor.advance()? {
        cursor.stats.map_squares = reader.entries.len() as u32;
        let definitions = std::mem::replace(
            &mut cursor.definitions,
            Definitions {
                locs: Vec::new(),
                floors: Vec::new(),
            },
        );
        let assets = std::mem::replace(
            &mut cursor.assets,
            RasterAssets {
                mapscenes: Vec::new(),
                texture_colours: [0; TEXTURE_COUNT],
            },
        );
        cursor.context = Some(RasterContext::new(definitions, assets, reader));
        cursor.reader_cursor = None;
        cursor.phase = RasterPlanPhase::Extent;
    } else {
        cursor.phase = RasterPlanPhase::Reader;
    }
    Ok(RasterPlanAction::Unit)
}

fn advance_extent(cursor: &mut RasterPlanCursor) -> Result<RasterPlanAction, MapError> {
    let entries = &cursor
        .context
        .as_ref()
        .ok_or(MapError::Invalid("missing raster context"))?
        .reader
        .entries;
    let Some(entry) = entries.get(cursor.extent_index).copied() else {
        if cursor.extent.is_none() {
            return Err(MapError::Invalid("empty map index"));
        }
        cursor.phase = RasterPlanPhase::Land;
        return Ok(RasterPlanAction::Transition);
    };
    let x = i32::from(entry.square_x);
    let z = i32::from(entry.square_z);
    cursor.extent = Some(match cursor.extent {
        Some(extent) => WorldBounds {
            west: extent.west.min(x * 64),
            south: extent.south.min(z * 64),
            east: extent.east.max((x + 1) * 64),
            north: extent.north.max((z + 1) * 64),
        },
        None => WorldBounds {
            west: x * 64,
            south: z * 64,
            east: (x + 1) * 64,
            north: (z + 1) * 64,
        },
    });
    cursor.extent_index += 1;
    cursor.phase = RasterPlanPhase::Extent;
    Ok(RasterPlanAction::Unit)
}

fn advance_square(
    cursor: &mut RasterPlanCursor,
    phase: RasterPlanPhase,
) -> Result<RasterPlanAction, MapError> {
    match phase {
        RasterPlanPhase::Land => advance_land(cursor),
        RasterPlanPhase::TerrainCell => advance_terrain_cell(cursor),
        _ => Err(MapError::Invalid("raster plan phase")),
    }
}

fn advance_land(cursor: &mut RasterPlanCursor) -> Result<RasterPlanAction, MapError> {
    let context = cursor
        .context
        .as_mut()
        .ok_or(MapError::Invalid("missing raster context"))?;
    let Some(entry) = context.reader.entries.get(cursor.entry_index).copied() else {
        if cursor.base_tiles.is_empty() {
            return Err(MapError::Invalid("empty client imagery"));
        }
        cursor.base_iter = Some(std::mem::take(&mut cursor.base_tiles).into_iter());
        cursor.phase = RasterPlanPhase::SeedTiles;
        return Ok(RasterPlanAction::Transition);
    };
    cursor.land = Some(context.reader.read_land(entry)?);
    cursor.present = [false; 4];
    cursor.terrain_cell_index = 0;
    cursor.phase = RasterPlanPhase::TerrainCell;
    Ok(RasterPlanAction::Unit)
}

fn advance_terrain_cell(cursor: &mut RasterPlanCursor) -> Result<RasterPlanAction, MapError> {
    let Some(land) = cursor.land.as_ref() else {
        return Err(MapError::Invalid("missing raster land square"));
    };
    let cell_count = 4 * usize::from(MAP_SQUARE_SIZE) * usize::from(MAP_SQUARE_SIZE);
    if cursor.terrain_cell_index == cell_count {
        cursor.phase = RasterPlanPhase::LocRecord;
        return Ok(RasterPlanAction::Transition);
    }
    let index = cursor.terrain_cell_index;
    let raw_plane = (index % 4) as u8;
    let z = ((index / 4) % usize::from(MAP_SQUARE_SIZE)) as u8;
    let x = (index / (4 * usize::from(MAP_SQUARE_SIZE))) as u8;
    cursor.terrain_cell_index += 1;
    let link_below = land.link_below(x, z);
    let cell = land.cell(raw_plane, x, z);
    if cell.underlay != 0 || cell.overlay != 0 {
        if let Some(effective_plane) = effective_plane(raw_plane, link_below) {
            let flags = land.cell(effective_plane, x, z).flags;
            if let Some(plane) = minimap_plane(effective_plane, flags) {
                cursor.present[usize::from(plane)] = true;
            }
        }
    }
    cursor.phase = RasterPlanPhase::TerrainCell;
    Ok(RasterPlanAction::Unit)
}

fn advance_placements(
    cursor: &mut RasterPlanCursor,
    phase: RasterPlanPhase,
) -> Result<RasterPlanAction, MapError> {
    match phase {
        RasterPlanPhase::LocRecord => advance_loc_record(cursor),
        RasterPlanPhase::Placement => advance_placement(cursor),
        _ => Err(MapError::Invalid("raster plan phase")),
    }
}

fn advance_loc_record(cursor: &mut RasterPlanCursor) -> Result<RasterPlanAction, MapError> {
    let entry = cursor.current_entry()?;
    cursor.placements = cursor
        .context
        .as_mut()
        .ok_or(MapError::Invalid("missing raster context"))?
        .reader
        .read_locs(entry)?;
    cursor.placement_index = 0;
    cursor.phase = RasterPlanPhase::Placement;
    Ok(RasterPlanAction::Unit)
}

fn advance_placement(cursor: &mut RasterPlanCursor) -> Result<RasterPlanAction, MapError> {
    let Some(placement) = cursor.placements.get(cursor.placement_index).copied() else {
        cursor.phase = RasterPlanPhase::FinalizeSquare { plane: 0 };
        return Ok(RasterPlanAction::Transition);
    };
    cursor.placement_index += 1;
    cursor.stats.loc_placements += 1;
    cursor.phase = RasterPlanPhase::Placement;
    mark_placement_tile(cursor, placement)?;
    Ok(RasterPlanAction::Unit)
}

fn mark_placement_tile(
    cursor: &mut RasterPlanCursor,
    placement: LocPlacement,
) -> Result<(), MapError> {
    let entry = cursor.current_entry()?;
    let land = cursor
        .land
        .as_ref()
        .ok_or(MapError::Invalid("missing raster land square"))?;
    let definition = cursor
        .context
        .as_ref()
        .ok_or(MapError::Invalid("missing raster context"))?
        .definitions
        .locs
        .get(placement.id as usize)
        .ok_or(MapError::Invalid("location definition id"))?;
    let link_below = land.link_below(placement.x, placement.z);
    let Some(effective_plane) = effective_plane(placement.plane, link_below) else {
        return Ok(());
    };
    let flags = land.cell(effective_plane, placement.x, placement.z).flags;
    let Some(plane) = minimap_plane(effective_plane, flags) else {
        return Ok(());
    };
    if (definition.mapscene.is_some() && !matches!(placement.shape, 4..=8))
        || draws_native_detail(placement.shape)
    {
        cursor.present[plane as usize] = true;
    }
    let extent = cursor
        .extent
        .ok_or(MapError::Invalid("missing raster extent"))?;
    let assets = &cursor
        .context
        .as_ref()
        .ok_or(MapError::Invalid("missing raster context"))?
        .assets;
    mark_mapscene_tiles(MapsceneMark {
        tiles: &mut cursor.base_tiles,
        extent,
        entry,
        placement,
        definition,
        assets,
        plane,
    })?;
    validate_image_tile_count(cursor.base_tiles.len())
}

fn advance_finalize_square(
    cursor: &mut RasterPlanCursor,
    plane: u8,
) -> Result<RasterPlanAction, MapError> {
    if plane >= 4 {
        cursor.entry_index += 1;
        cursor.land = None;
        cursor.placements.clear();
        cursor.placement_index = 0;
        cursor.phase = RasterPlanPhase::Land;
        return Ok(RasterPlanAction::Transition);
    }
    if cursor.present[usize::from(plane)] {
        let entry = cursor.current_entry()?;
        let key = TileKey {
            plane,
            lod: 0,
            x: i32::from(entry.square_x),
            z: i32::from(entry.square_z),
        };
        cursor.base_tiles.insert(key);
        validate_image_tile_count(cursor.base_tiles.len())?;
    }
    cursor.phase = RasterPlanPhase::FinalizeSquare { plane: plane + 1 };
    Ok(RasterPlanAction::Unit)
}

fn advance_seed_tiles(cursor: &mut RasterPlanCursor) -> Result<RasterPlanAction, MapError> {
    let tile = cursor.base_iter.as_mut().and_then(Iterator::next);
    let Some(tile) = tile else {
        cursor.base_iter = None;
        if only_one_per_present_plane(&cursor.plane_counts) {
            cursor.phase = RasterPlanPhase::PlaneBounds { plane: 0 };
        } else {
            cursor.phase = RasterPlanPhase::Pyramid;
        }
        return Ok(RasterPlanAction::Transition);
    };
    cursor.base_output.push(tile);
    cursor.tiles.insert(tile);
    cursor.level.push(tile);
    let plane = usize::from(tile.plane);
    cursor.plane_counts[plane] += 1;
    let x = tile.x;
    let z = tile.z;
    cursor.plane_bounds[plane] = Some(match cursor.plane_bounds[plane] {
        Some((west, south, east, north)) => {
            (west.min(x), south.min(z), east.max(x + 1), north.max(z + 1))
        }
        None => (x, z, x + 1, z + 1),
    });
    cursor.phase = RasterPlanPhase::SeedTiles;
    Ok(RasterPlanAction::Unit)
}

fn advance_pyramid(cursor: &mut RasterPlanCursor) -> Result<RasterPlanAction, MapError> {
    if cursor.level_index < cursor.level.len() {
        return advance_pyramid_level(cursor);
    }
    let next_lod = cursor
        .pyramid_lod
        .checked_add(1)
        .ok_or(MapError::Limit("pyramid LOD"))?;
    if next_lod > MAX_LOD {
        return Err(MapError::Limit("pyramid LOD"));
    }
    cursor.pyramid_lod = next_lod;
    cursor.plane_counts = cursor.next_plane_counts;
    if only_one_per_present_plane(&cursor.plane_counts) {
        cursor.phase = RasterPlanPhase::PlaneBounds { plane: 0 };
    } else {
        cursor.level = std::mem::take(&mut cursor.next_level).into_iter().collect();
        cursor.level_index = 0;
        cursor.next_plane_counts = [0; 4];
        cursor.phase = RasterPlanPhase::Pyramid;
    }
    Ok(RasterPlanAction::Transition)
}

fn advance_pyramid_level(cursor: &mut RasterPlanCursor) -> Result<RasterPlanAction, MapError> {
    let tile = cursor.level[cursor.level_index];
    cursor.level_index += 1;
    let parent = TileKey {
        plane: tile.plane,
        lod: cursor.pyramid_lod + 1,
        x: tile.x.div_euclid(2),
        z: tile.z.div_euclid(2),
    };
    if cursor.next_level.insert(parent) {
        cursor.next_plane_counts[usize::from(parent.plane)] += 1;
        cursor.tiles.insert(parent);
        validate_image_tile_count(cursor.tiles.len())?;
    }
    cursor.phase = RasterPlanPhase::Pyramid;
    Ok(RasterPlanAction::Unit)
}

fn advance_plane_bounds(
    cursor: &mut RasterPlanCursor,
    plane: u8,
) -> Result<RasterPlanAction, MapError> {
    if plane >= 4 {
        cursor.phase = RasterPlanPhase::BuildResult;
        return Ok(RasterPlanAction::Transition);
    }
    cursor.phase = RasterPlanPhase::PlaneBounds { plane: plane + 1 };
    Ok(RasterPlanAction::Unit)
}

fn advance_build_result(cursor: &mut RasterPlanCursor) -> Result<RasterPlanAction, MapError> {
    let identity = cursor
        .identity
        .ok_or(MapError::Invalid("missing image identity"))?;
    let planes = build_plane_bounds(cursor);
    cursor.stats.base_tiles = cursor.base_output.len() as u32;
    cursor.stats.pyramid_tiles = cursor.tiles.len() as u32;
    cursor.stats.max_record_bytes = cursor
        .context
        .as_ref()
        .ok_or(MapError::Invalid("missing raster context"))?
        .reader
        .max_buffer_bytes();
    let context = cursor
        .context
        .take()
        .ok_or(MapError::Invalid("missing raster context"))?;
    let plan = ImagePlan {
        identity,
        extent: cursor
            .extent
            .ok_or(MapError::Invalid("missing raster extent"))?,
        planes,
        max_lod: cursor.pyramid_lod,
        tiles: std::mem::take(&mut cursor.tiles).into_iter().collect(),
        base_tiles: std::mem::take(&mut cursor.base_output),
    };
    cursor.result = Some(RasterPrepared {
        context,
        plan,
        stats: cursor.stats,
    });
    cursor.phase = RasterPlanPhase::Complete;
    Ok(RasterPlanAction::Unit)
}

fn build_plane_bounds(cursor: &RasterPlanCursor) -> Vec<PlaneBounds> {
    cursor
        .plane_bounds
        .iter()
        .enumerate()
        .filter_map(|(plane, bounds)| plane_bounds_entry(plane, *bounds))
        .collect()
}

fn plane_bounds_entry(plane: usize, bounds: Option<(i32, i32, i32, i32)>) -> Option<PlaneBounds> {
    let (west, south, east, north) = bounds?;
    Some(PlaneBounds {
        plane: plane as u8,
        bounds: WorldBounds {
            west: west * 64,
            south: south * 64,
            east: east * 64,
            north: north * 64,
        },
    })
}

fn validate_image_tile_count(count: usize) -> Result<(), MapError> {
    if count > MAX_IMAGE_TILES {
        Err(MapError::Limit("image tile count"))
    } else {
        Ok(())
    }
}

fn only_one_per_present_plane(counts: &[u32; 4]) -> bool {
    counts.iter().all(|count| *count == 0 || *count == 1)
}

pub fn plan_images(input: ClientMapInput<'_>) -> Result<(ImagePlan, PlanStats), MapError> {
    let mut cursor = RasterPlanCursor::new(input)?;
    let prepared = drive_sync(|context| cursor.step(context))?;
    Ok((prepared.plan, prepared.stats))
}
