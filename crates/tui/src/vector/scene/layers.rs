//! The static layers: terrain mesh, ground outlines, walls and scenery.

use crate::vector::phosphor::Beam;
use crate::vector::radar::WorldSeg;

use super::draw::{
    Painter, HULL, LOC_RADIUS, MESH_RADIUS, MIN_DOTS, OUTLINE, SCENERY, TERRAIN, WALL, ZONE_EDGE,
};
use super::locs::{HullBox, WallSeg};
use super::project::{Pt, TILE};

/// Corners to a side of the height grid, less one.
const LAST_CORNER: i32 = 104;
/// World tiles between zone lines, which the mesh draws brighter.
const ZONE: i32 = 8;
/// A hull farther than this many tiles from the player is a tick, not a box.
const BOX_RADIUS: i32 = 18;
/// A scenery tick's height share of the hull's.
const TICK_SHARE: f32 = 0.6;

impl<B: Beam> Painter<'_, B> {
    /// The height mesh every `stride` tiles around the player, brighter on
    /// the world's 8-tile zone lines.
    pub(super) fn terrain(&mut self) {
        let stride = self.stride;
        let (cx, cz) = ((self.focus.x / TILE) as i32, (self.focus.z / TILE) as i32);
        let first = |centre: i32| ((centre - MESH_RADIUS).max(0) / stride) * stride;
        let last = |centre: i32| (centre + MESH_RADIUS).min(LAST_CORNER);
        let (base_x, base_z) = self.input.base;
        for tz in (first(cz)..=last(cz)).step_by(stride as usize) {
            for tx in (first(cx)..=last(cx)).step_by(stride as usize) {
                if (tx - cx).pow(2) + (tz - cz).pow(2) > MESH_RADIUS.pow(2) {
                    continue;
                }
                let corner = self.vertex(tx, tz);
                if tx + stride <= LAST_CORNER {
                    let along = self.vertex(tx + stride, tz);
                    self.line(corner, along, zone_energy(base_z + tz));
                }
                if tz + stride <= LAST_CORNER {
                    let along = self.vertex(tx, tz + stride);
                    self.line(corner, along, zone_energy(base_x + tx));
                }
            }
        }
    }

    pub(super) fn vertex(&self, tx: i32, tz: i32) -> Pt {
        Pt::new(
            tx as f32 * TILE,
            self.ground.corner(tx, tz),
            tz as f32 * TILE,
        )
    }

    /// The simplified collision outlines, draped on the ground.
    pub(super) fn outlines(&mut self, outlines: &[WorldSeg]) {
        let (base_x, base_z) = self.input.base;
        let scene = |x: f32, z: f32| ((x - base_x as f32) * TILE, (z - base_z as f32) * TILE);
        for seg in outlines {
            let from = scene(seg.x0, seg.z0);
            let to = scene(seg.x1, seg.z1);
            if self.within(from.0, from.1, MESH_RADIUS) || self.within(to.0, to.1, MESH_RADIUS) {
                self.drape(from, to, OUTLINE);
            }
        }
    }

    /// Wall slabs: footprint edge, top edge and the end verticals.
    pub(super) fn walls(&mut self) {
        let input = self.input;
        for wall in &input.shapes.walls {
            if self.within(wall.from.0, wall.from.1, LOC_RADIUS) {
                self.wall(wall);
            }
        }
    }

    fn wall(&mut self, wall: &WallSeg) {
        let low_from = self.on_plane(wall.upper, wall.from.0, wall.from.1);
        let low_to = self.on_plane(wall.upper, wall.to.0, wall.to.1);
        if self.dots_tall(low_from, wall.height) < MIN_DOTS {
            return;
        }
        self.line(low_from, low_to, WALL);
        self.line(low_from.up(wall.height), low_to.up(wall.height), WALL);
        self.line(low_from, low_from.up(wall.height), WALL);
        self.line(low_to, low_to.up(wall.height), WALL);
    }

    /// Scenery: the cache model of a near loc, else a hull box near the
    /// player, a tick far from it.
    pub(super) fn hulls(&mut self) {
        let input = self.input;
        let models = self.models;
        for (index, hull) in input.shapes.hulls.iter().enumerate() {
            if !self.within(hull.x, hull.z, LOC_RADIUS) {
                continue;
            }
            if let Some(placed) = models.loc(index) {
                if self.wire(placed, SCENERY) {
                    continue;
                }
            }
            self.hull(hull);
        }
    }

    fn hull(&mut self, hull: &HullBox) {
        let centre = self.on_plane(hull.upper, hull.x, hull.z);
        if self.dots_tall(centre, hull.height) < MIN_DOTS {
            return;
        }
        if !self.within(hull.x, hull.z, BOX_RADIUS) {
            self.line(centre, centre.up(hull.height * TICK_SHARE), HULL);
            return;
        }
        let corner = |sx: f32, sz: f32| {
            self.on_plane(
                hull.upper,
                hull.x + sx * hull.half_x,
                hull.z + sz * hull.half_z,
            )
        };
        let low = [
            corner(-1.0, -1.0),
            corner(1.0, -1.0),
            corner(1.0, 1.0),
            corner(-1.0, 1.0),
        ];
        for k in 0..4 {
            let (a, b) = (low[k], low[(k + 1) % 4]);
            self.line(a, b, HULL);
            self.line(a.up(hull.height), b.up(hull.height), HULL);
            self.line(a, a.up(hull.height), HULL);
        }
    }
}

/// The zone line (a multiple of 8 world tiles) is brighter than the mesh.
fn zone_energy(world_tile: i32) -> f32 {
    if world_tile.rem_euclid(ZONE) == 0 {
        ZONE_EDGE
    } else {
        TERRAIN
    }
}
