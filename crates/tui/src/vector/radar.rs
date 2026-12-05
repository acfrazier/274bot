//! WalkTo vector radar: a PPI scope over collision outlines, route and actors.
//!
//! The scope runs a long-persistence phosphor ([`RADAR_TAU`]). Terrain is
//! always traced faintly so the map stays legible; the rotating sweep
//! re-excites terrain and actors it passes to echo brightness, and they fade
//! behind it. The graticule, route and self blip are redrawn every frame.
//!
//! Geometry is a pure [`draw_radar`] over a beam so tests can paint a fixed
//! frame. Outline extraction is cached on [`OutlineCache`] and rebuilt only
//! when the view key (centre, zoom, level, pane size, world grid) changes.

use std::time::Instant;

use api::snapshot::{LocalPlayerView, NpcView, PlayerView, WorldTile};
use nav_planner::router::{Leg, Route};
use nav_planner::world::NavWorld;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;

use crate::map::{DEFAULT_CENTRE, ZOOMS};
use crate::vector::phosphor::Phosphor;
use crate::vector::widget::VectorWidget;

mod draw;
mod extract;

pub use draw::draw_radar;

/// Radar phosphor persistence (seconds): long, like a P7 PPI tube, so echoes
/// linger for most of a sweep.
pub const RADAR_TAU: f32 = 1.2;
/// Terrain between sweeps: a faint steady trace.
pub const TERRAIN_BASE: f32 = 0.2;
/// Terrain as the sweep passes; it decays back towards the base.
pub const TERRAIN_ECHO: f32 = 0.9;
/// Terrain past the rim, out of radar range: map context only.
pub const TERRAIN_BEYOND: f32 = 0.1;
/// Remaining walk polyline.
pub const ROUTE_BRIGHTNESS: f32 = 1.3;
/// Focused bot blip.
pub const SELF_BRIGHTNESS: f32 = 2.2;
/// Heading tick from the self blip.
pub const SELF_TICK_BRIGHTNESS: f32 = 1.4;
/// Heading tick length in NDC.
pub const SELF_TICK_NDC: f32 = 0.07;
/// NPC echo.
pub const NPC_ECHO: f32 = 1.8;
/// Other-player echo (drawn as a small cross).
pub const PLAYER_ECHO: f32 = 2.0;
/// Half-size of the player cross in NDC.
pub const PLAYER_CROSS_NDC: f32 = 0.035;
/// Pending WalkTo selection cross.
pub const SELECTION_ECHO: f32 = 1.8;
/// Half-size of the selection cross in NDC.
pub const SELECTION_CROSS_NDC: f32 = 0.05;
/// Full rotation period of the sweep, seconds.
pub const SWEEP_PERIOD_SECS: f32 = 3.0;
/// The sweep's leading edge on the outer ring; its fading arc is the sweep.
pub const RIM_BRIGHTNESS: f32 = 1.6;
/// Range-ring graticule.
pub const RING_BRIGHTNESS: f32 = 0.25;
/// Circle approximation for each range ring.
pub const RING_SEGMENTS: usize = 48;
/// Range-ring radii in NDC; the last is the rim the sweep runs along.
pub const RING_RADII_NDC: [f32; 2] = [0.45, 0.9];
/// 11-bit RS yaw full circle (0 south, 512 west, 1024 north, 1536 east).
pub const YAW_FULL: f32 = 2048.0;

/// Drop 4-connected blocked components smaller than this (trees, rocks).
const MIN_BLOCKED_TILES: u32 = 6;
/// Drop wall-only chains shorter than this many unit edges (isolated fences).
const MIN_WALL_TILES: usize = 2;
/// Ramer–Douglas–Peucker epsilon in tiles; staircases collapse to diagonals.
const SIMPLIFY_TILES: f32 = 0.75;

const TAU: f32 = std::f32::consts::TAU;
const DIR4: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

/// The angle the sweep covered since the last frame: `[from, from + span)`,
/// counter-clockwise from east, `span` in `0..=TAU`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SweepArc {
    pub from: f32,
    pub span: f32,
}

impl SweepArc {
    /// Every direction at once (a long stall, or a still test frame).
    pub const FULL: SweepArc = SweepArc {
        from: 0.0,
        span: TAU,
    };

    fn covers(self, angle: f32) -> bool {
        self.span >= TAU || (angle - self.from).rem_euclid(TAU) < self.span
    }
}

/// One cached outline stroke in world-tile corner coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldSeg {
    pub x0: f32,
    pub z0: f32,
    pub x1: f32,
    pub z1: f32,
}

/// NPC vs other-player blip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadarKind {
    Npc,
    Player,
}

/// Compact actor sample copied out of the snapshot on each pump.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RadarActor {
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub orientation: i32,
    pub kind: RadarKind,
}

/// Borrowed scene for a deterministic radar frame.
pub struct RadarInput<'a> {
    pub outlines: &'a [WorldSeg],
    pub route: &'a [WorldTile],
    pub actors: &'a [RadarActor],
    pub here: Option<WorldTile>,
    pub here_yaw: i32,
    /// Pending WalkTo selection, drawn only on its own plane.
    pub selection: Option<WorldTile>,
    pub centre: WorldTile,
    /// World tiles from view centre to NDC ±1 on the shorter pane axis.
    pub tiles_to_ndc: f32,
}

/// View key for the outline cache. Rebuild when any field changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OutlineKey {
    /// Address of the `NavWorld`: a reloaded nav pack is a new world even
    /// when its grid bounds match.
    world: usize,
    origin_x: i32,
    origin_z: i32,
    origin_level: i32,
    width: u32,
    height: u32,
    cx: i32,
    cz: i32,
    level: i32,
    zoom: u8,
    cols: u16,
    rows: u16,
}

/// View parameters for one outline rebuild.
struct ExtractView {
    centre: WorldTile,
    zoom: usize,
    cols: u16,
    rows: u16,
}

/// Cached simplified outline contours for the current view.
#[derive(Default)]
pub struct OutlineCache {
    key: Option<OutlineKey>,
    segments: Vec<WorldSeg>,
    scratch: extract::OutlineScratch,
}

impl OutlineCache {
    /// Merged world-space outline segments for the last synced view.
    pub fn segments(&self) -> &[WorldSeg] {
        &self.segments
    }

    /// Rebuild outline geometry when the view key changed. Returns whether
    /// [`Self::segments`] was rewritten.
    pub fn sync(
        &mut self,
        world: &NavWorld,
        centre: WorldTile,
        zoom: usize,
        cols: u16,
        rows: u16,
    ) -> bool {
        let key = OutlineKey {
            world: std::ptr::from_ref(world) as usize,
            origin_x: world.collision.origin.x,
            origin_z: world.collision.origin.z,
            origin_level: world.collision.origin.level,
            width: world.collision.width as u32,
            height: world.collision.height as u32,
            cx: centre.x,
            cz: centre.z,
            level: centre.level,
            zoom: zoom.min(ZOOMS.len() - 1) as u8,
            cols,
            rows,
        };
        if self.key.as_ref() == Some(&key) {
            return false;
        }
        let view = ExtractView {
            centre,
            zoom: key.zoom as usize,
            cols,
            rows,
        };
        self.scratch
            .rebuild(&world.collision, &view, &mut self.segments);
        self.key = Some(key);
        true
    }
}

/// Per-session radar buffers. The phosphor is allocated on first paint.
#[derive(Default)]
pub struct RadarState {
    pub phosphor: Option<Phosphor>,
    pub outlines: OutlineCache,
    pub route: Vec<WorldTile>,
    pub actors: Vec<RadarActor>,
    pub here_yaw: i32,
    /// Last drawable scope rectangle, in terminal cells. Empty when the
    /// radar is hidden or has no collision world.
    pub(crate) scope: Rect,
    /// Viewed plane of the last paint; a change clears old-floor strokes.
    plane: Option<i32>,
    last_draw: Option<Instant>,
    epoch: Option<Instant>,
    /// Sweep angle at the last paint; the next frame sweeps on from here.
    sweep_to: Option<f32>,
}

/// View parameters for [`RadarState::paint`].
pub struct RadarView<'a> {
    pub here: Option<WorldTile>,
    pub route: Option<&'a Route>,
    pub centre: WorldTile,
    pub zoom: usize,
    pub selection: Option<WorldTile>,
}

fn radar_phosphor() -> Phosphor {
    let mut p = Phosphor::new();
    p.tau = RADAR_TAU;
    p
}

impl RadarState {
    /// Drop the actor list (no focused snapshot / no focused slot).
    pub fn clear_actors(&mut self) {
        self.actors.clear();
    }

    /// `clear` + `push` the same-plane actors; retains capacity after warm-up.
    pub fn copy_actors(
        &mut self,
        npcs: &[NpcView],
        players: &[PlayerView],
        local: Option<&LocalPlayerView>,
        level: Option<i32>,
    ) {
        self.actors.clear();
        let Some(level) = level else {
            return;
        };
        if let Some(local) = local {
            self.here_yaw = local.player.actor.orientation;
        }
        for npc in npcs {
            if npc.tile.level == level {
                self.actors.push(RadarActor {
                    x: npc.tile.x,
                    z: npc.tile.z,
                    level: npc.tile.level,
                    orientation: npc.orientation,
                    kind: RadarKind::Npc,
                });
            }
        }
        for player in players {
            if player.actor.tile.level == level {
                self.actors.push(RadarActor {
                    x: player.actor.tile.x,
                    z: player.actor.tile.z,
                    level: player.actor.tile.level,
                    orientation: player.actor.orientation,
                    kind: RadarKind::Player,
                });
            }
        }
    }

    /// Decay, stroke, bloom, and paint the radar into `area`.
    pub fn paint(&mut self, buf: &mut Buffer, area: Rect, world: &NavWorld, view: RadarView<'_>) {
        if area.width == 0 || area.height == 0 {
            self.scope = Rect::default();
            return;
        }
        self.scope = area;
        let plane = view.centre.level;
        if self.plane != Some(plane) {
            self.plane = Some(plane);
            if let Some(phosphor) = &mut self.phosphor {
                phosphor.clear();
            }
        }
        self.outlines
            .sync(world, view.centre, view.zoom, area.width, area.height);
        self.route.clear();
        if let Some(route) = view.route {
            fill_remaining_route(&mut self.route, route, view.here);
        }
        let now = Instant::now();
        let dt = self.frame_dt(now);
        let sweep = self.sweep(now, dt);
        let phosphor = self.phosphor.get_or_insert_with(radar_phosphor);
        phosphor.resize(area.width, area.height);
        phosphor.decay(dt);
        draw_radar(
            &RadarInput {
                outlines: self.outlines.segments(),
                route: &self.route,
                actors: &self.actors,
                here: view.here,
                here_yaw: self.here_yaw,
                selection: view.selection,
                centre: view.centre,
                tiles_to_ndc: tiles_to_ndc(area.width, area.height, view.zoom),
            },
            sweep,
            phosphor,
        );
        phosphor.refresh_bloom();
        VectorWidget::new(phosphor).render(area, buf);
    }

    fn frame_dt(&mut self, now: Instant) -> f32 {
        match self.last_draw.replace(now) {
            Some(prev) => now.saturating_duration_since(prev).as_secs_f32(),
            None => 0.0,
        }
    }

    fn sweep(&mut self, now: Instant, dt: f32) -> SweepArc {
        let t0 = *self.epoch.get_or_insert(now);
        let turn = (now.saturating_duration_since(t0).as_secs_f32() / SWEEP_PERIOD_SECS).fract();
        let to = turn * TAU;
        let from = self.sweep_to.replace(to).unwrap_or(to);
        let span = if dt >= SWEEP_PERIOD_SECS {
            TAU
        } else {
            (to - from).rem_euclid(TAU)
        };
        SweepArc { from, span }
    }
}

/// Map view centre: player tile (or Lumbridge default) plus pan.
pub fn view_centre(here: Option<WorldTile>, pan: (i32, i32)) -> WorldTile {
    let (bx, bz, level) = match here {
        Some(h) => (h.x, h.z, h.level),
        None => (DEFAULT_CENTRE.0, DEFAULT_CENTRE.1, 0),
    };
    WorldTile {
        x: bx.saturating_add(pan.0),
        z: bz.saturating_add(pan.1),
        level,
    }
}

/// Tiles from the view centre to NDC ±1, matching [`ZOOMS`] tiles/cell on
/// the shorter pane axis so a world square stays square in dots.
pub fn tiles_to_ndc(cols: u16, rows: u16, zoom: usize) -> f32 {
    let step = ZOOMS[zoom.min(ZOOMS.len() - 1)] as f32;
    let short = u16::min(cols, rows) as f32;
    (short * step * 0.5).max(0.5)
}

/// Remaining route tiles into `out` (`clear` + `push`, capacity retained).
pub fn fill_remaining_route(out: &mut Vec<WorldTile>, route: &Route, here: Option<WorldTile>) {
    out.clear();
    let start = first_open_leg(route, here);
    for (i, leg) in route.legs.iter().enumerate().skip(start) {
        push_leg_tiles(out, i, start, leg, here);
    }
}

/// Index of the first leg that is not already complete at `here`.
fn first_open_leg(route: &Route, here: Option<WorldTile>) -> usize {
    let Some(here) = here else {
        return 0;
    };
    let mut leg = 0;
    while leg < route.legs.len() && leg_done(&route.legs[leg], here) {
        leg += 1;
    }
    leg
}

fn leg_done(leg: &Leg, here: WorldTile) -> bool {
    match leg {
        Leg::Walk { tiles } => tiles.last().is_some_and(|last| *last == here),
        Leg::Transport { edge } => edge.to == here,
        Leg::Operate { .. } => false,
    }
}

fn push_leg_tiles(
    out: &mut Vec<WorldTile>,
    i: usize,
    start: usize,
    leg: &Leg,
    here: Option<WorldTile>,
) {
    match leg {
        Leg::Walk { tiles } => {
            for t in walk_tiles(tiles, i, start, here) {
                push_unique_tile(out, *t);
            }
        }
        Leg::Transport { edge } => {
            push_unique_tile(out, edge.at);
            push_unique_tile(out, edge.to);
        }
        Leg::Operate { action } => push_unique_tile(out, action.stand),
    }
}

/// The walk slice of leg `i` to emit: from `here` when that is the first open
/// leg and `here` lies on it, else the whole leg.
fn walk_tiles(
    tiles: &[WorldTile],
    i: usize,
    start: usize,
    here: Option<WorldTile>,
) -> &[WorldTile] {
    if i != start {
        return tiles;
    }
    let Some(here) = here else {
        return tiles;
    };
    match tiles.iter().position(|t| *t == here) {
        Some(pos) => &tiles[pos..],
        None => tiles,
    }
}

fn push_unique_tile(out: &mut Vec<WorldTile>, t: WorldTile) {
    if out.last() == Some(&t) {
        return;
    }
    out.push(t);
}
