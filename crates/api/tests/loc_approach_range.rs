//! The engine's approach-trigger geometry for a click on a loc or NPC: the
//! Chebyshev distance to the target's rectangle (`CoordGrid.distanceTo`) and the
//! line of sight `isApproached` adds (`PathingEntity.ts:422-436`,
//! `GameMap.ts:467-469`).

use api::query::loc_approach::{approach_distance, approach_line_of_sight, APPROACH_RANGE};
use api::snapshot::{SceneView, WorldTile};
use client::dash3d::CollisionFlag;

fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

/// A 40x40 scene at 2500,3450 with `flags` OR-ed onto the listed tiles.
fn scene(flags: &[(WorldTile, i32)]) -> SceneView {
    let (base_x, base_z, size) = (2500, 3450, 40);
    let mut collision_flags = vec![0; (size * size) as usize];
    for (at, flag) in flags {
        collision_flags[((at.x - base_x) * size + at.z - base_z) as usize] |= flag;
    }
    SceneView {
        available: true,
        base_x,
        base_z,
        level: 0,
        width: size,
        height: size,
        collision_flags,
    }
}

#[test]
fn approach_distance_is_chebyshev_to_the_rectangle() {
    let rock = tile(2512, 3468);
    assert_eq!(approach_distance(rock, 1, 1, tile(2512, 3478)), Some(10));
    assert_eq!(approach_distance(rock, 1, 1, tile(2512, 3481)), Some(13));
    assert_eq!(approach_distance(rock, 1, 1, tile(2505, 3470)), Some(7));
    assert_eq!(approach_distance(rock, 1, 1, tile(2512, 3468)), Some(0));
    // A 2x3 target: the nearest tile of its rectangle counts, on every side.
    assert_eq!(approach_distance(rock, 2, 3, tile(2513, 3470)), Some(0));
    assert_eq!(approach_distance(rock, 2, 3, tile(2516, 3470)), Some(3));
    assert_eq!(approach_distance(rock, 2, 3, tile(2510, 3476)), Some(6));
    // Another level is out of range, not "far".
    let mut up = tile(2512, 3478);
    up.level = 1;
    assert_eq!(approach_distance(rock, 1, 1, up), None);
    assert_eq!(APPROACH_RANGE, 10);
}

#[test]
fn approach_line_of_sight_crosses_water_and_stops_at_a_wall() {
    let rock = tile(2512, 3468);
    let here = tile(2512, 3478);
    // Blocked ground (water) carries no sight-blocking flag.
    let water: Vec<_> = (3469..=3477)
        .map(|z| (tile(2512, z), CollisionFlag::WR_GRND))
        .collect();
    assert_eq!(
        approach_line_of_sight(&scene(&water), rock, 1, 1, here),
        Some(true)
    );
    // A tall scenery tile on the ray hides the target.
    let mut blocked = water.clone();
    blocked.push((tile(2512, 3473), CollisionFlag::VIS_SCENERY));
    assert_eq!(
        approach_line_of_sight(&scene(&blocked), rock, 1, 1, here),
        Some(false)
    );
}

#[test]
fn approach_line_of_sight_is_unknown_outside_the_posted_scene() {
    let rock = tile(2512, 3468);
    let open = scene(&[]);
    assert_eq!(
        approach_line_of_sight(&open, rock, 1, 1, tile(2600, 3478)),
        None
    );
    assert_eq!(
        approach_line_of_sight(&open, tile(2600, 3468), 1, 1, tile(2512, 3478)),
        None
    );
    let mut closed = open;
    closed.available = false;
    assert_eq!(
        approach_line_of_sight(&closed, rock, 1, 1, tile(2512, 3478)),
        None
    );
}
