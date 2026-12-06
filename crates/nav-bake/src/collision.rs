//! Construct whole-world collision grids from source MAP and LOC sections.
//! The producer converts mapsquares into the planner's runtime collision
//! model; decoding and queries remain in `nav_planner::collision`.

mod walls;

use std::collections::HashSet;
use std::path::Path;

use api::obj_names::{LocDefView, LocDefs};
use api::snapshot::WorldTile;
use client::dash3d::{CollisionFlag, LocAngle, LocShape};
use nav_planner::collision::{game_plane, pack_walk, WorldCollision, LEVELS};
use nav_planner::pack::PackError;

use self::walls::add_wall;
use crate::pack::{parse_loc_fields, parse_map_line, section, SQUARE};

fn loc_delta(
    collision: &WorldCollision,
    loc_defs: &LocDefs,
    changes: &[(i32, WorldTile, i32, i32)],
) -> Vec<u32> {
    let mut flags = vec![0u32; collision.width * collision.height * LEVELS];
    for &(loc_id, at, shape, angle) in changes {
        let grid = Grid {
            flags: &mut flags,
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
                        grid.flags,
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
    flags
}

/// Apply a state value's loc removals and additions to the collision owner.
/// `None` when the raw flags sidecar is not attached: the baker cannot prove
/// collision safety from a walk-only projection.
pub(crate) fn collision_with_loc_delta(
    collision: &WorldCollision,
    loc_defs: &LocDefs,
    removals: &[(i32, WorldTile, i32, i32)],
    additions: &[(i32, WorldTile, i32, i32)],
) -> Option<WorldCollision> {
    let base = collision.flags.as_ref()?;
    let removed = loc_delta(collision, loc_defs, removals);
    let added = loc_delta(collision, loc_defs, additions);
    let flags = base
        .iter()
        .zip(removed)
        .zip(added)
        .map(|((&base, removed), added)| (base & !removed) | added)
        .collect::<Vec<_>>();
    let (walk, blocked) = pack_walk(&flags);
    Some(WorldCollision {
        origin: collision.origin,
        width: collision.width,
        height: collision.height,
        walk,
        blocked,
        flags: Some(flags),
    })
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
    // Every mapsquare file, with its square coordinates.
    let mut squares = collect_map_files(maps_dir)?;
    if squares.is_empty() {
        return Err(PackError::BadLength("no m<x>_<z>.jm2 mapsquares found".into()).into());
    }
    squares.sort_unstable();

    // Bounding box in tiles (the existing merge_squares geometry).
    let (min_x, min_z, max_x, max_z) = bbox_bounds(&squares);
    let (width, height) = ((max_x - min_x) as usize, (max_z - min_z) as usize);
    let plane_cells = width * height;
    let mut flags = vec![0u32; LEVELS * plane_cells];

    for (square_x, square_z) in &squares {
        let path = maps_dir.join(format!("m{square_x}_{square_z}.jm2"));
        let text = std::fs::read_to_string(&path).map_err(PackError::Io)?;
        stamp_square(
            Grid {
                flags: &mut flags,
                width,
                height,
            },
            BboxOrigin { min_x, min_z },
            SquareCoord {
                x: *square_x,
                z: *square_z,
            },
            &text,
            loc_defs,
            door_ids,
        )?;
    }

    // Tiles no mapsquare covers (bbox gaps, non-rectangular world) are
    // blocked ground. Level 0 is the ground plane and is always blocked at
    // the gaps; an upper plane is only blocked at the gaps when the bake
    // actually stamped it — an unused plane stays empty (walkable) so gap
    // fill never fabricates it into an "existing" level.
    let covered = mark_covered(&squares, min_x, min_z, width, plane_cells);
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
    flags: &'a mut [u32],
    width: usize,
    height: usize,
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

/// Every `m<x>_<z>.jm2` mapsquare file under `maps_dir`, with its square
/// coordinates. Other files are metadata and are skipped.
fn collect_map_files(maps_dir: &Path) -> Result<Vec<(i32, i32)>, PackError> {
    let mut squares: Vec<(i32, i32)> = Vec::new();
    for ent in std::fs::read_dir(maps_dir).map_err(PackError::Io)? {
        let ent = ent.map_err(PackError::Io)?;
        let path = ent.path();
        if path.extension().and_then(|s| s.to_str()) != Some("jm2") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let coords = name
            .strip_prefix('m')
            .and_then(|n| n.split_once('_'))
            .and_then(|(x, z)| Some((x.parse::<i32>().ok()?, z.parse::<i32>().ok()?)))
            .ok_or_else(|| {
                PackError::BadLength(format!("{}: not an m<x>_<z> mapsquare", path.display()))
            })?;
        squares.push(coords);
    }
    Ok(squares)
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
    square: SquareCoord,
    text: &str,
    loc_defs: &LocDefs,
    door_ids: &HashSet<i32>,
) -> Result<(), PackError> {
    let Grid {
        flags,
        width,
        height,
    } = grid;
    let SquareCoord {
        x: square_x,
        z: square_z,
    } = square;
    let (saw_map, map_rows, locs) = parse_square_sections(text);
    if !saw_map {
        return Err(PackError::BadLength(format!(
            "m{square_x}_{square_z}.jm2: no MAP section"
        )));
    }

    // The client's `finishBuild` reads the LINK_BELOW bit from the level-1
    // map flags (`mapl[1]`) for every level's BLOCK tiles, so the MAP pass
    // is two-stage: collect the rows, then stamp with the corrected level.
    let link_below = build_link_below(&map_rows);
    let ctx = LocContext {
        link_below: &link_below,
        loc_defs,
        door_ids,
    };
    stamp_map_rows(
        Grid {
            flags,
            width,
            height,
        },
        square,
        bbox,
        &map_rows,
        &link_below,
    );

    for place in &locs {
        stamp_loc(
            Grid {
                flags,
                width,
                height,
            },
            square,
            bbox,
            ctx,
            *place,
        );
    }
    Ok(())
}

/// The saw_map flag, the MAP rows and the loc placements a mapsquare section
/// splits into.
type SquareSections = (bool, Vec<(i32, usize, usize, u32)>, Vec<LocPlace>);

/// Split a mapsquare section into the saw_map flag, the MAP rows, and the
/// loc placements (converted to [`LocPlace`], since `LocOnSquare` stays
/// private to the pack module).
fn parse_square_sections(text: &str) -> SquareSections {
    let mut in_map = false;
    let mut in_loc = false;
    let mut saw_map = false;
    let mut map_rows: Vec<(i32, usize, usize, u32)> = Vec::new();
    let mut locs = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = section(line) {
            saw_map |= name == "MAP";
            in_map = name == "MAP";
            in_loc = name == "LOC";
            continue;
        }
        if in_map {
            if let Some(row) = parse_map_line(line) {
                map_rows.push(row);
            }
        } else if in_loc {
            if let Some(loc) = parse_loc_fields(line) {
                locs.push(LocPlace {
                    level: loc.level,
                    x: loc.x,
                    z: loc.z,
                    loc_id: loc.loc_id,
                    shape: loc.shape,
                    angle: loc.angle,
                });
            }
        }
    }
    (saw_map, map_rows, locs)
}

/// Collect the (x, z) tiles whose level-1 map flag carries LINK_BELOW, so
/// the MAP and LOC passes can correct each placement's level.
fn build_link_below(map_rows: &[(i32, usize, usize, u32)]) -> HashSet<(usize, usize)> {
    map_rows
        .iter()
        .filter(|&&(level, _, _, f)| level == 1 && f & 2 != 0)
        .map(|&(_, x, z, _)| (x, z))
        .collect()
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
        // Client `finishBuild` (TS 76-90): a BLOCK tile blocks its
        // LINK_BELOW-corrected plane; `true_level < 0` is never stamped.
        if let Some(true_level) = game_plane(level, link_below.contains(&(x, z))) {
            set_at(
                flags,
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
    // Client `loadLocations` (ClientBuild.ts): a loc whose tile has
    // LINK_BELOW on the level-1 map flags is placed on `level - 1`;
    // `level - 1 < 0` drops the loc entirely (no collision plane).
    let Some(true_level) = game_plane(place.level, ctx.link_below.contains(&(place.x, place.z)))
    else {
        return;
    };
    // Local (origin-relative) tile coords; wall stamps may reach into
    // neighbouring squares of the same bbox.
    let pos = Place {
        x: square.x * SQUARE as i32 + place.x as i32 - bbox.min_x,
        z: square.z * SQUARE as i32 + place.z as i32 - bbox.min_z,
        level: true_level,
    };
    let def = ctx.loc_defs.loc(place.loc_id);
    // Unknown loc ids default to blocking, as the walk-byte bake did.
    let blocking = LocBlocking {
        def,
        blockwalk: def.is_none_or(|d| d.block_walk),
        blockrange: def.is_none_or(|d| d.block_range),
    };
    // Openable wall doors are stamped blocked-when-closed, even though
    // the door-edge extraction is the transport task's. Everything
    // stamps its own (LINK_BELOW-corrected) level plane, never a
    // level-0 squash.
    if ctx.door_ids.contains(&place.loc_id) && place.shape == LocShape::WALL_STRAIGHT {
        add_wall(grid, pos, place.shape, place.angle, blocking.blockrange);
        return;
    }
    // The client `addLoc` collision table (build.rs): ground decor
    // uses `block_ground`, centrepieces/roofs/wall-diagonal use
    // `add_loc`, walls use `add_wall`, wall decor carries nothing.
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
            // The client's `block_ground` (WR_GRND) is what blocks
            // walk on a blockwalk, active ground decor.
            if blocking.blockwalk && blocking.def.is_some_and(|d| d.active) {
                set_at(flags, width, height, pos, CollisionFlag::WR_GRND as u32);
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
                        flags,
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
                    flags,
                    width,
                    height,
                },
                pos,
                place.shape,
                place.angle,
                blocking.blockrange,
            );
        }
        // Wall decor (4..=8) and unknown shapes carry no collision.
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
                flags,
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
fn set_at(flags: &mut [u32], width: usize, height: usize, place: Place, f: u32) {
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
    flags[level as usize * (width * height) + z * width + x] |= f;
}
