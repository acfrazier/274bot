use super::*;
use std::future::Future;

mod bounds;
mod cache;
mod cachekey;
mod collision;
mod components;
mod distances;
mod kernel;
mod landmark;
mod layers;
mod pack;
mod probes;
mod scene;
mod sparse;
mod stands;
mod view;
mod window;

pub use bounds::*;
pub use cachekey::*;
pub use kernel::{retain_arrival_candidates, retain_arrival_candidates_cooperative};
pub use pack::*;
pub use probes::*;
pub use scene::*;
pub use sparse::*;
pub use stands::*;
pub use view::*;

trait ArrivalYield {
    type YieldFuture: Future<Output = ()>;

    fn yield_unit(&mut self) -> Self::YieldFuture;
}

impl<Y, F> ArrivalYield for Y
where
    Y: FnMut() -> F,
    F: Future<Output = ()>,
{
    type YieldFuture = F;

    fn yield_unit(&mut self) -> Self::YieldFuture {
        self()
    }
}

const ARRIVAL_INIT_BATCH: usize = 1024;
const ARRIVAL_PAGE_SIDE: usize = 32;
const ARRIVAL_PAGE_CELLS: usize = ARRIVAL_PAGE_SIDE * ARRIVAL_PAGE_SIDE;
const ARRIVAL_PAGED: u16 = 1 << 10;
const WINDOW_MARK_WORDS: usize = ARRIVAL_PAGE_CELLS / u64::BITS as usize;

/// Bit-parallel forward layers for bounded cohorts of origins. Per-origin
/// vertex counts are bit-sliced, so a shared discovery increments all its
/// origins together. The eight-origin batch is the memory-bound shape: its
/// queue and state pages remain within the whole-call scratch ceiling.
/// A canonical shortest goal path orders its prefixes lexicographically in DIRS
/// order. Tracking paths before those prefixes also gives exact dequeue ranks
/// in the budget-crossing layer, without replaying each origin's flood.
const ARRIVAL_LAYER_BATCH: usize = 8;

async fn arrival_filled_vec<T: Copy, Y: ArrivalYield>(
    len: usize,
    value: T,
    yield_unit: &mut Y,
) -> Vec<T> {
    let mut values = Vec::with_capacity(len);
    let mut batch = 0;
    for _ in 0..len {
        values.push(value);
        batch += 1;
        if batch == ARRIVAL_INIT_BATCH {
            yield_unit.yield_unit().await;
            batch = 0;
        }
    }
    if batch != 0 {
        yield_unit.yield_unit().await;
    }
    values
}

/// The eight walk directions (N/E/S/W then the diagonals), the m8aq
/// `DIRS`. Posted `step` mask bit `i` is this entry: W E N S NW NE SW SE.
const DIRS: [(i32, i32); 8] = [
    (-1, 0),
    (1, 0),
    (0, -1),
    (0, 1),
    (-1, -1),
    (1, -1),
    (-1, 1),
    (1, 1),
];
const ORTHO: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];

/// Wall masks of `can_reach_adjacent_tile`, indexed by [`step_dir_bit`].
const ADJACENT_WALL_MASKS: [i32; 8] = [
    CollisionFlag::W_E,
    CollisionFlag::W_W,
    CollisionFlag::W_N,
    CollisionFlag::W_S,
    CollisionFlag::W_NE | CollisionFlag::W_N | CollisionFlag::W_E,
    CollisionFlag::W_NW | CollisionFlag::W_N | CollisionFlag::W_W,
    CollisionFlag::W_SE | CollisionFlag::W_S | CollisionFlag::W_E,
    CollisionFlag::W_SW | CollisionFlag::W_S | CollisionFlag::W_W,
];

fn step_dir_bit(dx: i32, dz: i32) -> Option<u32> {
    DIRS.iter().position(|&d| d == (dx, dz)).map(|i| i as u32)
}

/// `f & mask == 0` over a missing flag (out of bounds reads as closed).
fn flags_open(flags: Option<i32>, mask: i32) -> bool {
    flags.is_some_and(|f| f & mask == 0)
}

/// The player-walk mask an orthogonal step checks on its destination.
fn orthogonal_walk_flag(dx: i32, dz: i32) -> i32 {
    if dx == -1 {
        CollisionFlag::PL_WALK_E
    } else if dx == 1 {
        CollisionFlag::PL_WALK_W
    } else if dz == -1 {
        CollisionFlag::PL_WALK_N
    } else {
        CollisionFlag::PL_WALK_S
    }
}

/// Whether one step from `(lx, lz)` by `(dx, dz)` is clear: orthogonal
/// steps check the destination's player-walk mask, diagonals additionally
/// require both orthogonal legs (the m8aq `canStepLocal`).
#[inline]
fn can_step_local<F: Fn(i32, i32) -> Option<i32> + ?Sized>(
    flags: &F,
    lx: i32,
    lz: i32,
    dx: i32,
    dz: i32,
) -> bool {
    let (Some(nx), Some(nz)) = (lx.checked_add(dx), lz.checked_add(dz)) else {
        return false;
    };
    if dx == 0 && dz == 0 {
        return false;
    }
    if dx == 0 || dz == 0 {
        return flags_open(flags(nx, nz), orthogonal_walk_flag(dx, dz));
    }
    let (walk_flag, leg_dx, leg_dz) = match (dx, dz) {
        (-1, -1) => (CollisionFlag::PL_WALK_NE, -1, -1),
        (1, -1) => (CollisionFlag::PL_WALK_NW, 1, -1),
        (-1, 1) => (CollisionFlag::PL_WALK_SE, -1, 1),
        (1, 1) => (CollisionFlag::PL_WALK_SW, 1, 1),
        _ => return false,
    };
    flags_open(flags(nx, nz), walk_flag)
        && can_step_local(flags, lx, lz, leg_dx, 0)
        && can_step_local(flags, lx, lz, 0, leg_dz)
}

/// Whether the destination tile's wall mask toward `(dx, dz)` is clear
/// (the `adjacentOk` stop check).
fn can_reach_adjacent_tile<F: Fn(i32, i32) -> Option<i32> + ?Sized>(
    flags: &F,
    nx: i32,
    nz: i32,
    dx: i32,
    dz: i32,
) -> bool {
    let Some(bit) = step_dir_bit(dx, dz) else {
        return false;
    };
    let Some(f) = flags(nx, nz) else {
        return false;
    };
    f & ADJACENT_WALL_MASKS[bit as usize] == 0
}

#[derive(Default)]
struct ReachScratch {
    seen: std::collections::HashSet<(i32, i32)>,
    queue: Vec<(i32, i32)>,
}
impl ReachScratch {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            seen: std::collections::HashSet::with_capacity(capacity),
            queue: Vec::with_capacity(capacity),
        }
    }
}

/// One bounded local BFS: flag source, endpoints, budget and stop rule.
struct LocalReach<'a, F>
where
    F: Fn(i32, i32) -> Option<i32> + ?Sized,
{
    flags: &'a F,
    from: (i32, i32),
    to: (i32, i32),
    max_steps: u32,
    adjacent_ok: bool,
}

/// BFS over `can_step_local` (the m8aq `canReachLocal`).
fn can_reach_local<F: Fn(i32, i32) -> Option<i32> + ?Sized>(
    reach: &LocalReach<'_, F>,
    scratch: &mut ReachScratch,
) -> bool {
    if (reach.flags)(reach.from.0, reach.from.1).is_none() {
        return false;
    }
    scratch.seen.clear();
    scratch.queue.clear();
    scratch.seen.insert(reach.from);
    scratch.queue.push(reach.from);
    let mut head = 0usize;
    while head < scratch.queue.len() {
        let cur = scratch.queue[head];
        head += 1;
        if cur == reach.to {
            return true;
        }
        if reached_adjacent_stop(reach, cur) {
            return true;
        }
        if head as u64 > u64::from(reach.max_steps) {
            return false;
        }
        bfs_expand(reach, scratch, cur);
    }
    false
}

/// The `adjacent_ok` stop check: one orthogonal step from `cur` to `to`
/// with an open wall edge at the destination.
fn reached_adjacent_stop<F: Fn(i32, i32) -> Option<i32> + ?Sized>(
    reach: &LocalReach<'_, F>,
    cur: (i32, i32),
) -> bool {
    reach.adjacent_ok
        && u64::from(cur.0.abs_diff(reach.to.0)) + u64::from(cur.1.abs_diff(reach.to.1)) == 1
        && can_reach_adjacent_tile(
            reach.flags,
            reach.to.0,
            reach.to.1,
            reach.to.0 - cur.0,
            reach.to.1 - cur.1,
        )
}

/// Enqueue every unvisited neighbor one `can_step_local` step away.
fn bfs_expand<F: Fn(i32, i32) -> Option<i32> + ?Sized>(
    reach: &LocalReach<'_, F>,
    scratch: &mut ReachScratch,
    cur: (i32, i32),
) {
    for (dx, dz) in DIRS {
        let (Some(nx), Some(nz)) = (cur.0.checked_add(dx), cur.1.checked_add(dz)) else {
            continue;
        };
        let next = (nx, nz);
        if !scratch.seen.contains(&next) && can_step_local(reach.flags, cur.0, cur.1, dx, dz) {
            scratch.seen.insert(next);
            scratch.queue.push(next);
        }
    }
}

async fn can_reach_local_cooperative<F, Y: ArrivalYield>(
    reach: &LocalReach<'_, F>,
    scratch: &mut ReachScratch,
    yield_unit: &mut Y,
) -> bool
where
    F: Fn(i32, i32) -> Option<i32> + ?Sized,
{
    if (reach.flags)(reach.from.0, reach.from.1).is_none() {
        return false;
    }
    clear_reach_scratch(scratch, yield_unit).await;
    scratch.seen.insert(reach.from);
    scratch.queue.push(reach.from);
    let mut head = 0usize;
    while head < scratch.queue.len() {
        let cur = scratch.queue[head];
        head += 1;
        if cur == reach.to {
            return true;
        }
        if reached_adjacent_stop(reach, cur) {
            return true;
        }
        if head as u64 > u64::from(reach.max_steps) {
            return false;
        }
        bfs_expand(reach, scratch, cur);
        yield_unit.yield_unit().await;
    }
    false
}

async fn clear_reach_scratch<Y: ArrivalYield>(scratch: &mut ReachScratch, yield_unit: &mut Y) {
    if !scratch.seen.is_empty() {
        for _ in scratch.seen.drain() {
            yield_unit.yield_unit().await;
        }
    }
    scratch.queue.clear();
}

fn pack_u64_bitset_to_u32(words: &[u64], nbits: usize) -> Vec<u32> {
    let nwords = nbits.div_ceil(32);
    let mut out = vec![0u32; nwords];
    for (i, &w) in words.iter().enumerate() {
        let lo = i * 2;
        if lo < nwords {
            out[lo] = w as u32;
        }
        let hi = lo + 1;
        if hi < nwords {
            out[hi] = (w >> 32) as u32;
        }
    }
    out
}
