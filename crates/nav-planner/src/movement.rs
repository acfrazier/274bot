//! Shared movement and spatial-membership rules for routing and release generation.

use api::snapshot::WorldTile;
use client_adapter::dash3d::CollisionFlag;

use crate::collision::WorldCollision;
use crate::router::AvoidRect;

const MASK_N: u32 = CollisionFlag::PL_WALK_N as u32;
const MASK_E: u32 = CollisionFlag::PL_WALK_E as u32;
const MASK_S: u32 = CollisionFlag::PL_WALK_S as u32;
const MASK_W: u32 = CollisionFlag::PL_WALK_W as u32;
const MASK_NE: u32 = CollisionFlag::PL_WALK_NE as u32;
const MASK_SE: u32 = CollisionFlag::PL_WALK_SE as u32;
const MASK_NW: u32 = CollisionFlag::PL_WALK_NW as u32;
const MASK_SW: u32 = CollisionFlag::PL_WALK_SW as u32;

/// Whether a one-tile step from `cur` by `d` is allowed — the client's
/// `tryMove` movement test against the collision bake's derived walkable
/// word, not the blanket `walkable()`. A step into a neighbour clears that
/// neighbour's `PL_WALK_*` mask for the face/corner the step enters
/// through; a diagonal step additionally clears both orthogonal neighbours'
/// cardinal masks, exactly like `tryMove`'s BFS. The derived word carries
/// the `SQ_BLOCKED` base on any wall/scenery/ground tile, so those tiles
/// reject entry from every direction. Every step stays inside the bake's
/// x/z grid (the whole-world mapsquare bbox); each level tests its own
/// plane (an unstamped plane is unrestricted within it).
#[inline]
pub fn step_ok(collision: &WorldCollision, cur: WorldTile, d: (i32, i32)) -> bool {
    let nb = WorldTile {
        x: cur.x + d.0,
        z: cur.z + d.1,
        level: cur.level,
    };
    let lx = nb.x - collision.origin.x;
    let lz = nb.z - collision.origin.z;
    if lx < 0 || lz < 0 {
        return false;
    }
    if lx as usize >= collision.width || lz as usize >= collision.height {
        return false;
    }
    let base = collision.plane_base(cur.level);
    let word = |x: i32, z: i32| match base {
        Some(base) => {
            collision.walk_word_local(base, x - collision.origin.x, z - collision.origin.z)
        }
        None => 0,
    };
    if let Some(mask) = cardinal_entry_mask(d) {
        return word(nb.x, nb.z) & mask == 0;
    }
    match (d.0, d.1) {
        (-1, -1) => {
            word(nb.x, nb.z) & MASK_NE == 0
                && word(cur.x - 1, cur.z) & MASK_E == 0
                && word(cur.x, cur.z - 1) & MASK_N == 0
        }
        (1, -1) => {
            word(nb.x, nb.z) & MASK_NW == 0
                && word(cur.x + 1, cur.z) & MASK_W == 0
                && word(cur.x, cur.z - 1) & MASK_N == 0
        }
        (-1, 1) => {
            word(nb.x, nb.z) & MASK_SE == 0
                && word(cur.x - 1, cur.z) & MASK_E == 0
                && word(cur.x, cur.z + 1) & MASK_S == 0
        }
        (1, 1) => {
            word(nb.x, nb.z) & MASK_SW == 0
                && word(cur.x + 1, cur.z) & MASK_W == 0
                && word(cur.x, cur.z + 1) & MASK_S == 0
        }
        _ => false,
    }
}

/// The destination face mask for a cardinal step, or `None` for another delta.
pub fn cardinal_entry_mask(d: (i32, i32)) -> Option<u32> {
    match d {
        (0, 1) => Some(MASK_S),
        (0, -1) => Some(MASK_N),
        (1, 0) => Some(MASK_W),
        (-1, 0) => Some(MASK_E),
        _ => None,
    }
}
impl AvoidRect {
    /// Whether `tile` sits inside this rect (inclusive bounds, optional level).
    pub fn contains(self, tile: WorldTile) -> bool {
        if let Some(lvl) = self.level {
            if tile.level != lvl {
                return false;
            }
        }
        tile.x >= self.min_x && tile.x <= self.max_x && tile.z >= self.min_z && tile.z <= self.max_z
    }
}
