//! Movement probes shared by collision overlays and transport geometry.

use api::snapshot::WorldTile;
use client_adapter::dash3d::CollisionFlag;
use nav_planner::collision::{walk_word_from_parts, WorldCollision, LEVELS, SQ_BLOCKED};
use nav_planner::movement::cardinal_entry_mask;

const MASK_N: u32 = CollisionFlag::PL_WALK_N as u32;
const MASK_E: u32 = CollisionFlag::PL_WALK_E as u32;
const MASK_S: u32 = CollisionFlag::PL_WALK_S as u32;
const MASK_W: u32 = CollisionFlag::PL_WALK_W as u32;
const MASK_NE: u32 = CollisionFlag::PL_WALK_NE as u32;
const MASK_SE: u32 = CollisionFlag::PL_WALK_SE as u32;
const MASK_NW: u32 = CollisionFlag::PL_WALK_NW as u32;
const MASK_SW: u32 = CollisionFlag::PL_WALK_SW as u32;

/// Sparse collision changes applied to a base world's derived walk words.
#[derive(Default)]
pub(crate) struct CollisionOverlay {
    pub(crate) clear: std::collections::BTreeMap<usize, u32>,
    pub(crate) set: std::collections::BTreeMap<usize, u32>,
}

impl CollisionOverlay {
    fn word(&self, collision: &WorldCollision, tile: WorldTile) -> u32 {
        let lx = tile.x - collision.origin.x;
        let lz = tile.z - collision.origin.z;
        if tile.level < 0
            || tile.level >= LEVELS as i32
            || lx < 0
            || lz < 0
            || lx as usize >= collision.width
            || lz as usize >= collision.height
        {
            return 0;
        }
        let index = tile.level as usize * collision.width * collision.height
            + lz as usize * collision.width
            + lx as usize;
        let raw = collision.flag(tile.x, tile.z, tile.level);
        let raw = (raw & !self.clear.get(&index).copied().unwrap_or(0))
            | self.set.get(&index).copied().unwrap_or(0);
        let face = (raw & CollisionFlag::WALK_BLOCK_FLAGS as u32) as u8;
        walk_word_from_parts(face, raw & SQ_BLOCKED != 0)
    }
}

/// Whether a one-tile step is allowed, reading words through an optional
/// sparse collision overlay.
pub(crate) fn step_ok(
    collision: &WorldCollision,
    overlay: Option<&CollisionOverlay>,
    cur: WorldTile,
    d: (i32, i32),
) -> bool {
    let nb = WorldTile {
        x: cur.x + d.0,
        z: cur.z + d.1,
        level: cur.level,
    };
    let lx = nb.x - collision.origin.x;
    let lz = nb.z - collision.origin.z;
    if lx < 0 || lz < 0 || lx as usize >= collision.width || lz as usize >= collision.height {
        return false;
    }
    let word = |tile: WorldTile| match overlay {
        Some(overlay) => overlay.word(collision, tile),
        None => collision.walkable_word(tile.x, tile.z, tile.level),
    };
    if let Some(mask) = cardinal_entry_mask(d) {
        return word(nb) & mask == 0;
    }
    match (d.0, d.1) {
        (-1, -1) => {
            word(nb) & MASK_NE == 0
                && word(WorldTile {
                    x: cur.x - 1,
                    z: cur.z,
                    ..cur
                }) & MASK_E
                    == 0
                && word(WorldTile {
                    x: cur.x,
                    z: cur.z - 1,
                    ..cur
                }) & MASK_N
                    == 0
        }
        (1, -1) => {
            word(nb) & MASK_NW == 0
                && word(WorldTile {
                    x: cur.x + 1,
                    z: cur.z,
                    ..cur
                }) & MASK_W
                    == 0
                && word(WorldTile {
                    x: cur.x,
                    z: cur.z - 1,
                    ..cur
                }) & MASK_N
                    == 0
        }
        (-1, 1) => {
            word(nb) & MASK_SE == 0
                && word(WorldTile {
                    x: cur.x - 1,
                    z: cur.z,
                    ..cur
                }) & MASK_E
                    == 0
                && word(WorldTile {
                    x: cur.x,
                    z: cur.z + 1,
                    ..cur
                }) & MASK_S
                    == 0
        }
        (1, 1) => {
            word(nb) & MASK_SW == 0
                && word(WorldTile {
                    x: cur.x + 1,
                    z: cur.z,
                    ..cur
                }) & MASK_W
                    == 0
                && word(WorldTile {
                    x: cur.x,
                    z: cur.z + 1,
                    ..cur
                }) & MASK_S
                    == 0
        }
        _ => false,
    }
}
