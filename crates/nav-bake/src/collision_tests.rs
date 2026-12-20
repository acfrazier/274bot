use super::*;
use crate::movement::step_ok as overlay_step_ok;
use nav_planner::movement::step_ok;

#[test]
fn sparse_loc_overlay_matches_full_clone_probes() {
    let width = 5;
    let height = 5;
    let mut base_flags = vec![0u32; width * height * LEVELS];
    base_flags[2 * width + 2] = (CollisionFlag::W_N | CollisionFlag::W_E) as u32;
    base_flags[2 * width + 1] = CollisionFlag::WR_GRND as u32;
    let (walk, blocked) = pack_walk(&base_flags);
    let collision = WorldCollision {
        origin: WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
        width,
        height,
        walk,
        blocked,
        flags: Some(base_flags.clone()),
    };
    let at = |x, z| WorldTile { x, z, level: 0 };
    let removals = [(10, at(2, 2), LocShape::WALL_STRAIGHT, LocAngle::NORTH)];
    let additions = [(11, at(2, 3), LocShape::WALL_STRAIGHT, LocAngle::SOUTH)];
    let defs = LocDefs::default();
    let mut removed = vec![0u32; base_flags.len()];
    let mut added = vec![0u32; base_flags.len()];
    loc_delta(&collision, &defs, &removals, &mut removed);
    loc_delta(&collision, &defs, &additions, &mut added);
    let flags = base_flags
        .iter()
        .zip(removed)
        .zip(added)
        .map(|((&base, removed), added)| (base & !removed) | added)
        .collect::<Vec<_>>();
    let (walk, blocked) = pack_walk(&flags);
    let full = WorldCollision {
        origin: collision.origin,
        width,
        height,
        walk,
        blocked,
        flags: Some(flags),
    };
    let overlay = match collision_overlay_with_loc_delta(&collision, &defs, &removals, &additions) {
        Some(overlay) => overlay,
        None => panic!("raw flags are present"),
    };
    let steps = [
        (0, 1),
        (0, -1),
        (1, 0),
        (-1, 0),
        (-1, -1),
        (1, -1),
        (-1, 1),
        (1, 1),
    ];
    for level in 0..4 {
        for z in 0..height as i32 {
            for x in 0..width as i32 {
                let cur = WorldTile { x, z, level };
                for step in steps {
                    assert_eq!(
                        overlay_step_ok(&collision, Some(&overlay), cur, step),
                        step_ok(&full, cur, step),
                        "probe mismatch at {cur:?} by {step:?}"
                    );
                }
            }
        }
    }
}
