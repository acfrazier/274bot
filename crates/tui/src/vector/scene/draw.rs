//! One frame of the 3D scene as beam strokes: a pure function of the scene
//! input, the camera and the pane's dot grid, so a test can paint a fixed
//! frame.
//!
//! Brightness is the hierarchy (one colour ramp, no fills): terrain is
//! faintest, then ground outlines, scenery hulls and walls, then actors and
//! items, with the local player, projectiles and the armed route brightest.
//! A hard cap on strokes drops layers from the bottom of that order first.
//!
//! A beam that keeps a depth per dot (see [`super::depth`]) first gets the
//! frame's occluders, so lines behind walls, blocking scenery and hills are
//! hidden (or dotted, with x-ray on).

use api::snapshot::WorldTile;

use crate::vector::phosphor::{Beam, Hidden};
use crate::vector::radar::WorldSeg;

use super::camera::Angles;
use super::ground::Ground;
use super::input::SceneInput;
use super::models::{ModelSet, WireScratch, MODEL_BUDGET};
use super::project::{orbit_eye, stroke, Projector, Pt, TILE};

/// Strokes a frame may spend, highest layers first.
pub const SEGMENT_CAP: usize = 6000;
/// Terrain mesh spacing in tiles, and the one a narrow pane uses.
const MESH_STRIDE: i32 = 2;
const MESH_STRIDE_SMALL: i32 = 4;
/// A pane narrower than this many dots gets the coarse mesh and a closer
/// camera.
pub const SMALL_DOTS: usize = 120;
/// How closer a small pane follows.
pub const SMALL_ZOOM: f32 = 1.5;
/// Tiles from the player the terrain mesh and the outlines reach.
pub const MESH_RADIUS: i32 = 36;
/// Tiles from the player walls and scenery are drawn within.
pub const LOC_RADIUS: i32 = 30;
/// A stroke energy per layer.
pub const TERRAIN: f32 = 0.14;
pub const ZONE_EDGE: f32 = 0.24;
pub const OUTLINE: f32 = 0.34;
pub const HULL: f32 = 0.5;
pub const WALL: f32 = 0.62;
pub const ITEM: f32 = 1.1;
pub const PAWN: f32 = 1.0;
pub const LOCAL: f32 = 1.7;
pub const SHOT: f32 = 2.4;
pub const ROUTE: f32 = 2.2;
/// A scenery model's stroke energy.
pub const SCENERY: f32 = 0.7;
/// Features projected under this many dots tall are not stroked.
pub const MIN_DOTS: f32 = 3.0;

/// What one frame draws, borrowed.
pub struct SceneFrame<'a> {
    pub input: &'a SceneInput,
    /// Collision outlines around the player, world tile corners.
    pub outlines: &'a [WorldSeg],
    /// The armed route's remaining tiles.
    pub route: &'a [WorldTile],
    /// The local player's (eased) scene position, on the ground.
    pub focus: Pt,
    pub angles: Angles,
    pub zoom: f32,
    /// The pane's dot grid: width and height.
    pub dots: (usize, usize),
    /// The cache-model wireframes this frame draws from.
    pub models: &'a ModelSet,
    /// The point the camera orbits instead of the player, while it follows
    /// another entity.
    pub look: Option<Pt>,
}

impl SceneFrame<'_> {
    /// The dot grid's width over its height.
    fn aspect(&self) -> f32 {
        self.dots.0 as f32 / self.dots.1.max(1) as f32
    }

    /// Whether the pane is small: coarse mesh, closer camera.
    pub fn small(&self) -> bool {
        self.dots.0 < SMALL_DOTS
    }

    /// The camera: the orbit target 50 units above the player's ground.
    pub fn projector(&self) -> Projector {
        let zoom = if self.small() {
            self.zoom * SMALL_ZOOM
        } else {
            self.zoom
        };
        let target = self.look.unwrap_or(self.focus).up(50.0);
        let eye = orbit_eye(target, self.angles.yaw, self.angles.pitch, zoom);
        Projector::new(eye, self.angles.yaw, self.angles.pitch, self.aspect())
    }
}

/// The stroke context of one frame.
pub(super) struct Painter<'a, B: Beam> {
    pub(super) beam: &'a mut B,
    pub(super) proj: Projector,
    pub(super) ground: Ground<'a>,
    pub(super) input: &'a SceneInput,
    pub(super) focus: Pt,
    /// Strokes left in the frame's cap.
    pub(super) budget: usize,
    /// Dots to one NDC unit, both ways: the beam maps NDC uniformly, fitted
    /// to the shorter side of the dot grid, so a pane taller than it is wide
    /// has fewer dots to the unit than its height suggests.
    pub(super) scale: f32,
    pub(super) stride: i32,
    pub(super) models: &'a ModelSet,
    pub(super) scratch: &'a mut WireScratch,
    /// Strokes left for cache models.
    pub(super) budget_models: usize,
    /// What a stroke a nearer surface covers does.
    pub(super) hidden: Hidden,
    /// Occluder polygons left in the frame's cap.
    pub(super) occluders_left: usize,
}

impl<'a, B: Beam> Painter<'a, B> {
    pub(super) fn new(
        frame: &SceneFrame<'a>,
        beam: &'a mut B,
        scratch: &'a mut WireScratch,
    ) -> Self {
        let input = frame.input;
        let (width, height) = frame.dots;
        let proj = frame.projector();
        scratch.picks.begin(proj, frame.dots);
        Self {
            beam,
            proj,
            ground: Ground::of(&input.heights, &input.heights_above, &input.link_below),
            input,
            focus: frame.focus,
            budget: SEGMENT_CAP,
            scale: (width.min(height).saturating_sub(1)) as f32 * 0.5,
            stride: if frame.small() {
                MESH_STRIDE_SMALL
            } else {
                MESH_STRIDE
            },
            models: frame.models,
            scratch,
            budget_models: MODEL_BUDGET,
            hidden: Hidden::Drop,
            occluders_left: super::occluders::OCCLUDER_CAP,
        }
    }

    /// One stroke, if the frame's cap allows.
    pub(super) fn line(&mut self, a: Pt, b: Pt, energy: f32) {
        if self.budget == 0 {
            return;
        }
        self.budget -= 1;
        stroke(self.beam, &self.proj, (a, b), energy, self.hidden);
    }

    /// The ground at scene position `(x, z)`.
    pub(super) fn on_ground(&self, x: f32, z: f32) -> Pt {
        Pt::new(x, self.ground.height(x, z), z)
    }

    /// The ground at `(x, z)` of the bot's plane, or of the plane above for
    /// an `upper` loc. The top plane has no plane above: such a loc stands
    /// on the bot's ground.
    pub(super) fn on_plane(&self, upper: bool, x: f32, z: f32) -> Pt {
        let height = upper
            .then(|| self.ground.height_above(x, z))
            .flatten()
            .unwrap_or_else(|| self.ground.height(x, z));
        Pt::new(x, height, z)
    }

    /// Whether `(x, z)` is within `tiles` tiles of the player.
    pub(super) fn within(&self, x: f32, z: f32, tiles: i32) -> bool {
        let reach = tiles as f32 * TILE;
        (x - self.focus.x).hypot(z - self.focus.z) <= reach
    }

    /// How many dots tall `height` units standing at `foot` look.
    pub(super) fn dots_tall(&self, foot: Pt, height: f32) -> f32 {
        let (Some(low), Some(high)) = (self.proj.project(foot), self.proj.project(foot.up(height)))
        else {
            return 0.0;
        };
        (high.y - low.y).abs() * self.scale
    }

    /// A line on the ground between two scene positions, bent to the
    /// terrain: long runs are cut into pieces of at most a tile and a half.
    pub(super) fn drape(&mut self, from: (f32, f32), to: (f32, f32), energy: f32) {
        let length = (to.0 - from.0).hypot(to.1 - from.1);
        let pieces = (length / (TILE * 1.5)).ceil().max(1.0) as usize;
        let at = |k: usize| {
            let t = k as f32 / pieces as f32;
            (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t)
        };
        let mut last = self.on_ground(from.0, from.1);
        for k in 1..=pieces {
            let (x, z) = at(k);
            let next = self.on_ground(x, z);
            self.line(last, next, energy);
            last = next;
        }
    }
}

/// Stroke one frame into `beam`.
pub fn draw_scene(frame: &SceneFrame<'_>, beam: &mut impl Beam) {
    draw_scene_with(frame, beam, &mut WireScratch::default());
}

/// [`draw_scene`] with the working buffers for placing models kept by the
/// caller from frame to frame.
pub fn draw_scene_with(frame: &SceneFrame<'_>, beam: &mut impl Beam, scratch: &mut WireScratch) {
    let mut painter = Painter::new(frame, beam, scratch);
    painter.occluders();
    painter.route(frame.route);
    painter.shots();
    painter.pawns(frame);
    painter.pick_locs();
    painter.items();
    painter.walls();
    painter.hulls();
    painter.outlines(frame.outlines);
    painter.terrain();
}
