//! Construct whole-world collision grids from source MAP and LOC sections.
//! The producer converts mapsquares into the planner's runtime collision
//! model; decoding and queries remain in `nav_planner::collision`.

mod walls;

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use api::obj_names::{LocDefView, LocDefs};
use api::snapshot::WorldTile;
use client_adapter::dash3d::{CollisionFlag, LocAngle, LocShape};
use nav_planner::collision::{game_plane, pack_walk, WorldCollision, LEVELS};
use nav_planner::pack::PackError;

use self::walls::add_wall;
use crate::movement::CollisionOverlay;
use crate::pack::{ParsedMapSquare, SQUARE};

fn loc_delta(
    collision: &WorldCollision,
    loc_defs: &LocDefs,
    changes: &[(i32, WorldTile, i32, i32)],
    flags: &mut dyn FlagGrid,
) {
    for &(loc_id, at, shape, angle) in changes {
        let grid = Grid {
            flags: &mut *flags,
            width: collision.width,
            height: collision.height,
        };
        let lx = at.x - collision.origin.x;
        let lz = at.z - collision.origin.z;
        let level = at.level;
        let def = loc_defs.loc(loc_id);
        let blockwalk = def.is_none_or(|d| d.block_walk);
        let blockrange = def.is_none_or(|d| d.block_range);
        let place = Place {
            x: lx,
            z: lz,
            level,
        };
        match shape {
            LocShape::GROUND_DECOR => {
                if blockwalk && def.is_some_and(|d| d.active) {
                    set_at(
                        &mut *grid.flags,
                        grid.width,
                        grid.height,
                        place,
                        CollisionFlag::WR_GRND as u32,
                    );
                }
            }
            LocShape::CENTREPIECE_STRAIGHT
            | LocShape::CENTREPIECE_DIAGONAL
            | LocShape::WALL_DIAGONAL
            | LocShape::ROOF_STRAIGHT..=LocShape::ROOFEDGE_SQUARE_CORNER => {
                if blockwalk {
                    let (w, l) = def.map_or((1, 1), |d| (d.width, d.length));
                    add_loc(grid, place, w, l, angle, blockrange);
                }
            }
            LocShape::WALL_STRAIGHT
            | LocShape::WALL_DIAGONAL_CORNER
            | LocShape::WALL_L
            | LocShape::WALL_SQUARE_CORNER
                if blockwalk =>
            {
                add_wall(grid, place, shape, angle, blockrange);
            }
            _ => {}
        }
    }
}

/// Apply a state value's loc removals and additions as sparse raw-flag
/// changes. `None` when the raw flags sidecar is not attached: the baker
/// cannot prove collision safety from a walk-only projection.
pub(crate) fn collision_overlay_with_loc_delta(
    collision: &WorldCollision,
    loc_defs: &LocDefs,
    removals: &[(i32, WorldTile, i32, i32)],
    additions: &[(i32, WorldTile, i32, i32)],
) -> Option<CollisionOverlay> {
    collision.flags.as_ref()?;
    let mut overlay = CollisionOverlay::default();
    loc_delta(collision, loc_defs, removals, &mut overlay.clear);
    loc_delta(collision, loc_defs, additions, &mut overlay.set);
    Some(overlay)
}

/// Bake the whole world: every `m<x>_<z>.jm2` under `maps_dir` (other files
/// are metadata, e.g. `ignore.csv`/`free2play.csv`, and are skipped). MAP
/// flags with bit 0 set stamp `WR_GRND` on their LINK_BELOW-corrected
/// plane (the client's `finishBuild`); LOC placements stamp flags by
/// shape/angle exactly like the client's `CollisionMap` (`add_wall` for
/// walls, `add_loc` footprints for scenery — roofs included — and
/// `block_ground` for active ground decor), each on its own
/// LINK_BELOW-corrected plane (the client's `loadLocations` drops a loc
/// whose `mapl[1]` tile carries LINK_BELOW below the grid and shifts a
/// level-1 loc down to level 0 — the Lumbridge castle battlements stamp
/// this way). Openable doors (`door_ids`) are stamped blocked-when-closed.
/// All squares merge into one 4-plane bounding grid (levels 0..=3).
///
/// Any `.jm2` that cannot be read, has no MAP section, or has an
/// unrecognizable mapsquare name is an error: the whole world bakes or none
/// of it does.
pub fn bake_from_maps(
    maps_dir: &Path,
    loc_defs: &LocDefs,
    door_ids: &HashSet<i32>,
) -> Result<WorldCollision, crate::GenerationError> {
    let squares = ParsedMapSquare::load(maps_dir)?;
    bake_from_parsed(&squares, loc_defs, door_ids)
}

pub(crate) fn bake_from_parsed(
    squares: &[ParsedMapSquare],
    loc_defs: &LocDefs,
    door_ids: &HashSet<i32>,
) -> Result<WorldCollision, crate::GenerationError> {
    if squares.is_empty() {
        return Err(PackError::BadLength("no m<x>_<z>.jm2 mapsquares found".into()).into());
    }
    let mut ordered = squares.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|square| (square.x, square.z));
    let coords = ordered.iter().map(|s| (s.x, s.z)).collect::<Vec<_>>();
    let (min_x, min_z, max_x, max_z) = bbox_bounds(&coords);
    let (width, height) = ((max_x - min_x) as usize, (max_z - min_z) as usize);
    let plane_cells = width * height;
    let mut flags = vec![0u32; LEVELS * plane_cells];

    for square in ordered {
        stamp_square(
            Grid {
                flags: &mut flags,
                width,
                height,
            },
            BboxOrigin { min_x, min_z },
            square,
            loc_defs,
            door_ids,
        )?;
    }

    let covered = mark_covered(&coords, min_x, min_z, width, plane_cells);
    fill_gaps(&mut flags, &covered, plane_cells);

    let (walk, blocked) = pack_walk(&flags);
    Ok(WorldCollision {
        origin: WorldTile {
            x: min_x,
            z: min_z,
            level: 0,
        },
        width,
        height,
        walk,
        blocked,
        flags: Some(flags),
    })
}

/// The bbox flag grid being stamped: its flag words and dimensions.
struct Grid<'a> {
    flags: &'a mut dyn FlagGrid,
    width: usize,
    height: usize,
}

/// A collision flag destination used by the shared stamping rules.
trait FlagGrid {
    fn set(&mut self, index: usize, flags: u32);
}

impl FlagGrid for Vec<u32> {
    fn set(&mut self, index: usize, flags: u32) {
        self[index] |= flags;
    }
}

impl FlagGrid for [u32] {
    fn set(&mut self, index: usize, flags: u32) {
        self[index] |= flags;
    }
}

impl FlagGrid for BTreeMap<usize, u32> {
    fn set(&mut self, index: usize, flags: u32) {
        *self.entry(index).or_default() |= flags;
    }
}

/// One tile of a plane in the bbox grid.
#[derive(Clone, Copy)]
struct Place {
    x: i32,
    z: i32,
    level: i32,
}

/// World coordinates of the bbox grid's west-south corner.
#[derive(Clone, Copy)]
struct BboxOrigin {
    min_x: i32,
    min_z: i32,
}

/// One mapsquare's square coordinates in the world grid.
#[derive(Clone, Copy)]
struct SquareCoord {
    x: i32,
    z: i32,
}

/// A loc placement reduced to the fields collision stamping needs.
#[derive(Clone, Copy)]
struct LocPlace {
    level: i32,
    x: usize,
    z: usize,
    loc_id: i32,
    shape: i32,
    angle: i32,
}

/// Mapsquare resolution context shared by the loc-stamping passes: the
/// LINK_BELOW tile set, the loc definitions, and the openable-door ids.
#[derive(Clone, Copy)]
struct LocContext<'a> {
    link_below: &'a HashSet<(usize, usize)>,
    loc_defs: &'a LocDefs,
    door_ids: &'a HashSet<i32>,
}

/// How a loc definition blocks movement for the shape-stamping match: the
/// definition itself plus the derived block-walk / block-range bits.
struct LocBlocking<'a> {
    def: Option<&'a LocDefView>,
    blockwalk: bool,
    blockrange: bool,
}

/// The bounding box (min_x, min_z, max_x, max_z) in tile coordinates.
fn bbox_bounds(squares: &[(i32, i32)]) -> (i32, i32, i32, i32) {
    let min_x = squares
        .iter()
        .map(|(x, _)| x * SQUARE as i32)
        .min()
        .expect("Mapsquare list is nonempty after validation");
    let min_z = squares
        .iter()
        .map(|(_, z)| z * SQUARE as i32)
        .min()
        .expect("Mapsquare list is nonempty after validation");
    let max_x = squares
        .iter()
        .map(|(x, _)| (x + 1) * SQUARE as i32)
        .max()
        .expect("Mapsquare list is nonempty after validation");
    let max_z = squares
        .iter()
        .map(|(_, z)| (z + 1) * SQUARE as i32)
        .max()
        .expect("Mapsquare list is nonempty after validation");
    (min_x, min_z, max_x, max_z)
}

/// Mark every tile covered by a mapsquare, indexed into a `plane_cells` grid.
fn mark_covered(
    squares: &[(i32, i32)],
    min_x: i32,
    min_z: i32,
    width: usize,
    plane_cells: usize,
) -> Vec<bool> {
    let mut covered = vec![false; plane_cells];
    for (square_x, square_z) in squares {
        let (ox, oz) = (
            (square_x * SQUARE as i32 - min_x) as usize,
            (square_z * SQUARE as i32 - min_z) as usize,
        );
        for z in 0..SQUARE {
            for x in 0..SQUARE {
                covered[(oz + z) * width + (ox + x)] = true;
            }
        }
    }
    covered
}

/// Block the ground under tiles no mapsquare covers. Level 0 is always
/// blocked at the gaps; an upper plane is only blocked when the bake actually
/// stamped it, so gap fill never fabricates an "existing" level.
fn fill_gaps(flags: &mut [u32], covered: &[bool], plane_cells: usize) {
    for level in 0..LEVELS {
        let base = level * plane_cells;
        if level > 0 && !flags[base..base + plane_cells].iter().any(|&f| f != 0) {
            continue;
        }
        for (i, c) in covered.iter().enumerate() {
            if !c {
                flags[base + i] |= CollisionFlag::WR_GRND as u32;
            }
        }
    }
}

/// Stamp one mapsquare's MAP flags and LOC placements into the bbox grid.
fn stamp_square(
    grid: Grid<'_>,
    bbox: BboxOrigin,
    square: &ParsedMapSquare,
    loc_defs: &LocDefs,
    door_ids: &HashSet<i32>,
) -> Result<(), PackError> {
    let Grid {
        flags,
        width,
        height,
    } = grid;
    let square_coord = SquareCoord {
        x: square.x,
        z: square.z,
    };
    if !square.saw_map {
        return Err(PackError::BadLength(format!(
            "m{}_{}.jm2: no MAP section",
            square.x, square.z
        )));
    }

    let ctx = LocContext {
        link_below: &square.link_below,
        loc_defs,
        door_ids,
    };
    stamp_map_rows(
        Grid {
            flags: &mut *flags,
            width,
            height,
        },
        square_coord,
        bbox,
        &square.map_rows,
        &square.link_below,
    );

    for loc in &square.locs {
        let place = LocPlace {
            level: loc.level,
            x: loc.x,
            z: loc.z,
            loc_id: loc.loc_id,
            shape: loc.shape,
            angle: loc.angle,
        };
        stamp_loc(
            Grid {
                flags: &mut *flags,
                width,
                height,
            },
            square_coord,
            bbox,
            ctx,
            place,
        );
    }
    Ok(())
}

/// Stamp every BLOCK map tile onto its LINK_BELOW-corrected plane.
fn stamp_map_rows(
    grid: Grid<'_>,
    square: SquareCoord,
    bbox: BboxOrigin,
    map_rows: &[(i32, usize, usize, u32)],
    link_below: &HashSet<(usize, usize)>,
) {
    let Grid {
        flags,
        width,
        height,
    } = grid;
    for &(level, x, z, f) in map_rows {
        if f & 1 == 0 {
            continue;
        }
        if let Some(true_level) = game_plane(level, link_below.contains(&(x, z))) {
            set_at(
                &mut *flags,
                width,
                height,
                Place {
                    x: square.x * SQUARE as i32 + x as i32 - bbox.min_x,
                    z: square.z * SQUARE as i32 + z as i32 - bbox.min_z,
                    level: true_level,
                },
                CollisionFlag::WR_GRND as u32,
            );
        }
    }
}

/// Stamp one loc placement: openable wall doors first, then the shape's
/// collision footprint. `place` carries the LINK_BELOW-corrected level.
fn stamp_loc(
    grid: Grid<'_>,
    square: SquareCoord,
    bbox: BboxOrigin,
    ctx: LocContext<'_>,
    place: LocPlace,
) {
    let Some(true_level) = game_plane(place.level, ctx.link_below.contains(&(place.x, place.z)))
    else {
        return;
    };
    let pos = Place {
        x: square.x * SQUARE as i32 + place.x as i32 - bbox.min_x,
        z: square.z * SQUARE as i32 + place.z as i32 - bbox.min_z,
        level: true_level,
    };
    let def = ctx.loc_defs.loc(place.loc_id);
    let blocking = LocBlocking {
        def,
        blockwalk: def.is_none_or(|d| d.block_walk),
        blockrange: def.is_none_or(|d| d.block_range),
    };
    if ctx.door_ids.contains(&place.loc_id) && place.shape == LocShape::WALL_STRAIGHT {
        add_wall(grid, pos, place.shape, place.angle, blocking.blockrange);
        return;
    }
    stamp_loc_shape(grid, pos, place, blocking);
}

/// Stamp a loc's collision footprint by shape, per the client `addLoc`
/// collision table.
fn stamp_loc_shape(grid: Grid<'_>, pos: Place, place: LocPlace, blocking: LocBlocking<'_>) {
    let Grid {
        flags,
        width,
        height,
    } = grid;
    match place.shape {
        LocShape::GROUND_DECOR => {
            if blocking.blockwalk && blocking.def.is_some_and(|d| d.active) {
                set_at(
                    &mut *flags,
                    width,
                    height,
                    pos,
                    CollisionFlag::WR_GRND as u32,
                );
            }
        }
        LocShape::CENTREPIECE_STRAIGHT
        | LocShape::CENTREPIECE_DIAGONAL
        | LocShape::WALL_DIAGONAL
        | LocShape::ROOF_STRAIGHT..=LocShape::ROOFEDGE_SQUARE_CORNER => {
            if blocking.blockwalk {
                let (w, l) = blocking.def.map_or((1, 1), |d| (d.width, d.length));
                add_loc(
                    Grid {
                        flags: &mut *flags,
                        width,
                        height,
                    },
                    pos,
                    w,
                    l,
                    place.angle,
                    blocking.blockrange,
                );
            }
        }
        LocShape::WALL_STRAIGHT
        | LocShape::WALL_DIAGONAL_CORNER
        | LocShape::WALL_L
        | LocShape::WALL_SQUARE_CORNER
            if blocking.blockwalk =>
        {
            add_wall(
                Grid {
                    flags: &mut *flags,
                    width,
                    height,
                },
                pos,
                place.shape,
                place.angle,
                blocking.blockrange,
            );
        }
        _ => {}
    }
}

/// Client `CollisionMap.add_loc` mirror: stamp a `WALK_SCENERY` footprint,
/// swapping width/length for north/south angles.
fn add_loc(grid: Grid<'_>, place: Place, size_x: i32, size_z: i32, angle: i32, blockrange: bool) {
    let Grid {
        flags,
        width,
        height,
    } = grid;
    let Place { x, z, level } = place;
    let mut f = CollisionFlag::WALK_SCENERY as u32;
    if blockrange {
        f |= CollisionFlag::VIS_SCENERY as u32;
    }
    let (sx, sz) = if angle == LocAngle::NORTH || angle == LocAngle::SOUTH {
        (size_z, size_x)
    } else {
        (size_x, size_z)
    };
    for tx in x..x + sx {
        for tz in z..z + sz {
            set_at(
                &mut *flags,
                width,
                height,
                Place {
                    x: tx,
                    z: tz,
                    level,
                },
                f,
            );
        }
    }
}

/// OR `f` into the tile at local grid coords `(x, z, level)`, dropping
/// tiles outside the bbox or on unknown levels (the client drops region-
/// edge stamps the same way).
fn set_at(flags: &mut dyn FlagGrid, width: usize, height: usize, place: Place, f: u32) {
    let Place { x, z, level } = place;
    if level < 0 || level >= LEVELS as i32 {
        return;
    }
    if x < 0 || z < 0 {
        return;
    }
    let (x, z) = (x as usize, z as usize);
    if x >= width || z >= height {
        return;
    }
    flags.set(level as usize * (width * height) + z * width + x, f);
}

#[cfg(test)]
#[path = "collision_tests.rs"]
mod tests;
