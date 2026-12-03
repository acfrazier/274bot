use super::*;
use client::dash3d::CollisionFlag;
use nav_planner::collision::{pack_walk, LEVELS};

const ORIGIN: WorldTile = WorldTile {
    x: 3200,
    z: 3200,
    level: 0,
};
const SIZE: usize = 9;
const LEVER: WorldTile = WorldTile {
    x: 3204,
    z: 3204,
    level: 0,
};

fn tile(dx: i32, dz: i32) -> WorldTile {
    WorldTile {
        x: LEVER.x + dx,
        z: LEVER.z + dz,
        level: LEVER.level,
    }
}

/// A flat 9 x 9 grid around the lever with the given raw collision flags.
fn grid(raw: &[(WorldTile, i32)]) -> WorldCollision {
    let mut flags = vec![0u32; SIZE * SIZE * LEVELS];
    for &(at, flag) in raw {
        let index = (at.z - ORIGIN.z) as usize * SIZE + (at.x - ORIGIN.x) as usize;
        flags[index] |= flag as u32;
    }
    let (walk, blocked) = pack_walk(&flags);
    WorldCollision {
        origin: ORIGIN,
        width: SIZE,
        height: SIZE,
        walk,
        blocked,
        flags: None,
    }
}

fn stand(
    collision: &WorldCollision,
    shape: i32,
    angle: i32,
    takeoff: WorldTile,
) -> Option<WorldTile> {
    let lever = Placement {
        id: 33,
        shape,
        angle,
        level: LEVER.level,
        x: LEVER.x,
        z: LEVER.z,
    };
    let def = LocDefView {
        name: Some("Lever".into()),
        ops: vec!["Pull".into()],
        width: 1,
        length: 1,
        block_walk: false,
        block_range: false,
        active: true,
        force_approach: 0,
    };
    choose_stand(collision, &lever, &def, takeoff).map(|(stand, _)| stand)
}

/// The stand must be a tile the engine operates the placed lever from without
/// an approach step (`ReachStrategy.reached` for its shape and angle). In each
/// case a closer tile the engine does not accept is free, so a stand chosen
/// by walk length alone, as before, picks it.
#[test]
fn lever_stand_is_a_tile_the_engine_operates_the_lever_from() {
    let east = tile(4, 0);
    let west = tile(-4, 0);
    let south = tile(0, -4);
    let open = grid(&[]);
    let lever_tile_blocked = grid(&[(LEVER, CollisionFlag::WR_GRND)]);

    // A straight wall decoration (the Clock Tower lever, shape 4 angle 3) is
    // reached from its own tile only, though the east neighbour walks shorter.
    assert_eq!(stand(&open, 4, 3, east), Some(LEVER));
    // With its own tile unstandable there is no stand at all.
    assert_eq!(stand(&lever_tile_blocked, 5, 0, east), None);
    // A diagonal decoration (shape 6, angle 0) is reached from its east and
    // south sides; the shorter west neighbour is not one of them.
    assert_eq!(stand(&lever_tile_blocked, 6, 0, west), Some(tile(0, -1)));
    // Shape 7 turns its sides by two (`alteredRotation`): west and north, not
    // the shorter east neighbour.
    assert_eq!(stand(&lever_tile_blocked, 7, 0, east), Some(tile(0, 1)));
    // A straight wall on the lever tile's east edge is reached from the front.
    assert_eq!(stand(&open, 0, 2, east), Some(tile(1, 0)));
    // A side neighbour whose wall faces the lever does not reach it, though
    // it walks shortest to a takeoff in the south.
    let walled_south = grid(&[(tile(0, -1), CollisionFlag::W_N)]);
    assert_eq!(stand(&walled_south, 0, 2, south), Some(tile(1, 0)));
}
