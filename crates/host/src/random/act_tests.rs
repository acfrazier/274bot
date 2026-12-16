use super::*;
use api::domain::CollisionFlag;
use api::snapshot::{CollisionFlags, SceneView};

fn open_scene(base_x: i32, base_z: i32, size: i32) -> SceneView {
    SceneView {
        available: true,
        base_x,
        base_z,
        level: 0,
        width: size,
        height: size,
        collision_flags: CollisionFlags::Owned(vec![0; (size * size) as usize]),
    }
}

fn block_tile(scene: &mut SceneView, wx: i32, wz: i32) {
    let lx = wx - scene.base_x;
    let lz = wz - scene.base_z;
    scene.collision_flags[(lx * scene.height + lz) as usize] |= CollisionFlag::SQ_BLOCKED;
}

#[test]
fn hazard_escape_avoids_walled_off_far_side() {
    let mut scene = open_scene(3200, 3200, 20);
    for z in 3200..3220 {
        block_tile(&mut scene, 3211, z);
    }
    let mut snap = GameSnapshot::default();
    snap.seed_tile(WorldTile::new(3210, 3210, 0));
    snap.seed_scene(scene);

    let candidates = hazard_flee_candidates_in_scene(&snap, (3210, 3210), (3209, 3210));
    assert!(!candidates.is_empty());
    assert!(candidates.iter().all(|&(x, _)| x <= 3210));
    let best = candidates[0];
    assert!(cheb(best, (3209, 3210)) >= 4);
}

#[test]
fn hazard_escape_falls_back_when_scene_is_unavailable() {
    let snap = GameSnapshot::default();
    let candidates = hazard_flee_candidates_in_scene(&snap, (3210, 3210), (3209, 3210));
    assert_eq!(
        candidates,
        hazard_flee_candidates((3210, 3210), (3209, 3210))
    );
}
