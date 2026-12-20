//! Loc placements and stands: the operable locs of every mapsquare, their
//! engine reach verdicts and the standable tiles that serve them.

use api::obj_names::{LocDefView, LocDefs};
use api::query::loc_approach::{
    loc_can_operate, loc_candidate_stands, loc_reach_strategy, LocOperateQuery, LocReachStrategy,
};
use api::snapshot::WorldTile;
use nav_planner::collision::{game_plane, WorldCollision};
use nav_planner::pack::{pack_tile_key, unpack_tile_key, PackError};
use nav_planner::reachability::{
    PlacementRow, StandRow, COVERAGE_UNSUPPORTED_GEOMETRY, PLACEMENT_COMPLETE,
    PLACEMENT_UNSUPPORTED_GEOMETRY, TRIGGER_OP,
};

use super::components::label_of;
use crate::pack::{LocOnSquare, ParsedMapSquare, SQUARE};

type PlacementTables = (Box<[PlacementRow]>, Box<[StandRow]>);

/// One placed loc's stands and placement row, ready for the tables.
struct PlacedLoc {
    placement: PlacementRow,
    stands: Vec<StandRow>,
}

/// One mapsquare's bake context: the collision grid, loc definitions,
/// label view and the square's coordinates.
struct SquareBake<'a> {
    collision: &'a WorldCollision,
    loc_defs: &'a LocDefs,
    labels: &'a [u32],
    idx: &'a dyn Fn(WorldTile) -> Option<usize>,
    sx: i32,
    sz: i32,
}

/// One mapsquare's operable loc placements and their stands, appended to
/// the global tables in mapsquare order.
fn bake_square_bodies(
    bake: &SquareBake<'_>,
    square: &ParsedMapSquare,
    placements: &mut Vec<PlacementRow>,
    stands: &mut Vec<StandRow>,
) -> Result<(), PackError> {
    for loc in &square.locs {
        let Some(true_level) = game_plane(loc.level, square.link_below.contains(&(loc.x, loc.z)))
        else {
            continue;
        };
        let origin = WorldTile {
            x: bake.sx * SQUARE as i32 + loc.x as i32,
            z: bake.sz * SQUARE as i32 + loc.z as i32,
            level: true_level,
        };
        let Some(def) = bake.loc_defs.loc(loc.loc_id) else {
            continue;
        };
        if def.ops.is_empty() {
            continue;
        }
        let stand_start = stands.len() as u32;
        let Some(placed) = bake_loc_body(bake, origin, loc, def, stand_start)? else {
            continue;
        };
        placements.push(placed.placement);
        stands.extend(placed.stands);
    }
    Ok(())
}

/// One operable loc's placement row and stands, from its engine reach
/// verdicts on the baked collision. `None` when the loc's angle is outside
/// the four covered directions.
fn bake_loc_body(
    bake: &SquareBake<'_>,
    origin: WorldTile,
    loc: &LocOnSquare,
    def: &LocDefView,
    stand_start: u32,
) -> Result<Option<PlacedLoc>, PackError> {
    let shape = u8::try_from(loc.shape).unwrap_or(255);
    let angle = u8::try_from(loc.angle).unwrap_or(255);
    if angle > 3 {
        return Ok(None);
    }
    let strategy = loc_reach_strategy(shape);
    let mut coverage = PLACEMENT_COMPLETE;
    let mut local = if strategy == LocReachStrategy::Unsupported {
        Vec::new()
    } else {
        match operable_stand_candidates(bake.collision, origin, shape, angle, def) {
            Some(candidates) => collect_stands(bake, candidates, &mut coverage)?,
            None => Vec::new(),
        }
    };
    local.sort_by_key(|row| row.tile);
    local.dedup_by_key(|row| row.tile);
    let detail = if coverage == PLACEMENT_UNSUPPORTED_GEOMETRY {
        COVERAGE_UNSUPPORTED_GEOMETRY
    } else {
        0
    };
    Ok(Some(PlacedLoc {
        placement: PlacementRow {
            origin: pack_tile_key(origin)?,
            loc_id: loc.loc_id,
            shape,
            angle,
            coverage,
            trigger: TRIGGER_OP,
            stand_start,
            stand_count: local.len() as u32,
            detail,
        },
        stands: local,
    }))
}

/// The labelled stands of one loc's operable candidates. Sets `coverage` to
/// `PLACEMENT_UNSUPPORTED_GEOMETRY` when any candidate's geometry is outside
/// the reach model.
fn collect_stands(
    bake: &SquareBake<'_>,
    candidates: impl Iterator<Item = (WorldTile, Option<bool>)>,
    coverage: &mut u8,
) -> Result<Vec<StandRow>, PackError> {
    let mut local = Vec::new();
    for (from, operable) in candidates {
        match operable {
            None => *coverage = PLACEMENT_UNSUPPORTED_GEOMETRY,
            Some(false) => {}
            Some(true) => {
                if let Some(base) = (bake.idx)(from).and_then(|i| label_of(bake.labels, i)) {
                    local.push(StandRow {
                        tile: pack_tile_key(from)?,
                        base,
                    });
                }
            }
        }
    }
    Ok(local)
}

/// The standable size-1 stands of a placed loc on the baked collision, each
/// with the engine reach verdict from that tile: `Some(true)` when
/// `ReachStrategy.reached` holds there for the loc's shape, angle, size and
/// force-approach sides, so the engine runs the op without an approach step
/// (`engine/src/engine/entity/Player.ts:1146-1155`, `:1255-1299`);
/// `Some(false)` when the engine would first walk the player to another
/// tile; `None` for geometry the reach model does not cover. `None` overall
/// when the shape has no stand candidates.
pub(crate) fn operable_stand_candidates<'a>(
    collision: &'a WorldCollision,
    origin: WorldTile,
    shape: u8,
    angle: u8,
    def: &LocDefView,
) -> Option<impl Iterator<Item = (WorldTile, Option<bool>)> + 'a> {
    let (width, length, force_approach) = (def.width, def.length, def.force_approach);
    let candidates = loc_candidate_stands(origin, shape, angle, width, length)?;
    Some(
        candidates
            .into_iter()
            .filter(|&from| collision.standable(from))
            .map(move |from| {
                let flags = collision.walkable_word(from.x, from.z, from.level) as i32;
                let operable = loc_can_operate(LocOperateQuery {
                    origin,
                    from,
                    shape,
                    angle,
                    width,
                    length,
                    force_approach,
                    flags,
                });
                (from, operable)
            }),
    )
}

/// The loc placements and stands of every mapsquare, sorted by origin tile
/// then loc identity.
pub(super) fn bake_placements_parsed(
    collision: &WorldCollision,
    squares: &[ParsedMapSquare],
    loc_defs: &LocDefs,
    labels: &[u32],
    idx: &dyn Fn(WorldTile) -> Option<usize>,
) -> Result<PlacementTables, PackError> {
    let mut ordered = squares.iter().collect::<Vec<_>>();
    ordered.sort_by(|a, b| a.path.cmp(&b.path));
    let mut placements = Vec::new();
    let mut stands = Vec::new();
    for square in ordered {
        let bake = SquareBake {
            collision,
            loc_defs,
            labels,
            idx,
            sx: square.x,
            sz: square.z,
        };
        bake_square_bodies(&bake, square, &mut placements, &mut stands)?;
    }
    placements.sort_by(|a, b| {
        let ta = unpack_tile_key(a.origin).unwrap_or(WorldTile {
            x: 0,
            z: 0,
            level: 0,
        });
        let tb = unpack_tile_key(b.origin).unwrap_or(WorldTile {
            x: 0,
            z: 0,
            level: 0,
        });
        (ta.level, ta.x, ta.z, a.loc_id, a.shape, a.angle)
            .cmp(&(tb.level, tb.x, tb.z, b.loc_id, b.shape, b.angle))
    });
    Ok((placements.into_boxed_slice(), stands.into_boxed_slice()))
}
