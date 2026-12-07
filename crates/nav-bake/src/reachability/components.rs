//! Movement components: the forward post-order and reverse component walks
//! that label dense cells, plus condensed-component SCC ids.

use std::collections::BTreeSet;

use api_read::snapshot::WorldTile;
use nav_planner::collision::WorldCollision;
use nav_planner::movement::step_ok;
use nav_planner::pack::PackError;

use super::grid::DIRS;

/// The base component of a dense cell: label 0 is "no component", label `n`
/// names component `n - 1`. Label 0 must not reach the subtraction: the
/// dev profile checks overflow, and the host-play build script bakes in it.
pub(super) fn label_of(labels: &[u32], cell: usize) -> Option<u32> {
    labels.get(cell)?.checked_sub(1)
}

/// The walk context one component traversal needs: the collision grid, the
/// dense walkable map and the tile/cell index pair.
struct Neighborhood<'a> {
    collision: &'a WorldCollision,
    cells: &'a [usize],
    dense: &'a [u32],
    at: &'a dyn Fn(usize) -> WorldTile,
    idx: &'a dyn Fn(WorldTile) -> Option<usize>,
}

impl Neighborhood<'_> {
    /// The dense ids reachable in one hop from `node`. `reverse` asks for
    /// the incoming steps: the other tile is `cur + d`, walking `-d` onto
    /// `cur`. Using `dest = from + step` for reverse edges collapses that
    /// other tile back to `cur` and makes every standable tile its own
    /// component.
    fn neighbors(&self, node: usize, reverse: bool) -> Vec<usize> {
        let cur = (self.at)(self.cells[node]);
        let mut out = Vec::new();
        for d in DIRS {
            let (from, step, other) = if reverse {
                let pred = WorldTile {
                    x: cur.x + d.0,
                    z: cur.z + d.1,
                    level: cur.level,
                };
                (pred, (-d.0, -d.1), pred)
            } else {
                let dest = WorldTile {
                    x: cur.x + d.0,
                    z: cur.z + d.1,
                    level: cur.level,
                };
                (cur, d, dest)
            };
            if !step_ok(self.collision, from, step) {
                continue;
            }
            let Some(di) = (self.idx)(other) else {
                continue;
            };
            let id = self.dense[di];
            if id != u32::MAX {
                out.push(id as usize);
            }
        }
        out
    }
}

/// Iterative post-order over the forward movement graph.
fn post_order(m: usize, hood: &Neighborhood<'_>) -> Vec<usize> {
    let mut seen = vec![false; m];
    let mut order = Vec::with_capacity(m);
    for seed in 0..m {
        if seen[seed] {
            continue;
        }
        seen[seed] = true;
        let mut stack = vec![(seed, 0usize)];
        let mut adj = hood.neighbors(seed, false);
        while let Some((node, next)) = stack.last_mut() {
            if *next < adj.len() {
                let n = adj[*next];
                *next += 1;
                if !seen[n] {
                    seen[n] = true;
                    stack.push((n, 0));
                    adj = hood.neighbors(n, false);
                }
            } else {
                order.push(*node);
                stack.pop();
                if let Some((prev, _)) = stack.last() {
                    adj = hood.neighbors(*prev, false);
                }
            }
        }
    }
    order
}

/// Reverse-graph component ids in post-order: one component per walk,
/// numbered from 1.
fn component_ids(
    order: Vec<usize>,
    m: usize,
    hood: &Neighborhood<'_>,
) -> Result<Vec<u32>, PackError> {
    let mut scc = vec![u32::MAX; m];
    let mut component = 0u32;
    for seed in order.into_iter().rev() {
        if scc[seed] != u32::MAX {
            continue;
        }
        component = component
            .checked_add(1)
            .ok_or_else(|| PackError::BadLength("movement component count overflows".into()))?;
        let mut stack = vec![seed];
        scc[seed] = component;
        while let Some(node) = stack.pop() {
            for n in hood.neighbors(node, true) {
                if scc[n] == u32::MAX {
                    scc[n] = component;
                    stack.push(n);
                }
            }
        }
    }
    Ok(scc)
}

/// One component label per dense cell: 0 = no component, `n` = component
/// `n - 1`.
pub(super) fn movement_labels(
    collision: &WorldCollision,
    cells: &[usize],
    dense: &[u32],
    at: &dyn Fn(usize) -> WorldTile,
    idx: &dyn Fn(WorldTile) -> Option<usize>,
) -> Result<Vec<u32>, PackError> {
    let hood = Neighborhood {
        collision,
        cells,
        dense,
        at,
        idx,
    };
    let order = post_order(cells.len(), &hood);
    let scc = component_ids(order, cells.len(), &hood)?;
    let mut labels = vec![0u32; dense.len()];
    for (dense_id, &cell) in cells.iter().enumerate() {
        labels[cell] = scc[dense_id];
    }
    Ok(labels)
}

/// Strongly connected component ids of a component DAG, by reverse
/// topological order.
pub(super) fn scc_ids(adj: &[BTreeSet<u32>]) -> Vec<u32> {
    let n = adj.len();
    let rev = reverse_adjacency(adj, n);
    let order = reverse_post_order(adj, n);
    assign_scc_ids(order, &rev, n)
}

/// The reverse adjacency: for every node, the nodes pointing at it.
fn reverse_adjacency(adj: &[BTreeSet<u32>], n: usize) -> Vec<Vec<usize>> {
    let mut rev = vec![Vec::new(); n];
    for (src, dests) in adj.iter().enumerate() {
        for &dst in dests {
            rev[dst as usize].push(src);
        }
    }
    rev
}

/// Iterative post-order over the component DAG.
fn reverse_post_order(adj: &[BTreeSet<u32>], n: usize) -> Vec<usize> {
    let mut seen = vec![false; n];
    let mut order = Vec::new();
    for seed in 0..n {
        if seen[seed] {
            continue;
        }
        seen[seed] = true;
        let mut stack = vec![(
            seed,
            adj[seed].iter().map(|&d| d as usize).collect::<Vec<_>>(),
            0usize,
        )];
        while let Some((node, dests, next)) = stack.last_mut() {
            if *next < dests.len() {
                let n = dests[*next];
                *next += 1;
                if !seen[n] {
                    seen[n] = true;
                    let child = adj[n].iter().map(|&d| d as usize).collect::<Vec<_>>();
                    stack.push((n, child, 0));
                }
            } else {
                order.push(*node);
                stack.pop();
            }
        }
    }
    order
}

/// Component ids assigned by walking the reverse adjacency from each
/// post-order seed.
fn assign_scc_ids(order: Vec<usize>, rev: &[Vec<usize>], n: usize) -> Vec<u32> {
    let mut scc = vec![0u32; n];
    let mut id = 0u32;
    let mut assigned = vec![false; n];
    for seed in order.into_iter().rev() {
        if assigned[seed] {
            continue;
        }
        let mut stack = vec![seed];
        assigned[seed] = true;
        scc[seed] = id;
        while let Some(node) = stack.pop() {
            for &p in &rev[node] {
                if !assigned[p] {
                    assigned[p] = true;
                    scc[p] = id;
                    stack.push(p);
                }
            }
        }
        id += 1;
    }
    scc
}

/// The condensed adjacency: base components collapsed through `condensed`.
pub(super) fn condensed_adjacency(
    uncond_adj: &[BTreeSet<u32>],
    condensed: &[u32],
    condensed_count: usize,
) -> Vec<BTreeSet<u32>> {
    let mut condensed_adj = vec![BTreeSet::<u32>::new(); condensed_count];
    for (src, dests) in uncond_adj.iter().enumerate() {
        let s = condensed[src];
        for &dst in dests {
            let d = condensed[dst as usize];
            if s != d {
                condensed_adj[s as usize].insert(d);
            }
        }
    }
    condensed_adj
}
