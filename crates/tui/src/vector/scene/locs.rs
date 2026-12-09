//! Wall segments and scenery boxes resolved from the snapshot's locs.
//!
//! The projection scene gives each loc's hull (scene centre, half extents,
//! top height) and its paired [`LocView`] gives the shape and angle. A wall
//! stands on a tile edge (the hull is only its centre and thickness), so its
//! shape and angle place it; scenery keeps its hull. Both lists are rebuilt
//! only when the snapshot's loc lists change.

use api::snapshot::{LocLayer, LocView, ProjectionLocView};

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
}

/// A scenery hull: scene centre, half extents and height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HullBox {
    pub x: f32,
    pub z: f32,
    pub half_x: f32,
    pub half_z: f32,
    pub height: f32,
}

/// The walls and scenery boxes of one scene.
#[derive(Default)]
pub struct LocShapes {
    pub walls: Vec<WallSeg>,
    pub hulls: Vec<HullBox>,
    /// The loc lists these were built from, to tell when they change.
    key: Option<(usize, usize, usize)>,
}

impl LocShapes {
    /// Rebuild from `hulls` and the paired `views` unless they are the
    /// lists already resolved. Unpaired hulls (the lists were read between
    /// two rebuilds) are placed at their centre.
    pub fn sync(&mut self, hulls: &std::sync::Arc<[ProjectionLocView]>, views: &[LocView]) {
        let key = (hulls.as_ptr() as usize, hulls.len(), views.len());
        if self.key == Some(key) {
            return;
        }
        self.key = Some(key);
        self.walls.clear();
        self.hulls.clear();
        let paired = hulls.len() == views.len();
        for (index, hull) in hulls.iter().enumerate() {
            let view = views.get(index).filter(|_| paired);
            self.place(hull, view);
        }
    }

    fn place(&mut self, hull: &ProjectionLocView, view: Option<&LocView>) {
        let height = (hull.top_height as f32).clamp(MIN_HEIGHT, MAX_HEIGHT);
        let centre = (hull.scene_x as f32, hull.scene_z as f32);
        match hull.rank {
            RANK_WALL => self.wall(hull, view, centre, height),
            RANK_SCENERY => self.hulls.push(HullBox {
                x: centre.0,
                z: centre.1,
                half_x: hull.half_width as f32,
                half_z: hull.half_length as f32,
                height,
            }),
            _ => {}
        }
    }

    fn wall(&mut self, hull: &ProjectionLocView, view: Option<&LocView>, c: (f32, f32), h: f32) {
        let Some(view) = view.filter(|view| view.layer == LocLayer::Wall) else {
            self.walls.push(slab(hull, c, h));
            return;
        };
        let angle = view.angle.rem_euclid(4) as usize;
        let mut push = |from: (f32, f32), to: (f32, f32)| {
            self.walls.push(WallSeg {
                from,
                to,
                height: h,
            });
        };
        match view.shape {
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

/// A wall seen through its hull alone: a slab through the tile centre along
/// the hull's longer side.
fn slab(hull: &ProjectionLocView, (x, z): (f32, f32), height: f32) -> WallSeg {
    let (half_x, half_z) = (hull.half_width as f32, hull.half_length as f32);
    let (dx, dz) = if half_x >= half_z {
        (half_x, 0.0)
    } else {
        (0.0, half_z)
    };
    WallSeg {
        from: (x - dx, z - dz),
        to: (x + dx, z + dz),
        height,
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
