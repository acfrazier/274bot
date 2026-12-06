//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::CompactRoute;
use super::edge_relax::Relax;
use super::first_route::goal_zone_key_cooperative;
use super::first_route::zone_goal_proof_cooperative;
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
    let mut unique = HashMap::new();
    unique
        .try_reserve(targets.len())
        .map_err(|_| SearchCursorError::Allocation)?;
    let mut costs = Vec::new();
    costs
        .try_reserve_exact(targets.len())
        .map_err(|_| SearchCursorError::Allocation)?;
    let mut remaining = 0usize;
    for &target in targets {
        work_unit().await;
        if unique.contains_key(&target) {
            continue;
        }
        let result = if target == from {
            Ok(TargetCost {
                ticks: 0.0,
                settled_at: 0,
            })
        } else if let Some(zones) = zones {
            let proof = zone_goal_proof_cooperative(
                env,
                from,
                std::slice::from_ref(&target),
                options,
                Relax::Strict,
                zones,
                true,
            )
            .await?;
            if proof.proof == ReverseProof::Unreachable {
                Err(TargetError::NoPath)
            } else {
                remaining = remaining
                    .checked_add(1)
                    .ok_or(SearchCursorError::ResultNotRepresentable)?;
                Err(TargetError::NotSettled)
            }
        } else {
            remaining = remaining
                .checked_add(1)
                .ok_or(SearchCursorError::ResultNotRepresentable)?;
            Err(TargetError::NotSettled)
        };
        let index = costs.len();
        costs.push(result);
        unique.insert(target, index);
    }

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
    for result in &mut costs {
        work_unit().await;
        if *result == Err(TargetError::NotSettled) {
            *result = Err(error);
        }
    }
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

pub(crate) async fn consider_many_best(
    best: &mut Option<(usize, RouteTrace)>,
    indices: Option<&[usize]>,
    targets: &[WorldTile],
    results: &[Result<TargetCost, TargetError>],
    origin: WorldTile,
    essence: Option<EssenceSession>,
    came_from: &Predecessors,
) -> Result<(), SearchCursorError> {
    let mut selected: Option<(usize, WorldTile, TargetCost)> = None;
    for (local_index, (&target, result)) in targets.iter().zip(results).enumerate() {
        work_unit().await;
        let Ok(cost) = result else {
            continue;
        };
        let index = match indices {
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
        let route =
            RouteTrace::from_predecessors(origin, target, cost.ticks, came_from, essence).await?;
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
            None,
            targets,
            &safe.results,
            from,
            options.essence,
            &safe.came_from,
        )
        .await?;
    }
    let mut results = safe.results;
    // The safe pass's predecessor table is no longer used. Release it before
    // another zone partition allocates its own table.
    drop(safe.came_from);

    let mut partitions = Vec::new();
    if let Some(filter) = safe_view.as_ref() {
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
    }
    sort_unstable_by_cooperative(&mut partitions, |left, right| {
        match left.key.cmp(&right.key) {
            Ordering::Equal => left.index.cmp(&right.index),
            other => other,
        }
    })
    .await;

    for granted in [ZoneExempt::NONE, options.zones]
        .into_iter()
        .take(1 + usize::from(options.zones != ZoneExempt::NONE))
    {
        let mut start = 0usize;
        while start < partitions.len() {
            work_unit().await;
            let mut end = start + 1;
            while end < partitions.len() && partitions[end].key == partitions[start].key {
                work_unit().await;
                end += 1;
            }
            if partitions[start].key.is_empty() && granted == ZoneExempt::NONE {
                start = end;
                continue;
            }
            let mut indices = Vec::new();
            let mut goals = Vec::new();
            indices
                .try_reserve_exact(end - start)
                .map_err(|_| SearchCursorError::Allocation)?;
            goals
                .try_reserve_exact(end - start)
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
            if !indices.is_empty() {
                let endpoint = *goals
                    .first()
                    .ok_or(SearchCursorError::ResultNotRepresentable)?;
                let mut completion =
                    new_owned_zone_filter(graph, state, &[from, endpoint], granted).await?;
                if let (Some(filter), Some(table)) = (completion.as_mut(), graph.zones.as_ref()) {
                    complete_owned_zone_filter(filter, table).await?;
                }
                let completion_view = owned_zone_filter_view(graph, completion.as_ref())?;
                let pass =
                    many_cursor_pass(env, from, &goals, options, limits, completion_view.as_ref())
                        .await?;
                forward_settled = forward_settled
                    .checked_add(pass.forward_settled)
                    .ok_or(SearchCursorError::ResultNotRepresentable)?;
                if reconstruct_best {
                    consider_many_best(
                        &mut best,
                        Some(&indices),
                        &goals,
                        &pass.results,
                        from,
                        options.essence,
                        &pass.came_from,
                    )
                    .await?;
                }
                for (position, &index) in indices.iter().enumerate() {
                    work_unit().await;
                    results[index] = pass.results[position];
                }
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
