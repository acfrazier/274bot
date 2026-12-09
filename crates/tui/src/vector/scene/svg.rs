//! The viewport as vector strokes instead of dots: [`SvgBeam`] is a [`Beam`]
//! that keeps every stroke the scene draws as path data, bucketed by the
//! phosphor ramp step its energy lands on, with the same per-dot depth test
//! the braille viewport uses. A stroke a nearer surface covers is dropped, or
//! kept as a hidden (x-ray) run. The scene's projection, occluders and
//! picking are the ones [`SceneState::paint`] runs; only the sink differs.

use std::fmt::Write as _;
use std::time::Instant;

use super::depth::{DepthGrid, DOTTED_ENERGY};
use super::draw::draw_scene_with;
use super::{SceneState, SceneView};
use crate::vector::grid::{dwell_energy, tone_of, DotGrid};
use crate::vector::phosphor::{Beam, Deep, Hidden};
use crate::vector::ramp::Ramp;

/// Ramp steps, dim to hot.
pub const LEVELS: usize = 7;
/// SVG units to a dot: path coordinates are whole numbers of half dots.
pub const SCALE: f32 = 2.0;
/// The slowest a Tern scene repaints: a frame is a blob over the pty.
pub const MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(66);

/// One ramp step of one visibility: path data in SVG units.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StrokeLayer {
    /// Ramp step, `0` dim to `LEVELS - 1` hot.
    pub level: usize,
    /// Drawn through a nearer surface (x-ray): dashed and dim.
    pub hidden: bool,
    /// `M x y L x y` path data.
    pub path: String,
    end: Option<(i32, i32)>,
}

/// Strokes bucketed by step and visibility, within a byte budget.
pub struct SvgBeam {
    grid: DotGrid,
    depth: DepthGrid,
    xray: bool,
    budget: usize,
    used: usize,
    layers: Vec<StrokeLayer>,
}

impl SvgBeam {
    /// A beam over a `dots` grid keeping at most `budget` bytes of path data.
    pub fn new(dots: (usize, usize), xray: bool, budget: usize) -> Self {
        let mut depth = DepthGrid::default();
        depth.resize(dots.0, dots.1);
        let layers = (0..LEVELS * 2)
            .map(|index| StrokeLayer {
                level: index / 2,
                hidden: index % 2 == 1,
                ..StrokeLayer::default()
            })
            .collect();
        Self {
            grid: DotGrid::new(dots.0, dots.1),
            depth,
            xray,
            budget,
            used: 0,
            layers,
        }
    }

    /// The SVG size of the dot grid.
    pub fn size(&self) -> (u32, u32) {
        (
            (self.grid.width as f32 * SCALE) as u32,
            (self.grid.height as f32 * SCALE) as u32,
        )
    }

    /// The layers that hold a stroke, dim first.
    pub fn finish(self) -> Vec<StrokeLayer> {
        self.layers
            .into_iter()
            .filter(|layer| !layer.path.is_empty())
            .collect()
    }

    fn dot(&self, x: f32, y: f32) -> (f32, f32) {
        self.grid.ndc_to_dot(x, y)
    }

    fn covered(&self, x: f32, y: f32, inverse: f32) -> bool {
        self.depth
            .hides(x.round() as i32, y.round() as i32, inverse)
    }

    fn emit(&mut self, energy: f32, hidden: bool, from: (f32, f32), to: (f32, f32)) {
        if self.used >= self.budget || !energy.is_finite() || energy <= 0.0 {
            return;
        }
        let level = Ramp::step(tone_of(energy));
        let layer = &mut self.layers[level * 2 + usize::from(hidden)];
        let unit = |(x, y): (f32, f32)| ((x * SCALE).round() as i32, (y * SCALE).round() as i32);
        let (a, b) = (unit(from), unit(to));
        let before = layer.path.len();
        if layer.end != Some(a) {
            let _ = write!(layer.path, "M{} {}", a.0, a.1);
        }
        if a == b {
            layer.path.push_str("h1");
        } else {
            let _ = write!(layer.path, "L{} {}", b.0, b.1);
        }
        layer.end = Some(b);
        self.used += layer.path.len() - before;
    }

    fn emit_point(&mut self, energy: f32, hidden: bool, at: (f32, f32)) {
        self.emit(energy, hidden, at, at);
    }

    fn visible_run(&mut self, energy: f32, run: (usize, usize), line: &Line) {
        let (from, to) = (line.at(run.0), line.at(run.1));
        self.emit(energy, false, from, to);
    }

    fn hidden_run(&mut self, energy: f32, run: (usize, usize), line: &Line) {
        let (from, to) = (line.at(run.0), line.at(run.1));
        self.emit(energy * DOTTED_ENERGY, true, from, to);
    }
}

/// A stroke in dot space, walked one dot at a time.
struct Line {
    from: (f32, f32),
    to: (f32, f32),
    steps: usize,
    near: f32,
    far: f32,
}

impl Line {
    fn at(&self, step: usize) -> (f32, f32) {
        let t = step as f32 / self.steps as f32;
        (
            self.from.0 + (self.to.0 - self.from.0) * t,
            self.from.1 + (self.to.1 - self.from.1) * t,
        )
    }

    fn inverse(&self, step: usize) -> f32 {
        let t = step as f32 / self.steps as f32;
        self.near + (self.far - self.near) * t
    }
}

impl Beam for SvgBeam {
    fn segment(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, brightness: f32) {
        let energy = dwell_energy(brightness, (x1 - x0).hypot(y1 - y0));
        self.trace(x0, y0, x1, y1, energy);
    }

    fn trace(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, brightness: f32) {
        let (from, to) = (self.dot(x0, y0), self.dot(x1, y1));
        self.emit(brightness, false, from, to);
    }

    fn point(&mut self, x: f32, y: f32, brightness: f32) {
        let at = self.dot(x, y);
        self.emit_point(brightness, false, at);
    }

    fn occluding(&self) -> bool {
        true
    }

    fn trace_deep(&mut self, a: Deep, b: Deep, brightness: f32, hidden: Hidden) {
        let hidden = if self.xray { Hidden::Dotted } else { hidden };
        let (from, to) = (self.dot(a.x, a.y), self.dot(b.x, b.y));
        let reach = (to.0 - from.0).abs().max((to.1 - from.1).abs());
        let line = Line {
            from,
            to,
            steps: reach.ceil().max(1.0) as usize,
            near: 1.0 / a.depth,
            far: 1.0 / b.depth,
        };
        let covered = |beam: &Self, step: usize| {
            let (x, y) = line.at(step);
            beam.covered(x, y, line.inverse(step))
        };
        let mut start = 0;
        let mut state = covered(self, 0);
        for step in 1..=line.steps {
            let now = covered(self, step);
            if now == state && step < line.steps {
                continue;
            }
            self.run(brightness, (start, step), &line, (state, hidden));
            start = step;
            state = now;
        }
    }

    fn point_deep(&mut self, at: Deep, brightness: f32, hidden: Hidden) {
        let hidden = if self.xray { Hidden::Dotted } else { hidden };
        let (x, y) = self.dot(at.x, at.y);
        match (self.covered(x, y, 1.0 / at.depth), hidden) {
            (false, _) => self.emit_point(brightness, false, (x, y)),
            (true, Hidden::Dotted) => {
                self.emit_point(brightness * DOTTED_ENERGY, true, (x, y));
            }
            (true, Hidden::Drop) => {}
        }
    }

    fn occlude(&mut self, corners: &[Deep]) {
        let Some(first) = corners.first() else {
            return;
        };
        let dot = |corner: &Deep| {
            let (x, y) = self.dot(corner.x, corner.y);
            (x, y, 1.0 / corner.depth)
        };
        let anchor = dot(first);
        let triangles: Vec<_> = corners[1..]
            .windows(2)
            .map(|pair| (dot(&pair[0]), dot(&pair[1])))
            .collect();
        for (b, c) in triangles {
            self.depth.fill_triangle(anchor, b, c);
        }
    }
}

impl SvgBeam {
    fn run(&mut self, energy: f32, run: (usize, usize), line: &Line, shown: (bool, Hidden)) {
        match shown {
            (false, _) => self.visible_run(energy, run, line),
            (true, Hidden::Dotted) => self.hidden_run(energy, run, line),
            (true, Hidden::Drop) => {}
        }
    }
}

impl SceneState {
    /// The scene as strokes over a `dots` grid, when the governor says a
    /// fresh frame is due (and a Tern frame's own minimum has passed); the
    /// caller keeps the last frame otherwise. Takes the same input, camera,
    /// models and picking book as [`Self::paint`], so [`Self::pick`],
    /// [`Self::reticle`] and [`Self::nearest_first`] answer for this frame.
    pub fn paint_svg(
        &mut self,
        dots: (usize, usize),
        mut view: SceneView<'_>,
        budget: usize,
    ) -> Option<(Vec<StrokeLayer>, (u32, u32))> {
        let now = Instant::now();
        let waited = self
            .last_stroke
            .is_none_or(|last| now.saturating_duration_since(last) >= MIN_INTERVAL);
        if !self.governor.due(now) || !waited {
            return None;
        }
        let dt = self.tick(now);
        self.new_scene();
        self.advance(dt, &mut view, now);
        let mut beam = SvgBeam::new(dots, self.xray, budget);
        let (frame, scratch) = self.frame_parts(dots, view.world.is_some());
        draw_scene_with(&frame, &mut beam, scratch);
        self.governor.painted(now);
        self.timing = true;
        let size = beam.size();
        Some((beam.finish(), size))
    }
}

#[cfg(test)]
#[path = "svg_tests.rs"]
mod tests;
