//! Tile geometry of a lever gate: operate stands, static walks to the crossing
//! and the wall crossing checks.

use std::collections::VecDeque;

use api::obj_names::{LocDefView, LocDefs};
use api::snapshot::LocLayer;
use nav_planner::movement::step_ok;

use super::*;
use crate::collision::collision_overlay_with_loc_delta;
use crate::movement::{step_ok as overlay_step_ok, CollisionOverlay};
use crate::reachability::operable_stand_candidates;

pub(super) fn layer_for_shape(shape: i32) -> LocLayer {
    match shape {
        0..=3 => LocLayer::Wall,
        4..=8 => LocLayer::WallDecoration,
        9 => LocLayer::GroundDecoration,
        _ => LocLayer::Ground,
    }
}

fn zone(tile: WorldTile) -> (i32, i32) {
    (tile.x.div_euclid(8), tile.z.div_euclid(8))
}

pub(super) fn within_two_zones(a: WorldTile, b: WorldTile) -> bool {
    let (ax, az) = zone(a);
    let (bx, bz) = zone(b);
    (ax - bx).abs() <= 2 && (az - bz).abs() <= 2
}

/// The tile the open leaf occupies, offset from the gate tile.
pub(super) fn leaf_tile(gate: &LeverGate) -> WorldTile {
    WorldTile {
        x: gate.at.x + gate.leaf_delta.0,
        z: gate.at.z + gate.leaf_delta.1,
        level: gate.at.level,
    }
}

/// The shortest walk from `from` to `to` within 64 steps, by BFS on
/// `step_ok`, inside a box 64 tiles around both ends.
pub(super) fn shortest_path(
    collision: &WorldCollision,
    from: WorldTile,
    to: WorldTile,
) -> Option<Vec<WorldTile>> {
    if from == to || from.level != to.level {
        return None;
    }
    let min_x = from.x.min(to.x) - 64;
    let max_x = from.x.max(to.x) + 64;
    let min_z = from.z.min(to.z) - 64;
    let max_z = from.z.max(to.z) + 64;
    let mut queue = VecDeque::from([from]);
    let mut parent = HashMap::<WorldTile, WorldTile>::new();
    parent.insert(from, from);
    while let Some(cur) = queue.pop_front() {
        if path_depth(&parent, from, cur)? >= 64 {
            continue;
        }
        for (dx, dz) in STEPS {
            let next = WorldTile {
                x: cur.x + dx,
                z: cur.z + dz,
                level: cur.level,
            };
            if next.x < min_x
                || next.x > max_x
                || next.z < min_z
                || next.z > max_z
                || parent.contains_key(&next)
                || !step_ok(collision, cur, (dx, dz))
            {
                continue;
            }
            parent.insert(next, cur);
            if next == to {
                return walk_back(&parent, from, to, cur);
            }
            queue.push_back(next);
        }
    }
    None
}

/// The number of steps from `from` to `cur` along `parent`.
fn path_depth(
    parent: &HashMap<WorldTile, WorldTile>,
    from: WorldTile,
    cur: WorldTile,
) -> Option<usize> {
    let mut depth = 0;
    let mut at = cur;
    while at != from {
        at = *parent.get(&at)?;
        depth += 1;
    }
    Some(depth)
}

/// The walk `from → … → last → to` along `parent`, where `last` steps into `to`.
fn walk_back(
    parent: &HashMap<WorldTile, WorldTile>,
    from: WorldTile,
    to: WorldTile,
    last: WorldTile,
) -> Option<Vec<WorldTile>> {
    let mut path = vec![to];
    let mut at = last;
    while at != from {
        path.push(at);
        at = *parent.get(&at)?;
    }
    path.push(from);
    path.reverse();
    Some(path)
}

const STEPS: [(i32, i32); 8] = [
    (0, 1),
    (0, -1),
    (1, 0),
    (-1, 0),
    (-1, -1),
    (1, -1),
    (-1, 1),
    (1, 1),
];

/// The baked stand of a lever's operate action, with the static walk from it
/// to the crossing takeoff. The stand is a tile from which the engine runs
/// the op where the player stands: `ReachStrategy.reached` holds there for
/// the lever's placed shape, angle, size and force-approach sides
/// ([`operable_stand_candidates`]). From any other tile the engine first
/// paths the player to a reaching tile
/// (`engine/src/engine/entity/Player.ts:1146-1155`, `:1255-1299`), a move
/// outside the walk the planner checks and prices. A straight wall
/// decoration (shapes 4 and 5, the Clock Tower lever) is reached only from
/// its own tile (`engine/src/engine/routefinder/ReachStrategy.ts:88-96`,
/// `:254-280`). Of the proven stands the one with the shortest walk wins,
/// then the one nearest the lever, then by tile.
pub(super) fn choose_stand(
    collision: &WorldCollision,
    lever: &Placement,
    def: &LocDefView,
    crossing_takeoff: WorldTile,
) -> Option<(WorldTile, Vec<WorldTile>)> {
    let at = WorldTile {
        x: lever.x,
        z: lever.z,
        level: lever.level,
    };
    let shape = u8::try_from(lever.shape).ok()?;
    let angle = u8::try_from(lever.angle).ok().filter(|angle| *angle <= 3)?;
    operable_stand_candidates(collision, at, shape, angle, def)?
        .filter(|&(_, operable)| operable == Some(true))
        .filter_map(|(stand, _)| Some((stand, shortest_path(collision, stand, crossing_takeoff)?)))
        .min_by_key(|(stand, path)| {
            (
                path.len(),
                (stand.x - at.x).abs() + (stand.z - at.z).abs(),
                stand.x,
                stand.z,
            )
        })
}

pub(super) fn crossing_start(at: WorldTile, dir: DoorDir) -> WorldTile {
    let (dx, dz) = dir_delta(dir);
    WorldTile {
        x: at.x - dx,
        z: at.z - dz,
        level: at.level,
    }
}

fn gate_step_ok(
    collision: &WorldCollision,
    overlay: Option<&CollisionOverlay>,
    at: WorldTile,
    dir: DoorDir,
) -> bool {
    let (dx, dz) = dir_delta(dir);
    overlay_step_ok(collision, overlay, at, (dx, dz))
}

/// Both directional steps of a wall crossing: from the inside stand out, and
/// from the outside stand in. The state variable uses the wall/leaf probes.
pub(super) fn crossing_free(
    collision: &WorldCollision,
    overlay: Option<&CollisionOverlay>,
    at: WorldTile,
    angle_dir: DoorDir,
) -> bool {
    let inward = opposite(angle_dir);
    let outward = angle_dir;
    gate_step_ok(collision, overlay, at, outward)
        && gate_step_ok(collision, overlay, crossing_start(at, inward), inward)
}

pub(super) fn crossing_blocked(
    collision: &WorldCollision,
    at: WorldTile,
    angle_dir: DoorDir,
) -> bool {
    let inward = opposite(angle_dir);
    !gate_step_ok(collision, None, at, angle_dir)
        && !gate_step_ok(collision, None, crossing_start(at, inward), inward)
}

/// The sparse collision of the wall swap: `remove` the closed loc, `add` the
/// open one.
pub(super) fn gate_collision_delta(
    collision: &WorldCollision,
    loc_defs: &LocDefs,
    remove: Option<(i32, WorldTile, i32, i32)>,
    add: Option<(i32, WorldTile, i32, i32)>,
) -> Option<CollisionOverlay> {
    let removals = remove.into_iter().collect::<Vec<_>>();
    let additions = add.into_iter().collect::<Vec<_>>();
    collision_overlay_with_loc_delta(collision, loc_defs, &removals, &additions)
}
