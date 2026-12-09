//! Phosphor intensity buffer: braille-resolution dots, exponential decay,
//! one-dot beam strokes, and an optional cell-resolution bloom.
//!
//! Coordinate space is NDC: `x ∈ [-1, 1]` left→right, `y ∈ [-1, 1]` bottom→top,
//! mapped onto a `cols×2` by `rows×4` dot grid with a **uniform** scale (fit
//! the shorter axis, centre the other) so a square in NDC is square in dots.
//! After the first `resize` to a size, a frame does no heap allocation: decay,
//! raster, and bloom reuse the same `Vec`s.
//!
//! Deposits composite by `max`, not by sum: the beam excites a dot to its
//! stroke energy and the phosphor then decays from there. A static stroke
//! redrawn every frame therefore holds exactly its nominal energy at any
//! fps/tau, a moving one is as bright as a static one at its current
//! position, and its trail decays behind it. Display knobs (dot threshold,
//! palette) live in `widget.rs`; bloom gain/cap here.
//!
//! Per-frame work bound: `O(D + L)` where `D = 8·cols·rows` dots and `L` is
//! the total stroke length in dots. Decay is one multiply+floor per dot;
//! bloom is a 3×3 box of `cols·rows` cell means; raster is a one-dot DDA
//! along each segment.

/// Default persistence time-constant (seconds). P31-green ballpark.
pub const DEFAULT_TAU: f32 = 0.08;
/// Intensities below this are snapped to 0 so a dark screen is truly empty.
pub const DECAY_FLOOR: f32 = 1.0e-4;
/// Tone-map `1 - exp(-k·I)` at display time (buffer itself is not clipped).
pub const TONE_K: f32 = 2.0;
/// Vector length (NDC) that deposits exactly its `brightness`. Shorter
/// vectors come out brighter, longer ones dimmer: a vector generator spends
/// about the same time on every vector, so the beam dwells longer per unit
/// length on short ones.
pub const REF_SEGMENT_LEN: f32 = 0.5;
/// Exponent on `REF_SEGMENT_LEN / length`. `1.0` is the physical fixed-dwell
/// rule; `0.5` keeps polylines of tiny segments from all burning white.
pub const SEGMENT_LEN_EXP: f32 = 0.5;
/// NDC length floor for the beam-energy model (avoids infinities).
pub const MIN_SEGMENT_LEN: f32 = 0.04;
/// Peak NDC wander when jitter is on.
pub const JITTER_AMP: f32 = 0.004;
/// Scale applied to the blurred cell-mean field before it becomes background.
pub const BLOOM_GAIN: f32 = 0.12;
/// Tone below this does not tint the cell background.
pub const BLOOM_BG_FLOOR: f32 = 0.04;
/// Per-channel cap on bloom background (`#031a08`). Identity cap is (255,255,255).
pub const BLOOM_BG_CAP: (u8, u8, u8) = (0x03, 0x1a, 0x08);
/// Dim-green stop on the phosphor ramp (`#0a3a12`).
pub const RAMP_DIM: (u8, u8, u8) = (0x0a, 0x3a, 0x12);
/// Mid green (`#33ff66`).
pub const RAMP_GREEN: (u8, u8, u8) = (0x33, 0xff, 0x66);
/// Hot white-green (`#d8ffe0`).
pub const RAMP_HOT: (u8, u8, u8) = (0xd8, 0xff, 0xe0);
/// Lower bound on runtime tau (`+`/`-` in the demo).
pub const TAU_MIN: f32 = 0.02;
/// Upper bound on runtime tau.
pub const TAU_MAX: f32 = 2.0;
/// Tau step for `+`/`-`.
pub const TAU_STEP: f32 = 0.02;

/// A projected point: NDC and the camera depth it was divided by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Deep {
    pub x: f32,
    pub y: f32,
    pub depth: f32,
}

/// What a beam does with a stroke that a nearer surface covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hidden {
    /// The covered dots are not drawn.
    Drop,
    /// The covered dots are drawn dim, on every other dot.
    Dotted,
}

/// Sink for deterministic scene geometry (`draw_scene(scene, t, beam)`).
pub trait Beam {
    /// Vector-generator stroke: shorter vectors burn brighter per dot.
    fn segment(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, brightness: f32);
    /// Constant-energy stroke: every dot gets `brightness`.
    fn trace(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, brightness: f32);
    fn point(&mut self, x: f32, y: f32, brightness: f32);

    /// Whether this beam keeps a depth per dot: a scene then fills its
    /// occluders before it strokes.
    fn occluding(&self) -> bool {
        false
    }
    /// A constant-energy stroke between two points with their depths. A beam
    /// without a depth grid draws it whole.
    fn trace_deep(&mut self, a: Deep, b: Deep, brightness: f32, _hidden: Hidden) {
        self.trace(a.x, a.y, b.x, b.y, brightness);
    }
    /// A point with its depth.
    fn point_deep(&mut self, at: Deep, brightness: f32, _hidden: Hidden) {
        self.point(at.x, at.y, brightness);
    }
    /// Fill the convex polygon `corners` (already clipped to the near plane)
    /// into the depth grid. Nothing is drawn.
    fn occlude(&mut self, _corners: &[Deep]) {}
}

/// Intensity buffer + bloom scratch. No terminal I/O.
pub struct Phosphor {
    cols: u16,
    rows: u16,
    dot_w: usize,
    dot_h: usize,
    /// `dot_h * dot_w` intensities. Capacity is retained across same-size
    /// `resize` and across shrinks.
    dots: Vec<f32>,
    /// Per-cell mean of the 8 dots; reused as bloom source.
    cell_mean: Vec<f32>,
    /// 3×3-blurred means, cell resolution. Read by the widget as background.
    cell_bloom: Vec<f32>,
    /// Persistence time-constant in seconds.
    pub tau: f32,
    /// Small deterministic per-segment NDC offset. Off in tests.
    pub jitter: bool,
    pub jitter_seed: u32,
    /// When set, [`Self::refresh_bloom`] fills [`Self::cell_bloom`]. Off by
    /// default: the cell-sized glow reads as raster haze, not line art.
    pub bloom: bool,
}

impl Default for Phosphor {
    fn default() -> Self {
        Self::new()
    }
}

impl Phosphor {
    pub fn new() -> Self {
        Self {
            cols: 0,
            rows: 0,
            dot_w: 0,
            dot_h: 0,
            dots: Vec::new(),
            cell_mean: Vec::new(),
            cell_bloom: Vec::new(),
            tau: DEFAULT_TAU,
            jitter: false,
            jitter_seed: 0x0274_0B07,
            bloom: false,
        }
    }

    pub fn cols(&self) -> u16 {
        self.cols
    }

    pub fn rows(&self) -> u16 {
        self.rows
    }

    pub fn dot_width(&self) -> usize {
        self.dot_w
    }

    pub fn dot_height(&self) -> usize {
        self.dot_h
    }

    pub fn intensity(&self) -> &[f32] {
        &self.dots
    }

    pub fn bloom_cells(&self) -> &[f32] {
        &self.cell_bloom
    }

    /// Reallocate only when `(cols, rows)` changes. A same-size call is a
    /// no-op (capacity and contents stay). A real resize clears the buffer.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        self.dot_w = cols as usize * 2;
        self.dot_h = rows as usize * 4;
        let dots = self.dot_w.saturating_mul(self.dot_h);
        let cells = cols as usize * rows as usize;
        self.dots.resize(dots, 0.0);
        self.dots.fill(0.0);
        self.cell_mean.resize(cells, 0.0);
        self.cell_mean.fill(0.0);
        self.cell_bloom.resize(cells, 0.0);
        self.cell_bloom.fill(0.0);
    }

    /// Drop every dot and bloom value while retaining the allocation.
    pub fn clear(&mut self) {
        self.dots.fill(0.0);
        self.cell_mean.fill(0.0);
        self.cell_bloom.fill(0.0);
    }

    /// Zero the dots of the cells in `cols` x `rows` from cell `(col, row)`,
    /// clipped to the buffer: room for text drawn over the scope.
    pub fn clear_cells(&mut self, col: u16, row: u16, cols: u16, rows: u16) {
        let x0 = usize::from(col.min(self.cols)) * 2;
        let x1 = usize::from(col.saturating_add(cols).min(self.cols)) * 2;
        let y1 = usize::from(row.saturating_add(rows).min(self.rows)) * 4;
        for y in usize::from(row.min(self.rows)) * 4..y1 {
            self.dots[y * self.dot_w + x0..y * self.dot_w + x1].fill(0.0);
        }
    }

    pub fn intensity_capacity(&self) -> usize {
        self.dots.capacity()
    }

    /// `I *= exp(-dt/tau)`, snapping values below [`DECAY_FLOOR`] to 0.
    pub fn decay(&mut self, dt_seconds: f32) {
        if !dt_seconds.is_finite() || dt_seconds <= 0.0 {
            return;
        }
        let tau = self.tau.max(TAU_MIN);
        let factor = (-dt_seconds / tau).exp();
        for i in &mut self.dots {
            let next = *i * factor;
            *i = if next < DECAY_FLOOR { 0.0 } else { next };
        }
    }

    /// Uniform NDC fit: scale = ½ min(dot_w−1, dot_h−1), origin at buffer centre.
    fn map_params(&self) -> (f32, f32, f32) {
        let dw = self.dot_w.saturating_sub(1) as f32;
        let dh = self.dot_h.saturating_sub(1) as f32;
        let scale = dw.min(dh) * 0.5;
        (dw * 0.5, dh * 0.5, scale)
    }

    /// NDC → fractional dot coordinates (y-down in the buffer, uniform scale).
    pub fn ndc_to_dot(&self, x: f32, y: f32) -> (f32, f32) {
        let (cx, cy, scale) = self.map_params();
        if scale <= 0.0 {
            return (0.0, 0.0);
        }
        (cx + x * scale, cy - y * scale)
    }

    /// Inverse of [`Self::ndc_to_dot`].
    pub fn dot_to_ndc(&self, dx: f32, dy: f32) -> (f32, f32) {
        let (cx, cy, scale) = self.map_params();
        if scale <= 0.0 {
            return (0.0, 0.0);
        }
        ((dx - cx) / scale, (cy - dy) / scale)
    }

    /// Vector-generator stroke. Per-dot energy is
    /// `brightness · (REF_SEGMENT_LEN / max(length, MIN_SEGMENT_LEN))^SEGMENT_LEN_EXP`,
    /// so short / slow beam writes are brighter per dot than long / fast ones.
    pub fn stroke(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, brightness: f32) {
        self.raster(x0, y0, x1, y1, brightness, true);
    }

    /// Constant-energy stroke: every dot gets `brightness` whatever the
    /// length, for map-like content whose brightness must not depend on how
    /// its edges happened to merge.
    pub fn trace(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, brightness: f32) {
        self.raster(x0, y0, x1, y1, brightness, false);
    }

    fn raster(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, brightness: f32, dwell: bool) {
        if self.dot_w == 0 || self.dot_h == 0 || !brightness.is_finite() {
            return;
        }
        let (mut ax, mut ay, mut bx, mut by) = (x0, y0, x1, y1);
        if self.jitter {
            let (jx, jy) = jitter_offset(self.jitter_seed, ax, ay, bx, by);
            ax += jx;
            ay += jy;
            bx += jx;
            by += jy;
        }
        let len = (bx - ax).hypot(by - ay);
        if len < 1.0e-6 {
            self.plot_inner(ax, ay, brightness);
            return;
        }
        let energy = if dwell {
            brightness * (REF_SEGMENT_LEN / len.max(MIN_SEGMENT_LEN)).powf(SEGMENT_LEN_EXP)
        } else {
            brightness
        };
        let (dx0, dy0) = self.ndc_to_dot(ax, ay);
        let (dx1, dy1) = self.ndc_to_dot(bx, by);
        self.line(dx0, dy0, dx1, dy1, energy);
    }

    /// Bilinear splat for stars / blips.
    pub fn plot(&mut self, x: f32, y: f32, brightness: f32) {
        if self.dot_w == 0 || self.dot_h == 0 || !brightness.is_finite() {
            return;
        }
        let (mut x, mut y) = (x, y);
        if self.jitter {
            let (jx, jy) = jitter_offset(self.jitter_seed, x, y, x, y);
            x += jx;
            y += jy;
        }
        self.plot_inner(x, y, brightness);
    }

    fn plot_inner(&mut self, x: f32, y: f32, brightness: f32) {
        let (dx, dy) = self.ndc_to_dot(x, y);
        let x0 = dx.floor();
        let y0 = dy.floor();
        let fx = dx - x0;
        let fy = dy - y0;
        let xi = x0 as i32;
        let yi = y0 as i32;
        self.add(xi, yi, (1.0 - fx) * (1.0 - fy) * brightness);
        self.add(xi + 1, yi, fx * (1.0 - fy) * brightness);
        self.add(xi, yi + 1, (1.0 - fx) * fy * brightness);
        self.add(xi + 1, yi + 1, fx * fy * brightness);
    }

    /// One-dot-thick DDA in dot space, full `energy` on every plotted dot.
    /// Braille dots are on/off, so anti-aliasing coverage would only thicken
    /// the stroke; brightness is carried by the cell colour instead.
    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, energy: f32) {
        let (width, height) = (self.dot_w, self.dot_h);
        walk_line((x0, y0), (x1, y1), (width, height), |x, y, _| {
            self.add(x, y, energy)
        });
    }

    /// The dots a constant-energy stroke covers, one `visit(self, x, y, t)`
    /// each, `t` being how far along `a` to `b` the dot lies (0 to 1). The
    /// dots are exactly those [`Self::trace`] plots, jitter included; the
    /// caller decides what each one gets.
    pub fn trace_walk(
        &mut self,
        (x0, y0): (f32, f32),
        (x1, y1): (f32, f32),
        mut visit: impl FnMut(&mut Self, i32, i32, f32),
    ) {
        if self.dot_w == 0 || self.dot_h == 0 {
            return;
        }
        let (mut ax, mut ay, mut bx, mut by) = (x0, y0, x1, y1);
        if self.jitter {
            let (jx, jy) = jitter_offset(self.jitter_seed, ax, ay, bx, by);
            ax += jx;
            ay += jy;
            bx += jx;
            by += jy;
        }
        let (dx0, dy0) = self.ndc_to_dot(ax, ay);
        let (dx1, dy1) = self.ndc_to_dot(bx, by);
        if (bx - ax).hypot(by - ay) < 1.0e-6 {
            visit(self, dx0.round() as i32, dy0.round() as i32, 0.0);
            return;
        }
        let size = (self.dot_w, self.dot_h);
        walk_line((dx0, dy0), (dx1, dy1), size, |x, y, t| visit(self, x, y, t));
    }

    /// Deposit `amount` on the dot `(x, y)` by the `max` rule; outside the
    /// grid it is dropped.
    pub fn plot_dot(&mut self, x: i32, y: i32, amount: f32) {
        self.add(x, y, amount);
    }

    fn add(&mut self, x: i32, y: i32, amount: f32) {
        if amount <= 0.0 || x < 0 || y < 0 {
            return;
        }
        let x = x as usize;
        let y = y as usize;
        if x >= self.dot_w || y >= self.dot_h {
            return;
        }
        let dot = &mut self.dots[y * self.dot_w + x];
        *dot = dot.max(amount);
    }

    pub fn max_intensity(&self) -> f32 {
        self.dots.iter().copied().fold(0.0_f32, f32::max)
    }

    pub fn intensity_at_dot(&self, x: usize, y: usize) -> f32 {
        if x >= self.dot_w || y >= self.dot_h {
            return 0.0;
        }
        self.dots[y * self.dot_w + x]
    }

    /// Rebuild per-cell means and, if bloom is on, the 3×3 glow buffer. Must
    /// run after drawing and before the widget reads `cell_bloom`.
    pub fn refresh_bloom(&mut self) {
        let cols = self.cols as usize;
        let rows = self.rows as usize;
        if cols == 0 || rows == 0 {
            return;
        }
        debug_assert_eq!(self.cell_mean.len(), cols * rows);
        for cy in 0..rows {
            for cx in 0..cols {
                let mut sum = 0.0_f32;
                for ly in 0..4 {
                    for lx in 0..2 {
                        sum += self.intensity_at_dot(cx * 2 + lx, cy * 4 + ly);
                    }
                }
                self.cell_mean[cy * cols + cx] = sum / 8.0;
            }
        }
        if !self.bloom {
            self.cell_bloom.fill(0.0);
            return;
        }
        for cy in 0..rows {
            for cx in 0..cols {
                let mut sum = 0.0;
                let mut n = 0.0;
                let y0 = cy.saturating_sub(1);
                let y1 = (cy + 1).min(rows - 1);
                let x0 = cx.saturating_sub(1);
                let x1 = (cx + 1).min(cols - 1);
                for y in y0..=y1 {
                    for x in x0..=x1 {
                        sum += self.cell_mean[y * cols + x];
                        n += 1.0;
                    }
                }
                self.cell_bloom[cy * cols + cx] = if n > 0.0 { sum / n } else { 0.0 };
            }
        }
    }
}

impl Beam for Phosphor {
    fn segment(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, brightness: f32) {
        self.stroke(x0, y0, x1, y1, brightness);
    }

    fn trace(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, brightness: f32) {
        Phosphor::trace(self, x0, y0, x1, y1, brightness);
    }

    fn point(&mut self, x: f32, y: f32, brightness: f32) {
        self.plot(x, y, brightness);
    }
}

/// Visit every dot of a one-dot-thick DDA from `a` to `b` inside a grid of
/// `size` dots, as `(x, y, t)` with `t` the share of the way from `a`.
fn walk_line(
    (mut x0, mut y0): (f32, f32),
    (mut x1, mut y1): (f32, f32),
    (width, height): (usize, usize),
    mut visit: impl FnMut(i32, i32, f32),
) {
    let steep = (y1 - y0).abs() > (x1 - x0).abs();
    if steep {
        core::mem::swap(&mut x0, &mut y0);
        core::mem::swap(&mut x1, &mut y1);
    }
    let flipped = x0 > x1;
    if flipped {
        core::mem::swap(&mut x0, &mut x1);
        core::mem::swap(&mut y0, &mut y1);
    }
    let dx = x1 - x0;
    let gradient = if dx < f32::EPSILON {
        0.0
    } else {
        (y1 - y0) / dx
    };
    let span = if steep { height } else { width } as f32;
    let lo = x0.round().max(0.0);
    let hi = x1.round().min(span - 1.0);
    if lo > hi {
        return;
    }
    for x in lo as i32..=hi as i32 {
        let y = (y0 + gradient * (x as f32 - x0)).round() as i32;
        let along = if dx < f32::EPSILON {
            0.0
        } else {
            ((x as f32 - x0) / dx).clamp(0.0, 1.0)
        };
        let t = if flipped { 1.0 - along } else { along };
        if steep {
            visit(y, x, t);
        } else {
            visit(x, y, t);
        }
    }
}

fn xorshift32(mut x: u32) -> u32 {
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    x
}

fn u32_signed_unit(u: u32) -> f32 {
    (u >> 8) as f32 / 16_777_216.0 * 2.0 - 1.0
}

fn jitter_offset(seed: u32, x0: f32, y0: f32, x1: f32, y1: f32) -> (f32, f32) {
    let mut s = seed
        ^ x0.to_bits().wrapping_mul(0x9E37_79B9)
        ^ y0.to_bits().rotate_left(7)
        ^ x1.to_bits().wrapping_mul(0x85EB_CA6B)
        ^ y1.to_bits().rotate_left(13);
    if s == 0 {
        s = 0x0274_0B07;
    }
    let a = xorshift32(s);
    let b = xorshift32(a);
    (
        u32_signed_unit(a) * JITTER_AMP,
        u32_signed_unit(b) * JITTER_AMP,
    )
}

/// Display-time tone map. Does not mutate the buffer.
pub fn tone_map(intensity: f32) -> f32 {
    if intensity <= 0.0 {
        0.0
    } else {
        1.0 - (-TONE_K * intensity).exp()
    }
}

/// Phosphor colour ramp: black → dim green → green → white-green.
pub fn phosphor_rgb(tone: f32) -> (u8, u8, u8) {
    let t = tone.clamp(0.0, 1.0);
    if t <= 0.0 {
        return (0, 0, 0);
    }
    if t < 0.35 {
        lerp_rgb((0, 0, 0), RAMP_DIM, t / 0.35)
    } else if t < 0.75 {
        lerp_rgb(RAMP_DIM, RAMP_GREEN, (t - 0.35) / 0.40)
    } else {
        lerp_rgb(RAMP_GREEN, RAMP_HOT, (t - 0.75) / 0.25)
    }
}

fn lerp_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    (
        (a.0 as f32 + (b.0 as f32 - a.0 as f32) * t).round() as u8,
        (a.1 as f32 + (b.1 as f32 - a.1 as f32) * t).round() as u8,
        (a.2 as f32 + (b.2 as f32 - a.2 as f32) * t).round() as u8,
    )
}

/// Unicode braille bit for the 2×4 sub-cell `(lx, ly)`.
pub fn braille_bit(lx: usize, ly: usize) -> u8 {
    match (lx, ly) {
        (0, 0) => 0x01,
        (0, 1) => 0x02,
        (0, 2) => 0x04,
        (0, 3) => 0x40,
        (1, 0) => 0x08,
        (1, 1) => 0x10,
        (1, 2) => 0x20,
        (1, 3) => 0x80,
        _ => 0,
    }
}

pub fn braille_char(bits: u8) -> char {
    char::from_u32(0x2800 | u32::from(bits)).unwrap_or('\u{2800}')
}
