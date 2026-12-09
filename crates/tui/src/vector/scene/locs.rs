//! Wall segments and scenery boxes resolved from the snapshot's projection
//! locs.
//!
//! Each projection loc carries its plane (`level`), shape, angle and hull
//! (scene centre, half extents, top height), so nothing is paired with the
//! snapshot's `LocView` rows (which cover the bot's plane only). A wall
//! stands on a tile edge (the hull is only its centre and thickness), so its
//! shape and angle place it; scenery keeps its hull. Locs on the bot's plane
//! stand on its ground; locs on the plane above stand on the plane above's
//! ground and are marked `upper`; other planes have no height grid and are
//! not drawn. Both lists are rebuilt only when the loc list or the plane
//! changes.

use std::sync::Arc;

use api::snapshot::ProjectionLocView;

/// Half a tile, in scene units.
const HALF: f32 = 64.0;
/// A wall's height above the ground never reads shorter or taller than this.
const MIN_HEIGHT: f32 = 64.0;
const MAX_HEIGHT: f32 = 1400.0;
/// Locs of the wall layer and of the ground (scenery) layer in the
/// projection scene's rank.
const RANK_WALL: i32 = 0;
const RANK_SCENERY: i32 = 1;
/// Wall shapes.
const WALL_STRAIGHT: i32 = 0;
const WALL_DIAGONAL_CORNER: i32 = 1;
const WALL_L: i32 = 2;
const WALL_SQUARE_CORNER: i32 = 3;
const WALL_DIAGONAL: i32 = 9;

/// A wall piece: a segment on the ground in scene units, and its height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WallSeg {
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub height: f32,
    /// Stands on the plane above the bot's.
    pub upper: bool,
}

/// Which loc a scenery hull is: its type, shape and quarter-turn angle, for
/// the cache model that draws it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocRef {
    pub id: i32,
    pub shape: i32,
    pub angle: i32,
}

/// A scenery hull: scene centre, half extents and height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HullBox {
    pub x: f32,
    pub z: f32,
    pub half_x: f32,
    pub half_z: f32,
    pub height: f32,
    /// Stands on the plane above the bot's.
    pub upper: bool,
    /// The definition blocks walking or shooting: it hides what is behind it.
    pub blocks: bool,
    pub loc: LocRef,
}

/// The walls and scenery boxes of one scene.
#[derive(Default)]
pub struct LocShapes {
    pub walls: Vec<WallSeg>,
    pub hulls: Vec<HullBox>,
    /// The list and plane these were built from, to tell when they change.
    key: Option<(usize, usize, i32)>,
}

impl LocShapes {
    /// Rebuild from `hulls` for a bot on plane `level` unless they are the
    /// list already resolved.
    pub fn sync(&mut self, hulls: &Arc<[ProjectionLocView]>, level: i32) {
        let key = (hulls.as_ptr() as usize, hulls.len(), level);
        if self.key == Some(key) {
            return;
        }
        self.key = Some(key);
        self.walls.clear();
        self.hulls.clear();
        for hull in hulls.iter() {
            match hull.level - level {
                0 => self.place(hull, false),
                1 => self.place(hull, true),
                _ => {}
            }
        }
    }

    fn place(&mut self, hull: &ProjectionLocView, upper: bool) {
        let height = (hull.top_height as f32).clamp(MIN_HEIGHT, MAX_HEIGHT);
        let centre = (hull.scene_x as f32, hull.scene_z as f32);
        match hull.rank {
            RANK_WALL => self.wall(hull, centre, height, upper),
            RANK_SCENERY => self.hulls.push(HullBox {
                x: centre.0,
                z: centre.1,
                half_x: hull.half_width as f32,
                half_z: hull.half_length as f32,
                height,
                upper,
                blocks: hull.blocks,
                loc: LocRef {
                    id: hull.id,
                    shape: hull.shape,
                    angle: hull.angle.rem_euclid(4),
                },
            }),
            _ => {}
        }
    }

    fn wall(&mut self, hull: &ProjectionLocView, c: (f32, f32), height: f32, upper: bool) {
        let angle = hull.angle.rem_euclid(4) as usize;
        let mut push = |from: (f32, f32), to: (f32, f32)| {
            self.walls.push(WallSeg {
                from,
                to,
                height,
                upper,
            });
        };
        match hull.shape {
            WALL_STRAIGHT => {
                let (from, to) = edge(c, angle);
                push(from, to);
            }
            WALL_L => {
                let (from, to) = edge(c, angle);
                push(from, to);
                let (from, to) = edge(c, (angle + 1) % 4);
                push(from, to);
            }
            WALL_DIAGONAL_CORNER | WALL_SQUARE_CORNER => {
                let post = edge(c, angle).1;
                push(post, post);
            }
            WALL_DIAGONAL => push(diagonal(c, angle), diagonal(c, angle + 2)),
            _ => {}
        }
    }
}

/// The tile edge of `angle` (0 west, 1 north, 2 east, 3 south) around the
/// tile centred on `(x, z)`, as `(from, to)`.
fn edge((x, z): (f32, f32), angle: usize) -> ((f32, f32), (f32, f32)) {
    let (w, e, s, n) = (x - HALF, x + HALF, z - HALF, z + HALF);
    match angle % 4 {
        0 => ((w, s), (w, n)),
        1 => ((w, n), (e, n)),
        2 => ((e, n), (e, s)),
        _ => ((e, s), (w, s)),
    }
}

/// The corner `angle` selects of the tile centred on `(x, z)` for a
/// diagonal wall (the wall runs between a corner and the opposite one).
fn diagonal((x, z): (f32, f32), angle: usize) -> (f32, f32) {
    match angle % 4 {
        0 => (x - HALF, z - HALF),
        1 => (x - HALF, z + HALF),
        2 => (x + HALF, z + HALF),
        _ => (x + HALF, z - HALF),
    }
}

#[cfg(test)]
#[path = "locs_tests.rs"]
mod tests;
