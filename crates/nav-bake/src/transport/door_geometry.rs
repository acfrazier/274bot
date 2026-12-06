//! Crossing directions and landing tiles of straight wall doors.

// ---------------------------------------------------------------------------
// Doors.
// ---------------------------------------------------------------------------

use super::*;

/// `DoorDir` for a placement angle (0=west, 1=north, 2=east, 3=south —
/// the [`client::dash3d::LocAngle`] order), `None` for any other angle.
pub(super) fn door_dir(angle: i32) -> Option<DoorDir> {
    match angle {
        0 => Some(DoorDir::W),
        1 => Some(DoorDir::N),
        2 => Some(DoorDir::E),
        3 => Some(DoorDir::S),
        _ => None,
    }
}

/// The opposite crossing direction of a door edge's `dir`.
pub(super) fn opposite(dir: DoorDir) -> DoorDir {
    match dir {
        DoorDir::N => DoorDir::S,
        DoorDir::E => DoorDir::W,
        DoorDir::S => DoorDir::N,
        DoorDir::W => DoorDir::E,
    }
}
/// The `(dx, dz)` tile step of a crossing direction.
pub(super) fn dir_delta(dir: DoorDir) -> (i32, i32) {
    match dir {
        DoorDir::N => (0, 1),
        DoorDir::S => (0, -1),
        DoorDir::E => (1, 0),
        DoorDir::W => (-1, 0),
    }
}
/// A wall door can expose the adjacent tile, not erase intervening scenery.
pub(super) fn door_far_side(
    at: WorldTile,
    dir: DoorDir,
    collision: &WorldCollision,
) -> Option<WorldTile> {
    let (dx, dz) = dir_delta(dir);
    let to = WorldTile {
        x: at.x + dx,
        z: at.z + dz,
        level: at.level,
    };
    collision.standable(to).then_some(to)
}
/// A straight wall separates `at` from `at + angle_dir`, not from both
/// neighbours. `~door_open` removes that wall (and `open_and_close_door`
/// teleports to the same two endpoints). The reverse lands on the loc's
/// original tile; scenery behind it is irrelevant and is never skipped.
pub(super) fn straight_door_landing(
    at: WorldTile,
    angle_dir: DoorDir,
    dir: DoorDir,
    collision: &WorldCollision,
) -> Option<WorldTile> {
    if dir == angle_dir {
        door_far_side(at, dir, collision)
    } else {
        collision.standable(at).then_some(at)
    }
}
