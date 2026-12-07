//! Paint sidecar tables: the legacy run list of reachable cells and the
//! scatter run list of cells a player can step off.

use api_read::snapshot::WorldTile;
use nav_planner::collision::WorldCollision;
use nav_planner::paint::{bake_reach, can_step_off};
use nav_planner::reachability::CellRun;
use nav_planner::transport::TransportGraph;

/// The legacy paint tables: reachable-cell runs plus scatter runs.
pub(super) struct PaintTables {
    pub(super) legacy_paint: Vec<CellRun>,
    pub(super) scatter: Vec<CellRun>,
}

/// The painted reach tables: legacy runs over the reach bits, plus the
/// scatter runs of step-off cells.
pub(super) fn bake_paint(
    collision: &WorldCollision,
    compact: &TransportGraph,
    n: usize,
    at: &dyn Fn(usize) -> WorldTile,
) -> PaintTables {
    let reach_bits = bake_reach(collision, compact);
    let legacy_paint = bit_runs(&reach_bits, n);
    let scatter = scatter_runs(collision, &reach_bits, n, at);
    PaintTables {
        legacy_paint,
        scatter,
    }
}

/// Runs of consecutive set bits in `bits`, over the first `n` cells.
fn bit_runs(bits: &[u64], n: usize) -> Vec<CellRun> {
    let mut runs = Vec::new();
    let mut i = 0usize;
    while i < n {
        let word = bits.get(i / 64).copied().unwrap_or(0);
        if (word >> (i % 64)) & 1 == 0 {
            i += 1;
            continue;
        }
        let first = i as u32;
        i += 1;
        while i < n {
            let word = bits.get(i / 64).copied().unwrap_or(0);
            if (word >> (i % 64)) & 1 == 0 {
                break;
            }
            i += 1;
        }
        runs.push(CellRun {
            first,
            count: i as u32 - first,
        });
    }
    runs
}

/// Runs of the cells a player can step off: standable, reachable and with
/// a legal step off the tile.
fn scatter_runs(
    collision: &WorldCollision,
    bits: &[u64],
    n: usize,
    at: &dyn Fn(usize) -> WorldTile,
) -> Vec<CellRun> {
    let plane = collision.width * collision.height;
    let mut marked = vec![false; n];
    for (i, slot) in marked.iter_mut().enumerate().take(plane.min(n)) {
        let tile = at(i);
        if !collision.standable(tile) {
            continue;
        }
        let word = bits.get(i / 64).copied().unwrap_or(0);
        if (word >> (i % 64)) & 1 == 0 {
            continue;
        }
        if can_step_off(collision, tile) {
            *slot = true;
        }
    }
    let words: Vec<u64> = marked
        .chunks(64)
        .map(|chunk| {
            let mut word = 0u64;
            for (b, &on) in chunk.iter().enumerate() {
                if on {
                    word |= 1 << b;
                }
            }
            word
        })
        .collect();
    bit_runs(&words, plane)
}
