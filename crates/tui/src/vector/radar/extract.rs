use api::snapshot::WorldTile;
use nav_planner::collision::WorldCollision;
use nav_planner::paint::{collision_at, FaceBits};

use super::{
    ExtractView, WorldSeg, DIR4, MIN_BLOCKED_TILES, MIN_WALL_TILES, SIMPLIFY_TILES, ZOOMS,
};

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

/// The padded extraction window in world tiles.
struct PaddedGrid {
    x0: i32,
    z0: i32,
    width: usize,
    height: usize,
}

impl PaddedGrid {
    fn new(collision: &WorldCollision, x_lo: i32, z_lo: i32, x_hi: i32, z_hi: i32) -> Self {
        let ox = collision.origin.x;
        let oz = collision.origin.z;
        let x0 = x_lo.saturating_sub(1).max(ox);
        let z0 = z_lo.saturating_sub(1).max(oz);
        let x1 = x_hi.saturating_add(1).min(ox + collision.width as i32);
        let z1 = z_hi.saturating_add(1).min(oz + collision.height as i32);
        Self {
            x0,
            z0,
            width: (x1 - x0) as usize,
            height: (z1 - z0) as usize,
        }
    }

    fn index_of(&self, x: i32, z: i32) -> Option<usize> {
        let lx = x - self.x0;
        let lz = z - self.z0;
        if lx < 0 || lz < 0 {
            return None;
        }
        let (lx, lz) = (lx as usize, lz as usize);
        if lx >= self.width || lz >= self.height {
            None
        } else {
            Some(lz * self.width + lx)
        }
    }
}

/// Saturating view AABB in world tiles, clipped to the collision grid.
fn extraction_aabb(collision: &WorldCollision, view: &ExtractView) -> Option<(i32, i32, i32, i32)> {
    let step = ZOOMS[view.zoom.min(ZOOMS.len() - 1)] as i32;
    let half_x = (i32::from(view.cols) * step) / 2 + 1;
    let half_z = (i32::from(view.rows) * step) / 2 + 1;
    let ox = collision.origin.x;
    let oz = collision.origin.z;
    let x_lo = view.centre.x.saturating_sub(half_x).max(ox);
    let z_lo = view.centre.z.saturating_sub(half_z).max(oz);
    let x_hi = view
        .centre
        .x
        .saturating_add(half_x)
        .min(ox + collision.width as i32);
    let z_hi = view
        .centre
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

fn perp_dist(px: f32, pz: f32, (ax, az): (f32, f32), (bx, bz): (f32, f32)) -> f32 {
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

fn farthest_point(pts: &[(f32, f32)], lo: usize, hi: usize) -> (usize, f32) {
    let (ax, az) = pts[lo];
    let (bx, bz) = pts[hi];
    let mut max_d = 0.0f32;
    let mut max_i = lo;
    for (i, &(px, pz)) in pts.iter().enumerate().take(hi).skip(lo + 1) {
        let d = perp_dist(px, pz, (ax, az), (bx, bz));
        if d > max_d {
            max_d = d;
            max_i = i;
        }
    }
    (max_i, max_d)
}

fn rdp_split(
    pts: &[(f32, f32)],
    lo: usize,
    hi: usize,
    keep: &mut [bool],
    stack: &mut Vec<(usize, usize)>,
) {
    if hi <= lo + 1 {
        return;
    }
    let (max_i, max_d) = farthest_point(pts, lo, hi);
    if max_d > SIMPLIFY_TILES {
        keep[max_i] = true;
        stack.push((lo, max_i));
        stack.push((max_i, hi));
    }
}

fn rdp_collect(pts: &[(f32, f32)], keep: &[bool], out: &mut Vec<WorldSeg>) {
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
        rdp_split(pts, lo, hi, keep, stack);
    }
    rdp_collect(pts, keep, out);
}

/// Reusable rebuild scratch. Capacity is retained across cache misses.
#[derive(Default)]
pub(super) struct OutlineScratch {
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

impl OutlineScratch {
    pub(super) fn rebuild(
        &mut self,
        collision: &WorldCollision,
        view: &ExtractView,
        out: &mut Vec<WorldSeg>,
    ) {
        out.clear();
        self.extract_unit(collision, view);
        self.chain_and_simplify(out);
    }

    fn large_blocked(&self, x: i32, z: i32, grid: &PaddedGrid) -> bool {
        let Some(i) = grid.index_of(x, z) else {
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

    fn extract_unit(&mut self, collision: &WorldCollision, view: &ExtractView) {
        self.unit.clear();
        let Some(aabb) = extraction_aabb(collision, view) else {
            return;
        };
        let (x_lo, z_lo, x_hi, z_hi) = aabb;
        let grid = PaddedGrid::new(collision, x_lo, z_lo, x_hi, z_hi);
        let level = view.centre.level;
        self.labels.clear();
        self.labels.resize(grid.width * grid.height, 0);
        self.mark_blocked(collision, &grid, level);
        self.component_sizes(&grid);
        self.emit_blocked_edges(&grid, aabb);
        self.emit_tile_edges(collision, aabb, level);
        self.unit.sort_unstable_by_key(|e| (e.x0, e.z0, e.x1, e.z1));
        self.unit.dedup_by(|a, b| {
            let same = a.x0 == b.x0 && a.z0 == b.z0 && a.x1 == b.x1 && a.z1 == b.z1;
            if same {
                b.wall &= a.wall;
            }
            same
        });
    }

    fn mark_blocked(&mut self, collision: &WorldCollision, grid: &PaddedGrid, level: i32) {
        for z in grid.z0..grid.z0 + grid.height as i32 {
            for x in grid.x0..grid.x0 + grid.width as i32 {
                let t = WorldTile { x, z, level };
                if collision_at(collision, t).blocked {
                    if let Some(i) = grid.index_of(x, z) {
                        self.labels[i] = u32::MAX;
                    }
                }
            }
        }
    }

    fn component_sizes(&mut self, grid: &PaddedGrid) {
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
                let cx = grid.x0 + (cur % grid.width) as i32;
                let cz = grid.z0 + (cur / grid.width) as i32;
                for &(dx, dz) in &DIR4 {
                    let Some(ni) = grid.index_of(cx + dx, cz + dz) else {
                        continue;
                    };
                    if self.labels[ni] == u32::MAX {
                        self.labels[ni] = id;
                        self.queue.push(ni);
                    }
                }
            }
        }
    }

    fn emit_blocked_edges(&mut self, grid: &PaddedGrid, aabb: (i32, i32, i32, i32)) {
        let (x_lo, z_lo, x_hi, z_hi) = aabb;
        for z in z_lo..z_hi {
            for x in x_lo..x_hi {
                if !self.large_blocked(x, z, grid) {
                    continue;
                }
                for &(dx, dz) in &DIR4 {
                    if !self.large_blocked(x + dx, z + dz, grid) {
                        let ((ax, az), (bx, bz)) = shared_edge(x, z, dx, dz);
                        self.unit.push(LatticeEdge::new(ax, az, bx, bz, false));
                    }
                }
            }
        }
    }

    fn emit_tile_edges(
        &mut self,
        collision: &WorldCollision,
        aabb: (i32, i32, i32, i32),
        level: i32,
    ) {
        let (x_lo, z_lo, x_hi, z_hi) = aabb;
        for z in z_lo..z_hi {
            for x in x_lo..x_hi {
                let t = WorldTile { x, z, level };
                let faces = collision_at(collision, t);
                self.push_wall_edges(faces, x, z);
            }
        }
    }

    fn push_wall_edges(&mut self, faces: FaceBits, x: i32, z: i32) {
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

    fn chain_and_simplify(&mut self, out: &mut Vec<WorldSeg>) {
        if self.unit.is_empty() {
            return;
        }
        self.intern_vertices();
        self.intern_edge_ends();
        self.count_degrees();
        self.build_edge_offsets();
        self.walk_chains(out);
    }

    fn intern_vertices(&mut self) {
        self.verts.clear();
        for e in &self.unit {
            self.verts.push((e.x0, e.z0));
            self.verts.push((e.x1, e.z1));
        }
        self.verts.sort_unstable();
        self.verts.dedup();
    }

    fn intern_edge_ends(&mut self) {
        self.ends.clear();
        for e in &self.unit {
            let a = self.verts.binary_search(&(e.x0, e.z0)).expect("interned") as u32;
            let b = self.verts.binary_search(&(e.x1, e.z1)).expect("interned") as u32;
            self.ends.push((a, b));
        }
    }

    fn count_degrees(&mut self) {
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
    }

    fn build_edge_offsets(&mut self) {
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
    }

    fn walk_chains(&mut self, out: &mut Vec<WorldSeg>) {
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
        while let Some(next) = self.advance_edge(start, ei, &mut cur, &mut wall_only, &mut n_edges)
        {
            ei = next;
        }
        if wall_only && n_edges < MIN_WALL_TILES {
            return;
        }
        let closed = self.chain.len() >= 4 && self.chain.first() == self.chain.last();
        let chain = std::mem::take(&mut self.chain);
        self.simplify_chain(&chain, closed, out);
        self.chain = chain;
    }

    fn advance_edge(
        &mut self,
        start: usize,
        ei: usize,
        cur: &mut usize,
        wall_only: &mut bool,
        n_edges: &mut usize,
    ) -> Option<usize> {
        self.used[ei] = true;
        *n_edges += 1;
        *wall_only &= self.unit[ei].wall;
        let (a, b) = self.ends[ei];
        let next = if a == *cur as u32 { b } else { a } as usize;
        self.chain
            .push((self.verts[next].0 as f32, self.verts[next].1 as f32));
        *cur = next;
        if *cur == start {
            return None;
        }
        if self.deg[*cur] != 2 {
            return None;
        }
        self.unused_edge(*cur)
    }

    fn simplify_chain(&mut self, chain: &[(f32, f32)], closed: bool, out: &mut Vec<WorldSeg>) {
        if chain.len() < 2 {
            return;
        }
        if !closed || chain.len() < 4 {
            rdp_emit(chain, &mut self.keep, &mut self.stack, out);
            return;
        }
        let ring = &chain[..chain.len() - 1];
        if ring.len() < 3 {
            rdp_emit(chain, &mut self.keep, &mut self.stack, out);
            return;
        }
        let (a, b) = diameter(ring);
        fill_arc(ring, a, b, &mut self.path);
        rdp_emit(&self.path, &mut self.keep, &mut self.stack, out);
        fill_arc(ring, b, a, &mut self.path);
        rdp_emit(&self.path, &mut self.keep, &mut self.stack, out);
    }
}
