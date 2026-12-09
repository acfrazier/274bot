//! What is under a terminal cell: the shapes the stroke records for every
//! drawable (a projected box for an actor or loc, a diamond for a ground
//! item), and the ground tile a cell's ray reaches across the height grid.
//!
//! The list is rebuilt on every fresh frame and kept between frames. A cell
//! is tested at its centre against each shape grown to a minimum size, so a
//! far-off actor a couple of dots tall can still be pointed at.

use api::snapshot::WorldTile;
use frontend_core::OpRef;

use super::ground::Ground;
use super::project::{Projector, Pt, TILE};

/// What a pointer can name: an entity of the scene, or a ground tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Entity(OpRef),
    Tile(WorldTile),
}

impl Target {
    /// The order hits sort in: NPC, player, ground item, loc, tile.
    fn rank(self) -> u8 {
        match self {
            Target::Entity(OpRef::Npc { .. }) => 0,
            Target::Entity(OpRef::Player { .. }) => 1,
            Target::Entity(OpRef::GroundItem { .. }) => 2,
            Target::Entity(OpRef::Loc { .. }) => 3,
            Target::Tile(_) => 4,
        }
    }
}

/// A shape's hit area is at least this many dots wide and tall (two cells
/// across, two rows down).
const MIN_DOTS: (f32, f32) = (4.0, 8.0);
/// The ray steps this far through the scene, and reaches no further than
/// `RANGE`; a hit is refined by halving the last step.
const STEP: f32 = 32.0;
const RANGE: f32 = 100.0 * TILE;
const REFINE: usize = 8;
/// Tiles to a side of the scene.
const SCENE_TILES: f32 = 104.0;

/// A shape's outline in dots.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Outline {
    Rect { x0: f32, y0: f32, x1: f32, y1: f32 },
    Diamond { cx: f32, cy: f32, rx: f32, ry: f32 },
}

impl Outline {
    fn contains(self, x: f32, y: f32) -> bool {
        match self {
            Outline::Rect { x0, y0, x1, y1 } => {
                let (cx, cy) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
                let half_w = ((x1 - x0) * 0.5).max(MIN_DOTS.0 * 0.5);
                let half_h = ((y1 - y0) * 0.5).max(MIN_DOTS.1 * 0.5);
                (x - cx).abs() <= half_w && (y - cy).abs() <= half_h
            }
            Outline::Diamond { cx, cy, rx, ry } => {
                let (rx, ry) = (rx.max(MIN_DOTS.0 * 0.5), ry.max(MIN_DOTS.1 * 0.5));
                (x - cx).abs() / rx + (y - cy).abs() / ry <= 1.0
            }
        }
    }

    /// The cells the (grown) outline's bounding box covers.
    fn cells(self) -> CellRect {
        let (cx, cy, half_w, half_h) = match self {
            Outline::Rect { x0, y0, x1, y1 } => (
                (x0 + x1) * 0.5,
                (y0 + y1) * 0.5,
                ((x1 - x0) * 0.5).max(MIN_DOTS.0 * 0.5),
                ((y1 - y0) * 0.5).max(MIN_DOTS.1 * 0.5),
            ),
            Outline::Diamond { cx, cy, rx, ry } => {
                (cx, cy, rx.max(MIN_DOTS.0 * 0.5), ry.max(MIN_DOTS.1 * 0.5))
            }
        };
        CellRect::of_dots(cx - half_w, cy - half_h, cx + half_w, cy + half_h)
    }
}

/// A rectangle of terminal cells, relative to the scope's corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellRect {
    pub col: i32,
    pub row: i32,
    pub cols: i32,
    pub rows: i32,
}

impl CellRect {
    fn of_dots(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        let (col, row) = ((x0 / 2.0).floor() as i32, (y0 / 4.0).floor() as i32);
        let (last_col, last_row) = ((x1 / 2.0).floor() as i32, (y1 / 4.0).floor() as i32);
        Self {
            col,
            row,
            cols: last_col - col + 1,
            rows: last_row - row + 1,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Shape {
    target: OpRef,
    depth: f32,
    /// Where it stands, scene units: the distance stepping sorts by.
    at: (f32, f32),
    outline: Outline,
}

/// The camera a frame was stroked with: the pointer's ray is cast through it.
#[derive(Clone, Copy)]
struct Eye {
    proj: Projector,
    dots: (usize, usize),
}

impl Eye {
    /// Dots to NDC for a cell's centre, the inverse of the beam's mapping.
    fn ndc(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let (width, height) = (self.dots.0 as f32 - 1.0, self.dots.1 as f32 - 1.0);
        let scale = width.min(height) * 0.5;
        (scale > 0.0).then(|| ((x - width * 0.5) / scale, (height * 0.5 - y) / scale))
    }

    fn dots(&self, ndc: (f32, f32)) -> (f32, f32) {
        let (width, height) = (self.dots.0 as f32 - 1.0, self.dots.1 as f32 - 1.0);
        let scale = width.min(height) * 0.5;
        (width * 0.5 + ndc.0 * scale, height * 0.5 - ndc.1 * scale)
    }
}

#[derive(Default)]
pub struct PickList {
    shapes: Vec<Shape>,
    eye: Option<Eye>,
}

impl PickList {
    /// Start a fresh frame seen through `proj` on a `dots` grid.
    pub(super) fn begin(&mut self, proj: Projector, dots: (usize, usize)) {
        self.shapes.clear();
        self.eye = Some(Eye { proj, dots });
    }

    pub fn clear(&mut self) {
        self.shapes.clear();
        self.eye = None;
    }

    pub fn is_empty(&self) -> bool {
        self.shapes.is_empty()
    }

    /// Record the box of half extents `half` (x, z) and `height` standing at
    /// `foot` on the ground: the bounds of its eight corners.
    pub(super) fn push_box(&mut self, target: OpRef, foot: Pt, half: (f32, f32), height: f32) {
        let Some(eye) = self.eye else {
            return;
        };
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for dx in [-half.0, half.0] {
            for dz in [-half.1, half.1] {
                for lift in [0.0, height] {
                    let corner = Pt::new(foot.x + dx, foot.y, foot.z + dz).up(lift);
                    let Some(ndc) = eye.proj.project(corner) else {
                        return;
                    };
                    let (x, y) = eye.dots((ndc.x, ndc.y));
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                }
            }
        }
        let Some(centre) = eye.proj.project(foot.up(height * 0.5)) else {
            return;
        };
        self.shapes.push(Shape {
            target,
            depth: centre.depth,
            at: (foot.x, foot.z),
            outline: Outline::Rect { x0, y0, x1, y1 },
        });
    }

    /// Record a flat diamond of `radius` scene units on the ground at `foot`.
    pub(super) fn push_diamond(&mut self, target: OpRef, foot: Pt, radius: f32) {
        let Some(eye) = self.eye else {
            return;
        };
        let (Some(c), Some(e), Some(s)) = (
            eye.proj.project(foot),
            eye.proj.project(Pt::new(foot.x + radius, foot.y, foot.z)),
            eye.proj.project(Pt::new(foot.x, foot.y, foot.z + radius)),
        ) else {
            return;
        };
        let (cx, cy) = eye.dots((c.x, c.y));
        let (ex, ey) = eye.dots((e.x, e.y));
        let (sx, sy) = eye.dots((s.x, s.y));
        self.shapes.push(Shape {
            target,
            depth: c.depth,
            at: (foot.x, foot.z),
            outline: Outline::Diamond {
                cx,
                cy,
                rx: (ex - cx).abs().max((sx - cx).abs()),
                ry: (ey - cy).abs().max((sy - cy).abs()),
            },
        });
    }

    /// The entities under cell `(col, row)` of the scope, nearest-first by
    /// kind (NPC, player, ground item, loc), then by depth, then by the
    /// order they were drawn in.
    pub fn entities_at(&self, col: u16, row: u16) -> Vec<OpRef> {
        let (x, y) = (f32::from(col) * 2.0 + 1.0, f32::from(row) * 4.0 + 2.0);
        let mut hits: Vec<(u8, f32, usize, OpRef)> = self
            .shapes
            .iter()
            .enumerate()
            .filter(|(_, shape)| shape.outline.contains(x, y))
            .map(|(seq, shape)| {
                (
                    Target::Entity(shape.target).rank(),
                    shape.depth,
                    seq,
                    shape.target,
                )
            })
            .collect();
        hits.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
        hits.into_iter().map(|hit| hit.3).collect()
    }

    /// The scene position where the ray through cell `(col, row)` meets the
    /// ground of `ground`, marched across the height grid; `None` for the
    /// sky or past the scene.
    pub fn ground_at(&self, col: u16, row: u16, ground: Ground<'_>) -> Option<(f32, f32)> {
        let eye = self.eye?;
        let ndc = eye.ndc(f32::from(col) * 2.0 + 1.0, f32::from(row) * 4.0 + 2.0)?;
        let (origin, dir) = eye.proj.ray(ndc.0, ndc.1);
        let length = (dir.0 * dir.0 + dir.1 * dir.1 + dir.2 * dir.2).sqrt();
        if dir.1 <= 1.0e-4 * length {
            return None;
        }
        let at = |t: f32| {
            Pt::new(
                origin.x + dir.0 / length * t,
                origin.y + dir.1 / length * t,
                origin.z + dir.2 / length * t,
            )
        };
        let size = SCENE_TILES * TILE;
        let inside = |p: Pt| (0.0..size).contains(&p.x) && (0.0..size).contains(&p.z);
        let buried = |t: f32| {
            let p = at(t);
            p.y >= ground.height(p.x, p.z)
        };
        let (mut near, mut far) = (0.0, STEP);
        let mut entered = false;
        while far <= RANGE {
            let here = inside(at(far));
            if entered && !here {
                return None;
            }
            entered |= here;
            if here && buried(far) {
                let hit = at(bisect(near, far, &buried));
                return inside(hit).then_some((hit.x, hit.z));
            }
            (near, far) = (far, far + STEP);
        }
        None
    }

    /// Every recorded entity on the scope by distance from scene position
    /// `from`, nearest first (ties: kind, then drawn order).
    pub fn nearest_first(&self, from: (f32, f32)) -> Vec<OpRef> {
        let mut shapes: Vec<(f32, u8, usize, OpRef)> = self
            .shapes
            .iter()
            .enumerate()
            .filter(|(_, shape)| self.on_scope(shape.outline.cells()))
            .map(|(seq, shape)| {
                (
                    (shape.at.0 - from.0).hypot(shape.at.1 - from.1),
                    Target::Entity(shape.target).rank(),
                    seq,
                    shape.target,
                )
            })
            .collect();
        shapes.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        shapes.into_iter().map(|shape| shape.3).collect()
    }

    /// Whether any of `rect` is on the scope the frame was stroked on.
    fn on_scope(&self, rect: CellRect) -> bool {
        let Some(eye) = self.eye else {
            return true;
        };
        let (cols, rows) = ((eye.dots.0 / 2) as i32, (eye.dots.1 / 4) as i32);
        rect.col + rect.cols > 0 && rect.col < cols && rect.row + rect.rows > 0 && rect.row < rows
    }

    /// The cells a recorded entity covers.
    pub fn cells_of(&self, target: OpRef) -> Option<CellRect> {
        self.shapes
            .iter()
            .find(|shape| shape.target == target)
            .map(|shape| shape.outline.cells())
    }

    /// The cell of the point `at` on the ground (a tile's centre).
    pub fn cell_of_point(&self, at: Pt) -> Option<(i32, i32)> {
        let eye = self.eye?;
        let ndc = eye.proj.project(at)?;
        let (x, y) = eye.dots((ndc.x, ndc.y));
        Some(((x / 2.0).floor() as i32, (y / 4.0).floor() as i32))
    }
}

/// The distance along a ray in `(near, far]` where it first goes below the
/// ground, given it is above at `near` and below at `far`.
fn bisect(mut near: f32, mut far: f32, buried: &impl Fn(f32) -> bool) -> f32 {
    for _ in 0..REFINE {
        let mid = (near + far) * 0.5;
        if buried(mid) {
            far = mid;
        } else {
            near = mid;
        }
    }
    far
}

#[cfg(test)]
#[path = "pick_tests.rs"]
mod tests;
