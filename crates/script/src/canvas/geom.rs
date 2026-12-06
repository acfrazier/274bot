//! Path segments, clip snapshots, gradient paint and style enums.

/// Max `save()` depth per onPaint call.
pub const MAX_SAVE_DEPTH: usize = 16;
/// Max path segments copied into one fill/stroke/clip op.
pub const MAX_PATH_SEGS_PER_OP: usize = 256;
/// Max path segments copied into recorded ops for one frame.
pub const MAX_PATH_SEGS_PER_FRAME: usize = 2048;
/// Max live gradient handles per onPaint call.
pub const MAX_GRADIENTS: usize = 32;
/// Max color stops on one gradient handle / snapshot.
pub const MAX_GRADIENT_STOPS: usize = 16;
/// Max intersecting clip paths snapshotted onto one draw.
pub const MAX_CLIP_PATHS: usize = 8;
/// Max accepted `lineWidth` (assignment above this fails the frame).
pub const MAX_LINE_WIDTH: f32 = 256.0;
/// Max accepted `shadowBlur` (assignment above this fails the frame).
pub const MAX_SHADOW_BLUR: f32 = 32.0;

/// One path command. Coordinates are applet-space `f32` (finite at record).
#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize, serde::Serialize)]
pub enum PathSeg {
    MoveTo {
        x: f32,
        y: f32,
    },
    LineTo {
        x: f32,
        y: f32,
    },
    QuadTo {
        cx: f32,
        cy: f32,
        x: f32,
        y: f32,
    },
    CubicTo {
        c1x: f32,
        c1y: f32,
        c2x: f32,
        c2y: f32,
        x: f32,
        y: f32,
    },
    Close,
}

impl Eq for PathSeg {}

/// One clip path in a per-draw intersection list.
#[derive(Debug, Clone, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct ClipPath {
    pub segs: Vec<PathSeg>,
}

impl Eq for ClipPath {}

/// The clip stack a draw is recorded under. Every draw of one clip epoch
/// shares it, so a draw clones a handle and never the paths. A new list is
/// built only when `clip()` pushes or `restore()` rewinds.
#[derive(Clone, Default)]
pub struct ClipSet(std::sync::Arc<Vec<ClipPath>>);

impl std::fmt::Debug for ClipSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl ClipSet {
    /// The stack with `path` pushed: a fresh list, so draws already recorded
    /// keep the clip they were drawn under.
    pub fn with_pushed(&self, path: ClipPath) -> Self {
        let mut next = self.0.as_ref().clone();
        next.push(path);
        Self(std::sync::Arc::new(next))
    }
}

impl std::ops::Deref for ClipSet {
    type Target = [ClipPath];

    fn deref(&self) -> &[ClipPath] {
        &self.0
    }
}

impl From<Vec<ClipPath>> for ClipSet {
    fn from(paths: Vec<ClipPath>) -> Self {
        Self(std::sync::Arc::new(paths))
    }
}

impl PartialEq for ClipSet {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Eq for ClipSet {}

impl serde::Serialize for ClipSet {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for ClipSet {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let paths = Vec::<ClipPath>::deserialize(deserializer)?;
        Ok(Self::from(paths))
    }
}

/// Gradient color stop. `offset` is in `[0, 1]`; `color` is `0xRRGGBBAA`.
#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct GradStop {
    pub offset: f32,
    pub color: u32,
}

impl Eq for GradStop {}

/// Snapshotted fill that is not the op's solid `color` field.
#[derive(Debug, Clone, PartialEq, Default, serde::Deserialize, serde::Serialize)]
pub enum FillPaint {
    #[default]
    Solid,
    Linear {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        stops: Vec<GradStop>,
    },
    Radial {
        x0: f32,
        y0: f32,
        r0: f32,
        x1: f32,
        y1: f32,
        r1: f32,
        stops: Vec<GradStop>,
    },
}

impl Eq for FillPaint {}

/// Drop-shadow snapshot. Alpha-0 `color` means the shadow is inactive.
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Deserialize, serde::Serialize)]
pub struct Shadow {
    pub color: u32,
    pub blur: f32,
    pub offset_x: f32,
    pub offset_y: f32,
}

impl Eq for Shadow {}

impl Shadow {
    pub fn active(self) -> bool {
        (self.color & 0xff) != 0
    }
}

/// Per-draw clip, shadow and non-solid fill. Default matches old buffers.
#[derive(Debug, Clone, PartialEq, Default, serde::Deserialize, serde::Serialize)]
pub struct DrawExtras {
    #[serde(default)]
    pub clips: ClipSet,
    #[serde(default)]
    pub shadow: Shadow,
    #[serde(default)]
    pub fill: FillPaint,
}

impl Eq for DrawExtras {}

impl DrawExtras {
    pub fn is_default(&self) -> bool {
        self.clips.is_empty() && !self.shadow.active() && matches!(self.fill, FillPaint::Solid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize, serde::Serialize)]
#[repr(u8)]
pub enum LineJoinKind {
    #[default]
    Miter = 0,
    Round = 1,
    Bevel = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize, serde::Serialize)]
#[repr(u8)]
pub enum TextAlign {
    #[default]
    Left = 0,
    Center = 1,
    Right = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize, serde::Serialize)]
#[repr(u8)]
pub enum TextBaseline {
    #[default]
    Alphabetic = 0,
    Top = 1,
    Middle = 2,
    Bottom = 3,
}

pub fn finite_f32(v: f64) -> Option<f32> {
    if v.is_finite() {
        Some(v as f32)
    } else {
        None
    }
}

#[cfg(feature = "canvas-raster")]
/// Conservative axis-aligned bounds of path points and control points.
pub fn path_bounds(segs: &[PathSeg]) -> Option<(f32, f32, f32, f32)> {
    let mut minx = f32::MAX;
    let mut miny = f32::MAX;
    let mut maxx = f32::MIN;
    let mut maxy = f32::MIN;
    let mut any = false;
    let mut include = |x: f32, y: f32| {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        any = true;
        minx = minx.min(x);
        miny = miny.min(y);
        maxx = maxx.max(x);
        maxy = maxy.max(y);
    };
    for seg in segs {
        match *seg {
            PathSeg::MoveTo { x, y } | PathSeg::LineTo { x, y } => include(x, y),
            PathSeg::QuadTo { cx, cy, x, y } => {
                include(cx, cy);
                include(x, y);
            }
            PathSeg::CubicTo {
                c1x,
                c1y,
                c2x,
                c2y,
                x,
                y,
            } => {
                include(c1x, c1y);
                include(c2x, c2y);
                include(x, y);
            }
            PathSeg::Close => {}
        }
    }
    if any {
        Some((minx, miny, maxx, maxy))
    } else {
        None
    }
}

/// Centre, radius, sweep angles and direction of one HTML `arc` call.
#[derive(Clone, Copy)]
pub struct ArcSpec {
    pub cx: f32,
    pub cy: f32,
    pub r: f32,
    pub start: f32,
    pub end: f32,
    pub ccw: bool,
}

/// Append an HTML `arc`. Sweep follows WHATWG direction and full-circle rules:
/// CW full circle iff `end − start ≥ 2π`; CCW full circle iff `start − end ≥ 2π`;
/// equal angles are a connecting segment only. Zero radius still connects.
/// Returns `false` if a segment would exceed `max_len` (path stays ≤ `max_len`).
pub fn append_arc(path: &mut Vec<PathSeg>, arc: ArcSpec, max_len: usize) -> bool {
    let ArcSpec {
        cx,
        cy,
        r,
        start,
        end,
        ccw,
    } = arc;
    if !(cx.is_finite() && cy.is_finite() && r.is_finite() && start.is_finite() && end.is_finite())
        || r < 0.0
    {
        return true;
    }
    let sx = cx + r * start.cos();
    let sy = cy + r * start.sin();
    let start_seg = if path.is_empty() {
        PathSeg::MoveTo { x: sx, y: sy }
    } else {
        PathSeg::LineTo { x: sx, y: sy }
    };
    if !push_seg(path, start_seg, max_len) {
        return false;
    }
    if r == 0.0 {
        return true;
    }
    let sweep = directed_sweep(start, end, ccw);
    if sweep == 0.0 || !sweep.is_finite() {
        return true;
    }
    append_split_cubics(path, ArcCircle { cx, cy, r }, start, sweep, max_len)
}

/// The centre and radius of one arc being split into cubic segments.
#[derive(Clone, Copy)]
struct ArcCircle {
    cx: f32,
    cy: f32,
    r: f32,
}

/// Append one segment, refusing when the path already holds `max_len` segments.
fn push_seg(path: &mut Vec<PathSeg>, seg: PathSeg, max_len: usize) -> bool {
    if path.len() >= max_len {
        return false;
    }
    path.push(seg);
    true
}

/// Split a sweep of `sweep` radians that starts at `start` into at most eight
/// cubic segments of at most 90°.
fn append_split_cubics(
    path: &mut Vec<PathSeg>,
    circle: ArcCircle,
    start: f32,
    sweep: f32,
    max_len: usize,
) -> bool {
    // Split into <=90° cubic segments. Zero sweep must not clamp to 1.
    let n = ((sweep.abs() / std::f32::consts::FRAC_PI_2 - 1e-4).ceil() as i32).clamp(1, 8);
    let step = sweep / n as f32;
    let mut a = start;
    for _ in 0..n {
        let a1 = a + step;
        if !append_arc_cubic(path, circle, a, a1, max_len) {
            return false;
        }
        a = a1;
    }
    true
}

/// HTML Canvas directed sweep. Uses f64 remainder so large finite angles stay
/// bounded (no wrap loop, no unbounded cubics).
fn directed_sweep(start: f32, end: f32, ccw: bool) -> f32 {
    let start = f64::from(start);
    let end = f64::from(end);
    // Match f32 τ so `±f32::TAU` compares and wraps exactly; remainder stays bounded.
    let tau = f64::from(std::f32::consts::TAU);
    let delta = end - start;
    if !delta.is_finite() {
        return 0.0;
    }
    if !ccw {
        if delta >= tau {
            return std::f32::consts::TAU;
        }
        delta.rem_euclid(tau) as f32
    } else if -delta >= tau {
        -std::f32::consts::TAU
    } else {
        let rem = delta.rem_euclid(tau);
        if rem == 0.0 {
            0.0
        } else {
            (rem - tau) as f32
        }
    }
}

fn append_arc_cubic(
    path: &mut Vec<PathSeg>,
    circle: ArcCircle,
    a0: f32,
    a1: f32,
    max_len: usize,
) -> bool {
    if path.len() >= max_len {
        return false;
    }
    path.push(arc_cubic_segment(circle, a0, a1));
    true
}

/// The cubic Bezier segment that approximates the arc from `a0` to `a1`.
fn arc_cubic_segment(circle: ArcCircle, a0: f32, a1: f32) -> PathSeg {
    let ArcCircle { cx, cy, r } = circle;
    let da = a1 - a0;
    // 4/3 * tan(da/4)
    let k = (4.0 / 3.0) * (da / 4.0).tan();
    let (s0, c0) = (a0.sin(), a0.cos());
    let (s1, c1) = (a1.sin(), a1.cos());
    let x0 = cx + r * c0;
    let y0 = cy + r * s0;
    let x1 = cx + r * c1;
    let y1 = cy + r * s1;
    PathSeg::CubicTo {
        c1x: x0 - k * r * s0,
        c1y: y0 + k * r * c0,
        c2x: x1 + k * r * s1,
        c2y: y1 - k * r * c1,
        x: x1,
        y: y1,
    }
}

#[cfg(feature = "canvas-raster")]
/// Start/end circles of a recorded radial fill. Copy-only grouping of the
/// six scalars already stored on `FillPaint::Radial`.
#[derive(Clone, Copy)]
pub struct RadialCircles {
    pub x0: f32,
    pub y0: f32,
    pub r0: f32,
    pub x1: f32,
    pub y1: f32,
    pub r1: f32,
}

#[cfg(feature = "canvas-raster")]
/// Two-circle conical parameter `t` for point `(px,py)`.
///
/// Circle(t) has centre `C0 + t (C1-C0)` and radius `r0 + t (r1-r0)`.
/// tiny-skia's `RadialGradient` drops the start radius; this keeps it.
pub fn conical_t(px: f32, py: f32, circles: RadialCircles) -> f32 {
    let (a, b, c) = conical_quadratic(px, py, circles);
    const EPS: f32 = 1e-6;
    if a.abs() < EPS {
        if b.abs() < EPS {
            return 0.0;
        }
        return -c / b;
    }
    let disc = b * b - 4.0 * a * c;
    if disc < 0.0 {
        return 0.0;
    }
    let s = disc.sqrt();
    let t0 = (-b - s) / (2.0 * a);
    let t1 = (-b + s) / (2.0 * a);
    pick_conical_root(circles.r0, circles.r1 - circles.r0, t0, t1)
}

/// The `(a, b, c)` coefficients of the quadratic in the conical parameter `t`.
#[cfg(feature = "canvas-raster")]
fn conical_quadratic(px: f32, py: f32, circles: RadialCircles) -> (f32, f32, f32) {
    let RadialCircles {
        x0,
        y0,
        r0,
        x1,
        y1,
        r1,
    } = circles;
    let dx = x1 - x0;
    let dy = y1 - y0;
    let dr = r1 - r0;
    let fx = px - x0;
    let fy = py - y0;
    let a = dx * dx + dy * dy - dr * dr;
    let b = -2.0 * (fx * dx + fy * dy + r0 * dr);
    let c = fx * fx + fy * fy - r0 * r0;
    (a, b, c)
}

/// The admitted root of the two conical candidates `t0` and `t1`: the one with
/// a non-negative radius, preferring the one inside `[0, 1]`.
#[cfg(feature = "canvas-raster")]
fn pick_conical_root(r0: f32, dr: f32, t0: f32, t1: f32) -> f32 {
    const EPS: f32 = 1e-6;
    let r_at = |t: f32| r0 + t * dr;
    let v0 = r_at(t0) >= -EPS;
    let v1 = r_at(t1) >= -EPS;
    match (v0, v1) {
        (true, true) => {
            let in0 = (0.0..=1.0).contains(&t0);
            let in1 = (0.0..=1.0).contains(&t1);
            if in0 && !in1 {
                t0
            } else if in1 && !in0 {
                t1
            } else if dr >= 0.0 {
                t0.max(t1)
            } else {
                t0.min(t1)
            }
        }
        (true, false) => t0,
        (false, true) => t1,
        (false, false) => 0.0,
    }
}

#[cfg(feature = "canvas-raster")]
pub fn sample_stops(stops: &[GradStop], t: f32) -> u32 {
    if stops.is_empty() {
        return 0;
    }
    let t = t.clamp(0.0, 1.0);
    let mut idx: Vec<usize> = (0..stops.len()).collect();
    idx.sort_by(|&a, &b| {
        stops[a]
            .offset
            .partial_cmp(&stops[b].offset)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let first = stops[idx[0]];
    if t <= first.offset {
        return first.color;
    }
    let last = stops[*idx.last().expect("non-empty")];
    if t >= last.offset {
        return last.color;
    }
    for w in idx.windows(2) {
        let a = stops[w[0]];
        let b = stops[w[1]];
        if t >= a.offset && t <= b.offset {
            let span = b.offset - a.offset;
            let u = if span.abs() < 1e-8 {
                0.0
            } else {
                (t - a.offset) / span
            };
            return lerp_color(a.color, b.color, u);
        }
    }
    last.color
}

#[cfg(feature = "canvas-raster")]
fn lerp_color(a: u32, b: u32, u: f32) -> u32 {
    let ua = u.clamp(0.0, 1.0);
    let ch = |shift: u32| -> u8 {
        let ca = ((a >> shift) & 0xff) as f32;
        let cb = ((b >> shift) & 0xff) as f32;
        (ca + (cb - ca) * ua).round().clamp(0.0, 255.0) as u8
    };
    (u32::from(ch(24)) << 24)
        | (u32::from(ch(16)) << 16)
        | (u32::from(ch(8)) << 8)
        | u32::from(ch(0))
}

#[cfg(feature = "canvas-raster")]
pub fn segs_to_skia(segs: &[PathSeg]) -> Option<tiny_skia::Path> {
    let mut b = tiny_skia::PathBuilder::new();
    let mut started = false;
    for seg in segs {
        match *seg {
            PathSeg::MoveTo { x, y } => {
                b.move_to(x, y);
                started = true;
            }
            PathSeg::LineTo { x, y } => {
                if started {
                    b.line_to(x, y);
                } else {
                    b.move_to(x, y);
                    started = true;
                }
            }
            PathSeg::QuadTo { cx, cy, x, y } => {
                if started {
                    b.quad_to(cx, cy, x, y);
                }
            }
            PathSeg::CubicTo {
                c1x,
                c1y,
                c2x,
                c2y,
                x,
                y,
            } => {
                if started {
                    b.cubic_to(c1x, c1y, c2x, c2y, x, y);
                }
            }
            PathSeg::Close => {
                if started {
                    b.close();
                }
            }
        }
    }
    b.finish()
}
