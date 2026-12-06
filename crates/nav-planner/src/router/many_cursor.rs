//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::CompactRoute;
use super::edge_relax::Relax;
use super::first_route::goal_zone_key_cooperative;
use super::first_route::zone_goal_proof_cooperative;
use super::first_route::ZoneGoalProof;
use super::goals::Goals;
use super::goals::KernelOutcome;
use super::goals::SearchStop;
use super::kernel::search_kernel;
use super::outcome::SearchCursorError;
use super::route_errors::TargetError;
use super::route_trace::complete_owned_zone_filter;
use super::route_trace::new_owned_zone_filter;
use super::route_trace::owned_zone_filter_view;
use super::route_trace::RouteTrace;
use super::search_options::CostModel;
use super::search_options::CursorLimits;
use super::search_options::FindOptions;
use super::search_options::KernelLimits;
use super::search_options::KernelPolicy;
use super::search_options::SearchEnv;
use super::sync::sort_unstable_by_cooperative;
use super::sync::work_unit;
use super::target_costs::ReverseProof;
use super::target_costs::TargetCost;
use super::zone_index::IndexedZoneGoal;
use super::*;
use std::cmp::Ordering;

pub(crate) struct ManyCursorPass {
    results: Vec<Result<TargetCost, TargetError>>,
    came_from: Predecessors,
    forward_settled: usize,
}

pub(crate) async fn many_cursor_pass(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    options: FindOptions,
    limits: CursorLimits<'_>,
    zones: Option<&ZoneFilter<'_>>,
) -> Result<ManyCursorPass, SearchCursorError> {
    let CursorLimits { budget, progress } = limits;
    let mut seed = TargetSeed {
        unique: HashMap::new(),
        costs: Vec::new(),
        remaining: 0,
    };
    seed_target_costs(env, from, targets, options, zones, &mut seed).await?;
    let TargetSeed {
        unique,
        mut costs,
        remaining,
    } = seed;
    let mut goals = Goals::Many {
        unique: &unique,
        costs: &mut costs,
        remaining,
    };
    let search = if remaining == 0 {
        KernelOutcome::empty()
    } else {
        search_kernel(
            env,
            from,
            KernelPolicy {
                model: CostModel::running(),
                budget,
                use_teleports: options.allow_teleports,
                allow_wilderness: options.allow_wilderness,
                essence: options.essence.as_ref(),
                relax: Relax::Strict,
            },
            zones,
            &mut goals,
            KernelLimits {
                deadline: None,
                cooperative_table_init: true,
                progress,
            },
        )
        .await
    };
    let error = match search.stop {
        SearchStop::Exhausted => TargetError::NoPath,
        SearchStop::Budget => TargetError::BudgetExhausted,
        SearchStop::Allocation => return Err(SearchCursorError::Allocation),
        SearchStop::Deadline | SearchStop::Completed => TargetError::NotSettled,
    };
    settle_unresolved(&mut costs, error).await;
    let mut results = Vec::new();
    results
        .try_reserve_exact(targets.len())
        .map_err(|_| SearchCursorError::Allocation)?;
    for &target in targets {
        work_unit().await;
        let index = *unique
            .get(&target)
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        results.push(costs[index]);
    }
    Ok(ManyCursorPass {
        results,
        came_from: search.came_from,
        forward_settled: search.settled,
    })
}

/// The deduped target-cost table the seed loop fills.
struct TargetSeed {
    unique: HashMap<WorldTile, usize>,
    costs: Vec<Result<TargetCost, TargetError>>,
    remaining: usize,
}

/// Seeds the deduped target costs: the origin is free, a zone filter turns
/// unreachable goals into NoPath, and every other goal stays unsettled and
/// counts toward the remaining goals.
async fn seed_target_costs(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    options: FindOptions,
    zones: Option<&ZoneFilter<'_>>,
    seed: &mut TargetSeed,
) -> Result<(), SearchCursorError> {
    seed.unique
        .try_reserve(targets.len())
        .map_err(|_| SearchCursorError::Allocation)?;
    seed.costs
        .try_reserve_exact(targets.len())
        .map_err(|_| SearchCursorError::Allocation)?;
    for &target in targets {
        work_unit().await;
        if seed.unique.contains_key(&target) {
            continue;
        }
        let result = if target == from {
            Ok(TargetCost {
                ticks: 0.0,
                settled_at: 0,
            })
        } else if let Some(zones) = zones {
            let proof = zone_goal_proof_cooperative(ZoneGoalProof {
                env,
                from,
                targets: std::slice::from_ref(&target),
                opts: options,
                relax: Relax::Strict,
                zones,
                cooperative_storage: true,
            })
            .await?;
            if proof.proof == ReverseProof::Unreachable {
                Err(TargetError::NoPath)
            } else {
                seed.remaining = seed
                    .remaining
                    .checked_add(1)
                    .ok_or(SearchCursorError::ResultNotRepresentable)?;
                Err(TargetError::NotSettled)
            }
        } else {
            seed.remaining = seed
                .remaining
                .checked_add(1)
                .ok_or(SearchCursorError::ResultNotRepresentable)?;
            Err(TargetError::NotSettled)
        };
        let index = seed.costs.len();
        seed.costs.push(result);
        seed.unique.insert(target, index);
    }
    Ok(())
}

/// Maps every unsettled cost to the error the search stop leaves.
async fn settle_unresolved(costs: &mut [Result<TargetCost, TargetError>], error: TargetError) {
    for result in costs {
        work_unit().await;
        if *result == Err(TargetError::NotSettled) {
            *result = Err(error);
        }
    }
}

/// The inputs one best-candidate selection pass reads: the goal tiles,
/// their costs, the selected index mapping, the origin and the trace
/// material.
struct ManyBestSelection<'a> {
    indices: Option<&'a [usize]>,
    targets: &'a [WorldTile],
    results: &'a [Result<TargetCost, TargetError>],
    origin: WorldTile,
    essence: Option<EssenceSession>,
    came_from: &'a Predecessors,
}

async fn consider_many_best(
    best: &mut Option<(usize, RouteTrace)>,
    selection: ManyBestSelection<'_>,
) -> Result<(), SearchCursorError> {
    let mut selected: Option<(usize, WorldTile, TargetCost)> = None;
    for (local_index, (&target, result)) in
        selection.targets.iter().zip(selection.results).enumerate()
    {
        work_unit().await;
        let Ok(cost) = result else {
            continue;
        };
        let index = match selection.indices {
            Some(indices) => *indices
                .get(local_index)
                .ok_or(SearchCursorError::ResultNotRepresentable)?,
            None => local_index,
        };
        let incumbent = incumbent_ticks(best.as_ref(), selected.as_ref());
        if incumbent.is_none_or(|(old_index, old_ticks)| {
            cost.ticks < old_ticks || (cost.ticks == old_ticks && index < old_index)
        }) {
            selected = Some((index, target, *cost));
        }
    }
    if let Some((index, target, cost)) = selected {
        let route = RouteTrace::from_predecessors(
            selection.origin,
            target,
            cost.ticks,
            selection.came_from,
            selection.essence,
        )
        .await?;
        *best = Some((index, route));
    }
    Ok(())
}

pub(crate) async fn many_cursor_search(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    options: FindOptions,
    limits: CursorLimits<'_>,
    reconstruct_best: bool,
) -> Result<
    (
        Vec<Result<TargetCost, TargetError>>,
        Option<(usize, CompactRoute)>,
        usize,
    ),
    SearchCursorError,
> {
    let SearchEnv { graph, state, .. } = env;
    let mut safe_owned = new_owned_zone_filter(graph, state, &[from], ZoneExempt::NONE).await?;
    if let (Some(filter), Some(table)) = (safe_owned.as_mut(), graph.zones.as_ref()) {
        complete_owned_zone_filter(filter, table).await?;
    }
    let safe_view = owned_zone_filter_view(graph, safe_owned.as_ref())?;
    let safe = many_cursor_pass(env, from, targets, options, limits, safe_view.as_ref()).await?;
    let mut forward_settled = safe.forward_settled;
    let mut best = None;
    if reconstruct_best {
        consider_many_best(
            &mut best,
            ManyBestSelection {
                indices: None,
                targets,
                results: &safe.results,
                origin: from,
                essence: options.essence,
                came_from: &safe.came_from,
            },
        )
        .await?;
    }
    let mut results = safe.results;
    // The safe pass's predecessor table is no longer used. Release it before
    // another zone partition allocates its own table.
    drop(safe.came_from);

    let partitions = many_zone_partitions(graph, safe_view.as_ref(), targets, options).await?;
    let mut ctx = ManyPartitionCtx {
        graph,
        state,
        env,
        from,
        options,
        limits,
        reconstruct_best,
        best: &mut best,
        forward_settled: &mut forward_settled,
        results: &mut results,
    };
    for granted in [ZoneExempt::NONE, options.zones]
        .into_iter()
        .take(1 + usize::from(options.zones != ZoneExempt::NONE))
    {
        let mut start = 0usize;
        while start < partitions.len() {
            work_unit().await;
            let end = partition_run_end(&partitions, start).await?;
            if partitions[start].key.is_empty() && granted == ZoneExempt::NONE {
                start = end;
                continue;
            }
            let (indices, goals) = unresolved_partition_goals(
                &partitions,
                start,
                end,
                ctx.results.as_slice(),
                targets,
            )
            .await?;
            if !indices.is_empty() {
                granted_partition_pass(&mut ctx, granted, &indices, &goals).await?;
            }
            start = end;
        }
    }
    let best = match best {
        Some((index, trace)) => Some((index, trace.materialize(graph, limits.budget).await?)),
        None => None,
    };
    Ok((results, best, forward_settled))
}

/// The fixed inputs the granted partition sweeps run with.
struct ManyPartitionCtx<'a> {
    graph: &'a TransportGraph,
    state: &'a WorldState,
    env: SearchEnv<'a, 'a>,
    from: WorldTile,
    options: FindOptions,
    limits: CursorLimits<'a>,
    reconstruct_best: bool,
    best: &'a mut Option<(usize, RouteTrace)>,
    forward_settled: &'a mut usize,
    results: &'a mut Vec<Result<TargetCost, TargetError>>,
}

/// The zone-key partition table of the targets, sorted by key.
async fn many_zone_partitions(
    graph: &TransportGraph,
    filter: Option<&ZoneFilter<'_>>,
    targets: &[WorldTile],
    options: FindOptions,
) -> Result<Vec<IndexedZoneGoal>, SearchCursorError> {
    let mut partitions = Vec::new();
    let Some(filter) = filter else {
        return Ok(partitions);
    };
    partitions
        .try_reserve_exact(targets.len())
        .map_err(|_| SearchCursorError::Allocation)?;
    for (index, &target) in targets.iter().enumerate() {
        work_unit().await;
        let key = goal_zone_key_cooperative(graph, filter, target).await?;
        if !key.is_empty() || options.zones != ZoneExempt::NONE {
            partitions.push(IndexedZoneGoal { key, index });
        }
    }
    sort_unstable_by_cooperative(&mut partitions, |left, right| {
        match left.key.cmp(&right.key) {
            Ordering::Equal => left.index.cmp(&right.index),
            other => other,
        }
    })
    .await;
    Ok(partitions)
}

/// The exclusive end of the partition run starting at `start`.
async fn partition_run_end(
    partitions: &[IndexedZoneGoal],
    start: usize,
) -> Result<usize, SearchCursorError> {
    let mut end = start + 1;
    while end < partitions.len() && partitions[end].key == partitions[start].key {
        work_unit().await;
        end += 1;
    }
    Ok(end)
}

/// The input positions and goal tiles of one partition run whose safe cost
/// is still unresolved.
async fn unresolved_partition_goals(
    partitions: &[IndexedZoneGoal],
    start: usize,
    end: usize,
    results: &[Result<TargetCost, TargetError>],
    targets: &[WorldTile],
) -> Result<(Vec<usize>, Vec<WorldTile>), SearchCursorError> {
    let span = end - start;
    let mut indices = Vec::new();
    let mut goals = Vec::new();
    indices
        .try_reserve_exact(span)
        .map_err(|_| SearchCursorError::Allocation)?;
    goals
        .try_reserve_exact(span)
        .map_err(|_| SearchCursorError::Allocation)?;
    for input in &partitions[start..end] {
        work_unit().await;
        if matches!(
            results[input.index],
            Err(TargetError::NoPath | TargetError::BudgetExhausted)
        ) {
            indices.push(input.index);
            goals.push(targets[input.index]);
        }
    }
    Ok((indices, goals))
}

/// One granted partition pass: searches the run's unresolved goals under
/// the partition's completion filter, folds the settled count and best
/// candidate, and writes the fresh costs back.
async fn granted_partition_pass(
    ctx: &mut ManyPartitionCtx<'_>,
    granted: ZoneExempt,
    indices: &[usize],
    goals: &[WorldTile],
) -> Result<(), SearchCursorError> {
    let endpoint = *goals
        .first()
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    let mut completion =
        new_owned_zone_filter(ctx.graph, ctx.state, &[ctx.from, endpoint], granted).await?;
    if let (Some(filter), Some(table)) = (completion.as_mut(), ctx.graph.zones.as_ref()) {
        complete_owned_zone_filter(filter, table).await?;
    }
    let completion_view = owned_zone_filter_view(ctx.graph, completion.as_ref())?;
    let pass = many_cursor_pass(
        ctx.env,
        ctx.from,
        goals,
        ctx.options,
        ctx.limits,
        completion_view.as_ref(),
    )
    .await?;
    *ctx.forward_settled = ctx
        .forward_settled
        .checked_add(pass.forward_settled)
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    if ctx.reconstruct_best {
        consider_many_best(
            &mut *ctx.best,
            ManyBestSelection {
                indices: Some(indices),
                targets: goals,
                results: &pass.results,
                origin: ctx.from,
                essence: ctx.options.essence,
                came_from: &pass.came_from,
            },
        )
        .await?;
    }
    for (position, &index) in indices.iter().enumerate() {
        work_unit().await;
        ctx.results[index] = pass.results[position];
    }
    Ok(())
}

/// The index and ticks of the incumbent the selection compares against: the
/// best candidate selected so far, falling back to the caller's best route.
fn incumbent_ticks(
    best: Option<&(usize, RouteTrace)>,
    selected: Option<&(usize, WorldTile, TargetCost)>,
) -> Option<(usize, f64)> {
    if let Some((old_index, _, old_cost)) = selected {
        return Some((*old_index, old_cost.ticks));
    }
    best.map(|(old_index, route)| (*old_index, route.ticks))
}
