use super::{Pix2D, Pix3DDraw, TextureMap, TextureSpace, TextureSpan};

#[derive(Clone, Copy)]
struct Step {
    x: i32,
    shade: i32,
}

#[derive(Clone, Copy)]
struct Edge {
    x: i32,
    shade: i32,
    step: Step,
}

impl Edge {
    fn start(x: i32, shade: i32, step: Step, y: i32) -> Self {
        let mut edge = Self {
            x: x.wrapping_shl(16),
            shade: shade.wrapping_shl(16),
            step,
        };
        if y < 0 {
            edge.x = edge.x.wrapping_sub(step.x.wrapping_mul(y));
            edge.shade = edge.shade.wrapping_sub(step.shade.wrapping_mul(y));
        }
        edge
    }

    fn advance(&mut self) {
        self.x = self.x.wrapping_add(self.step.x);
        self.shade = self.shade.wrapping_add(self.step.shade);
    }
}

pub(super) struct Scan {
    off: i32,
    u: i32,
    v: i32,
    w: i32,
    du: i32,
    dv: i32,
    dw: i32,
    width: i32,
}

impl Scan {
    fn seek(&mut self, dy: i32, off: i32) {
        self.u = self.u.wrapping_add(self.du.wrapping_mul(dy));
        self.v = self.v.wrapping_add(self.dv.wrapping_mul(dy));
        self.w = self.w.wrapping_add(self.dw.wrapping_mul(dy));
        self.off = off;
    }

    fn advance(&mut self) {
        self.off = self.off.wrapping_add(self.width);
        self.u = self.u.wrapping_add(self.du);
        self.v = self.v.wrapping_add(self.dv);
        self.w = self.w.wrapping_add(self.dw);
    }
}

pub(super) struct Corners {
    pub(super) x: [i32; 3],
    pub(super) y: [i32; 3],
    pub(super) shade: [i32; 3],
}

impl Corners {
    fn slope(&self, from: usize, to: usize) -> Step {
        let dy = self.y[to] - self.y[from];
        if dy == 0 {
            return Step { x: 0, shade: 0 };
        }
        Step {
            x: (self.x[to] - self.x[from])
                .wrapping_shl(16)
                .wrapping_div(dy),
            shade: (self.shade[to] - self.shade[from])
                .wrapping_shl(16)
                .wrapping_div(dy),
        }
    }

    fn steps(&self) -> [Step; 3] {
        [self.slope(0, 1), self.slope(1, 2), self.slope(2, 0)]
    }
}

struct Layout {
    y: [i32; 3],
    top: usize,
    mid: usize,
    bottom: usize,
    mid_is_next: bool,
}

impl Layout {
    fn new(y: [i32; 3], clip_max_y: i32) -> Option<Self> {
        let top = if y[0] <= y[1] && y[0] <= y[2] {
            0
        } else if y[1] <= y[2] {
            1
        } else {
            2
        };
        if y[top] >= clip_max_y {
            return None;
        }
        let (next, prev) = ((top + 1) % 3, (top + 2) % 3);
        let mut y = y;
        y[next] = y[next].min(clip_max_y);
        y[prev] = y[prev].min(clip_max_y);
        let mid_is_next = y[next] < y[prev];
        let (mid, bottom) = if mid_is_next {
            (next, prev)
        } else {
            (prev, next)
        };
        Some(Self {
            y,
            top,
            mid,
            bottom,
            mid_is_next,
        })
    }

    fn top_row(&self) -> i32 {
        self.y[self.top].max(0)
    }

    fn mid_row(&self) -> i32 {
        self.y[self.mid].max(0)
    }
}

struct Trapezoid {
    long: Edge,
    near: Edge,
    far: Edge,
}

impl Trapezoid {
    fn new(corners: &Corners, layout: &Layout) -> Self {
        let steps = corners.steps();
        let step_of = |a: usize, b: usize| steps[[0, 0, 2, 1][a + b]];
        let (top, mid, bottom) = (layout.top, layout.mid, layout.bottom);
        let edge = |vertex: usize, step: Step, y: i32| {
            Edge::start(corners.x[vertex], corners.shade[vertex], step, y)
        };
        Self {
            long: edge(top, step_of(top, bottom), layout.y[top]),
            near: edge(top, step_of(top, mid), layout.y[top]),
            far: edge(mid, step_of(mid, bottom), layout.y[mid]),
        }
    }

    fn long_left(&self, layout: &Layout) -> bool {
        let same_row = layout.top_row() == layout.mid_row();
        let (long, near, far) = (self.long.step.x, self.near.step.x, self.far.step.x);
        match (layout.top, layout.mid_is_next) {
            (0 | 1, true) => (!same_row && long < near) || (same_row && long > far),
            (0, false) => (same_row || near >= long) && (!same_row || far <= long),
            (2, true) => long < near,
            _ => near >= long,
        }
    }
}

fn ordered<'a>(
    long_left: bool,
    long: &'a mut Edge,
    short: &'a mut Edge,
) -> (&'a mut Edge, &'a mut Edge) {
    if long_left {
        (long, short)
    } else {
        (short, long)
    }
}

fn plane_terms(p: [i32; 3], q: [i32; 3]) -> (i32, i32, i32) {
    let cross = |a: usize, b: usize, shift: u32| {
        p[a].wrapping_mul(q[b])
            .wrapping_sub(p[b].wrapping_mul(q[a]))
            .wrapping_shl(shift)
    };
    (cross(0, 1, 14), cross(1, 2, 8), cross(2, 0, 5))
}

pub(super) fn basis(space: TextureSpace, width: i32) -> (Scan, [i32; 3]) {
    let TextureSpace { x, y, z } = space;
    let origin = [x[0], y[0], z[0]];
    let vertical = [x[0] - x[1], y[0] - y[1], z[0] - z[1]];
    let horizontal = [x[2] - x[0], y[2] - y[0], z[2] - z[0]];
    let (u, u_stride, du) = plane_terms(horizontal, origin);
    let (v, v_stride, dv) = plane_terms(vertical, origin);
    let (w, w_stride, dw) = plane_terms(horizontal, vertical);
    let scan = Scan {
        off: 0,
        u,
        v,
        w,
        du,
        dv,
        dw,
        width,
    };
    (scan, [u_stride, v_stride, w_stride])
}

impl Pix3DDraw {
    pub(super) fn fill_textured_triangle(
        &self,
        surface: &mut Pix2D,
        map: &TextureMap<'_>,
        mut scan: Scan,
        corners: &Corners,
    ) {
        let Some(layout) = Layout::new(corners.y, surface.clip_max_y) else {
            return;
        };
        let mut shape = Trapezoid::new(corners, &layout);
        let (top_row, mid_row) = (layout.top_row(), layout.mid_row());
        scan.seek(top_row - self.origin_y, self.scanline[top_row as usize]);
        let long_left = shape.long_left(&layout);
        let rows_near = mid_row - top_row;
        let rows_far = layout.y[layout.bottom] - mid_row;
        let near = ordered(long_left, &mut shape.long, &mut shape.near);
        self.fill_rows(surface, map, &mut scan, rows_near, near);
        let far = ordered(long_left, &mut shape.long, &mut shape.far);
        self.fill_rows(surface, map, &mut scan, rows_far, far);
    }

    fn fill_rows(
        &self,
        surface: &mut Pix2D,
        map: &TextureMap<'_>,
        scan: &mut Scan,
        rows: i32,
        edges: (&mut Edge, &mut Edge),
    ) {
        let (left, right) = edges;
        for _ in 0..rows {
            self.texture_raster(
                surface,
                map,
                TextureSpan {
                    x_a: left.x >> 16,
                    x_b: right.x >> 16,
                    off: scan.off,
                    u: scan.u,
                    v: scan.v,
                    w: scan.w,
                    shade_a: left.shade >> 8,
                    shade_b: right.shade >> 8,
                },
            );
            left.advance();
            right.advance();
            scan.advance();
        }
    }
}
