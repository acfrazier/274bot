//! The straight-wall and door rules of the reach capability: whether a wall
//! is operable from a tile, the stand a door walk settles on, and the wall-tile
//! fallback of a facing-tile approach.

use crate::native::{WalkEnd, WalkReceipt, WalkRefusal, WalkRequest};
use crate::quester::families::reach::walk_request;
use api::query::ReachQueryView;
use api::quest_progress::EvidenceStamp;
use api::snapshot::{LocLayer, LocView};
use api::WorldTile;

use super::flood;
use super::loc_walk_id;

/// Whether the engine's wall rule models this wall: a straight wall
/// (`WALL_STRAIGHT`) at a known angle. The step masks hold no model for another
/// shape, so [`wall_operable`] says nothing about one; its verdict is final only
/// for a wall this answers `true` for.
pub fn straight_wall_known(shape: i32, angle: i32) -> bool {
    let (Ok(shape), Ok(angle)) = (u8::try_from(shape), u8::try_from(angle)) else {
        return false;
    };
    let origin = WorldTile {
        x: 0,
        z: 0,
        level: 0,
    };
    api::query::straight_wall_facing(origin, shape, angle).is_some()
}

/// Whether `here` operates the straight wall (door or gate) of `shape` and
/// `angle` on `tile`: from its facing side across the wall, or along it through
/// an open step (engine `ReachStrategy.reachWall1`). `view` is the posted flood
/// whose step masks hold the walls for the along-wall sides; the facing side and
/// the wall's own tile need none.
pub fn wall_operable(
    view: Option<&ReachQueryView>,
    here: WorldTile,
    tile: WorldTile,
    shape: i32,
    angle: i32,
) -> bool {
    let (Ok(shape), Ok(angle)) = (u8::try_from(shape), u8::try_from(angle)) else {
        return false;
    };
    api::query::straight_wall_reachable(
        here,
        tile,
        shape,
        angle,
        |from, to| matches!(view, Some(view) if view.can_step(from, to)),
    )
}

/// Whether a door or gate on `tile` has a legal operating tile in the flood: its
/// own tile or a neighbour, exactly reachable from the player's tile. A straight
/// wall ([`wall_operable`]) is operated only from the sides the engine accepts
/// (`ReachStrategy.reachWall1`); the step masks hold no model for another shape,
/// whose five tiles all count. A door nobody can stand beside is not worth
/// walking to.
pub fn wall_stand_reachable(
    view: &ReachQueryView,
    tile: WorldTile,
    shape: i32,
    angle: i32,
) -> bool {
    const SIDES: [(i32, i32); 5] = [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)];
    const WALL_STRAIGHT: i32 = 0;
    SIDES.into_iter().any(|(dx, dz)| {
        let from = WorldTile {
            x: tile.x + dx,
            z: tile.z + dz,
            level: tile.level,
        };
        flood::exact_rank_at(view, from).is_some()
            && (shape != WALL_STRAIGHT || wall_operable(Some(view), from, tile, shape, angle))
    })
}

/// The exact operating tile [`loc_walk_request`] walks to for a straight wall
/// the engine models: the facing tile from the facing side (or for an
/// unobserved player), the wall's own tile from any other side. `None` for
/// another shape.
pub(super) fn straight_wall_stand(
    tile: WorldTile,
    shape: i32,
    angle: i32,
    here: Option<WorldTile>,
) -> Option<WorldTile> {
    let facing = api::query::straight_wall_facing(
        tile,
        u8::try_from(shape).ok()?,
        u8::try_from(angle).ok()?,
    )?;
    let on_facing_side = here.is_none_or(|here| {
        let normal = (facing.x - tile.x, facing.z - tile.z);
        here.level != tile.level || (here.x - tile.x) * normal.0 + (here.z - tile.z) * normal.1 > 0
    });
    Some(if on_facing_side { facing } else { tile })
}

/// The door rule for a caller that holds a door's tile, shape and angle and the
/// posted flood but no loc row (the rs2b0t compat door crossing): `None` when
/// `here` operates it now, else the tile and radius to walk to first. A
/// straight wall the engine models takes [`wall_operable`] and the exact
/// operating tile of [`loc_walk_request`] at radius 0; another shape takes the
/// plain tile arrival at radius one, as [`Target::operable`] does for a loc
/// without a model (through the flood when one is posted, else the straight
/// line), and its own tile at radius one.
pub fn door_walk(
    view: Option<&ReachQueryView>,
    here: WorldTile,
    tile: WorldTile,
    shape: i32,
    angle: i32,
) -> Option<(WorldTile, u16)> {
    if straight_wall_known(shape, angle) {
        if wall_operable(view, here, tile, shape, angle) {
            return None;
        }
        return straight_wall_stand(tile, shape, angle, Some(here)).map(|stand| (stand, 0));
    }
    let near = match view.filter(|view| view.available) {
        Some(view) => api::query::is_arrived(here, tile, 1, || view),
        None => {
            here.level == tile.level && (here.x - tile.x).abs().max((here.z - tile.z).abs()) <= 1
        }
    };
    (!near).then_some((tile, 1))
}

/// A straight-wall approach that targets its facing tile may retry from the
/// wall tile ([`loc_wall_fallback_request`]), once, when routing reports no path or
/// an incomplete search.
pub fn loc_wall_fallback_request(tile: WorldTile, required_after: EvidenceStamp) -> WalkRequest {
    walk_request(tile, 0, None, required_after)
}

/// The opposite-side stand tile a failed straight-wall approach retries from, if
/// it may: `loc.tile` when `initial` targeted the facing side, or `facing`
/// when `initial` targeted `loc.tile`.
pub fn loc_wall_fallback_tile(loc: &LocView, initial: &WalkRequest) -> Option<WorldTile> {
    if !(loc.layer == LocLayer::Wall
        && loc_walk_id(loc).is_none()
        && initial.radius == 0
        && initial.loc_id.is_none())
    {
        return None;
    }
    if initial.target != loc.tile {
        return Some(loc.tile);
    }
    let shape = u8::try_from(loc.shape).ok()?;
    let angle = u8::try_from(loc.angle).ok()?;
    let facing = api::query::straight_wall_facing(loc.tile, shape, angle)?;
    (facing != loc.tile).then_some(facing)
}

/// Whether a wall approach's walk ended for want of a route, which entitles it
/// to its [`loc_wall_fallback_tile`] retry.
pub fn loc_wall_route_failed(receipt: &WalkReceipt) -> bool {
    receipt.end == WalkEnd::NoPath
        || (receipt.end == WalkEnd::Refused
            && matches!(receipt.refusal, Some(WalkRefusal::SearchIncomplete { .. })))
}
