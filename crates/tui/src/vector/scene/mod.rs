//! The live 3D vector viewport, stage 1: the focused bot's scene, projected
//! by the TUI itself from the snapshot the core already publishes and drawn
//! as phosphor braille. No renderer, no raster, no GPU.
//!
//! The camera is the client's (see [`camera`]); the frame rate is governed
//! (see [`governor`]); the projection scene is demanded from the core only
//! while the pane is on screen (the core's scene demand gate). Stage 2 adds
//! depth-only hidden-line removal with an x-ray toggle (see [`depth`]),
//! wireframes of the cache models for near NPCs and scenery (see
//! [`models`]), and locs on the plane above the bot's.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use api::snapshot::{GameSnapshot, WorldTile};
use nav_planner::router::Route;
use nav_planner::world::NavWorld;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;

use super::phosphor::{Phosphor, TAU_MIN};
use super::radar::{fill_remaining_route, OutlineCache};
use super::ramp::Ramp;
use super::widget::{Glyphs, VectorWidget};
use depth::{DepthGrid, Occluding};
use frontend_core::OpRef;
use models::{ModelFeed, ModelSet, WireScratch};

mod actors;
pub mod book;
pub mod camera;
pub mod depth;
mod draw;
pub mod governor;
mod ground;
mod hud;
pub mod input;
mod layers;
mod locs;
pub mod models;
mod occluders;
pub mod pick;
mod project;
pub mod svg;

pub use camera::{Angles, CameraSync};
pub use draw::{draw_scene, draw_scene_with, SceneFrame};
pub use governor::FrameGovernor;
pub use ground::Ground;
pub use hud::{draw_rose, draw_text, HudText, Marks};
pub use input::SceneInput;
pub use pick::{CellRect, Target};
pub use project::{Pt, TILE};

/// The scene's phosphor persistence: short, so only what moves leaves a
/// trail. While the camera turns it is the engine's minimum.
pub const SCENE_TAU: f32 = 0.05;
/// The collision outlines are extracted at one tile to a cell, over a
/// square of this many cells.
const OUTLINE_ZOOM: usize = 3;
const OUTLINE_CELLS: u16 = 72;
/// Time constant of the follow ease, in seconds, and the distance (tiles)
/// past which the view jumps instead (a teleport).
const FOCUS_TAU: f32 = 0.2;
const FOCUS_JUMP_TILES: f32 = 4.0;
/// The look-at is back on the player within this many scene units.
const LOOK_SETTLED: f32 = 4.0;
/// How far above its feet the name tag is anchored.
const TAG_HEIGHT: f32 = 230.0;

/// What the pointer is doing in the viewport, for the reticles and the HUD.
#[derive(Default)]
pub struct Pointer<'a> {
    pub hover: Option<Target>,
    pub selected: Option<Target>,
    /// The hover's first menu row, as the client says it.
    pub line: &'a str,
    /// `Some(false)` WATCH, `Some(true)` CONTROL; `None` shows neither.
    pub control: Option<bool>,
}

/// What a paint needs of the app besides the snapshot copy.
pub struct SceneView<'a> {
    /// The nav world whose collision the outlines come from.
    pub world: Option<&'a NavWorld>,
    pub route: Option<&'a Route>,
    pub ramp: Ramp,
    /// Where cache-model wireframes come from; `None` draws the stage 1
    /// pawns and hull boxes only.
    pub models: Option<ModelFeed<'a>>,
    pub pointer: Pointer<'a>,
}

/// A pointer mark on the scope: the corners of a box, or one cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reticle {
    Frame(CellRect),
    Mark(i32, i32),
}

/// The viewport's retained state. The phosphor is allocated on the first
/// paint.
#[derive(Default)]
pub struct SceneState {
    pub input: SceneInput,
    pub camera: CameraSync,
    pub governor: FrameGovernor,
    phosphor: Option<Phosphor>,
    depth: Option<DepthGrid>,
    /// Draw what a nearer surface hides dotted instead of dropping it.
    xray: bool,
    /// The glyphs the cells are drawn with.
    pub glyphs: Glyphs,
    models: ModelSet,
    wire_scratch: WireScratch,
    outlines: OutlineCache,
    route: Vec<WorldTile>,
    /// The eased scene position the camera and the local pawn follow.
    focus: Option<(f32, f32)>,
    /// The plane and scene base of the last stroke; a change clears.
    scene_key: Option<(i32, (i32, i32))>,
    last_angles: Angles,
    last_stroke: Option<Instant>,
    marks: Marks,
    /// The HUD's mode line and its other formatted rows, rewritten in place
    /// each paint.
    hud_text: [String; 2],
    /// The pane the last draw gave the viewport; empty while it is hidden.
    pub(crate) area: Rect,
    /// A fresh frame was painted and not yet timed.
    timing: bool,
    /// Where a left drag in the pane last was.
    pub(crate) drag: Option<(u16, u16)>,
    /// The press that began the drag turned the view (it was not a click).
    pub(crate) dragged: bool,
    /// The entity the camera follows instead of the player.
    follow: Option<OpRef>,
    /// The eased scene position the camera looks at while following.
    look: Option<(f32, f32)>,
}

impl SceneState {
    /// Take the snapshot's scene and the client's camera.
    pub fn absorb(&mut self, snapshot: &GameSnapshot, now: Instant) {
        self.input.copy_from(snapshot);
        if self.input.ready {
            self.camera.observe(self.input.camera, now);
        } else {
            self.models.forget_ids();
        }
    }

    /// Drop the scene and every buffer (the viewport is hidden or no bot is
    /// shown); a hidden viewport holds nothing. The camera's zoom and the
    /// governor's rate stay.
    pub fn release(&mut self) {
        if self.phosphor.is_none() && !self.input.ready {
            return;
        }
        self.input.release();
        self.phosphor = None;
        self.depth = None;
        self.models = ModelSet::default();
        self.wire_scratch = WireScratch::default();
        self.outlines = OutlineCache::default();
        self.route = Vec::new();
        self.focus = None;
        self.follow = None;
        self.look = None;
        self.scene_key = None;
        self.last_stroke = None;
        self.marks = Marks::default();
        self.hud_text = Default::default();
    }

    /// Whether the scope's buffers exist (the first visible paint made
    /// them; a hidden viewport holds none).
    pub fn allocated(&self) -> bool {
        self.phosphor.is_some()
    }

    /// Time one fresh frame's draw and flush for the governor.
    pub fn frame_done(&mut self, cost: Duration) {
        if std::mem::take(&mut self.timing) {
            self.governor.record(cost);
        }
    }

    /// Show what a nearer surface hides (`x`), dotted; or hide it.
    pub fn toggle_xray(&mut self) {
        self.xray = !self.xray;
    }

    pub fn xray(&self) -> bool {
        self.xray
    }

    /// The viewport's mode line, into `out`.
    fn write_mode_label(&self, out: &mut String) {
        let camera = if self.camera.follows() {
            "follow"
        } else {
            "orbit"
        };
        let xray = if self.xray { "on" } else { "off" };
        let _ = write!(
            out,
            "3D · {camera} · zoom {:.1}× · x-ray {xray}",
            self.camera.zoom()
        );
    }

    /// Paint the scene into `area`: a fresh frame when the governor says
    /// one is due, the last frame again otherwise; then the text.
    pub fn paint(&mut self, buf: &mut Buffer, area: Rect, mut view: SceneView<'_>) {
        let mut phosphor = self.phosphor.take().unwrap_or_else(scene_phosphor);
        phosphor.resize(area.width, area.height);
        let mut depth = self.depth.take().unwrap_or_default();
        depth.resize_to(&phosphor);
        let now = Instant::now();
        if self.governor.due(now) {
            self.stroke(&mut phosphor, &mut depth, &mut view, now);
            self.governor.painted(now);
            self.timing = true;
        }
        VectorWidget::new(&phosphor)
            .ramp(view.ramp)
            .glyphs(self.glyphs)
            .render(area, buf);
        let [mut mode, mut line] = std::mem::take(&mut self.hud_text);
        mode.clear();
        self.write_mode_label(&mut mode);
        let text = HudText {
            mode: &mode,
            vitals: self.input.vitals,
            tile: self.input.here,
            fps: self.governor.rate(),
            name: &self.input.name,
            hover: view.pointer.line,
            control: view.pointer.control,
        };
        draw_text(buf, area, &text, self.marks, &mut line);
        self.hud_text = [mode, line];
        self.draw_reticles(buf, area, &view.pointer);
        self.phosphor = Some(phosphor);
        self.depth = Some(depth);
    }

    /// One fresh frame into `phosphor`.
    fn stroke(
        &mut self,
        phosphor: &mut Phosphor,
        depth: &mut DepthGrid,
        view: &mut SceneView<'_>,
        now: Instant,
    ) {
        let dt = self.tick(now);
        self.clear_on_new_scene(phosphor);
        let angles = self.camera.angles();
        let turning = angles != std::mem::replace(&mut self.last_angles, angles);
        phosphor.tau = if turning || !self.camera.follows() {
            TAU_MIN
        } else {
            SCENE_TAU
        };
        phosphor.decay(dt);
        self.advance(dt, view, now);
        let dots = (phosphor.dot_width(), phosphor.dot_height());
        depth.clear();
        let mut beam = Occluding {
            phosphor,
            depth,
            xray: self.xray,
        };
        let (frame, scratch) = self.frame_parts(dots, view.world.is_some());
        draw_scene_with(&frame, &mut beam, scratch);
        let rose = marks(&frame, phosphor);
        self.marks = rose;
    }

    /// The seconds since the last fresh frame.
    fn tick(&mut self, now: Instant) -> f32 {
        self.last_stroke.replace(now).map_or(0.0, |last| {
            now.saturating_duration_since(last).as_secs_f32()
        })
    }

    /// Whether a new plane or scene base snapped the view.
    fn new_scene(&mut self) -> bool {
        let key = (self.input.level, self.input.base);
        let fresh = self.scene_key.replace(key) != Some(key);
        if fresh {
            self.focus = None;
            self.look = None;
        }
        fresh
    }

    /// A new plane or scene base clears the old strokes and snaps the view.
    fn clear_on_new_scene(&mut self, phosphor: &mut Phosphor) {
        if self.new_scene() {
            phosphor.clear();
        }
    }

    /// Ease the follow, refresh the overlays and place the models a fresh
    /// frame draws.
    fn advance(&mut self, dt: f32, view: &mut SceneView<'_>, now: Instant) {
        self.ease_focus(dt);
        self.sync_overlays(view);
        let focus = self.focus_point();
        match view.models.as_mut() {
            Some(feed) => self.models.resolve(&self.input, focus, feed, now),
            None => self.models.clear(),
        }
    }

    /// The frame over a `dots` grid, with the scratch the strokes record
    /// their picking shapes into.
    fn frame_parts(
        &mut self,
        dots: (usize, usize),
        world: bool,
    ) -> (SceneFrame<'_>, &mut WireScratch) {
        let (angles, focus, look) = (self.camera.angles(), self.focus_point(), self.look_point());
        let frame = SceneFrame {
            input: &self.input,
            outlines: if world { self.outlines.segments() } else { &[] },
            route: &self.route,
            focus,
            angles,
            zoom: self.camera.zoom(),
            dots,
            models: &self.models,
            look,
        };
        (frame, &mut self.wire_scratch)
    }

    /// Ease the followed point towards the player's tile centre, and the
    /// camera's look-at towards the entity it follows (or back to the
    /// player).
    fn ease_focus(&mut self, dt: f32) {
        let Some(here) = self.input.here else {
            return;
        };
        let own = input::tile_centre(self.input.base, here.x, here.z);
        self.focus = Some(eased(self.focus, own, dt));
        let following = self.follow.and_then(|target| self.point_of(target));
        if following.is_none() {
            self.follow = None;
        }
        self.look = match (following, self.look) {
            (Some(goal), look) => Some(eased(look.or(self.focus), goal, dt)),
            (None, Some(look)) => {
                let back = eased(Some(look), own, dt);
                ((back.0 - own.0).hypot(back.1 - own.1) > LOOK_SETTLED).then_some(back)
            }
            (None, None) => None,
        };
    }

    /// Where `target` stands in the scene, if it is still on the plane.
    fn point_of(&self, target: OpRef) -> Option<(f32, f32)> {
        let input = &self.input;
        let (kind, index) = match target {
            OpRef::Npc { index, .. } => (input::PawnKind::Npc, index),
            OpRef::Player { index } => (input::PawnKind::Player, index),
            OpRef::Loc { x, z, .. } | OpRef::GroundItem { x, z, .. } => {
                return input
                    .book
                    .entry(target)
                    .filter(|entry| entry.tile.level == input.level)
                    .map(|_| input::tile_centre(input.base, x, z));
            }
        };
        input
            .pawns
            .iter()
            .find(|pawn| pawn.kind == kind && pawn.index as i32 == index)
            .map(|pawn| (pawn.x, pawn.z))
    }

    /// The camera follows `target` (`None`: the player again).
    pub fn follow(&mut self, target: Option<OpRef>) {
        self.follow = target;
    }

    pub fn following(&self) -> Option<OpRef> {
        self.follow
    }

    /// The point the camera looks at while it follows another entity.
    fn look_point(&self) -> Option<Pt> {
        let (x, z) = self.look?;
        let ground = Ground::of(
            &self.input.heights,
            &self.input.heights_above,
            &self.input.link_below,
        );
        Some(Pt::new(x, ground.height(x, z), z))
    }

    /// What is under cell `(col, row)` of the scope (relative to its
    /// corner), nearest-first by kind: entities, then the ground tile.
    pub fn pick(&self, col: u16, row: u16) -> Vec<Target> {
        let mut hits: Vec<Target> = self
            .wire_scratch
            .picks
            .entities_at(col, row)
            .into_iter()
            .map(Target::Entity)
            .collect();
        hits.extend(self.ground_tile(col, row).map(Target::Tile));
        hits
    }

    /// The ground tile the ray through the cell reaches.
    fn ground_tile(&self, col: u16, row: u16) -> Option<WorldTile> {
        let input = &self.input;
        if !input.ready {
            return None;
        }
        let ground = Ground::of(&input.heights, &input.heights_above, &input.link_below);
        let (x, z) = self.wire_scratch.picks.ground_at(col, row, ground)?;
        Some(WorldTile {
            x: input.base.0 + (x / TILE).floor() as i32,
            z: input.base.1 + (z / TILE).floor() as i32,
            level: input.level,
        })
    }

    /// The entities drawn this frame, nearest the player first.
    pub fn nearest_first(&self) -> Vec<OpRef> {
        self.wire_scratch
            .picks
            .nearest_first(self.focus.unwrap_or_default())
    }

    /// The mark for `target` on the scope, if it is on screen.
    pub fn reticle(&self, target: Target) -> Option<Reticle> {
        match target {
            Target::Entity(entity) => self.wire_scratch.picks.cells_of(entity).map(Reticle::Frame),
            Target::Tile(tile) => {
                let input = &self.input;
                let ground = Ground::of(&input.heights, &input.heights_above, &input.link_below);
                let (x, z) = input::tile_centre(input.base, tile.x, tile.z);
                let at = Pt::new(x, ground.height(x, z), z);
                let (col, row) = self.wire_scratch.picks.cell_of_point(at)?;
                Some(Reticle::Mark(col, row))
            }
        }
    }

    /// Draw the selected target's mark, then the hovered one's.
    fn draw_reticles(&self, buf: &mut Buffer, area: Rect, pointer: &Pointer<'_>) {
        let ascii = self.glyphs == Glyphs::Ascii;
        let marks = [
            (pointer.selected, hud::selected_style()),
            (pointer.hover, hud::accent()),
        ];
        for (target, style) in marks {
            if let Some(reticle) = target.and_then(|target| self.reticle(target)) {
                hud::draw_reticle(buf, area, reticle, ascii, style);
            }
        }
    }

    /// The followed point on the ground.
    fn focus_point(&self) -> Pt {
        let input = &self.input;
        let ground = Ground::of(&input.heights, &input.heights_above, &input.link_below);
        let (x, z) = self.focus.unwrap_or_default();
        Pt::new(x, ground.height(x, z), z)
    }

    /// The outlines and the remaining route round the player.
    fn sync_overlays(&mut self, view: &SceneView<'_>) {
        let here = self.input.here;
        self.route.clear();
        if let Some(route) = view.route {
            fill_remaining_route(&mut self.route, route, here);
        }
        if let (Some(world), Some(here)) = (view.world, here) {
            self.outlines
                .sync(world, here, OUTLINE_ZOOM, OUTLINE_CELLS, OUTLINE_CELLS);
        }
    }
}

/// `current` moved towards `goal` by the follow ease; a first sample or a
/// jump past [`FOCUS_JUMP_TILES`] snaps.
fn eased(current: Option<(f32, f32)>, goal: (f32, f32), dt: f32) -> (f32, f32) {
    match current {
        Some((cx, cz)) if (goal.0 - cx).hypot(goal.1 - cz) <= FOCUS_JUMP_TILES * TILE => {
            let alpha = 1.0 - (-dt / FOCUS_TAU).exp();
            (cx + (goal.0 - cx) * alpha, cz + (goal.1 - cz) * alpha)
        }
        _ => goal,
    }
}

fn scene_phosphor() -> Phosphor {
    let mut phosphor = Phosphor::new();
    phosphor.tau = SCENE_TAU;
    phosphor
}

/// The compass rose's cells and where the player's name tag goes.
fn marks(frame: &SceneFrame<'_>, phosphor: &mut Phosphor) -> Marks {
    let projector = frame.projector();
    let north = draw_rose(phosphor, projector.compass(0.0, 1.0));
    let tag = projector.project(frame.focus.up(TAG_HEIGHT)).map(|ndc| {
        let (x, y) = phosphor.ndc_to_dot(ndc.x, ndc.y);
        ((x / 2.0).floor() as i32, (y / 4.0).floor() as i32)
    });
    let size = (phosphor.cols(), phosphor.rows());
    let name =
        tag.and_then(|(col, row)| hud::name_cell(col, row, frame.input.name.chars().count(), size));
    Marks { north, name }
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;
