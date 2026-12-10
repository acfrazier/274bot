//! Hidden-line removal: a depth value per braille dot and no colour raster.
//!
//! The frame first fills its occluders (wall slabs, blocking scenery hulls, a
//! coarse terrain mesh) into a [`DepthGrid`] that is the dot grid's size, then
//! strokes every line with a per-dot depth test. A dot a nearer surface covers
//! is dropped, or, with x-ray on, drawn dim on every other dot. Depth is
//! stored as `1 / z`, which interpolates linearly across the screen, so the
//! test is perspective-correct without a divide per dot.

use crate::vector::phosphor::{Beam, Deep, Hidden, Phosphor};

/// A stroke is hidden only when its depth exceeds the occluder's by more than
/// this factor: a stroke lying on its own surface must not fight it.
pub const BIAS: f32 = 1.03;
/// The share of its energy a hidden dot keeps when x-ray draws it.
pub const DOTTED_ENERGY: f32 = 0.45;

/// One `1 / z` per dot; `0` is "nothing there" (infinitely far).
#[derive(Default)]
pub struct DepthGrid {
    width: usize,
    height: usize,
    inverse: Vec<f32>,
}

impl DepthGrid {
    /// Match `phosphor`'s dot grid. A same-size call keeps the allocation
    /// and the contents.
    pub fn resize_to(&mut self, phosphor: &Phosphor) {
        self.resize(phosphor.dot_width(), phosphor.dot_height());
    }

    /// A `width` by `height` dot grid. A same-size call keeps the allocation
    /// and the contents.
    pub fn resize(&mut self, width: usize, height: usize) {
        if (width, height) == (self.width, self.height) {
            return;
        }
        self.width = width;
        self.height = height;
        self.inverse.clear();
        self.inverse.resize(width * height, 0.0);
    }

    pub fn clear(&mut self) {
        self.inverse.fill(0.0);
    }

    pub fn dot_width(&self) -> usize {
        self.width
    }

    pub fn dot_height(&self) -> usize {
        self.height
    }

    /// The `1 / z` stored at a dot; `0` outside the grid or where nothing was
    /// filled.
    pub fn at(&self, x: i32, y: i32) -> f32 {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return 0.0;
        }
        self.inverse[y as usize * self.width + x as usize]
    }

    fn keep_nearer(&mut self, x: usize, y: usize, inverse: f32) {
        let slot = &mut self.inverse[y * self.width + x];
        if inverse > *slot {
            *slot = inverse;
        }
    }

    /// Whether a stroke at `inverse` (`1 / z`) is hidden at a dot.
    pub fn hides(&self, x: i32, y: i32, inverse: f32) -> bool {
        inverse * BIAS < self.at(x, y)
    }

    /// Fill the triangle `a`, `b`, `c` (dot x, dot y, `1 / z`) keeping the
    /// nearer depth.
    pub fn fill_triangle(&mut self, a: (f32, f32, f32), b: (f32, f32, f32), c: (f32, f32, f32)) {
        let area = edge(a, b, (c.0, c.1));
        if area.abs() < 1.0e-6 {
            return;
        }
        let (width, height) = (self.width as f32, self.height as f32);
        let low = |u: f32, v: f32, w: f32| u.min(v).min(w).floor().max(0.0);
        let high = |u: f32, v: f32, w: f32, limit: f32| u.max(v).max(w).ceil().min(limit - 1.0);
        let (x0, x1) = (low(a.0, b.0, c.0) as usize, high(a.0, b.0, c.0, width));
        let (y0, y1) = (low(a.1, b.1, c.1) as usize, high(a.1, b.1, c.1, height));
        if x1 < x0 as f32 || y1 < y0 as f32 {
            return;
        }
        let edges = [(b, c), (c, a), (a, b)];
        for y in y0..=y1 as usize {
            let Some((from, to)) = row_span(&edges, area, y as f32, (x0, x1 as usize)) else {
                continue;
            };
            for x in from..=to {
                let p = (x as f32, y as f32);
                let w0 = edge(b, c, p) / area;
                let w1 = edge(c, a, p) / area;
                let w2 = edge(a, b, p) / area;
                if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                    self.keep_nearer(x, y, w0 * a.2 + w1 * b.2 + w2 * c.2);
                }
            }
        }
    }
}

/// The phosphor and its depth grid as one beam.
pub struct Occluding<'a> {
    pub phosphor: &'a mut Phosphor,
    pub depth: &'a mut DepthGrid,
    /// Draw covered strokes dotted instead of dropping them.
    pub xray: bool,
}

impl Occluding<'_> {
    /// A dot at `inverse` depth: whole where visible, per `hidden` where not.
    fn deposit(
        phosphor: &mut Phosphor,
        depth: &DepthGrid,
        (x, y): (i32, i32),
        inverse: f32,
        energy: f32,
        hidden: Hidden,
    ) {
        if !depth.hides(x, y, inverse) {
            phosphor.plot_dot(x, y, energy);
        } else if hidden == Hidden::Dotted && (x + y) & 1 == 0 {
            phosphor.plot_dot(x, y, energy * DOTTED_ENERGY);
        }
    }
}

/// Twice the signed area of the triangle `a`, `b`, `p`.
fn edge(a: (f32, f32, f32), b: (f32, f32, f32), p: (f32, f32)) -> f32 {
    (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
}

/// A triangle corner: dot x, dot y, `1 / z`.
type Vertex = (f32, f32, f32);

/// The columns of row `y` within `bounds` that the triangle can cover: each
/// edge's half-plane solved for `x`, widened past the rounding [`edge`] can
/// make, so the per-dot test still decides every dot the triangle could
/// take and only dots certainly outside are skipped. `None` when no column
/// can be inside.
///
/// Along the row `edge(u, v, (x, y))` is `k - d (x - u.0)`, and a dot is
/// inside the edge while that, signed by `area`, is not negative. `slack`
/// bounds the rounding of the `f32` sum, so past the root by more than
/// `slack / |d|` the sign is certain. An edge with `d == 0` has the same
/// `edge` at every dot of the row, so one dot decides it.
fn row_span(
    edges: &[(Vertex, Vertex); 3],
    area: f32,
    y: f32,
    bounds: (usize, usize),
) -> Option<(usize, usize)> {
    let (mut low, mut high) = (bounds.0 as f64, bounds.1 as f64);
    let side = f64::from(area.signum());
    for &(u, v) in edges {
        if v.1 == u.1 {
            if edge(u, v, (bounds.0 as f32, y)) / area >= 0.0 {
                continue;
            }
            return None;
        }
        let k = f64::from(v.0 - u.0) * f64::from(y - u.1) * side;
        let d = f64::from(v.1 - u.1) * side;
        let reach = (low - f64::from(u.0))
            .abs()
            .max((high - f64::from(u.0)).abs())
            + 1.0;
        let slack = 8.0 * f64::from(f32::EPSILON) * (k.abs() + d.abs() * reach) + 1.0e-20;
        let root = f64::from(u.0) + k / d;
        let margin = 1.0 + slack / d.abs();
        if d > 0.0 {
            high = high.min(root + margin);
        } else {
            low = low.max(root - margin);
        }
    }
    let (from, to) = (low.ceil(), high.floor());
    (from <= to).then_some((from as usize, to as usize))
}

impl Beam for Occluding<'_> {
    fn segment(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, brightness: f32) {
        self.phosphor.stroke(x0, y0, x1, y1, brightness);
    }

    fn trace(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, brightness: f32) {
        self.phosphor.trace(x0, y0, x1, y1, brightness);
    }

    fn point(&mut self, x: f32, y: f32, brightness: f32) {
        self.phosphor.plot(x, y, brightness);
    }

    fn occluding(&self) -> bool {
        true
    }

    fn trace_deep(&mut self, a: Deep, b: Deep, brightness: f32, hidden: Hidden) {
        let hidden = if self.xray { Hidden::Dotted } else { hidden };
        let (near, far) = (1.0 / a.depth, 1.0 / b.depth);
        let depth = &*self.depth;
        self.phosphor
            .trace_walk((a.x, a.y), (b.x, b.y), |phosphor, x, y, t| {
                let inverse = near + (far - near) * t;
                Self::deposit(phosphor, depth, (x, y), inverse, brightness, hidden);
            });
    }

    fn point_deep(&mut self, at: Deep, brightness: f32, hidden: Hidden) {
        let hidden = if self.xray { Hidden::Dotted } else { hidden };
        let (x, y) = self.phosphor.ndc_to_dot(at.x, at.y);
        let covered = self
            .depth
            .hides(x.round() as i32, y.round() as i32, 1.0 / at.depth);
        match (covered, hidden) {
            (false, _) => self.phosphor.plot(at.x, at.y, brightness),
            (true, Hidden::Dotted) => self.phosphor.plot(at.x, at.y, brightness * DOTTED_ENERGY),
            (true, Hidden::Drop) => {}
        }
    }

    fn occlude(&mut self, corners: &[Deep]) {
        let Some(first) = corners.first() else {
            return;
        };
        let dot = |corner: &Deep, phosphor: &Phosphor| {
            let (x, y) = phosphor.ndc_to_dot(corner.x, corner.y);
            (x, y, 1.0 / corner.depth)
        };
        let anchor = dot(first, self.phosphor);
        for pair in corners[1..].windows(2) {
            let (b, c) = (dot(&pair[0], self.phosphor), dot(&pair[1], self.phosphor));
            self.depth.fill_triangle(anchor, b, c);
        }
    }
}

#[cfg(test)]
#[path = "depth_tests.rs"]
mod tests;
