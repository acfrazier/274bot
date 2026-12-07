//! Atlas grid geometry: cell indexing, the standable scan, component sizes
//! and the movement adjacency built from labelled walkable cells.

use std::collections::BTreeSet;

use api_read::snapshot::WorldTile;
use nav_planner::collision::WorldCollision;
use nav_planner::movement::step_ok;

use super::components::label_of;

pub(super) const DIRS: [(i32, i32); 8] = [
    (0, 1),
    (1, 0),
    (0, -1),
    (-1, 0),
    (1, 1),
    (1, -1),
    (-1, 1),
    (-1, -1),
];

/// Dense-cell index of a tile inside the collision grid, `None` when the
/// tile is off-grid or on a level outside 0..4.
pub(super) fn cell_indexer<'a>(
    collision: &'a WorldCollision,
    plane: usize,
) -> impl Fn(WorldTile) -> Option<usize> + 'a {
    move |tile: WorldTile| -> Option<usize> {
        if !(0..4).contains(&tile.level) {
            return None;
        }
        let x = tile.x - collision.origin.x;
        let z = tile.z - collision.origin.z;
        if x < 0 || z < 0 {
            return None;
        }
        let (x, z) = (x as usize, z as usize);
        if x >= collision.width || z >= collision.height {
            return None;
        }
        Some(tile.level as usize * plane + z * collision.width + x)
    }
}

/// The world tile of one dense cell index.
pub(super) fn tile_at<'a>(
    collision: &'a WorldCollision,
    plane: usize,
) -> impl Fn(usize) -> WorldTile + 'a {
    move |i: usize| -> WorldTile {
        let level = (i / plane) as i32;
        let rem = i % plane;
        WorldTile {
            x: collision.origin.x + (rem % collision.width) as i32,
            z: collision.origin.z + (rem / collision.width) as i32,
            level,
        }
    }
}

/// The dense walkable map (`u32::MAX` = not walkable) and the ordered list
/// of walkable cell indices.
pub(super) fn scan_standable(
    collision: &WorldCollision,
    n: usize,
    at: &dyn Fn(usize) -> WorldTile,
) -> (Vec<u32>, Vec<usize>) {
    let mut dense = vec![u32::MAX; n];
    let mut cells = Vec::new();
    for (i, slot) in dense.iter_mut().enumerate() {
        if collision.standable(at(i)) {
            *slot = cells.len() as u32;
            cells.push(i);
        }
    }
    (dense, cells)
}

/// One entry per movement component: its walkable tile count.
pub(super) fn base_sizes(labels: &[u32], base_count: u32) -> Vec<u32> {
    let mut base_sizes = vec![0u32; base_count as usize];
    for &label in labels {
        if label > 0 {
            base_sizes[label as usize - 1] += 1;
        }
    }
    base_sizes
}

/// Movement adjacency between labelled components: one arc per legal step
/// that leaves a cell's component.
pub(super) fn movement_adjacency(
    collision: &WorldCollision,
    cells: &[usize],
    labels: &[u32],
    at: &dyn Fn(usize) -> WorldTile,
    idx: &dyn Fn(WorldTile) -> Option<usize>,
    base_count: u32,
) -> Vec<BTreeSet<u32>> {
    let mut movement_adj = vec![BTreeSet::<u32>::new(); base_count as usize];
    for &cell in cells {
        let cur = at(cell);
        let Some(src) = label_of(labels, cell) else {
            continue;
        };
        for d in DIRS {
            if !step_ok(collision, cur, d) {
                continue;
            }
            let next = WorldTile {
                x: cur.x + d.0,
                z: cur.z + d.1,
                level: cur.level,
            };
            let Some(ni) = idx(next) else {
                continue;
            };
            let Some(dst) = label_of(labels, ni) else {
                continue;
            };
            if dst != src {
                movement_adj[src as usize].insert(dst);
            }
        }
    }
    movement_adj
}
