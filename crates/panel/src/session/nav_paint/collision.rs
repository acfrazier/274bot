//! Collision-fact scan for the nav-debug paint.

use super::*;

pub(super) fn visit_collision_facts(
    world: &NavWorld,
    scene: SceneBounds,
    settings: &NavSettings,
    side: Option<&[u32]>,
    reach_bits: Option<&[u64]>,
    mut visit: impl FnMut(NavDebugCell) -> Result<(), RenderLimit>,
) -> Result<(), RenderLimit> {
    if !settings.collision_fill && !settings.nsew_labels {
        return Ok(());
    }
    let (Ok(width), Ok(height)) = (
        i32::try_from(world.collision.width),
        i32::try_from(world.collision.height),
    ) else {
        return Ok(());
    };
    let origin = world.collision.origin;
    for lz in 0..SCENE_TILES {
        for lx in 0..SCENE_TILES {
            let Some(x) = scene.base_x.checked_add(lx) else {
                continue;
            };
            let Some(z) = scene.base_z.checked_add(lz) else {
                continue;
            };
            if !x
                .checked_sub(origin.x)
                .is_some_and(|delta| delta >= 0 && delta < width)
                || !z
                    .checked_sub(origin.z)
                    .is_some_and(|delta| delta >= 0 && delta < height)
            {
                continue;
            }
            let tile = WorldTile {
                x,
                z,
                level: origin.level,
            };
            let facts = collision_at_with(&world.collision, tile, side);
            let bits = collision_face_bits(facts);
            if (settings.collision_fill && (facts.blocked || bits != 0))
                || (settings.nsew_labels && bits != 0)
            {
                visit(NavDebugCell {
                    lx,
                    lz,
                    bits,
                    blocked: facts.blocked,
                    reach: reach_bits.is_none_or(|bits| reached(bits, &world.collision, tile)),
                })?;
            }
            // The checked offsets above bound this tile to the baked grid.
        }
    }
    Ok(())
}

/// The face and corner bits one tile's collision facts paint.
fn collision_face_bits(facts: nav_planner::paint::FaceBits) -> u8 {
    let mut bits = 0u8;
    if facts.n {
        bits |= FACE_N;
    }
    if facts.s {
        bits |= FACE_S;
    }
    if facts.e {
        bits |= FACE_E;
    }
    if facts.w {
        bits |= FACE_W;
    }
    if facts.ne {
        bits |= CORNER_NE;
    }
    if facts.se {
        bits |= CORNER_SE;
    }
    if facts.nw {
        bits |= CORNER_NW;
    }
    if facts.sw {
        bits |= CORNER_SW;
    }
    bits
}
