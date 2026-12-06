use super::*;

/// Mutable context for the uncertain group phase: shared analysis, cache,
/// work vectors, and loop-carried landmark, layers, and pending state.
struct GroupRun<'a, 'b, C> {
    analysis: &'a BoxAnalysis<'b>,
    cache: &'a mut ArrivalStepCache<'b, C>,
    work: &'a mut KernelWork<'b>,
    landmark: Option<ArrivalLandmark>,
    layers: Option<ArrivalLayers>,
    pending: Vec<(usize, usize)>,
}

impl<'a, 'b, C: Fn(WorldTile) -> Option<i32>> GroupRun<'a, 'b, C> {
    /// Prepare the landmark at `root` and return its flood bounds.
    async fn prepare_root<Y: ArrivalYield>(
        &mut self,
        root: usize,
        yield_unit: &mut Y,
    ) -> (Option<u32>, u32, bool) {
        let budget = self.analysis.box_ctx.budget;
        let landmark = self
            .landmark
            .get_or_insert_with(|| ArrivalLandmark::new(budget));
        landmark
            .prepare(
                root,
                budget,
                &LandmarkGoals {
                    goals: self.analysis.goals,
                    explore_no_goal: self.analysis.depth[root] == u32::MAX,
                },
                self.cache,
                yield_unit,
            )
            .await
    }

    /// Clear the landmark and the paged cache after one landmark round.
    async fn clear_landmark<Y: ArrivalYield>(&mut self, yield_unit: &mut Y) {
        if let Some(landmark) = self.landmark.as_mut() {
            landmark.clear(yield_unit).await;
        }
        self.cache.clear_paged(yield_unit).await;
    }

    /// Re-compact `pending` through the current landmark's bounds.
    async fn retain_pending<Y: ArrivalYield>(
        &mut self,
        bounds: (Option<u32>, u32, bool),
        yield_unit: &mut Y,
    ) {
        let pending_len = self.pending.len();
        let mut retained = 0;
        for read in 0..pending_len {
            let entry = self.pending[read];
            if self.undecided(entry, bounds) {
                self.pending[retained] = entry;
                retained += 1;
            }
            yield_unit.yield_unit().await;
        }
        self.pending.truncate(retained);
        self.clear_landmark(yield_unit).await;
    }

    fn undecided(&mut self, entry: (usize, usize), bounds: (Option<u32>, u32, bool)) -> bool {
        let landmark = self
            .landmark
            .as_ref()
            .expect("the landmark was prepared above");
        self.work
            .undecided_candidate(entry, bounds, landmark, self.analysis)
    }
}

async fn component_group_end<Y: ArrivalYield>(
    uncertain: &[(usize, usize)],
    components: &[u32],
    group: usize,
    yield_unit: &mut Y,
) -> usize {
    let mut end = group + 1;
    while end < uncertain.len() && components[uncertain[end].1] == components[uncertain[group].1] {
        end += 1;
        yield_unit.yield_unit().await;
    }
    end
}

async fn replay_small_region<Y: ArrivalYield>(
    region: &[(usize, usize)],
    analysis: &BoxAnalysis<'_>,
    replay: &mut Vec<usize>,
    yield_unit: &mut Y,
) -> bool {
    let depth = analysis.depth;
    let radius = analysis.box_ctx.radius;
    if region.len() > 8 || !region.iter().all(|&(_, start)| depth[start] <= radius * 2) {
        return false;
    }
    for &(candidate, _) in region {
        replay.push(candidate);
        yield_unit.yield_unit().await;
    }
    yield_unit.yield_unit().await;
    true
}

async fn select_region_root<Y: ArrivalYield>(
    region: &[(usize, usize)],
    analysis: &BoxAnalysis<'_>,
    yield_unit: &mut Y,
) -> usize {
    let middle = region.len() / 2;
    let mut preferred_root = None;
    for (slot, &(_, start)) in region.iter().enumerate() {
        let bound = analysis.goal_lower_bound(start);
        if bound > analysis.box_ctx.radius * 2 {
            let key = (std::cmp::Reverse(bound), slot.abs_diff(middle));
            if preferred_root.is_none_or(|(_, best)| key < best) {
                preferred_root = Some((start, key));
            }
        }
        yield_unit.yield_unit().await;
    }
    let Some((root, _)) = preferred_root else {
        return select_nearest_root(region, analysis, yield_unit).await;
    };
    root
}

async fn select_nearest_root<Y: ArrivalYield>(
    region: &[(usize, usize)],
    analysis: &BoxAnalysis<'_>,
    yield_unit: &mut Y,
) -> usize {
    let middle = region.len() / 2;
    let mut best = (region[0].1, (analysis.depth[region[0].1], 0usize));
    for (slot, &(_, start)) in region.iter().enumerate().skip(1) {
        let key = (analysis.depth[start], slot.abs_diff(middle));
        if key < best.1 {
            best = (start, key);
        }
        yield_unit.yield_unit().await;
    }
    best.0
}

async fn nearest_pending_root<Y: ArrivalYield>(
    pending: &[(usize, usize)],
    analysis: &BoxAnalysis<'_>,
    yield_unit: &mut Y,
) -> Option<usize> {
    let mut near = None;
    for &(_, start) in pending {
        let key = analysis.depth[start];
        if near.is_none_or(|(_, best)| key < best) {
            near = Some((start, key));
        }
        yield_unit.yield_unit().await;
    }
    near.map(|(start, _)| start)
}

async fn region_landmark_round<C: Fn(WorldTile) -> Option<i32>, Y: ArrivalYield>(
    run: &mut GroupRun<'_, '_, C>,
    region: &[(usize, usize)],
    root: usize,
    yield_unit: &mut Y,
) {
    let bounds = run.prepare_root(root, yield_unit).await;
    run.pending.clear();
    for &entry in region {
        if run.undecided(entry, bounds) {
            run.pending.push(entry);
        }
        yield_unit.yield_unit().await;
    }
    run.clear_landmark(yield_unit).await;
}

async fn near_root_round<C: Fn(WorldTile) -> Option<i32>, Y: ArrivalYield>(
    run: &mut GroupRun<'_, '_, C>,
    root: usize,
    roots: &mut [usize; 64],
    root_count: usize,
    yield_unit: &mut Y,
) -> usize {
    let Some(near) = nearest_pending_root(&run.pending, run.analysis, yield_unit).await else {
        return root_count;
    };
    if near == root {
        return root_count;
    }
    let bounds = run.prepare_root(near, yield_unit).await;
    roots[root_count] = near;
    run.retain_pending(bounds, yield_unit).await;
    root_count + 1
}

async fn next_split_root<C: Fn(WorldTile) -> Option<i32>, Y: ArrivalYield>(
    run: &GroupRun<'_, '_, C>,
    roots: &[usize],
    root_count: usize,
    yield_unit: &mut Y,
) -> Option<usize> {
    let mut next_root = None;
    for &(candidate, start) in &run.pending {
        if !roots[..root_count].contains(&start) {
            let distance = run.work.nearest_root[candidate];
            if next_root.is_none_or(|(_, best)| distance >= best) {
                next_root = Some((start, distance));
            }
        }
        yield_unit.yield_unit().await;
    }
    next_root.map(|(start, _)| start)
}

async fn multi_root_round<C: Fn(WorldTile) -> Option<i32>, Y: ArrivalYield>(
    run: &mut GroupRun<'_, '_, C>,
    roots: &mut [usize; 64],
    root_count: usize,
    yield_unit: &mut Y,
) -> usize {
    let mut root_count = root_count;
    while run.pending.len() > 64 && root_count < roots.len() {
        let Some(next) = next_split_root(run, roots, root_count, yield_unit).await else {
            break;
        };
        roots[root_count] = next;
        root_count += 1;
        let bounds = run.prepare_root(next, yield_unit).await;
        run.retain_pending(bounds, yield_unit).await;
    }
    root_count
}

async fn layer_chunk_round<C: Fn(WorldTile) -> Option<i32>, Y: ArrivalYield>(
    run: &mut GroupRun<'_, '_, C>,
    yield_unit: &mut Y,
) {
    for chunk in run.pending.chunks(ARRIVAL_LAYER_BATCH) {
        let mut starts = [0; 64];
        let mut canonical = 0;
        for (bit, &(_, start)) in chunk.iter().enumerate() {
            starts[bit] = start;
            if run.analysis.depth[start] < run.analysis.outside_goal_bound(start) {
                canonical |= 1 << bit;
            }
            yield_unit.yield_unit().await;
        }
        if run.layers.is_none() {
            run.layers = Some(
                ArrivalLayers::new(
                    run.cache.flags.len(),
                    run.analysis.box_ctx.page_capacity,
                    ARRIVAL_LAYER_BATCH * (run.analysis.box_ctx.budget as usize + 1),
                    yield_unit,
                )
                .await,
            );
        }
        let (accepted, undecided) = run
            .layers
            .as_mut()
            .expect("arrival layers were initialized above")
            .classify(
                &starts[..chunk.len()],
                ArrivalLayerContext {
                    goals: run.analysis.goals,
                    budget: run.analysis.box_ctx.budget,
                    goal_depth: run.analysis.depth,
                },
                canonical,
                run.cache,
                yield_unit,
            )
            .await;
        for (bit, &(candidate, _)) in chunk.iter().enumerate() {
            run.work.keep[candidate] = accepted & (1 << bit) != 0;
            if undecided & (1 << bit) != 0 {
                run.work.replay.push(candidate);
            }
            yield_unit.yield_unit().await;
        }
        run.cache.clear_paged(yield_unit).await;
    }
}

pub(super) async fn process_uncertain_groups<
    'a,
    C: Fn(WorldTile) -> Option<i32>,
    Y: ArrivalYield,
>(
    uncertain: &mut [(usize, usize)],
    analysis: &BoxAnalysis<'a>,
    cache: &mut ArrivalStepCache<'a, C>,
    work: &mut KernelWork<'a>,
    yield_unit: &mut Y,
) {
    sort_arrival_uncertain(
        uncertain,
        analysis.components,
        analysis.box_ctx.side,
        yield_unit,
    )
    .await;
    let mut run = GroupRun {
        analysis,
        cache,
        work,
        landmark: None,
        layers: None,
        pending: Vec::with_capacity(uncertain.len()),
    };
    let mut group = 0;
    while group < uncertain.len() {
        let end = component_group_end(uncertain, analysis.components, group, yield_unit).await;
        let region = &uncertain[group..end];
        if replay_small_region(region, analysis, run.work.replay, yield_unit).await {
            group = end;
            yield_unit.yield_unit().await;
            continue;
        }
        let root = select_region_root(region, analysis, yield_unit).await;
        let mut roots = [root; 64];
        let mut root_count = 1;
        region_landmark_round(&mut run, region, root, yield_unit).await;
        root_count = near_root_round(&mut run, root, &mut roots, root_count, yield_unit).await;
        multi_root_round(&mut run, &mut roots, root_count, yield_unit).await;
        if run.pending.len() <= 64 {
            for &(candidate, _) in &run.pending {
                run.work.replay.push(candidate);
                yield_unit.yield_unit().await;
            }
        } else {
            layer_chunk_round(&mut run, yield_unit).await;
        }
        group = end;
        yield_unit.yield_unit().await;
    }
}
