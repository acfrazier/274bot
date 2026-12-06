use crate::vector::phosphor::Beam;

use super::{
    RadarInput, RadarKind, SweepArc, WorldTile, NPC_ECHO, PLAYER_CROSS_NDC, PLAYER_ECHO,
    RIM_BRIGHTNESS, RING_BRIGHTNESS, RING_RADII_NDC, RING_SEGMENTS, ROUTE_BRIGHTNESS,
    SELECTION_CROSS_NDC, SELECTION_ECHO, SELF_BRIGHTNESS, SELF_TICK_BRIGHTNESS, SELF_TICK_NDC, TAU,
    TERRAIN_BASE, TERRAIN_BEYOND, TERRAIN_ECHO, YAW_FULL,
};

/// How the scope shows a point this frame.
enum Echo {
    /// Past the rim: out of radar range, map context only.
    Beyond,
    /// In range, not under the sweep this frame.
    Dark,
    /// In range and the sweep crossed it this frame.
    Lit,
}

/// The sweep and the rotation centre for one frame.
struct EchoField {
    sweep: SweepArc,
    origin: (f32, f32),
}

impl EchoField {
    fn new(sweep: SweepArc, origin: (f32, f32)) -> Self {
        Self { sweep, origin }
    }

    fn echo(&self, x: f32, y: f32) -> Echo {
        let (dx, dy) = (x - self.origin.0, y - self.origin.1);
        let r = dx.hypot(dy);
        if r > RING_RADII_NDC[RING_RADII_NDC.len() - 1] {
            Echo::Beyond
        } else if r < 1.0e-4 || self.sweep.covers(dy.atan2(dx)) {
            Echo::Lit
        } else {
            Echo::Dark
        }
    }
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

fn tile_ndc(tile: WorldTile, input: &RadarInput<'_>) -> (f32, f32) {
    world_to_ndc(
        tile.x as f32 + 0.5,
        tile.z as f32 + 0.5,
        input.centre,
        input.tiles_to_ndc,
    )
}

/// One traced arc of a circle, bundled so [`trace_arc`] stays within its
/// positional-argument budget.
#[derive(Clone, Copy)]
struct TracedArc {
    centre: (f32, f32),
    radius: f32,
    from: f32,
    span: f32,
    brightness: f32,
}

/// Trace the arc `[from, from + span)` of a circle as chords no longer than
/// a full circle's `RING_SEGMENTS`-gon edge.
fn trace_arc(beam: &mut impl Beam, arc: TracedArc) {
    if !arc.radius.is_finite() || arc.radius <= 0.0 || arc.span <= 0.0 {
        return;
    }
    let (cx, cy) = arc.centre;
    let span = arc.span.min(TAU);
    let steps = ((span / TAU * RING_SEGMENTS as f32).ceil() as usize).max(1);
    let step = span / steps as f32;
    let (s, c) = arc.from.sin_cos();
    let (mut px, mut py) = (cx + c * arc.radius, cy + s * arc.radius);
    for i in 1..=steps {
        let (s, c) = (arc.from + step * i as f32).sin_cos();
        let (x, y) = (cx + c * arc.radius, cy + s * arc.radius);
        beam.trace(px, py, x, y, arc.brightness);
        (px, py) = (x, y);
    }
}

fn draw_outlines(input: &RadarInput<'_>, field: &EchoField, beam: &mut impl Beam) {
    for s in input.outlines {
        let (x0, y0) = world_to_ndc(s.x0, s.z0, input.centre, input.tiles_to_ndc);
        let (x1, y1) = world_to_ndc(s.x1, s.z1, input.centre, input.tiles_to_ndc);
        let brightness = match field.echo((x0 + x1) * 0.5, (y0 + y1) * 0.5) {
            Echo::Beyond => TERRAIN_BEYOND,
            Echo::Dark => TERRAIN_BASE,
            Echo::Lit => TERRAIN_ECHO,
        };
        beam.trace(x0, y0, x1, y1, brightness);
    }
}

fn draw_route(input: &RadarInput<'_>, plane: i32, beam: &mut impl Beam) {
    for w in input.route.windows(2) {
        if w[0].level != plane || w[1].level != plane {
            continue;
        }
        let (x0, y0) = tile_ndc(w[0], input);
        let (x1, y1) = tile_ndc(w[1], input);
        beam.trace(x0, y0, x1, y1, ROUTE_BRIGHTNESS);
    }
}

fn draw_selection(input: &RadarInput<'_>, plane: i32, beam: &mut impl Beam) {
    let Some(selected) = input.selection else {
        return;
    };
    if selected.level != plane {
        return;
    }
    let (sx, sy) = tile_ndc(selected, input);
    let c = SELECTION_CROSS_NDC;
    beam.trace(sx - c, sy, sx + c, sy, SELECTION_ECHO);
    beam.trace(sx, sy - c, sx, sy + c, SELECTION_ECHO);
}

fn draw_actors(input: &RadarInput<'_>, plane: i32, field: &EchoField, beam: &mut impl Beam) {
    for actor in input.actors {
        if actor.level != plane {
            continue;
        }
        let (ax, ay) = world_to_ndc(
            actor.x as f32 + 0.5,
            actor.z as f32 + 0.5,
            input.centre,
            input.tiles_to_ndc,
        );
        if !matches!(field.echo(ax, ay), Echo::Lit) {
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
}

fn draw_self_and_graticule(
    input: &RadarInput<'_>,
    here: WorldTile,
    sweep: SweepArc,
    beam: &mut impl Beam,
) {
    let (ox, oy) = tile_ndc(here, input);
    for &radius in &RING_RADII_NDC {
        let arc = TracedArc {
            centre: (ox, oy),
            radius,
            from: 0.0,
            span: TAU,
            brightness: RING_BRIGHTNESS,
        };
        trace_arc(beam, arc);
    }
    let rim = RING_RADII_NDC[RING_RADII_NDC.len() - 1];
    let sweep_arc = TracedArc {
        centre: (ox, oy),
        radius: rim,
        from: sweep.from,
        span: sweep.span,
        brightness: RIM_BRIGHTNESS,
    };
    trace_arc(beam, sweep_arc);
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

/// One radar frame: faint terrain, sweep echoes, route, graticule, rim and
/// self. The sweep turns about the focused bot, or the view centre when no
/// bot is in game.
pub fn draw_radar(input: &RadarInput<'_>, sweep: SweepArc, beam: &mut impl Beam) {
    let scale = input.tiles_to_ndc;
    if !scale.is_finite() || scale <= 0.0 {
        return;
    }
    let plane = input.centre.level;
    let on_plane_here = input.here.filter(|h| h.level == plane);
    let origin = on_plane_here.map_or((0.0, 0.0), |h| tile_ndc(h, input));
    let field = EchoField::new(sweep, origin);
    draw_outlines(input, &field, beam);
    draw_route(input, plane, beam);
    draw_selection(input, plane, beam);
    draw_actors(input, plane, &field, beam);
    if let Some(here) = on_plane_here {
        draw_self_and_graticule(input, here, sweep, beam);
    }
}
