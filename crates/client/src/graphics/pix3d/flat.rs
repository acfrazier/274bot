use super::super::pix2d::Pix2D;
use super::types::Pix3DDraw;

const A: usize = 0;
const B: usize = 1;
const C: usize = 2;

#[derive(Clone, Copy)]
struct Tri {
    x: [i32; 3],
    y: [i32; 3],
    step_ab: i32,
    step_bc: i32,
    step_ac: i32,
}

#[derive(Clone, Copy)]
struct Run {
    rows: i32,
    idx: [usize; 2],
    step: [i32; 2],
}

impl Run {
    fn new(rows: i32, idx: [usize; 2], step: [i32; 2]) -> Self {
        Self { rows, idx, step }
    }
}

fn edge_step(dx: i32, dy: i32) -> i32 {
    if dy != 0 {
        dx.wrapping_shl(16).wrapping_div(dy)
    } else {
        0
    }
}

fn clip_pair(x: i32, y: &mut i32, s0: i32, s1: i32) -> (i32, i32) {
    let mut e0 = x.wrapping_shl(16);
    let mut e1 = e0;
    if *y < 0 {
        e0 = e0.wrapping_sub(s0.wrapping_mul(*y));
        e1 = e1.wrapping_sub(s1.wrapping_mul(*y));
        *y = 0;
    }
    (e0, e1)
}

fn clip_single(x: i32, y: &mut i32, step: i32) -> i32 {
    let mut e = x.wrapping_shl(16);
    if *y < 0 {
        e = e.wrapping_sub(step.wrapping_mul(*y));
        *y = 0;
    }
    e
}

impl Pix3DDraw {
    /// TS `flatTriangle(xA, xB, xC, yA, yB, yC, colour)`: flat-coloured
    /// triangle into `surface`. `x` and `y` hold vertices A, B and C in order.
    pub fn flat_triangle(&mut self, surface: &mut Pix2D, x: [i32; 3], y: [i32; 3], colour: i32) {
        debug_assert!(
            !self.scanline.is_empty(),
            "set_clipping/set_render_clipping must be called before rasterising"
        );
        let tri = Tri {
            x,
            y,
            step_ab: edge_step(x[B] - x[A], y[B] - y[A]),
            step_bc: edge_step(x[C] - x[B], y[C] - y[B]),
            step_ac: edge_step(x[A] - x[C], y[A] - y[C]),
        };
        if y[A] <= y[B] && y[A] <= y[C] {
            self.flat_from_a(surface, tri, colour);
        } else if y[B] <= y[C] {
            self.flat_from_b(surface, tri, colour);
        } else {
            self.flat_from_c(surface, tri, colour);
        }
    }

    fn flat_from_a(&self, surface: &mut Pix2D, mut t: Tri, colour: i32) {
        if t.y[A] >= surface.clip_max_y {
            return;
        }
        t.y[B] = t.y[B].min(surface.clip_max_y);
        t.y[C] = t.y[C].min(surface.clip_max_y);
        if t.y[B] < t.y[C] {
            self.flat_a_then_b(surface, t, colour);
        } else {
            self.flat_a_then_c(surface, t, colour);
        }
    }

    fn flat_from_b(&self, surface: &mut Pix2D, mut t: Tri, colour: i32) {
        if t.y[B] >= surface.clip_max_y {
            return;
        }
        t.y[C] = t.y[C].min(surface.clip_max_y);
        t.y[A] = t.y[A].min(surface.clip_max_y);
        if t.y[C] < t.y[A] {
            self.flat_b_then_c(surface, t, colour);
        } else {
            self.flat_b_then_a(surface, t, colour);
        }
    }

    fn flat_from_c(&self, surface: &mut Pix2D, mut t: Tri, colour: i32) {
        if t.y[C] >= surface.clip_max_y {
            return;
        }
        t.y[A] = t.y[A].min(surface.clip_max_y);
        t.y[B] = t.y[B].min(surface.clip_max_y);
        if t.y[A] < t.y[B] {
            self.flat_c_then_a(surface, t, colour);
        } else {
            self.flat_c_then_b(surface, t, colour);
        }
    }

    fn flat_a_then_b(&self, surface: &mut Pix2D, t: Tri, colour: i32) {
        let Tri {
            x,
            y,
            step_ab,
            step_bc,
            step_ac,
        } = t;
        let [x_a, x_b, _] = x;
        let [mut y_a, mut y_b, y_c] = y;
        let (x_c, x_a) = clip_pair(x_a, &mut y_a, step_ac, step_ab);
        let x_b = clip_single(x_b, &mut y_b, step_bc);
        let runs = if (y_a != y_b && step_ac < step_ab) || (y_a == y_b && step_ac > step_bc) {
            [
                Run::new(y_b - y_a, [C, A], [step_ac, step_ab]),
                Run::new(y_c - y_b, [C, B], [step_ac, step_bc]),
            ]
        } else {
            [
                Run::new(y_b - y_a, [A, C], [step_ab, step_ac]),
                Run::new(y_c - y_b, [B, C], [step_bc, step_ac]),
            ]
        };
        self.flat_two_phase(surface, &mut [x_a, x_b, x_c], y_a, runs, colour);
    }

    fn flat_a_then_c(&self, surface: &mut Pix2D, t: Tri, colour: i32) {
        let Tri {
            x,
            y,
            step_ab,
            step_bc,
            step_ac,
        } = t;
        let [x_a, _, x_c] = x;
        let [mut y_a, y_b, mut y_c] = y;
        let (x_b, x_a) = clip_pair(x_a, &mut y_a, step_ac, step_ab);
        let x_c = clip_single(x_c, &mut y_c, step_bc);
        let runs = if (y_a != y_c && step_ac < step_ab) || (y_a == y_c && step_bc > step_ab) {
            [
                Run::new(y_c - y_a, [B, A], [step_ac, step_ab]),
                Run::new(y_b - y_c, [C, A], [step_bc, step_ab]),
            ]
        } else {
            [
                Run::new(y_c - y_a, [A, B], [step_ab, step_ac]),
                Run::new(y_b - y_c, [A, C], [step_ab, step_bc]),
            ]
        };
        self.flat_two_phase(surface, &mut [x_a, x_b, x_c], y_a, runs, colour);
    }

    fn flat_b_then_c(&self, surface: &mut Pix2D, t: Tri, colour: i32) {
        let Tri {
            x,
            y,
            step_ab,
            step_bc,
            step_ac,
        } = t;
        let [_, x_b, x_c] = x;
        let [y_a, mut y_b, mut y_c] = y;
        let (x_a, x_b) = clip_pair(x_b, &mut y_b, step_ab, step_bc);
        let x_c = clip_single(x_c, &mut y_c, step_ac);
        let runs = if (y_b != y_c && step_ab < step_bc) || (y_b == y_c && step_ab > step_ac) {
            [
                Run::new(y_c - y_b, [A, B], [step_ab, step_bc]),
                Run::new(y_a - y_c, [A, C], [step_ab, step_ac]),
            ]
        } else {
            [
                Run::new(y_c - y_b, [B, A], [step_bc, step_ab]),
                Run::new(y_a - y_c, [C, A], [step_ac, step_ab]),
            ]
        };
        self.flat_two_phase(surface, &mut [x_a, x_b, x_c], y_b, runs, colour);
    }

    fn flat_b_then_a(&self, surface: &mut Pix2D, t: Tri, colour: i32) {
        let Tri {
            x,
            y,
            step_ab,
            step_bc,
            step_ac,
        } = t;
        let [x_a, x_b, _] = x;
        let [mut y_a, mut y_b, y_c] = y;
        let (x_c, x_b) = clip_pair(x_b, &mut y_b, step_ab, step_bc);
        let x_a = clip_single(x_a, &mut y_a, step_ac);
        let runs = if step_ab < step_bc {
            [
                Run::new(y_a - y_b, [C, B], [step_ab, step_bc]),
                Run::new(y_c - y_a, [A, B], [step_ac, step_bc]),
            ]
        } else {
            [
                Run::new(y_a - y_b, [B, C], [step_bc, step_ab]),
                Run::new(y_c - y_a, [B, A], [step_bc, step_ac]),
            ]
        };
        self.flat_two_phase(surface, &mut [x_a, x_b, x_c], y_b, runs, colour);
    }

    fn flat_c_then_a(&self, surface: &mut Pix2D, t: Tri, colour: i32) {
        let Tri {
            x,
            y,
            step_ab,
            step_bc,
            step_ac,
        } = t;
        let [x_a, _, x_c] = x;
        let [mut y_a, y_b, mut y_c] = y;
        let (x_b, x_c) = clip_pair(x_c, &mut y_c, step_bc, step_ac);
        let x_a = clip_single(x_a, &mut y_a, step_ab);
        let runs = if step_bc < step_ac {
            [
                Run::new(y_a - y_c, [B, C], [step_bc, step_ac]),
                Run::new(y_b - y_a, [B, A], [step_bc, step_ab]),
            ]
        } else {
            [
                Run::new(y_a - y_c, [C, B], [step_ac, step_bc]),
                Run::new(y_b - y_a, [A, B], [step_ab, step_bc]),
            ]
        };
        self.flat_two_phase(surface, &mut [x_a, x_b, x_c], y_c, runs, colour);
    }

    fn flat_c_then_b(&self, surface: &mut Pix2D, t: Tri, colour: i32) {
        let Tri {
            x,
            y,
            step_ab,
            step_bc,
            step_ac,
        } = t;
        let [_, x_b, x_c] = x;
        let [y_a, mut y_b, mut y_c] = y;
        let (x_a, x_c) = clip_pair(x_c, &mut y_c, step_bc, step_ac);
        let x_b = clip_single(x_b, &mut y_b, step_ab);
        let runs = if step_bc < step_ac {
            [
                Run::new(y_b - y_c, [A, C], [step_bc, step_ac]),
                Run::new(y_a - y_b, [B, C], [step_ab, step_ac]),
            ]
        } else {
            [
                Run::new(y_b - y_c, [C, A], [step_ac, step_bc]),
                Run::new(y_a - y_b, [C, B], [step_ac, step_ab]),
            ]
        };
        self.flat_two_phase(surface, &mut [x_a, x_b, x_c], y_c, runs, colour);
    }

    fn flat_two_phase(
        &self,
        surface: &mut Pix2D,
        xs: &mut [i32; 3],
        y0: i32,
        runs: [Run; 2],
        colour: i32,
    ) {
        let mut off = self.scanline[y0 as usize];
        for run in runs {
            let [l, r] = run.idx;
            for _ in 0..run.rows {
                self.flat_raster(surface, xs[l] >> 16, xs[r] >> 16, off, colour);
                xs[l] = xs[l].wrapping_add(run.step[0]);
                xs[r] = xs[r].wrapping_add(run.step[1]);
                off = off.wrapping_add(surface.width);
            }
        }
    }

    /// TS `flatRaster`: a flat span of `surface.pixels` starting at `off`.
    ///
    /// Writes go through `put_pixel`, so an out-of-bounds offset (negative
    /// `off`, or past the buffer) is a silent no-op like a TS typed-array
    /// write; `hclip` still clamps spans to `[0, size_x]` when set.
    fn flat_raster(&self, surface: &mut Pix2D, mut x_a: i32, mut x_b: i32, off: i32, colour: i32) {
        if self.hclip {
            x_b = x_b.min(surface.size_x);
            x_a = x_a.max(0);
        }
        if x_a >= x_b {
            return;
        }
        let off = off + x_a;
        let count = x_b - x_a;
        if self.trans == 0 && self.hclip && Self::span_in_bounds(surface, off, count) {
            surface.pixels[off as usize..(off + count) as usize].fill(colour);
            surface.mark_row(off, count);
            return;
        }
        if self.trans == 0 {
            Self::solid_span(surface, off, count, colour);
        } else {
            let inv_alpha = 256 - self.trans;
            let scaled = blend_channels(colour, inv_alpha);
            Self::blend_span(surface, off, count, [scaled, self.trans]);
        }
    }

    fn solid_span(surface: &mut Pix2D, mut off: i32, count: i32, colour: i32) {
        for _ in 0..(count >> 2) {
            Self::put_pixel(surface, off, colour);
            Self::put_pixel(surface, off + 1, colour);
            Self::put_pixel(surface, off + 2, colour);
            Self::put_pixel(surface, off + 3, colour);
            off += 4;
        }
        for _ in 0..(count & 0x3) {
            Self::put_pixel(surface, off, colour);
            off += 1;
        }
    }

    fn blend_span(surface: &mut Pix2D, mut off: i32, count: i32, blend: [i32; 2]) {
        for _ in 0..(count >> 2) {
            Self::blend_quad(surface, off, blend);
            off += 4;
        }
        for _ in 0..(count & 0x3) {
            Self::blend_pixel(surface, off, blend);
            off += 1;
        }
    }

    fn blend_quad(surface: &mut Pix2D, off: i32, blend: [i32; 2]) {
        Self::blend_pixel(surface, off, blend);
        Self::blend_pixel(surface, off + 1, blend);
        Self::blend_pixel(surface, off + 2, blend);
        Self::blend_pixel(surface, off + 3, blend);
    }

    fn blend_pixel(surface: &mut Pix2D, off: i32, blend: [i32; 2]) {
        let [scaled, alpha] = blend;
        let d = Self::pixel(surface, off);
        Self::put_pixel(surface, off, scaled + blend_channels(d, alpha));
    }
}

fn blend_channels(rgb: i32, factor: i32) -> i32 {
    ((((rgb & 0xff00ff).wrapping_mul(factor)) >> 8) & 0xff00ff)
        + ((((rgb & 0xff00).wrapping_mul(factor)) >> 8) & 0xff00)
}
