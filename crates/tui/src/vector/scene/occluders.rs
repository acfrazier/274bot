//! The occluders a depth-keeping beam is filled with before the strokes:
//! wall slabs, blocking scenery boxes and a coarse terrain mesh.
//!
//! Locs on the plane above are not occluders: the snapshot cannot say whether
//! the client would hide that floor from where the bot stands, and an upper
//! floor that hid the bot would be worse than one that does not hide a wall.

use crate::vector::phosphor::{Beam, Deep};

use super::draw::{Painter, LOC_RADIUS, MESH_RADIUS, MIN_DOTS};
use super::locs::{HullBox, WallSeg};
use super::project::{Pt, MAX_CORNERS, TILE};

/// Wall and hull polygons a frame may fill.
pub const OCCLUDER_CAP: usize = 400;
/// Terrain occluder spacing in tiles: coarser than the stroked mesh.
const TERRAIN_STRIDE: i32 = 4;
/// Corners to a side of the height grid, less one.
const LAST_CORNER: i32 = 104;
/// The terrain occluder is pushed this far back (as a factor on depth), so
/// strokes lying on the finer mesh, and everything standing on the ground,
/// are not hidden by the coarse one.
const TERRAIN_PUSH: f32 = 1.08;
/// A blocking hull lower than this many scene units does not hide anything.
const MIN_HULL_HEIGHT: f32 = 80.0;

impl<B: Beam> Painter<'_, B> {
    /// Fill the frame's occluders into the beam's depth grid; a beam
    /// without one gets nothing.
    pub(super) fn occluders(&mut self) {
        if !self.beam.occluding() {
            return;
        }
        self.terrain_occluders();
        let input = self.input;
        for wall in input.shapes.walls.iter().filter(|wall| !wall.upper) {
            if self.within(wall.from.0, wall.from.1, LOC_RADIUS) {
                self.wall_occluder(wall);
            }
        }
        for hull in input
            .shapes
            .hulls
            .iter()
            .filter(|hull| !hull.upper && hull.blocks)
        {
            if self.within(hull.x, hull.z, LOC_RADIUS) {
                self.hull_occluder(hull);
            }
        }
    }

    /// Fill `corners` (a convex polygon of at most four), its depths scaled
    /// by `push`.
    fn fill(&mut self, corners: &[Pt], push: f32) {
        let mut out = [Deep {
            x: 0.0,
            y: 0.0,
            depth: 1.0,
        }; MAX_CORNERS];
        let count = self.proj.polygon(corners, &mut out);
        if count < 3 {
            return;
        }
        for corner in &mut out[..count] {
            corner.depth *= push;
        }
        self.beam.occlude(&out[..count]);
    }

    fn terrain_occluders(&mut self) {
        let stride = TERRAIN_STRIDE;
        let (cx, cz) = ((self.focus.x / TILE) as i32, (self.focus.z / TILE) as i32);
        let first = |centre: i32| ((centre - MESH_RADIUS).max(0) / stride) * stride;
        let last = |centre: i32| (centre + MESH_RADIUS).min(LAST_CORNER - stride);
        for tz in (first(cz)..=last(cz)).step_by(stride as usize) {
            for tx in (first(cx)..=last(cx)).step_by(stride as usize) {
                if (tx - cx).pow(2) + (tz - cz).pow(2) > MESH_RADIUS.pow(2) {
                    continue;
                }
                let a = self.vertex(tx, tz);
                let b = self.vertex(tx + stride, tz);
                let c = self.vertex(tx + stride, tz + stride);
                let d = self.vertex(tx, tz + stride);
                self.fill(&[a, b, c], TERRAIN_PUSH);
                self.fill(&[a, c, d], TERRAIN_PUSH);
            }
        }
    }

    fn wall_occluder(&mut self, wall: &WallSeg) {
        if wall.from == wall.to || self.occluders_left == 0 {
            return;
        }
        let low_from = self.on_ground(wall.from.0, wall.from.1);
        let low_to = self.on_ground(wall.to.0, wall.to.1);
        if self.dots_tall(low_from, wall.height) < MIN_DOTS {
            return;
        }
        self.occluders_left -= 1;
        let up = wall.height;
        self.fill(&[low_from, low_to, low_to.up(up), low_from.up(up)], 1.0);
    }

    fn hull_occluder(&mut self, hull: &HullBox) {
        if hull.height < MIN_HULL_HEIGHT || self.occluders_left < 5 {
            return;
        }
        let centre = self.on_ground(hull.x, hull.z);
        if self.dots_tall(centre, hull.height) < MIN_DOTS {
            return;
        }
        self.occluders_left -= 5;
        let corner =
            |sx: f32, sz: f32| self.on_ground(hull.x + sx * hull.half_x, hull.z + sz * hull.half_z);
        let low = [
            corner(-1.0, -1.0),
            corner(1.0, -1.0),
            corner(1.0, 1.0),
            corner(-1.0, 1.0),
        ];
        let up = hull.height;
        for k in 0..4 {
            let (a, b) = (low[k], low[(k + 1) % 4]);
            self.fill(&[a, b, b.up(up), a.up(up)], 1.0);
        }
        self.fill(
            &[low[0].up(up), low[1].up(up), low[2].up(up), low[3].up(up)],
            1.0,
        );
    }
}
