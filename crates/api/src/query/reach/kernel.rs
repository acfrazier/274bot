use super::cache::ArrivalStepCache;
use super::collision::{is_arrived_window_cooperative, retain_arrival_with_collision};
use super::components::{arrival_components, sort_arrival_uncertain};
use super::distances::arrival_distances;
use super::landmark::{ArrivalLandmark, LandmarkGoals};
use super::layers::{ArrivalLayerContext, ArrivalLayers};
use super::window::{WindowArrivalProbe, WindowReachScratch};
use super::*;

mod groups;

use groups::process_uncertain_groups;

/// Collision input for the arrival kernel: optional boxed bounds and a
/// borrowed per-tile collision callback.
struct CollisionSource<C> {
    bounds: Option<ArrivalCollisionBounds>,
    at: C,
}

/// Prepared box geometry for the arrival kernel's flood and replay.
struct BoxContext {
    base: WorldTile,
    destination: WorldTile,
    target_flags: i32,
    side: usize,
    extent: i32,
    cells: usize,
    center: usize,
    budget: u32,
    radius: u32,
    page_capacity: usize,
}

/// Flood analysis shared across the kernel's classify and group phases.
struct BoxAnalysis<'a> {
    box_ctx: &'a BoxContext,
    box_flags: &'a [Option<i32>],
    goals: &'a [usize],
    depth: &'a [u32],
    outside: &'a [u32],
    goal_boundary: u32,
    exit_depth: &'a [u32],
    components: &'a [u32],
    component_facts: &'a [u8],
    prefix: &'a [u32],
    stride: usize,
}

/// Mutable work vectors threaded through the kernel's filter and group phases.
struct KernelWork<'a> {
    keep: &'a mut Vec<bool>,
    replay: &'a mut Vec<usize>,
    nearest_root: &'a mut Vec<u32>,
}

/// What the box analysis decided about one candidate.
enum CandidateDecision {
    Drop,
    Keep,
    Replay,
    Uncertain(usize),
}

impl<'a> BoxAnalysis<'a> {
    fn outside_goal_bound(&self, index: usize) -> u32 {
        if self.goal_boundary == u32::MAX {
            u32::MAX
        } else {
            self.outside[index]
        }
    }

    fn goal_lower_bound(&self, index: usize) -> u32 {
        self.depth[index].min(self.outside_goal_bound(index))
    }

    fn count_connected_square(&self, x: usize, z: usize, reach: usize) -> u32 {
        let side = self.box_ctx.side;
        if reach > x || reach > z || x + reach >= side || z + reach >= side {
            return u32::MAX;
        }
        let (x0, z0, x1, z1) = (x - reach, z - reach, x + reach + 1, z + reach + 1);
        let stride = self.stride;
        self.prefix[x1 * stride + z1] + self.prefix[x0 * stride + z0]
            - self.prefix[x0 * stride + z1]
            - self.prefix[x1 * stride + z0]
    }

    fn candidate_kept(&self, index: usize, x: usize, z: usize, d: u32) -> bool {
        let exit = self.exit_depth[index];
        let expansion = d.saturating_sub(exit);
        let budget = self.box_ctx.budget;
        let radius = self.box_ctx.radius;
        let extent = self.box_ctx.extent as usize;
        d <= radius
            || d <= exit
            || self.count_connected_square(x, z, d as usize) <= budget + 1
            || self.count_connected_square(extent, extent, radius as usize + expansion as usize)
                <= budget + 1
    }
}

impl KernelWork<'_> {
    fn undecided_candidate(
        &mut self,
        entry: (usize, usize),
        bounds: (Option<u32>, u32, bool),
        landmark: &ArrivalLandmark,
        analysis: &BoxAnalysis<'_>,
    ) -> bool {
        let (candidate, start) = entry;
        let (ball_depth, boundary, closed) = bounds;
        let root_distance = landmark.depth(start);
        self.nearest_root[candidate] = self.nearest_root[candidate].min(root_distance);
        if landmark.queue[0] == start {
            self.keep[candidate] = analysis
                .goals
                .iter()
                .any(|&goal| landmark.depth(goal) != u32::MAX);
            return false;
        }
        if root_distance != u32::MAX {
            if closed {
                self.keep[candidate] = landmark.goal_reachable(start);
                return false;
            }
            if let Some(ball_depth) = ball_depth {
                let upper = root_distance.saturating_add(analysis.depth[start]);
                if upper < ball_depth && upper <= boundary {
                    self.keep[candidate] = true;
                    return false;
                }
                if landmark.reversible(start)
                    && analysis
                        .goal_lower_bound(start)
                        .max(landmark.goal_lower.saturating_sub(root_distance))
                        > root_distance.saturating_add(ball_depth)
                {
                    return false;
                }
            }
        }
        true
    }
}

/// Box geometry for the kernel's flood. `None` means the caller should fall
/// back to the plain collision retain.
fn prepare_box(
    destination: WorldTile,
    radius: i32,
    collision_bounds: Option<ArrivalCollisionBounds>,
    target_flags: Option<i32>,
    candidates_empty: bool,
) -> Option<BoxContext> {
    let target_flags = target_flags?;
    if radius == 0 || candidates_empty {
        return None;
    }
    let extent = radius * 3 + 1;
    let (Some(base_x), Some(base_z)) = (
        destination.x.checked_sub(extent),
        destination.z.checked_sub(extent),
    ) else {
        return None;
    };
    let side = (extent * 2 + 1) as usize;
    Some(BoxContext {
        base: WorldTile {
            x: base_x,
            z: base_z,
            level: destination.level,
        },
        destination,
        target_flags,
        side,
        extent,
        cells: side * side,
        center: extent as usize * side + extent as usize,
        budget: (radius as u32 * 2 + 1).pow(2),
        radius: radius as u32,
        page_capacity: collision_bounds
            .and_then(ArrivalCollisionBounds::page_capacity_with_halo)
            .unwrap_or_default(),
    })
}

async fn fill_box_cache<C: Fn(WorldTile) -> Option<i32>, Y: ArrivalYield>(
    cached: &mut Vec<Option<i32>>,
    steps: &mut Vec<u16>,
    box_ctx: &BoxContext,
    collision_at: &C,
    yield_unit: &mut Y,
) {
    for index in 0..box_ctx.cells {
        let x = box_ctx.base.x.checked_add((index / box_ctx.side) as i32);
        let z = box_ctx.base.z.checked_add((index % box_ctx.side) as i32);
        cached.push(x.zip(z).and_then(|(x, z)| {
            collision_at(WorldTile {
                x,
                z,
                level: box_ctx.base.level,
            })
        }));
        steps.push(0);
        yield_unit.yield_unit().await;
    }
}

fn box_goals(cached: &[Option<i32>], box_ctx: &BoxContext) -> ([usize; 5], usize) {
    let side = box_ctx.side;
    let extent = box_ctx.extent;
    let flags = |x: i32, z: i32| cached[x as usize * side + z as usize];
    let mut goals = [box_ctx.center; 5];
    let mut goal_len = 1;
    if box_ctx.target_flags & CollisionFlag::SQ_BLOCKED != 0 {
        for (dx, dz) in ORTHO {
            if can_reach_adjacent_tile(&flags, extent, extent, -dx, -dz) {
                goals[goal_len] = (extent + dx) as usize * side + (extent + dz) as usize;
                goal_len += 1;
            }
        }
    }
    (goals, goal_len)
}

async fn mask_box<C: Fn(WorldTile) -> Option<i32>, Y: ArrivalYield>(
    cache: &mut ArrivalStepCache<'_, C>,
    box_ctx: &BoxContext,
    yield_unit: &mut Y,
) {
    let side = cache.side;
    let lo = (box_ctx.extent - box_ctx.radius as i32) as usize;
    let hi = (box_ctx.extent + box_ctx.radius as i32) as usize;
    for x in lo..=hi {
        for z in lo..=hi {
            cache.mask(x * side + z);
            yield_unit.yield_unit().await;
        }
    }
}

async fn mask_all_cells<C: Fn(WorldTile) -> Option<i32>, Y: ArrivalYield>(
    cache: &mut ArrivalStepCache<'_, C>,
    cells: usize,
    yield_unit: &mut Y,
) {
    for index in 0..cells {
        cache.mask(index);
        yield_unit.yield_unit().await;
    }
}

async fn collect_box_exits<C: Fn(WorldTile) -> Option<i32>, Y: ArrivalYield>(
    cache: &mut ArrivalStepCache<'_, C>,
    box_ctx: &BoxContext,
    yield_unit: &mut Y,
) -> Vec<usize> {
    let side = cache.side;
    let lo = (box_ctx.extent - box_ctx.radius as i32) as usize;
    let hi = (box_ctx.extent + box_ctx.radius as i32) as usize;
    let offsets = DIRS.map(|(dx, dz)| dx as isize * side as isize + dz as isize);
    let mut exits = Vec::with_capacity((hi - lo + 1) * 4);
    for x in lo..=hi {
        for z in lo..=hi {
            if x != lo && x != hi && z != lo && z != hi {
                yield_unit.yield_unit().await;
                continue;
            }
            let index = x * side + z;
            if box_exit_edge(cache, index, &offsets) {
                exits.push(index);
            }
            yield_unit.yield_unit().await;
        }
    }
    exits
}

fn box_exit_edge<C: Fn(WorldTile) -> Option<i32>>(
    cache: &ArrivalStepCache<'_, C>,
    index: usize,
    offsets: &[isize; 8],
) -> bool {
    cache.step(index) as u8 != 0
        && offsets.iter().enumerate().any(|(bit, &offset)| {
            cache.step(index) & (1 << bit) != 0
                && !cache.prepared(index.wrapping_add_signed(offset))
        })
}

async fn build_connected_prefix<Y: ArrivalYield>(
    connected: &[bool],
    side: usize,
    yield_unit: &mut Y,
) -> (Vec<u32>, usize) {
    let stride = side + 1;
    let mut prefix = arrival_filled_vec(stride * stride, 0u32, yield_unit).await;
    for x in 0..side {
        let mut row = 0;
        for z in 0..side {
            row += u32::from(connected[x * side + z]);
            prefix[(x + 1) * stride + z + 1] = prefix[x * stride + z + 1] + row;
            yield_unit.yield_unit().await;
        }
    }
    (prefix, stride)
}

async fn kernel_vectors<Y: ArrivalYield>(
    len: usize,
    yield_unit: &mut Y,
) -> (Vec<bool>, Vec<(usize, usize)>, Vec<usize>, Vec<u32>) {
    let keep = arrival_filled_vec(len, false, yield_unit).await;
    let uncertain = Vec::with_capacity(len);
    let replay = Vec::with_capacity(len);
    let nearest_root = arrival_filled_vec(len, u32::MAX, yield_unit).await;
    (keep, uncertain, replay, nearest_root)
}

fn classify_box_candidate(analysis: &BoxAnalysis<'_>, tile: WorldTile) -> CandidateDecision {
    let destination = analysis.box_ctx.destination;
    let radius = analysis.box_ctx.radius;
    let distance = tile
        .x
        .abs_diff(destination.x)
        .max(tile.z.abs_diff(destination.z));
    if tile.level != destination.level || distance > radius {
        return CandidateDecision::Drop;
    }
    if tile == destination {
        return CandidateDecision::Keep;
    }
    box_certificate_decision(analysis, tile)
}

fn box_certificate_decision(analysis: &BoxAnalysis<'_>, tile: WorldTile) -> CandidateDecision {
    let x = (tile.x - analysis.box_ctx.base.x) as usize;
    let z = (tile.z - analysis.box_ctx.base.z) as usize;
    let index = x * analysis.box_ctx.side + z;
    if analysis.box_flags[index].is_none() {
        return CandidateDecision::Drop;
    }
    if !flags_open(analysis.box_flags[index], CollisionFlag::SQ_BLOCKED) {
        return CandidateDecision::Replay;
    }
    let d = analysis.depth[index];
    if d != u32::MAX && analysis.candidate_kept(index, x, z, d) {
        return CandidateDecision::Keep;
    }
    let unreachable = d == u32::MAX
        && (analysis.goal_boundary == u32::MAX || analysis.outside[index] == u32::MAX);
    let component = analysis.components[index];
    let blocked = component != u32::MAX && analysis.component_facts[component as usize] == 0;
    if unreachable || blocked {
        return CandidateDecision::Drop;
    }
    CandidateDecision::Uncertain(index)
}

async fn classify_box_candidates<Y: ArrivalYield>(
    candidates: &[WorldTile],
    analysis: &BoxAnalysis<'_>,
    work: &mut KernelWork<'_>,
    uncertain: &mut Vec<(usize, usize)>,
    yield_unit: &mut Y,
) {
    for (candidate, item) in candidates.iter().enumerate() {
        match classify_box_candidate(analysis, *item) {
            CandidateDecision::Drop => {}
            CandidateDecision::Keep => work.keep[candidate] = true,
            CandidateDecision::Replay => work.replay.push(candidate),
            CandidateDecision::Uncertain(index) => uncertain.push((candidate, index)),
        }
        yield_unit.yield_unit().await;
    }
}

async fn retain_window_replay<C: Fn(WorldTile) -> Option<i32>, Y: ArrivalYield>(
    candidates: &mut Vec<WorldTile>,
    analysis: &BoxAnalysis<'_>,
    cache: &mut ArrivalStepCache<'_, C>,
    work: &mut KernelWork<'_>,
    yield_unit: &mut Y,
) {
    cache.clear_paged(yield_unit).await;
    let box_ctx = analysis.box_ctx;
    let scratch = if work.replay.is_empty() {
        WindowReachScratch::new(0, 0, 0, yield_unit).await
    } else {
        WindowReachScratch::new(
            box_ctx.cells,
            box_ctx.page_capacity,
            box_ctx.budget as usize * 8 + 1,
            yield_unit,
        )
        .await
    };
    let mut window_probe = WindowArrivalProbe {
        cache,
        goals: analysis.goals,
        base: box_ctx.base,
        side: box_ctx.side,
        scratch,
    };
    for &candidate in work.replay.as_slice() {
        work.keep[candidate] = is_arrived_window_cooperative(
            candidates[candidate],
            box_ctx.destination,
            box_ctx.radius as i32,
            &mut window_probe,
            yield_unit,
        )
        .await;
        yield_unit.yield_unit().await;
        window_probe.cache.clear_paged(yield_unit).await;
    }
    let original_len = candidates.len();
    let mut write = 0;
    for read in 0..original_len {
        let tile = candidates[read];
        if work.keep[read] {
            candidates[write] = tile;
            write += 1;
        }
        yield_unit.yield_unit().await;
    }
    candidates.truncate(write);
}

async fn run_arrival_kernel<C: Fn(WorldTile) -> Option<i32>, Y: ArrivalYield>(
    candidates: &mut Vec<WorldTile>,
    box_ctx: &BoxContext,
    collision: &CollisionSource<C>,
    yield_unit: &mut Y,
) {
    let mut cached = Vec::with_capacity(box_ctx.cells);
    let mut steps = Vec::with_capacity(box_ctx.cells);
    fill_box_cache(&mut cached, &mut steps, box_ctx, &collision.at, yield_unit).await;
    let goal_setup = box_goals(&cached, box_ctx);
    let goals = &goal_setup.0[..goal_setup.1];
    let mut cache = ArrivalStepCache {
        flags: &cached,
        steps,
        side: box_ctx.side,
        base: box_ctx.base,
        collision_at: &collision.at,
        pages: std::collections::HashMap::with_capacity(box_ctx.page_capacity),
        page_origins: Vec::with_capacity(box_ctx.page_capacity),
        page_flags: Vec::with_capacity(box_ctx.page_capacity),
    };
    mask_box(&mut cache, box_ctx, yield_unit).await;
    let exits = collect_box_exits(&mut cache, box_ctx, yield_unit).await;
    let exit_depth = arrival_distances::<true, _>(&cache, &exits, yield_unit)
        .await
        .0;
    let components = arrival_components(&cache, goals, yield_unit).await;
    mask_all_cells(&mut cache, box_ctx.cells, yield_unit).await;
    let dist = arrival_distances::<false, _>(&cache, goals, yield_unit).await;
    let prefix = build_connected_prefix(&dist.2, box_ctx.side, yield_unit).await;
    let analysis = BoxAnalysis {
        box_ctx,
        box_flags: &cached,
        goals,
        depth: &dist.0,
        outside: &dist.3,
        goal_boundary: dist.1,
        exit_depth: &exit_depth,
        components: &components.0,
        component_facts: &components.1,
        prefix: &prefix.0,
        stride: prefix.1,
    };
    let mut vectors = kernel_vectors(candidates.len(), yield_unit).await;
    let mut work = KernelWork {
        keep: &mut vectors.0,
        replay: &mut vectors.2,
        nearest_root: &mut vectors.3,
    };
    classify_box_candidates(candidates, &analysis, &mut work, &mut vectors.1, yield_unit).await;
    process_uncertain_groups(&mut vectors.1, &analysis, &mut cache, &mut work, yield_unit).await;
    retain_window_replay(candidates, &analysis, &mut cache, &mut work, yield_unit).await;
}

/// Filter packed radius goals with exactly the [`is_arrived`] predicate.
///
/// The cooperative form yields after every bounded cache, flood,
/// classification, replay, and retain unit so a caller can interleave it with
/// other work. The synchronous form drives the same future to completion with
/// a no-op yield.
pub fn retain_arrival_candidates(
    candidates: &mut Vec<WorldTile>,
    destination: WorldTile,
    radius: i32,
    collision_at: impl Fn(WorldTile) -> Option<i32>,
) {
    let mut yield_unit = || std::future::ready(());
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    let mut future = std::pin::pin!(retain_arrival_candidates_kernel(
        candidates,
        destination,
        radius,
        CollisionSource {
            bounds: None,
            at: collision_at,
        },
        &mut yield_unit,
    ));
    match future.as_mut().poll(&mut context) {
        std::task::Poll::Ready(()) => {}
        std::task::Poll::Pending => {
            panic!("the synchronous arrival driver received a pending yield")
        }
    }
}

/// Retain the candidates that satisfy the exact walk-arrival rule, yielding
/// after every bounded cache, flood, classification, replay, and retain unit.
///
/// `collision_bounds` declares the callback's valid domain and optional page
/// capacity; `collision_at` returns the tile's collision flags on a valid
/// tile and `None` elsewhere. Candidates outside the destination level or
/// radius are dropped; the rest keep the box's walk-arrival certificate or
/// replay through the window flood.
pub async fn retain_arrival_candidates_cooperative<C, Y, F>(
    candidates: &mut Vec<WorldTile>,
    destination: WorldTile,
    radius: i32,
    collision_bounds: ArrivalCollisionBounds,
    collision_at: C,
    yield_unit: &mut Y,
) where
    C: Fn(WorldTile) -> Option<i32>,
    Y: FnMut() -> F,
    F: Future<Output = ()>,
{
    retain_arrival_candidates_kernel(
        candidates,
        destination,
        radius,
        CollisionSource {
            bounds: Some(collision_bounds),
            at: collision_at,
        },
        yield_unit,
    )
    .await;
}

async fn retain_arrival_candidates_kernel<C, Y: ArrivalYield>(
    candidates: &mut Vec<WorldTile>,
    destination: WorldTile,
    radius: i32,
    collision: CollisionSource<C>,
    yield_unit: &mut Y,
) where
    C: Fn(WorldTile) -> Option<i32>,
{
    if radius < 0 {
        candidates.clear();
        return;
    }
    let radius = radius.min(104);
    let Some(box_ctx) = prepare_box(
        destination,
        radius,
        collision.bounds,
        (collision.at)(destination),
        candidates.is_empty(),
    ) else {
        retain_arrival_with_collision(candidates, destination, radius, &collision.at, yield_unit)
            .await;
        return;
    };
    run_arrival_kernel(candidates, &box_ctx, &collision, yield_unit).await;
}
