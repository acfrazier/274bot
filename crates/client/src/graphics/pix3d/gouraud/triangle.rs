use super::super::super::pix2d::Pix2D;
use super::super::types::Pix3DDraw;

#[derive(Clone, Copy)]
pub(super) struct Vertex {
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) colour: i32,
}

#[derive(Clone, Copy)]
struct Step {
    x: i32,
    colour: i32,
}

impl Step {
    fn between(from: Vertex, to: Vertex) -> Self {
        if to.y == from.y {
            return Self { x: 0, colour: 0 };
        }
        let dy = to.y - from.y;
        Self {
            x: (to.x - from.x).wrapping_shl(16).wrapping_div(dy),
            colour: (to.colour - from.colour).wrapping_shl(15).wrapping_div(dy),
        }
    }
}

#[derive(Clone, Copy)]
struct TriSteps {
    ab: Step,
    bc: Step,
    ac: Step,
}

#[derive(Clone, Copy)]
struct TriEdges {
    long: Step,
    short1: Step,
    short2: Step,
}

#[derive(Clone, Copy)]
struct Edge {
    x: i32,
    colour: i32,
    step: Step,
}

impl Edge {
    fn start(v: Vertex, step: Step) -> Self {
        let mut edge = Self {
            x: v.x.wrapping_shl(16),
            colour: v.colour.wrapping_shl(15),
            step,
        };
        if v.y < 0 {
            edge.x = edge.x.wrapping_sub(step.x.wrapping_mul(v.y));
            edge.colour = edge.colour.wrapping_sub(step.colour.wrapping_mul(v.y));
        }
        edge
    }

    fn advance(&mut self) {
        self.x = self.x.wrapping_add(self.step.x);
        self.colour = self.colour.wrapping_add(self.step.colour);
    }
}

#[derive(Clone, Copy)]
struct Run {
    rows: i32,
    row: i32,
    long_first: bool,
}

struct TieSteps {
    differs: bool,
    tied: bool,
}

fn tie_aware(y0: i32, y1: i32, steps: TieSteps) -> bool {
    (y0 != y1 && steps.differs) || (y0 == y1 && steps.tied)
}

impl Pix3DDraw {
    pub(super) fn raster_triangle(&self, surface: &mut Pix2D, v: [Vertex; 3]) {
        let [a, b, c] = v;
        let steps = TriSteps {
            ab: Step::between(a, b),
            bc: Step::between(b, c),
            ac: Step::between(c, a),
        };
        if a.y <= b.y && a.y <= c.y {
            self.triangle_top_a(surface, v, steps);
        } else if b.y <= c.y {
            self.triangle_top_b(surface, v, steps);
        } else {
            self.triangle_top_c(surface, v, steps);
        }
    }

    fn triangle_top_a(&self, surface: &mut Pix2D, v: [Vertex; 3], s: TriSteps) {
        let [a, mut b, mut c] = v;
        if a.y >= surface.clip_max_y {
            return;
        }
        b.y = b.y.min(surface.clip_max_y);
        c.y = c.y.min(surface.clip_max_y);
        let ay = a.y.max(0);
        if b.y < c.y {
            let long_first = tie_aware(
                ay,
                b.y.max(0),
                TieSteps {
                    differs: s.ac.x < s.ab.x,
                    tied: s.ac.x > s.bc.x,
                },
            );
            let edges = TriEdges {
                long: s.ac,
                short1: s.ab,
                short2: s.bc,
            };
            self.fill_sections(surface, [a, b, c], edges, long_first);
        } else {
            let short_first = tie_aware(
                ay,
                c.y.max(0),
                TieSteps {
                    differs: s.ac.x < s.ab.x,
                    tied: s.bc.x > s.ab.x,
                },
            );
            let edges = TriEdges {
                long: s.ab,
                short1: s.ac,
                short2: s.bc,
            };
            self.fill_sections(surface, [a, c, b], edges, !short_first);
        }
    }

    fn triangle_top_b(&self, surface: &mut Pix2D, v: [Vertex; 3], s: TriSteps) {
        let [mut a, b, mut c] = v;
        if b.y >= surface.clip_max_y {
            return;
        }
        c.y = c.y.min(surface.clip_max_y);
        a.y = a.y.min(surface.clip_max_y);
        if c.y < a.y {
            let long_first = tie_aware(
                b.y.max(0),
                c.y.max(0),
                TieSteps {
                    differs: s.ab.x < s.bc.x,
                    tied: s.ab.x > s.ac.x,
                },
            );
            let edges = TriEdges {
                long: s.ab,
                short1: s.bc,
                short2: s.ac,
            };
            self.fill_sections(surface, [b, c, a], edges, long_first);
        } else {
            let edges = TriEdges {
                long: s.bc,
                short1: s.ab,
                short2: s.ac,
            };
            self.fill_sections(surface, [b, a, c], edges, s.ab.x >= s.bc.x);
        }
    }

    fn triangle_top_c(&self, surface: &mut Pix2D, v: [Vertex; 3], s: TriSteps) {
        let [mut a, mut b, c] = v;
        if c.y >= surface.clip_max_y {
            return;
        }
        a.y = a.y.min(surface.clip_max_y);
        b.y = b.y.min(surface.clip_max_y);
        if a.y < b.y {
            let edges = TriEdges {
                long: s.bc,
                short1: s.ac,
                short2: s.ab,
            };
            self.fill_sections(surface, [c, a, b], edges, s.bc.x < s.ac.x);
        } else {
            let edges = TriEdges {
                long: s.ac,
                short1: s.bc,
                short2: s.ab,
            };
            self.fill_sections(surface, [c, b, a], edges, s.bc.x >= s.ac.x);
        }
    }

    fn fill_sections(&self, surface: &mut Pix2D, v: [Vertex; 3], e: TriEdges, long_first: bool) {
        let [p, m, l] = v;
        let top = p.y.max(0);
        let mid = m.y.max(0);
        let mut long = Edge::start(p, e.long);
        let mut near = Edge::start(p, e.short1);
        let mut far = Edge::start(m, e.short2);
        let row = self.scanline[top as usize];
        let first = Run {
            rows: mid - top,
            row,
            long_first,
        };
        let row = self.fill_run(surface, &mut long, &mut near, first);
        let second = Run {
            rows: l.y - mid,
            row,
            long_first,
        };
        self.fill_run(surface, &mut long, &mut far, second);
    }

    fn fill_run(&self, surface: &mut Pix2D, long: &mut Edge, short: &mut Edge, run: Run) -> i32 {
        let mut row = run.row;
        for _ in 0..run.rows {
            let (left, right) = if run.long_first {
                (*long, *short)
            } else {
                (*short, *long)
            };
            self.gouraud_raster(
                surface,
                left.x >> 16,
                right.x >> 16,
                left.colour >> 7,
                right.colour >> 7,
                row,
            );
            long.advance();
            short.advance();
            row = row.wrapping_add(surface.width);
        }
        row
    }
}
