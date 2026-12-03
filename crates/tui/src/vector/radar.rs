//! WalkTo vector radar: a PPI scope over collision outlines, route and actors.
//!
//! The scope runs a long-persistence phosphor ([`RADAR_TAU`]). Terrain is
//! always traced faintly so the map stays legible; the rotating sweep
//! re-excites terrain and actors it passes to echo brightness, and they fade
//! behind it. The graticule, route and self blip are redrawn every frame.
//!
//! Geometry is a pure [`draw_radar`] over [`Beam`] so tests can paint a fixed
//! frame. Outline extraction is cached on [`OutlineCache`] and rebuilt only
//! when the view key (centre, zoom, level, pane size, world grid) changes.

use std::time::Instant;

use api::snapshot::{LocalPlayerView, NpcView, PlayerView, WorldTile};
use nav_planner::paint::collision_at;
use nav_planner::router::{Leg, Route};
use nav_planner::world::NavWorld;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;

use crate::map::{DEFAULT_CENTRE, ZOOMS};
use crate::vector::phosphor::{Beam, Phosphor};
use crate::vector::widget::VectorWidget;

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

/// One unit edge on the tile-corner lattice.
#[derive(Clone, Copy)]
struct LatticeEdge {
    x0: i32,
    z0: i32,
    x1: i32,
    z1: i32,
    wall: bool,
}

impl LatticeEdge {
    fn new(mut x0: i32, mut z0: i32, mut x1: i32, mut z1: i32, wall: bool) -> Self {
        if (x0, z0) > (x1, z1) {
            std::mem::swap(&mut x0, &mut x1);
            std::mem::swap(&mut z0, &mut z1);
        }
        Self {
            x0,
            z0,
            x1,
            z1,
            wall,
        }
    }
}

/// Reusable rebuild scratch. Capacity is retained across cache misses.
#[derive(Default)]
struct OutlineScratch {
    unit: Vec<LatticeEdge>,
    labels: Vec<u32>,
    sizes: Vec<u32>,
    queue: Vec<usize>,
    verts: Vec<(i32, i32)>,
    ends: Vec<(u32, u32)>,
    inc: Vec<(u32, u32)>,
    deg: Vec<u32>,
    off: Vec<u32>,
    used: Vec<bool>,
    chain: Vec<(f32, f32)>,
    path: Vec<(f32, f32)>,
    keep: Vec<bool>,
    stack: Vec<(usize, usize)>,
}

/// Cached simplified outline contours for the current view.
#[derive(Default)]
pub struct OutlineCache {
    key: Option<OutlineKey>,
    segments: Vec<WorldSeg>,
    scratch: OutlineScratch,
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
        self.scratch.rebuild(
            &world.collision,
            centre,
            key.zoom as usize,
            cols,
            rows,
            &mut self.segments,
        );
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
        let dt = match self.last_draw.replace(now) {
            Some(prev) => now.saturating_duration_since(prev).as_secs_f32(),
            None => 0.0,
        };
        let t0 = *self.epoch.get_or_insert(now);
        let turn = (now.saturating_duration_since(t0).as_secs_f32() / SWEEP_PERIOD_SECS).fract();
        let to = turn * TAU;
        let from = self.sweep_to.replace(to).unwrap_or(to);
        let sweep = SweepArc {
            from,
            span: if dt >= SWEEP_PERIOD_SECS {
                TAU
            } else {
                (to - from).rem_euclid(TAU)
            },
        };
        let phosphor = self.phosphor.get_or_insert_with(|| {
            let mut p = Phosphor::new();
            p.tau = RADAR_TAU;
            p
        });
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
    let mut leg = 0;
    if let Some(here) = here {
        while leg < route.legs.len() {
            let done = match &route.legs[leg] {
                Leg::Walk { tiles } => tiles.last().is_some_and(|last| *last == here),
                Leg::Transport { edge } => edge.to == here,
                Leg::Operate { .. } => false,
            };
            if !done {
                break;
            }
            leg += 1;
        }
    }
    for (i, l) in route.legs.iter().enumerate().skip(leg) {
        match l {
            Leg::Walk { tiles } => {
                let tiles: &[WorldTile] = if i == leg {
                    if let Some(here) = here {
                        if let Some(pos) = tiles.iter().position(|t| *t == here) {
                            &tiles[pos..]
                        } else {
                            tiles
                        }
                    } else {
                        tiles
                    }
                } else {
                    tiles
                };
                for t in tiles {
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
}

fn push_unique_tile(out: &mut Vec<WorldTile>, t: WorldTile) {
    if out.last() == Some(&t) {
        return;
    }
    out.push(t);
}

fn world_to_ndc(wx: f32, wz: f32, centre: WorldTile, tiles_to_ndc: f32) -> (f32, f32) {
    let cx = centre.x as f32 + 0.5;
    let cz = centre.z as f32 + 0.5;
    ((wx - cx) / tiles_to_ndc, (wz - cz) / tiles_to_ndc)
}

/// RS yaw 0 = south (−z), 512 = west (−x), 1024 = north (+z), 1536 = east (+x).
fn yaw_dir(yaw: i32) -> (f32, f32) {
    let a = (yaw as f32) * (std::f32::consts::TAU / YAW_FULL);
    (-a.sin(), -a.cos())
}

/// How the scope shows a point this frame.
enum Echo {
    /// Past the rim: out of radar range, map context only.
    Beyond,
    /// In range, not under the sweep this frame.
    Dark,
    /// In range and the sweep crossed it this frame.
    Lit,
}

fn echo(sweep: SweepArc, origin: (f32, f32), x: f32, y: f32) -> Echo {
    let (dx, dy) = (x - origin.0, y - origin.1);
    let r = dx.hypot(dy);
    if r > RING_RADII_NDC[RING_RADII_NDC.len() - 1] {
        Echo::Beyond
    } else if r < 1.0e-4 || sweep.covers(dy.atan2(dx)) {
        Echo::Lit
    } else {
        Echo::Dark
    }
}

/// One radar frame: faint terrain, sweep echoes, route, graticule, rim and
/// self. The sweep turns about the focused bot, or the view centre when no
/// bot is in game.
pub fn draw_radar(input: &RadarInput<'_>, sweep: SweepArc, beam: &mut impl Beam) {
    let scale = input.tiles_to_ndc;
    if !scale.is_finite() || scale <= 0.0 {
        return;
    }
    let to_ndc = |wx: f32, wz: f32| world_to_ndc(wx, wz, input.centre, scale);
    // Terrain and non-local actors belong to the viewed plane. The real
    // bot tile only supplies route progress and the self marker, and only
    // while that tile is actually on the viewed plane.
    let plane = input.centre.level;
    let on_plane_here = input.here.filter(|h| h.level == plane);
    let origin = on_plane_here.map_or((0.0, 0.0), |h| to_ndc(h.x as f32 + 0.5, h.z as f32 + 0.5));

    for s in input.outlines {
        let (x0, y0) = to_ndc(s.x0, s.z0);
        let (x1, y1) = to_ndc(s.x1, s.z1);
        let brightness = match echo(sweep, origin, (x0 + x1) * 0.5, (y0 + y1) * 0.5) {
            Echo::Beyond => TERRAIN_BEYOND,
            Echo::Dark => TERRAIN_BASE,
            Echo::Lit => TERRAIN_ECHO,
        };
        beam.trace(x0, y0, x1, y1, brightness);
    }

    for w in input.route.windows(2) {
        if w[0].level != plane || w[1].level != plane {
            continue;
        }
        let (x0, y0) = to_ndc(w[0].x as f32 + 0.5, w[0].z as f32 + 0.5);
        let (x1, y1) = to_ndc(w[1].x as f32 + 0.5, w[1].z as f32 + 0.5);
        beam.trace(x0, y0, x1, y1, ROUTE_BRIGHTNESS);
    }

    if let Some(selected) = input.selection {
        if selected.level == plane {
            let (sx, sy) = to_ndc(selected.x as f32 + 0.5, selected.z as f32 + 0.5);
            let c = SELECTION_CROSS_NDC;
            beam.trace(sx - c, sy, sx + c, sy, SELECTION_ECHO);
            beam.trace(sx, sy - c, sx, sy + c, SELECTION_ECHO);
        }
    }

    for actor in input.actors {
        if actor.level != plane {
            continue;
        }
        let (ax, ay) = to_ndc(actor.x as f32 + 0.5, actor.z as f32 + 0.5);
        if !matches!(echo(sweep, origin, ax, ay), Echo::Lit) {
            continue;
        }
        match actor.kind {
            RadarKind::Npc => beam.point(ax, ay, NPC_ECHO),
            RadarKind::Player => {
                let c = PLAYER_CROSS_NDC;
                beam.trace(ax - c, ay, ax + c, ay, PLAYER_ECHO);
                beam.trace(ax, ay - c, ax, ay + c, PLAYER_ECHO);
            }
        }
    }

    // Graticule, rim and self belong to the bot's own plane. Viewing another
    // floor keeps its terrain and actors but hides the off-plane bot.
    let Some(here) = on_plane_here else {
        return;
    };
    let (ox, oy) = to_ndc(here.x as f32 + 0.5, here.z as f32 + 0.5);
    for &radius in &RING_RADII_NDC {
        trace_arc(beam, (ox, oy), radius, 0.0, TAU, RING_BRIGHTNESS);
    }
    let rim = RING_RADII_NDC[RING_RADII_NDC.len() - 1];
    trace_arc(beam, (ox, oy), rim, sweep.from, sweep.span, RIM_BRIGHTNESS);

    beam.point(ox, oy, SELF_BRIGHTNESS);
    let (hx, hy) = yaw_dir(input.here_yaw);
    beam.trace(
        ox,
        oy,
        ox + hx * SELF_TICK_NDC,
        oy + hy * SELF_TICK_NDC,
        SELF_TICK_BRIGHTNESS,
    );
}

/// Trace the arc `[from, from + span)` of a circle as chords no longer than
/// a full circle's `RING_SEGMENTS`-gon edge.
fn trace_arc(
    beam: &mut impl Beam,
    (cx, cy): (f32, f32),
    radius: f32,
    from: f32,
    span: f32,
    brightness: f32,
) {
    if !radius.is_finite() || radius <= 0.0 || span <= 0.0 {
        return;
    }
    let span = span.min(TAU);
    let steps = ((span / TAU * RING_SEGMENTS as f32).ceil() as usize).max(1);
    let step = span / steps as f32;
    let (s, c) = from.sin_cos();
    let (mut px, mut py) = (cx + c * radius, cy + s * radius);
    for i in 1..=steps {
        let (s, c) = (from + step * i as f32).sin_cos();
        let (x, y) = (cx + c * radius, cy + s * radius);
        beam.trace(px, py, x, y, brightness);
        (px, py) = (x, y);
    }
}

/// Saturating view AABB in world tiles, clipped to the collision grid.
fn extraction_aabb(
    collision: &nav_planner::collision::WorldCollision,
    centre: WorldTile,
    zoom: usize,
    cols: u16,
    rows: u16,
) -> Option<(i32, i32, i32, i32)> {
    let step = ZOOMS[zoom.min(ZOOMS.len() - 1)] as i32;
    let half_x = (i32::from(cols) * step) / 2 + 1;
    let half_z = (i32::from(rows) * step) / 2 + 1;
    let ox = collision.origin.x;
    let oz = collision.origin.z;
    // Saturating: pan accumulates freely, and the view may sit far off-grid.
    let x_lo = centre.x.saturating_sub(half_x).max(ox);
    let z_lo = centre.z.saturating_sub(half_z).max(oz);
    let x_hi = centre
        .x
        .saturating_add(half_x)
        .min(ox + collision.width as i32);
    let z_hi = centre
        .z
        .saturating_add(half_z)
        .min(oz + collision.height as i32);
    if x_lo >= x_hi || z_lo >= z_hi {
        None
    } else {
        Some((x_lo, z_lo, x_hi, z_hi))
    }
}

fn shared_edge(x: i32, z: i32, dx: i32, dz: i32) -> ((i32, i32), (i32, i32)) {
    match (dx, dz) {
        (1, 0) => ((x + 1, z), (x + 1, z + 1)),
        (-1, 0) => ((x, z), (x, z + 1)),
        (0, 1) => ((x, z + 1), (x + 1, z + 1)),
        (0, -1) => ((x, z), (x + 1, z)),
        _ => ((x, z), (x, z)),
    }
}

fn pad_index(x: i32, z: i32, px0: i32, pz0: i32, pw: usize, ph: usize) -> Option<usize> {
    let lx = x - px0;
    let lz = z - pz0;
    if lx < 0 || lz < 0 {
        return None;
    }
    let (lx, lz) = (lx as usize, lz as usize);
    if lx >= pw || lz >= ph {
        None
    } else {
        Some(lz * pw + lx)
    }
}

fn perp_dist(px: f32, pz: f32, ax: f32, az: f32, bx: f32, bz: f32) -> f32 {
    let vx = bx - ax;
    let vz = bz - az;
    let len = vx.hypot(vz);
    if len < 1.0e-6 {
        return (px - ax).hypot(pz - az);
    }
    (vx * (pz - az) - vz * (px - ax)).abs() / len
}

fn diameter(pts: &[(f32, f32)]) -> (usize, usize) {
    let mut best = -1.0f32;
    let mut ab = (0, 0);
    for i in 0..pts.len() {
        for j in i + 1..pts.len() {
            let d = (pts[j].0 - pts[i].0).hypot(pts[j].1 - pts[i].1);
            if d > best {
                best = d;
                ab = (i, j);
            }
        }
    }
    ab
}

fn fill_arc(ring: &[(f32, f32)], from: usize, to: usize, path: &mut Vec<(f32, f32)>) {
    path.clear();
    let n = ring.len();
    if n == 0 {
        return;
    }
    let mut i = from;
    loop {
        path.push(ring[i]);
        if i == to {
            break;
        }
        i += 1;
        if i == n {
            i = 0;
        }
        if path.len() > n {
            break;
        }
    }
}

fn rdp_emit(
    pts: &[(f32, f32)],
    keep: &mut Vec<bool>,
    stack: &mut Vec<(usize, usize)>,
    out: &mut Vec<WorldSeg>,
) {
    if pts.len() < 2 {
        return;
    }
    keep.clear();
    keep.resize(pts.len(), false);
    keep[0] = true;
    keep[pts.len() - 1] = true;
    stack.clear();
    stack.push((0, pts.len() - 1));
    while let Some((lo, hi)) = stack.pop() {
        if hi <= lo + 1 {
            continue;
        }
        let (ax, az) = pts[lo];
        let (bx, bz) = pts[hi];
        let mut max_d = 0.0f32;
        let mut max_i = lo;
        for (i, &(px, pz)) in pts.iter().enumerate().take(hi).skip(lo + 1) {
            let d = perp_dist(px, pz, ax, az, bx, bz);
            if d > max_d {
                max_d = d;
                max_i = i;
            }
        }
        if max_d > SIMPLIFY_TILES {
            keep[max_i] = true;
            stack.push((lo, max_i));
            stack.push((max_i, hi));
        }
    }
    let mut prev = 0;
    for i in 1..pts.len() {
        if keep[i] {
            let (x0, z0) = pts[prev];
            let (x1, z1) = pts[i];
            if (x1 - x0).hypot(z1 - z0) > 1.0e-6 {
                out.push(WorldSeg { x0, z0, x1, z1 });
            }
            prev = i;
        }
    }
}

fn simplify_chain(
    chain: &[(f32, f32)],
    closed: bool,
    path: &mut Vec<(f32, f32)>,
    keep: &mut Vec<bool>,
    stack: &mut Vec<(usize, usize)>,
    out: &mut Vec<WorldSeg>,
) {
    if chain.len() < 2 {
        return;
    }
    if closed && chain.len() >= 4 {
        let ring = &chain[..chain.len() - 1];
        if ring.len() < 3 {
            rdp_emit(chain, keep, stack, out);
            return;
        }
        let (a, b) = diameter(ring);
        fill_arc(ring, a, b, path);
        rdp_emit(path, keep, stack, out);
        fill_arc(ring, b, a, path);
        rdp_emit(path, keep, stack, out);
    } else {
        rdp_emit(chain, keep, stack, out);
    }
}

impl OutlineScratch {
    fn rebuild(
        &mut self,
        collision: &nav_planner::collision::WorldCollision,
        centre: WorldTile,
        zoom: usize,
        cols: u16,
        rows: u16,
        out: &mut Vec<WorldSeg>,
    ) {
        out.clear();
        self.extract_unit(collision, centre, zoom, cols, rows);
        self.chain_and_simplify(out);
    }

    fn large_blocked(&self, x: i32, z: i32, px0: i32, pz0: i32, pw: usize, ph: usize) -> bool {
        let Some(i) = pad_index(x, z, px0, pz0, pw, ph) else {
            return false;
        };
        let id = self.labels[i];
        id != 0 && id != u32::MAX && self.sizes[id as usize] >= MIN_BLOCKED_TILES
    }

    fn unused_edge(&self, v: usize) -> Option<usize> {
        let a = self.off[v] as usize;
        let b = self.off[v + 1] as usize;
        self.inc[a..b]
            .iter()
            .map(|&(_, ei)| ei as usize)
            .find(|&ei| !self.used[ei])
    }

    fn extract_unit(
        &mut self,
        collision: &nav_planner::collision::WorldCollision,
        centre: WorldTile,
        zoom: usize,
        cols: u16,
        rows: u16,
    ) {
        self.unit.clear();
        let Some((x_lo, z_lo, x_hi, z_hi)) = extraction_aabb(collision, centre, zoom, cols, rows)
        else {
            return;
        };
        let ox = collision.origin.x;
        let oz = collision.origin.z;
        let px0 = x_lo.saturating_sub(1).max(ox);
        let pz0 = z_lo.saturating_sub(1).max(oz);
        let px1 = x_hi.saturating_add(1).min(ox + collision.width as i32);
        let pz1 = z_hi.saturating_add(1).min(oz + collision.height as i32);
        let pw = (px1 - px0) as usize;
        let ph = (pz1 - pz0) as usize;
        let level = centre.level;

        self.labels.clear();
        self.labels.resize(pw * ph, 0);
        for z in pz0..pz1 {
            for x in px0..px1 {
                let t = WorldTile { x, z, level };
                if collision_at(collision, t).blocked {
                    if let Some(i) = pad_index(x, z, px0, pz0, pw, ph) {
                        self.labels[i] = u32::MAX;
                    }
                }
            }
        }
        self.sizes.clear();
        self.sizes.push(0);
        for start in 0..self.labels.len() {
            if self.labels[start] != u32::MAX {
                continue;
            }
            let id = self.sizes.len() as u32;
            self.sizes.push(0);
            self.queue.clear();
            self.queue.push(start);
            self.labels[start] = id;
            while let Some(cur) = self.queue.pop() {
                self.sizes[id as usize] += 1;
                let cx = px0 + (cur % pw) as i32;
                let cz = pz0 + (cur / pw) as i32;
                for &(dx, dz) in &DIR4 {
                    let Some(ni) = pad_index(cx + dx, cz + dz, px0, pz0, pw, ph) else {
                        continue;
                    };
                    if self.labels[ni] == u32::MAX {
                        self.labels[ni] = id;
                        self.queue.push(ni);
                    }
                }
            }
        }

        for z in z_lo..z_hi {
            for x in x_lo..x_hi {
                if self.large_blocked(x, z, px0, pz0, pw, ph) {
                    for &(dx, dz) in &DIR4 {
                        if !self.large_blocked(x + dx, z + dz, px0, pz0, pw, ph) {
                            let ((ax, az), (bx, bz)) = shared_edge(x, z, dx, dz);
                            self.unit.push(LatticeEdge::new(ax, az, bx, bz, false));
                        }
                    }
                }
                let t = WorldTile { x, z, level };
                let faces = collision_at(collision, t);
                if faces.n {
                    self.unit
                        .push(LatticeEdge::new(x, z + 1, x + 1, z + 1, true));
                }
                if faces.s {
                    self.unit.push(LatticeEdge::new(x, z, x + 1, z, true));
                }
                if faces.e {
                    self.unit
                        .push(LatticeEdge::new(x + 1, z, x + 1, z + 1, true));
                }
                if faces.w {
                    self.unit.push(LatticeEdge::new(x, z, x, z + 1, true));
                }
                if faces.ne || faces.sw {
                    self.unit.push(LatticeEdge::new(x, z, x + 1, z + 1, true));
                }
                if faces.nw || faces.se {
                    self.unit.push(LatticeEdge::new(x, z + 1, x + 1, z, true));
                }
            }
        }

        self.unit.sort_unstable_by_key(|e| (e.x0, e.z0, e.x1, e.z1));
        self.unit.dedup_by(|a, b| {
            let same = a.x0 == b.x0 && a.z0 == b.z0 && a.x1 == b.x1 && a.z1 == b.z1;
            if same {
                b.wall &= a.wall;
            }
            same
        });
    }

    fn chain_and_simplify(&mut self, out: &mut Vec<WorldSeg>) {
        if self.unit.is_empty() {
            return;
        }
        self.verts.clear();
        for e in &self.unit {
            self.verts.push((e.x0, e.z0));
            self.verts.push((e.x1, e.z1));
        }
        self.verts.sort_unstable();
        self.verts.dedup();

        self.ends.clear();
        for e in &self.unit {
            let a = self.verts.binary_search(&(e.x0, e.z0)).expect("interned") as u32;
            let b = self.verts.binary_search(&(e.x1, e.z1)).expect("interned") as u32;
            self.ends.push((a, b));
        }

        self.inc.clear();
        for (ei, &(a, b)) in self.ends.iter().enumerate() {
            self.inc.push((a, ei as u32));
            self.inc.push((b, ei as u32));
        }
        self.inc.sort_unstable_by_key(|p| p.0);

        self.deg.clear();
        self.deg.resize(self.verts.len(), 0);
        for &(v, _) in &self.inc {
            self.deg[v as usize] += 1;
        }

        self.off.clear();
        self.off.resize(self.verts.len() + 1, 0);
        let mut i = 0;
        for v in 0..self.verts.len() {
            self.off[v] = i as u32;
            while i < self.inc.len() && self.inc[i].0 as usize == v {
                i += 1;
            }
        }
        self.off[self.verts.len()] = self.inc.len() as u32;

        self.used.clear();
        self.used.resize(self.unit.len(), false);

        for v in 0..self.verts.len() {
            if self.deg[v] == 2 {
                continue;
            }
            while let Some(ei) = self.unused_edge(v) {
                self.walk_chain(v, ei, out);
            }
        }
        for ei in 0..self.unit.len() {
            if !self.used[ei] {
                let (a, _) = self.ends[ei];
                self.walk_chain(a as usize, ei, out);
            }
        }
    }

    fn walk_chain(&mut self, start: usize, mut ei: usize, out: &mut Vec<WorldSeg>) {
        self.chain.clear();
        let mut wall_only = true;
        let mut n_edges = 0usize;
        let mut cur = start;
        self.chain
            .push((self.verts[start].0 as f32, self.verts[start].1 as f32));
        loop {
            self.used[ei] = true;
            n_edges += 1;
            wall_only &= self.unit[ei].wall;
            let (a, b) = self.ends[ei];
            let next = if a == cur as u32 { b } else { a } as usize;
            self.chain
                .push((self.verts[next].0 as f32, self.verts[next].1 as f32));
            cur = next;
            if cur == start {
                break;
            }
            if self.deg[cur] != 2 {
                break;
            }
            match self.unused_edge(cur) {
                Some(next_ei) => ei = next_ei,
                None => break,
            }
        }
        if wall_only && n_edges < MIN_WALL_TILES {
            return;
        }
        let closed = self.chain.len() >= 4 && self.chain.first() == self.chain.last();
        let chain = std::mem::take(&mut self.chain);
        simplify_chain(
            &chain,
            closed,
            &mut self.path,
            &mut self.keep,
            &mut self.stack,
            out,
        );
        self.chain = chain;
    }
}

#[cfg(test)]
mod tests {
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    use api::snapshot::WorldTile;
    use client::dash3d::CollisionFlag;
    use nav_planner::collision::{pack_walk, WorldCollision};
    use nav_planner::router::{Leg, Route};
    use nav_planner::transport::TransportGraph;
    use nav_planner::world::NavWorld;

    use super::*;
    use crate::map::ZOOMS;
    use crate::vector::phosphor::Phosphor;
    use crate::vector::widget::{Palette, VectorWidget};

    fn wtile(x: i32, z: i32) -> WorldTile {
        WorldTile { x, z, level: 0 }
    }

    fn nav_world(
        width: usize,
        height: usize,
        blocked: &[(i32, i32)],
        walls: &[(i32, i32, u32)],
    ) -> NavWorld {
        let mut flags = vec![0u32; 4 * width * height];
        for &(x, z) in blocked {
            flags[z as usize * width + x as usize] |= CollisionFlag::WALK_SCENERY as u32;
        }
        for &(x, z, face) in walls {
            flags[z as usize * width + x as usize] |= face;
        }
        let (walk, blocked_bits) = pack_walk(&flags);
        NavWorld::from_parts(
            WorldCollision {
                origin: wtile(0, 0),
                width,
                height,
                walk,
                blocked: blocked_bits,
                flags: None,
            },
            TransportGraph::default(),
            Vec::new(),
        )
    }

    fn world_with_block() -> NavWorld {
        nav_world(9, 9, &[(4, 4), (5, 4), (4, 5), (5, 5)], &[])
    }

    fn rect_tiles(x0: i32, z0: i32, x1: i32, z1: i32) -> Vec<(i32, i32)> {
        let mut tiles = Vec::new();
        for z in z0..z1 {
            for x in x0..x1 {
                tiles.push((x, z));
            }
        }
        tiles
    }

    fn sync_outlines(world: &NavWorld, centre: WorldTile) -> OutlineCache {
        let mut cache = OutlineCache::default();
        assert!(
            cache.sync(world, centre, ZOOMS.len() - 1, 21, 21),
            "first sync rebuilds"
        );
        cache
    }

    fn norm_seg(s: WorldSeg) -> ((i32, i32), (i32, i32)) {
        let a = (s.x0.round() as i32, s.z0.round() as i32);
        let b = (s.x1.round() as i32, s.z1.round() as i32);
        if a <= b {
            (a, b)
        } else {
            (b, a)
        }
    }

    fn paint(
        input: &RadarInput<'_>,
        sweep: SweepArc,
        cols: u16,
        rows: u16,
    ) -> ratatui::buffer::Buffer {
        let mut p = Phosphor::new();
        p.bloom = false;
        p.resize(cols, rows);
        draw_radar(input, sweep, &mut p);
        let mut terminal = Terminal::new(TestBackend::new(cols, rows)).unwrap();
        terminal
            .draw(|frame| {
                frame.render_widget(
                    VectorWidget::new(&p).palette(Palette::TrueColor),
                    frame.area(),
                );
            })
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn is_braille(sym: &str) -> bool {
        sym.chars()
            .next()
            .is_some_and(|c| ('\u{2801}'..='\u{28FF}').contains(&c))
    }

    #[test]
    fn isolated_2x2_blocked_block_emits_no_segments() {
        let world = world_with_block();
        let cache = sync_outlines(&world, wtile(4, 4));
        assert!(
            cache.segments().is_empty(),
            "2×2 is below MIN_BLOCKED_TILES, got {:?}",
            cache.segments()
        );
    }

    #[test]
    fn large_blocked_rectangle_emits_four_sides() {
        let tiles = rect_tiles(4, 4, 10, 10);
        let world = nav_world(16, 16, &tiles, &[]);
        let cache = sync_outlines(&world, wtile(7, 7));
        let mut got: Vec<_> = cache.segments().iter().copied().map(norm_seg).collect();
        got.sort_unstable();
        let mut want = vec![
            ((4, 4), (10, 4)),
            ((4, 4), (4, 10)),
            ((4, 10), (10, 10)),
            ((10, 4), (10, 10)),
        ];
        want.sort_unstable();
        assert_eq!(got, want, "large rectangle must collapse to 4 sides");
    }

    #[test]
    fn blocked_staircase_simplifies_to_a_diagonal() {
        let mut tiles = Vec::new();
        for x in 0..8 {
            for z in 0..=x {
                tiles.push((2 + x, 2 + z));
            }
        }
        let steps = 8;
        let world = nav_world(16, 16, &tiles, &[]);
        let cache = sync_outlines(&world, wtile(6, 6));
        let segs = cache.segments();
        assert!(
            segs.len() < steps,
            "RDP must emit fewer strokes than staircase steps, got {}",
            segs.len()
        );
        let diag = segs.iter().find(|s| {
            let dx = (s.x1 - s.x0).abs();
            let dz = (s.z1 - s.z0).abs();
            dx > 1.0 && dz > 1.0
        });
        let diag = diag.expect("hypotenuse must become a diagonal-ish stroke");
        let ((ax, az), (bx, bz)) = norm_seg(*diag);
        assert_eq!((ax, az), (2, 2), "diagonal keeps the near endpoint");
        assert_eq!((bx, bz), (10, 10), "diagonal keeps the far endpoint");
    }

    #[test]
    fn straight_wall_run_becomes_one_segment() {
        let walls: Vec<(i32, i32, u32)> = (3..8)
            .map(|x| (x, 8, CollisionFlag::W_N as u32))
            .chain(std::iter::once((3, 3, CollisionFlag::W_N as u32)))
            .collect();
        let world = nav_world(16, 16, &[], &walls);
        let cache = sync_outlines(&world, wtile(6, 8));
        let mut got: Vec<_> = cache.segments().iter().copied().map(norm_seg).collect();
        got.sort_unstable();
        assert_eq!(
            got,
            vec![((3, 9), (8, 9))],
            "5-tile north wall merges to one segment; the isolated tile drops"
        );
    }

    #[test]
    fn blocked_block_lights_boundary_not_open_floor() {
        let tiles = rect_tiles(4, 4, 10, 10);
        let world = nav_world(16, 16, &tiles, &[]);
        let centre = wtile(4, 4);
        let cache = sync_outlines(&world, centre);
        assert_eq!(cache.segments().len(), 4, "large block contour is 4 sides");

        let buf = paint(
            &RadarInput {
                outlines: cache.segments(),
                route: &[],
                actors: &[],
                here: None,
                here_yaw: 0,
                selection: None,
                centre,
                tiles_to_ndc: tiles_to_ndc(21, 21, ZOOMS.len() - 1),
            },
            SweepArc::FULL,
            21,
            21,
        );
        assert!(
            is_braille(buf[(10, 10)].symbol()),
            "SW corner of the block sits on the view centre, boundary must light the centre cell"
        );
        assert!(
            !is_braille(buf[(0, 0)].symbol()),
            "open floor in the pane corner must stay unlit, got {:?}",
            buf[(0, 0)].symbol()
        );
        assert!(
            !is_braille(buf[(1, 1)].symbol()),
            "walkable interior away from the block must stay unlit, got {:?}",
            buf[(1, 1)].symbol()
        );
    }

    #[test]
    fn route_polyline_lights_between_tiles() {
        let centre = wtile(12, 10);
        let route = [
            wtile(8, 10),
            wtile(10, 10),
            wtile(12, 10),
            wtile(14, 10),
            wtile(16, 10),
        ];
        let buf = paint(
            &RadarInput {
                outlines: &[],
                route: &route,
                actors: &[],
                here: None,
                here_yaw: 0,
                selection: None,
                centre,
                tiles_to_ndc: tiles_to_ndc(21, 21, ZOOMS.len() - 1),
            },
            SweepArc::FULL,
            21,
            21,
        );
        let mid_row = (0..21u16)
            .filter(|&x| is_braille(buf[(x, 10)].symbol()))
            .count();
        assert!(
            mid_row >= 5,
            "horizontal route through the centre row must light a run, lit={mid_row}"
        );
        let off = (0..21u16)
            .filter(|&x| is_braille(buf[(x, 6)].symbol()))
            .count();
        assert_eq!(
            off, 0,
            "a row well north of the route must stay dark, glyphs={off}"
        );
    }

    #[test]
    fn self_blip_is_at_pane_centre_when_pan_is_zero() {
        let here = wtile(12, 10);
        assert_eq!(view_centre(Some(here), (0, 0)), here);
        let buf = paint(
            &RadarInput {
                outlines: &[],
                route: &[],
                actors: &[],
                here: Some(here),
                here_yaw: 0,
                selection: None,
                centre: here,
                tiles_to_ndc: tiles_to_ndc(21, 21, ZOOMS.len() - 1),
            },
            SweepArc::FULL,
            21,
            21,
        );
        assert!(
            is_braille(buf[(10, 10)].symbol()),
            "self at here with pan 0 must light the pane centre, got {:?}",
            buf[(10, 10)].symbol()
        );
    }

    #[test]
    fn only_actors_the_sweep_crossed_echo() {
        let here = wtile(12, 10);
        let npc = |x| RadarActor {
            x,
            z: 10,
            level: 0,
            orientation: 0,
            kind: RadarKind::Npc,
        };
        let actors = [npc(18), npc(6)];
        let input = RadarInput {
            outlines: &[],
            route: &[],
            actors: &actors,
            here: Some(here),
            here_yaw: 0,
            selection: None,
            centre: here,
            tiles_to_ndc: tiles_to_ndc(21, 21, ZOOMS.len() - 1),
        };
        // A narrow arc about due east (angle 0).
        let east = SweepArc {
            from: -0.2,
            span: 0.4,
        };
        let buf = paint(&input, east, 21, 21);
        assert!(
            is_braille(buf[(16, 10)].symbol()),
            "the swept NPC to the east must echo"
        );
        assert!(
            !is_braille(buf[(4, 10)].symbol()),
            "the NPC to the west is outside the arc, got {:?}",
            buf[(4, 10)].symbol()
        );
        let buf = paint(&input, SweepArc::FULL, 21, 21);
        assert!(is_braille(buf[(4, 10)].symbol()), "a full turn echoes both");
    }

    #[test]
    fn outline_cache_rebuilds_only_when_the_view_key_changes() {
        let world = world_with_block();
        let mut cache = OutlineCache::default();
        let a = wtile(4, 4);
        assert!(cache.sync(&world, a, 3, 21, 21));
        let n = cache.segments().len();
        assert!(!cache.sync(&world, a, 3, 21, 21), "unchanged view is a hit");
        assert_eq!(cache.segments().len(), n);
        assert!(
            cache.sync(&world, wtile(5, 4), 3, 21, 21),
            "centre change misses"
        );
        assert!(
            cache.sync(&world, wtile(5, 4), 2, 21, 21),
            "zoom change misses"
        );
        assert!(
            cache.sync(&world, wtile(5, 4), 2, 22, 21),
            "pane size change misses"
        );
        assert!(!cache.sync(&world, wtile(5, 4), 2, 22, 21));
        let reloaded = world_with_block();
        assert!(
            cache.sync(&reloaded, wtile(5, 4), 2, 22, 21),
            "a reloaded nav world with the same bounds misses"
        );
    }

    #[test]
    fn sweep_arc_wraps_through_east() {
        let arc = SweepArc {
            from: TAU - 0.1,
            span: 0.3,
        };
        assert!(arc.covers(TAU - 0.05), "just before the wrap");
        assert!(arc.covers(0.1), "just after the wrap");
        assert!(arc.covers(-0.05), "atan2's negative angles");
        assert!(!arc.covers(0.25), "past the arc");
        assert!(!arc.covers(std::f32::consts::PI), "opposite side");
        assert!(SweepArc::FULL.covers(std::f32::consts::PI));
    }

    #[test]
    fn fill_remaining_route_drops_consumed_walk_tiles() {
        let route = Route {
            legs: vec![Leg::Walk {
                tiles: vec![wtile(0, 0), wtile(1, 0), wtile(2, 0), wtile(3, 0)],
            }],
            dest: wtile(3, 0),
            ticks: 1.5,
        };
        let mut out = Vec::new();
        fill_remaining_route(&mut out, &route, Some(wtile(1, 0)));
        assert_eq!(out, vec![wtile(1, 0), wtile(2, 0), wtile(3, 0)]);
        let cap = out.capacity();
        fill_remaining_route(&mut out, &route, Some(wtile(2, 0)));
        assert_eq!(out, vec![wtile(2, 0), wtile(3, 0)]);
        assert_eq!(out.capacity(), cap, "clear+push retains capacity");
    }

    #[derive(Default)]
    struct Rec {
        traces: Vec<(f32, f32, f32, f32)>,
        points: Vec<(f32, f32)>,
    }

    impl Beam for Rec {
        fn segment(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, _brightness: f32) {
            self.traces.push((x0, y0, x1, y1));
        }

        fn trace(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, _brightness: f32) {
            self.traces.push((x0, y0, x1, y1));
        }

        fn point(&mut self, x: f32, y: f32, _brightness: f32) {
            self.points.push((x, y));
        }
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1.0e-4
    }

    fn at(rec: &Rec, x: f32, y: f32) -> bool {
        rec.traces
            .iter()
            .any(|&(x0, y0, x1, y1)| (near(x0, x) && near(y0, y)) || (near(x1, x) && near(y1, y)))
    }

    fn point_at(rec: &Rec, x: f32, y: f32) -> bool {
        rec.points
            .iter()
            .any(|&(px, py)| near(px, x) && near(py, y))
    }

    #[test]
    fn route_actors_and_selection_stay_on_the_selected_plane() {
        let centre = WorldTile {
            x: 10,
            z: 10,
            level: 1,
        };
        let route = [
            WorldTile {
                x: 8,
                z: 10,
                level: 1,
            },
            WorldTile {
                x: 10,
                z: 10,
                level: 1,
            },
            WorldTile {
                x: 12,
                z: 10,
                level: 0,
            },
        ];
        let actors = [
            RadarActor {
                x: 12,
                z: 10,
                level: 0,
                orientation: 0,
                kind: RadarKind::Npc,
            },
            RadarActor {
                x: 8,
                z: 10,
                level: 1,
                orientation: 0,
                kind: RadarKind::Npc,
            },
        ];
        let mut input = RadarInput {
            outlines: &[],
            route: &route,
            actors: &actors,
            here: Some(centre),
            here_yaw: 0,
            selection: Some(WorldTile {
                x: 6,
                z: 10,
                level: 1,
            }),
            centre,
            tiles_to_ndc: 10.0,
        };
        let mut rec = Rec::default();
        draw_radar(&input, SweepArc::FULL, &mut rec);

        let (rx0, ry0) = world_to_ndc(8.5, 10.5, centre, 10.0);
        let (rx1, ry1) = world_to_ndc(10.5, 10.5, centre, 10.0);
        assert!(
            rec.traces.iter().any(|&(x0, y0, x1, y1)| {
                near(x0, rx0) && near(y0, ry0) && near(x1, rx1) && near(y1, ry1)
            }),
            "the on-plane route segment must draw"
        );
        let (off_x, off_y) = world_to_ndc(12.5, 10.5, centre, 10.0);
        assert!(!at(&rec, off_x, off_y), "off-plane route must not draw");
        assert!(
            !point_at(&rec, off_x, off_y),
            "off-plane actor must not draw"
        );
        let (actor_x, actor_y) = world_to_ndc(8.5, 10.5, centre, 10.0);
        assert!(point_at(&rec, actor_x, actor_y), "on-plane actor must draw");
        let (sel_x, sel_y) = world_to_ndc(6.5, 10.5, centre, 10.0);
        let c = SELECTION_CROSS_NDC;
        assert!(
            at(&rec, sel_x + c, sel_y) && at(&rec, sel_x, sel_y + c),
            "on-plane selection must draw"
        );

        input.selection = Some(WorldTile {
            x: 6,
            z: 10,
            level: 0,
        });
        let mut other = Rec::default();
        draw_radar(&input, SweepArc::FULL, &mut other);
        assert!(
            !at(&other, sel_x + c, sel_y) && !at(&other, sel_x, sel_y + c),
            "an off-plane selection must not draw"
        );
    }

    #[test]
    fn off_plane_bot_hides_self_but_keeps_viewed_plane_actors() {
        let centre = WorldTile {
            x: 10,
            z: 10,
            level: 1,
        };
        let here = WorldTile {
            x: 10,
            z: 10,
            level: 0,
        };
        let actors = [RadarActor {
            x: 8,
            z: 10,
            level: 1,
            orientation: 0,
            kind: RadarKind::Npc,
        }];
        let input = RadarInput {
            outlines: &[],
            route: &[],
            actors: &actors,
            here: Some(here),
            here_yaw: 0,
            selection: None,
            centre,
            tiles_to_ndc: 10.0,
        };
        let mut rec = Rec::default();
        draw_radar(&input, SweepArc::FULL, &mut rec);

        let (self_x, self_y) = world_to_ndc(10.5, 10.5, centre, 10.0);
        assert!(
            !point_at(&rec, self_x, self_y),
            "an off-plane bot must not paint the self marker"
        );
        let (actor_x, actor_y) = world_to_ndc(8.5, 10.5, centre, 10.0);
        assert!(
            point_at(&rec, actor_x, actor_y),
            "actors on the viewed plane must still draw"
        );
    }
}
