//! Native-minimap rasterization: terrain underlay/overlay painting, loc
//! detail sprites, parent-row downsampling and the color helpers they share.

use super::RasterContext;
use crate::collision::game_plane;
use crate::map::client_cache::{
    Definitions, FloorDefinition, GroundCell, LandSquare, RasterAssets, RasterLocDefinition,
};
use crate::map::spatial::{TileKey, WorldBounds, TILE_PIXELS, TILE_RGBA_BYTES};
use crate::map::MapError;
use client_adapter::dash3d::MapFlag;
use client_adapter::graphics::Pix8;
use client_adapter::map_cache::{LocPlacement, MapIndexEntry};
use std::collections::BTreeMap;
use std::collections::BTreeSet;

const FIXED_WALL_RGB: u32 = 0xeeeeee;
const FIXED_ACTIVE_WALL_RGB: u32 = 0xee0000;
pub(super) const GRID_MARGIN: i32 = 5;

/// Native minimap masks, indexed by decoded overlay shape + 1.
const MINIMAP_SHAPE: [[u8; 16]; 13] = [
    [0; 16],
    [1; 16],
    [1, 0, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0, 1, 1, 1, 1],
    [1, 1, 0, 0, 1, 1, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0],
    [0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 0, 1, 0, 0, 0, 1],
    [0, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1],
    [1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0],
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 1, 0, 0],
    [1, 1, 1, 1, 1, 1, 1, 1, 0, 1, 1, 1, 0, 0, 1, 1],
    [1, 1, 1, 1, 1, 1, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0],
    [0, 0, 0, 0, 0, 0, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1],
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 1, 1, 1, 1],
];

const MINIMAP_ROTATE: [[usize; 16]; 4] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [12, 8, 4, 0, 13, 9, 5, 1, 14, 10, 6, 2, 15, 11, 7, 3],
    [15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0],
    [3, 7, 11, 15, 2, 6, 10, 14, 1, 5, 9, 13, 0, 4, 8, 12],
];

pub(super) struct SquareData {
    pub(super) land: LandSquare,
    pub(super) locs: Vec<LocPlacement>,
}

pub(super) struct Neighborhood {
    pub(super) squares: BTreeMap<(i32, i32), SquareData>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct MinimapCell {
    effective_plane: u8,
    visibility_flags: u8,
    cell: GroundCell,
}

impl Neighborhood {
    fn square(&self, world_x: i32, world_z: i32) -> Option<(&SquareData, u8, u8)> {
        let square_x = world_x.div_euclid(64);
        let square_z = world_z.div_euclid(64);
        let square = self.squares.get(&(square_x, square_z))?;
        Some((
            square,
            world_x.rem_euclid(64) as u8,
            world_z.rem_euclid(64) as u8,
        ))
    }

    fn minimap_cell(
        &self,
        plane: u8,
        world_x: i32,
        world_z: i32,
        above: bool,
    ) -> Option<MinimapCell> {
        let (square, x, z) = self.square(world_x, world_z)?;
        let link_below = square.land.link_below(x, z);
        let effective_plane = plane.checked_add(u8::from(above))?;
        if effective_plane >= 4 {
            return None;
        }
        let raw_plane = effective_plane.checked_add(u8::from(link_below))?;
        if raw_plane >= 4 {
            return None;
        }
        Some(MinimapCell {
            effective_plane,
            visibility_flags: square.land.cell(effective_plane, x, z).flags,
            cell: square.land.cell(raw_plane, x, z),
        })
    }

    pub(super) fn tracked_bytes(&self) -> u64 {
        self.squares
            .values()
            .map(|square| {
                square.land.cells_capacity_bytes() as u64
                    + (square.locs.capacity() * std::mem::size_of::<LocPlacement>()) as u64
            })
            .sum()
    }
}

/// The map window's west and north world edges.
#[derive(Clone, Copy)]
struct RasterOrigin {
    west: i32,
    north: i32,
}

pub(super) fn effective_plane(raw_plane: u8, link_below: bool) -> Option<u8> {
    u8::try_from(game_plane(i32::from(raw_plane), link_below)?).ok()
}

pub(super) fn minimap_plane(effective_plane: u8, flags: u8) -> Option<u8> {
    if i32::from(flags) & MapFlag::VIS_BELOW != 0 {
        effective_plane.checked_sub(1)
    } else if i32::from(flags) & MapFlag::FORCE_HIGH_DETAIL != 0 {
        None
    } else {
        Some(effective_plane)
    }
}

pub(super) fn draws_native_detail(shape: u8) -> bool {
    matches!(shape, 0 | 2 | 3 | 9)
}

pub(super) fn mark_mapscene_tiles(mark: MapsceneMark<'_>) -> Result<(), MapError> {
    if matches!(mark.placement.shape, 4..=8) {
        return Ok(());
    }
    let Some(mapscene) = mark.definition.mapscene else {
        return Ok(());
    };
    let Some(sprite) = mark
        .assets
        .mapscenes
        .get(mapscene as usize)
        .and_then(Option::as_ref)
    else {
        return Ok(());
    };
    if sprite.wi <= 0 || sprite.hi <= 0 || sprite.wi > 256 || sprite.hi > 256 {
        return Err(MapError::Limit("mapscene dimensions"));
    }
    let world_x = i32::from(mark.entry.square_x) * 64 + i32::from(mark.placement.x);
    let world_z = i32::from(mark.entry.square_z) * 64 + i32::from(mark.placement.z);
    let left = world_x * 4 + (i32::from(mark.definition.width) * 4 - sprite.wi) / 2 + sprite.xof;
    let north = (world_z + i32::from(mark.definition.length)) * 4
        - (i32::from(mark.definition.length) * 4 - sprite.hi) / 2
        - sprite.yof;
    insert_mapscene_span(mark.tiles, mark.extent, mark.plane, sprite, left, north)?;
    Ok(())
}

pub(super) struct MapsceneMark<'a> {
    pub tiles: &'a mut BTreeSet<TileKey>,
    pub extent: WorldBounds,
    pub entry: MapIndexEntry,
    pub placement: LocPlacement,
    pub definition: &'a RasterLocDefinition,
    pub assets: &'a RasterAssets,
    pub plane: u8,
}

fn insert_mapscene_span(
    tiles: &mut BTreeSet<TileKey>,
    extent: WorldBounds,
    plane: u8,
    sprite: &Pix8,
    left: i32,
    north: i32,
) -> Result<(), MapError> {
    let min_x = left.div_euclid(256);
    let max_x = (left + sprite.wi - 1).div_euclid(256);
    let min_z = (north - sprite.hi).div_euclid(256);
    let max_z = (north - 1).div_euclid(256);
    for x in min_x..=max_x {
        for z in min_z..=max_z {
            let key = TileKey {
                plane,
                lod: 0,
                x,
                z,
            };
            if extent.intersects(key)? {
                tiles.insert(key);
            }
        }
    }
    Ok(())
}

pub(super) fn render_base(
    context: &RasterContext,
    neighborhood: &Neighborhood,
    key: TileKey,
) -> Result<(Vec<u8>, usize), MapError> {
    let mut rgba = vec![0; TILE_RGBA_BYTES];
    let west = key.x * 64;
    let north = (key.z + 1) * 64;
    let scratch_bytes = paint_terrain(context, neighborhood, key, &mut rgba);
    paint_detail(context, neighborhood, key, &mut rgba, west, north)?;
    Ok((rgba, scratch_bytes))
}

struct DetailPaint<'a> {
    context: &'a RasterContext,
    square: &'a SquareData,
    placement: LocPlacement,
    draw_vis_below: bool,
    plane: u8,
    rgba: &'a mut [u8],
    origin: RasterOrigin,
}

fn paint_detail(
    context: &RasterContext,
    neighborhood: &Neighborhood,
    key: TileKey,
    rgba: &mut [u8],
    west: i32,
    north: i32,
) -> Result<(), MapError> {
    let origin = RasterOrigin { west, north };
    for draw_vis_below in [false, true] {
        for square in neighborhood.squares.values() {
            for placement in &square.locs {
                paint_detail_location(DetailPaint {
                    context,
                    square,
                    placement: *placement,
                    draw_vis_below,
                    plane: key.plane,
                    rgba,
                    origin,
                })?;
            }
        }
    }
    Ok(())
}

fn paint_detail_location(paint: DetailPaint<'_>) -> Result<(), MapError> {
    let link_below = paint
        .square
        .land
        .link_below(paint.placement.x, paint.placement.z);
    let Some(effective_plane) = effective_plane(paint.placement.plane, link_below) else {
        return Ok(());
    };
    let flags = paint
        .square
        .land
        .cell(effective_plane, paint.placement.x, paint.placement.z)
        .flags;
    if (i32::from(flags) & MapFlag::VIS_BELOW != 0) != paint.draw_vis_below
        || minimap_plane(effective_plane, flags) != Some(paint.plane)
    {
        return Ok(());
    }
    let Some(definition) = paint
        .context
        .definitions
        .locs
        .get(paint.placement.id as usize)
    else {
        return Err(MapError::Invalid("location definition id"));
    };
    let world_x = paint.square.land.square_x * 64 + i32::from(paint.placement.x);
    let world_z = paint.square.land.square_z * 64 + i32::from(paint.placement.z);
    draw_location(LocationDraw {
        rgba: paint.rgba,
        origin: paint.origin,
        world_x,
        world_z,
        placement: paint.placement,
        definition,
        assets: &paint.context.assets,
    })
}

fn paint_terrain(
    context: &RasterContext,
    neighborhood: &Neighborhood,
    key: TileKey,
    rgba: &mut [u8],
) -> usize {
    let mut scratch_bytes = 0;
    for above in [false, true] {
        let grid = TerrainGrid::fill(neighborhood, key, above);
        scratch_bytes = grid.cells.capacity() * std::mem::size_of::<Option<MinimapCell>>();
        paint_terrain_pass(context, &grid, key, rgba);
    }
    scratch_bytes
}

struct TerrainGrid {
    cells: Vec<Option<MinimapCell>>,
    size: i32,
    west: i32,
    south: i32,
}

impl TerrainGrid {
    fn fill(neighborhood: &Neighborhood, key: TileKey, above: bool) -> Self {
        let grid_west = key.x * 64 - 1 - GRID_MARGIN;
        let grid_south = key.z * 64 - 1 - GRID_MARGIN;
        let size = 66 + GRID_MARGIN * 2;
        let mut cells = Vec::with_capacity((size * size) as usize);
        for x in 0..size {
            for z in 0..size {
                cells.push(neighborhood.minimap_cell(
                    key.plane,
                    grid_west + x,
                    grid_south + z,
                    above,
                ));
            }
        }
        Self {
            cells,
            size,
            west: grid_west,
            south: grid_south,
        }
    }

    fn cell_at(&self, world_x: i32, world_z: i32) -> Option<MinimapCell> {
        let x = world_x - self.west;
        let z = world_z - self.south;
        if x < 0 || z < 0 || x >= self.size || z >= self.size {
            return None;
        }
        self.cells[(x * self.size + z) as usize]
    }

    fn ground_at(&self, world_x: i32, world_z: i32) -> Option<GroundCell> {
        self.cell_at(world_x, world_z).map(|layer| layer.cell)
    }
}

fn paint_terrain_pass(context: &RasterContext, grid: &TerrainGrid, key: TileKey, rgba: &mut [u8]) {
    let west = key.x * 64;
    for world_x in west - 1..=west + 64 {
        for world_z in key.z * 64 - 1..=key.z * 64 + 64 {
            paint_terrain_cell(context, grid, key, rgba, world_x, world_z);
        }
    }
}

fn paint_terrain_cell(
    context: &RasterContext,
    grid: &TerrainGrid,
    key: TileKey,
    rgba: &mut [u8],
    world_x: i32,
    world_z: i32,
) {
    let Some(layer) = grid.cell_at(world_x, world_z) else {
        return;
    };
    if minimap_plane(layer.effective_plane, layer.visibility_flags) != Some(key.plane)
        || (layer.cell.underlay == 0 && layer.cell.overlay == 0)
    {
        return;
    }
    let underlay = blended_underlay(&context.definitions, grid, world_x, world_z, layer.cell);
    let overlay = overlay_colour(&context.definitions, &context.assets, layer.cell.overlay);
    let pixel_x = 1 + (world_x - key.x * 64) * 4;
    let pixel_y = 1 + ((key.z + 1) * 64 - world_z - 1) * 4;
    draw_floor_cell(
        rgba,
        FloorCellDraw {
            x: pixel_x,
            y: pixel_y,
            underlay,
            overlay,
            shape: layer.cell.overlay_shape,
            rotation: layer.cell.overlay_rotation,
        },
    );
}

fn blended_underlay(
    definitions: &Definitions,
    grid: &TerrainGrid,
    world_x: i32,
    world_z: i32,
    centre: GroundCell,
) -> Option<u32> {
    if centre.underlay == 0 {
        return None;
    }
    let sample = sample_underlay(definitions, grid, world_x, world_z);
    if sample.count == 0 {
        return None;
    }
    let rgb = blend_sample(&sample);
    let west = grid
        .ground_at(world_x - 1, world_z)
        .unwrap_or(centre)
        .height;
    let east = grid
        .ground_at(world_x + 1, world_z)
        .unwrap_or(centre)
        .height;
    let south = grid
        .ground_at(world_x, world_z - 1)
        .unwrap_or(centre)
        .height;
    let north = grid
        .ground_at(world_x, world_z + 1)
        .unwrap_or(centre)
        .height;
    Some(shade(rgb, east - west, north - south))
}

struct UnderlaySample {
    hue: i64,
    saturation: i64,
    lightness: i64,
    chroma: i64,
    count: i64,
    direct_red: i64,
    direct_green: i64,
    direct_blue: i64,
}

fn sample_underlay(
    definitions: &Definitions,
    grid: &TerrainGrid,
    world_x: i32,
    world_z: i32,
) -> UnderlaySample {
    let mut sample = UnderlaySample {
        hue: 0,
        saturation: 0,
        lightness: 0,
        chroma: 0,
        count: 0,
        direct_red: 0,
        direct_green: 0,
        direct_blue: 0,
    };
    for dx in -4..=5 {
        for dz in -4..=5 {
            let Some(cell) = grid.ground_at(world_x + dx, world_z + dz) else {
                continue;
            };
            let Some(floor) = floor(definitions, cell.underlay) else {
                continue;
            };
            sample.hue += i64::from(floor.underlay_hue);
            sample.saturation += i64::from(floor.saturation);
            sample.lightness += i64::from(floor.lightness);
            sample.chroma += i64::from(floor.chroma);
            sample.direct_red += i64::from((floor.colour >> 16) & 0xff);
            sample.direct_green += i64::from((floor.colour >> 8) & 0xff);
            sample.direct_blue += i64::from(floor.colour & 0xff);
            sample.count += 1;
        }
    }
    sample
}

fn blend_sample(sample: &UnderlaySample) -> u32 {
    if sample.chroma > 0 {
        hsl_to_rgb(
            ((sample.hue * 256) / sample.chroma) as i32,
            (sample.saturation / sample.count) as i32,
            (sample.lightness / sample.count) as i32,
        )
    } else {
        ((sample.direct_red / sample.count) as u32) << 16
            | ((sample.direct_green / sample.count) as u32) << 8
            | (sample.direct_blue / sample.count) as u32
    }
}

fn floor(definitions: &Definitions, id: u8) -> Option<&FloorDefinition> {
    id.checked_sub(1)
        .and_then(|index| definitions.floors.get(index as usize))
}

fn overlay_colour(definitions: &Definitions, assets: &RasterAssets, id: u8) -> Option<u32> {
    let floor = floor(definitions, id)?;
    if let Some(texture) = floor.texture {
        let colour = assets
            .texture_colours
            .get(texture as usize)
            .copied()
            .unwrap_or(0);
        return (colour != 0).then_some(colour);
    }
    if floor.colour == 0xff00ff {
        None
    } else {
        Some(floor.colour)
    }
}

struct FloorCellDraw {
    x: i32,
    y: i32,
    underlay: Option<u32>,
    overlay: Option<u32>,
    shape: u8,
    rotation: u8,
}

fn draw_floor_cell(rgba: &mut [u8], draw: FloorCellDraw) {
    let shape = usize::from(draw.shape.saturating_add(1).min(12));
    let rotation = usize::from(draw.rotation & 3);
    for py in 0..4 {
        for px in 0..4 {
            let index = py * 4 + px;
            let use_overlay = MINIMAP_SHAPE[shape][MINIMAP_ROTATE[rotation][index]] != 0;
            let colour = match draw.overlay {
                Some(overlay) if use_overlay => Some(overlay),
                _ => draw.underlay,
            };
            if let Some(colour) = colour {
                put_rgb(rgba, draw.x + px as i32, draw.y + py as i32, colour);
            }
        }
    }
}

struct LocationDraw<'a> {
    rgba: &'a mut [u8],
    origin: RasterOrigin,
    world_x: i32,
    world_z: i32,
    placement: LocPlacement,
    definition: &'a RasterLocDefinition,
    assets: &'a RasterAssets,
}

fn draw_location(draw: LocationDraw<'_>) -> Result<(), MapError> {
    let LocationDraw {
        rgba,
        origin,
        world_x,
        world_z,
        placement,
        definition,
        assets,
    } = draw;
    let RasterOrigin { west, north } = origin;
    let base_x = 1 + (world_x - west) * 4;
    let base_y = 1 + (north - world_z - 1) * 4;
    if let Some(mapscene) = definition
        .mapscene
        .filter(|_| !matches!(placement.shape, 4..=8))
    {
        if let Some(sprite) = assets
            .mapscenes
            .get(mapscene as usize)
            .and_then(Option::as_ref)
        {
            let x = base_x + (i32::from(definition.width) * 4 - sprite.wi) / 2 + sprite.xof;
            let y = 1
                + (north - world_z - i32::from(definition.length)) * 4
                + (i32::from(definition.length) * 4 - sprite.hi) / 2
                + sprite.yof;
            plot_sprite(rgba, sprite, x, y)?;
        }
        return Ok(());
    }
    let colour = if definition.active {
        FIXED_ACTIVE_WALL_RGB
    } else {
        FIXED_WALL_RGB
    };
    match placement.shape {
        0 => draw_straight_wall(rgba, base_x, base_y, placement.rotation, colour),
        2 => {
            draw_straight_wall(rgba, base_x, base_y, placement.rotation, colour);
            draw_straight_wall(rgba, base_x, base_y, (placement.rotation + 1) & 3, colour);
        }
        3 => draw_corner(rgba, base_x, base_y, placement.rotation, colour),
        9 => draw_diagonal(rgba, base_x, base_y, placement.rotation, colour),
        _ => {}
    }
    Ok(())
}

fn draw_straight_wall(rgba: &mut [u8], x: i32, y: i32, rotation: u8, colour: u32) {
    match rotation & 3 {
        0 => (0..4).for_each(|dy| put_rgb(rgba, x, y + dy, colour)),
        1 => (0..4).for_each(|dx| put_rgb(rgba, x + dx, y, colour)),
        2 => (0..4).for_each(|dy| put_rgb(rgba, x + 3, y + dy, colour)),
        _ => (0..4).for_each(|dx| put_rgb(rgba, x + dx, y + 3, colour)),
    }
}

fn draw_corner(rgba: &mut [u8], x: i32, y: i32, rotation: u8, colour: u32) {
    let (dx, dy) = match rotation & 3 {
        0 => (0, 0),
        1 => (3, 0),
        2 => (3, 3),
        _ => (0, 3),
    };
    put_rgb(rgba, x + dx, y + dy, colour);
}

fn draw_diagonal(rgba: &mut [u8], x: i32, y: i32, rotation: u8, colour: u32) {
    for offset in 0..4 {
        let row = if matches!(rotation & 3, 0 | 2) {
            3 - offset
        } else {
            offset
        };
        put_rgb(rgba, x + offset, y + row, colour);
    }
}

fn plot_sprite(rgba: &mut [u8], sprite: &Pix8, x: i32, y: i32) -> Result<(), MapError> {
    if sprite.wi <= 0 || sprite.hi <= 0 || sprite.wi > 256 || sprite.hi > 256 {
        return Err(MapError::Limit("mapscene dimensions"));
    }
    let expected = usize::try_from(sprite.wi * sprite.hi)
        .map_err(|_| MapError::Invalid("mapscene dimensions"))?;
    if sprite.data.len() != expected {
        return Err(MapError::Invalid("mapscene pixels"));
    }
    for sy in 0..sprite.hi {
        for sx in 0..sprite.wi {
            let palette_index = sprite.data[(sx + sy * sprite.wi) as usize] as u8 as usize;
            if palette_index == 0 {
                continue;
            }
            let colour = *sprite
                .bpal
                .get(palette_index)
                .ok_or(MapError::Invalid("mapscene palette"))? as u32;
            put_rgb(rgba, x + sx, y + sy, colour);
        }
    }
    Ok(())
}

fn put_rgb(rgba: &mut [u8], x: i32, y: i32, colour: u32) {
    if x < 0 || y < 0 || x >= TILE_PIXELS as i32 || y >= TILE_PIXELS as i32 {
        return;
    }
    let offset = (y as usize * TILE_PIXELS as usize + x as usize) * 4;
    rgba[offset] = (colour >> 16) as u8;
    rgba[offset + 1] = (colour >> 8) as u8;
    rgba[offset + 2] = colour as u8;
    rgba[offset + 3] = 255;
}

pub(super) fn render_parent_row(children: &[Option<Vec<u8>>; 16], output: &mut [u8], y: i32) {
    for x in 0..TILE_PIXELS as i32 {
        let mut samples = [[0u8; 4]; 4];
        for sy in 0..2 {
            for sx in 0..2 {
                let source_x = 2 * (x - 1) + sx;
                let source_y = 2 * (y - 1) + sy;
                let qx = source_x.div_euclid(256);
                let qy = source_y.div_euclid(256);
                let slot = ((qx + 1) * 4 + (qy + 1)) as usize;
                if let Some(child) = children.get(slot).and_then(Option::as_ref) {
                    let local_x = source_x.rem_euclid(256) + 1;
                    let local_y = source_y.rem_euclid(256) + 1;
                    let offset = ((local_y * TILE_PIXELS as i32 + local_x) * 4) as usize;
                    samples[(sy * 2 + sx) as usize].copy_from_slice(&child[offset..offset + 4]);
                }
            }
        }
        let pixel = average_rgba(samples);
        let offset = ((y * TILE_PIXELS as i32 + x) * 4) as usize;
        output[offset..offset + 4].copy_from_slice(&pixel);
    }
}

fn average_rgba(samples: [[u8; 4]; 4]) -> [u8; 4] {
    let alpha_sum: u32 = samples.iter().map(|pixel| u32::from(pixel[3])).sum();
    if alpha_sum == 0 {
        return [0; 4];
    }
    let mut output = [0; 4];
    for channel in 0..3 {
        let weighted: u32 = samples
            .iter()
            .map(|pixel| u32::from(pixel[channel]) * u32::from(pixel[3]))
            .sum();
        output[channel] = ((weighted + alpha_sum / 2) / alpha_sum) as u8;
    }
    output[3] = ((alpha_sum + 2) / 4) as u8;
    output
}

fn hsl_to_rgb(hue: i32, saturation: i32, lightness: i32) -> u32 {
    let h = f64::from(hue.rem_euclid(256)) / 256.0;
    let s = f64::from(saturation.clamp(0, 255)) / 256.0;
    let l = f64::from(lightness.clamp(0, 255)) / 256.0;
    let (red, green, blue) = if s == 0.0 {
        (l, l, l)
    } else {
        let q = if l < 0.5 {
            l * (1.0 + s)
        } else {
            l + s - l * s
        };
        let p = 2.0 * l - q;
        (
            hue_channel(p, q, h + 1.0 / 3.0),
            hue_channel(p, q, h),
            hue_channel(p, q, h - 1.0 / 3.0),
        )
    };
    ((red * 255.0) as u32) << 16 | ((green * 255.0) as u32) << 8 | (blue * 255.0) as u32
}

fn hue_channel(p: f64, q: f64, mut t: f64) -> f64 {
    if t < 0.0 {
        t += 1.0;
    }
    if t > 1.0 {
        t -= 1.0;
    }
    if t < 1.0 / 6.0 {
        p + (q - p) * 6.0 * t
    } else if t < 0.5 {
        q
    } else if t < 2.0 / 3.0 {
        p + (q - p) * (2.0 / 3.0 - t) * 6.0
    } else {
        p
    }
}

fn shade(rgb: u32, dx: i32, dz: i32) -> u32 {
    let slope = ((dx + dz) / 32).clamp(-24, 24);
    let adjust = |channel: u32| -> u32 {
        (i32::try_from(channel).unwrap_or(0) - slope).clamp(0, 255) as u32
    };
    adjust((rgb >> 16) & 0xff) << 16 | adjust((rgb >> 8) & 0xff) << 8 | adjust(rgb & 0xff)
}
