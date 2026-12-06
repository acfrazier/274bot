//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::CompactRoute;
use super::edge_relax::edge_allowed;
use super::edge_relax::ProofGates;
use super::edge_relax::Relax;
use super::first_route::zone_goal_proof_cooperative;
use super::first_route::ZoneGoalProof;
use super::goals::FirstGoals;
use super::goals::Goals;
use super::goals::KernelOutcome;
use super::goals::SearchStop;
use super::kernel::search_kernel;
use super::missing_diag::edge_backtrace_from_predecessors;
use super::outcome::CompactFallbackRoute;
use super::outcome::CompactFirstRouteSearch;
use super::outcome::SearchCursorError;
use super::route_errors::RouteError;
use super::route_trace::complete_owned_zone_filter;
use super::route_trace::new_owned_zone_filter;
use super::route_trace::owned_zone_filter_view;
use super::route_trace::RouteTrace;
use super::search_options::CostModel;
use super::search_options::FindOptions;
use super::search_options::FirstLimits;
use super::search_options::KernelLimits;
use super::search_options::KernelPolicy;
use super::search_options::SearchEnv;
use super::search_options::TargetQuery;
use super::sync::work_unit;
use super::target_costs::ReverseProof;
use super::target_costs::SearchCapacities;
use super::*;
mod partitions;

#[derive(Clone, Copy)]
pub(crate) enum FirstRouteMaterialization {
    Compact,
    DiagnosticEdges,
}

pub(crate) enum FirstRoutePayload {
    Compact(RouteTrace),
    DiagnosticEdges(Vec<u32>),
}

pub(crate) struct FirstRouteCandidate {
    destination: WorldTile,
    ticks: f64,
    payload: FirstRoutePayload,
}

pub(crate) enum FirstFallbackCandidate {
    Routed(FirstRouteCandidate),
    Failed(RouteError),
    Undecided,
}

pub(crate) struct CompactFirstPass {
    pub(crate) preferred: Result<FirstRouteCandidate, RouteError>,
    pub(crate) fallback: Option<FirstFallbackCandidate>,
    pub(crate) settled: usize,
    capacities: SearchCapacities,
    proof: ReverseProof,
    completion_partitions: usize,
}

impl FirstRouteCandidate {
    pub(crate) async fn into_compact_route(
        self,
        graph: &TransportGraph,
        settles: usize,
    ) -> Result<CompactRoute, SearchCursorError> {
        match self.payload {
            FirstRoutePayload::Compact(trace) => trace.materialize(graph, settles).await,
            FirstRoutePayload::DiagnosticEdges(_) => {
                unreachable!("diagnostic candidates are never published as compact routes")
            }
        }
    }

    pub(crate) fn into_diagnostic_edges(self) -> Vec<u32> {
        match self.payload {
            FirstRoutePayload::DiagnosticEdges(edges) => edges,
            FirstRoutePayload::Compact(_) => {
                unreachable!("compact candidates are not diagnostic edge traces")
            }
        }
    }
}

pub(crate) async fn first_route_candidate_from_predecessors(
    materialization: FirstRouteMaterialization,
    from: WorldTile,
    destination: WorldTile,
    ticks: f64,
    came_from: &Predecessors,
    essence: Option<EssenceSession>,
) -> Result<FirstRouteCandidate, SearchCursorError> {
    let payload = match materialization {
        FirstRouteMaterialization::Compact => FirstRoutePayload::Compact(
            RouteTrace::from_predecessors(from, destination, ticks, came_from, essence).await?,
        ),
        FirstRouteMaterialization::DiagnosticEdges => FirstRoutePayload::DiagnosticEdges(
            edge_backtrace_from_predecessors(from, destination, came_from).await?,
        ),
    };
    Ok(FirstRouteCandidate {
        destination,
        ticks,
        payload,
    })
}

pub(crate) fn first_route_order(route: &FirstRouteCandidate) -> (i32, i32, i32) {
    (
        route.destination.x,
        route.destination.z,
        route.destination.level,
    )
}

pub(crate) async fn choose_first_route(
    current: &mut Result<FirstRouteCandidate, RouteError>,
    candidate: Result<FirstRouteCandidate, RouteError>,
    order: Option<&[WorldTile]>,
) {
    match candidate {
        Ok(route) => {
            let replace = match current.as_ref() {
                Err(_) => true,
                Ok(old) if route.ticks == old.ticks => match order {
                    Some(targets) => {
                        target_precedes(targets, route.destination, old.destination).await
                    }
                    None => first_route_order(&route) > first_route_order(old),
                },
                Ok(old) => route.ticks < old.ticks,
            };
            if replace {
                *current = Ok(route);
            }
        }
        Err(RouteError::BudgetExhausted) if current.is_err() => {
            *current = Err(RouteError::BudgetExhausted);
        }
        Err(_) => {}
    }
}

pub(crate) async fn target_precedes(
    targets: &[WorldTile],
    candidate: WorldTile,
    old: WorldTile,
) -> bool {
    for &tile in targets {
        work_unit().await;
        if tile == old {
            return false;
        }
        if tile == candidate {
            return true;
        }
    }
    false
}

pub(crate) fn merge_first_fallback(
    current: &mut Option<FirstFallbackCandidate>,
    candidate: FirstFallbackCandidate,
) {
    match candidate {
        FirstFallbackCandidate::Routed(route) => {
            if !matches!(
                current.as_ref(),
                Some(FirstFallbackCandidate::Routed(old))
                    if old.ticks < route.ticks
                        || (old.ticks == route.ticks && first_route_order(old) >= first_route_order(&route))
            ) {
                *current = Some(FirstFallbackCandidate::Routed(route));
            }
        }
        FirstFallbackCandidate::Undecided
            if !matches!(current.as_ref(), Some(FirstFallbackCandidate::Routed(_))) =>
        {
            *current = Some(FirstFallbackCandidate::Undecided)
        }
        FirstFallbackCandidate::Failed(error)
            if current.is_none()
                || matches!(
                    current.as_ref(),
                    Some(FirstFallbackCandidate::Failed(RouteError::NoPath))
                ) =>
        {
            *current = Some(FirstFallbackCandidate::Failed(error))
        }
        _ => {}
    }
}

pub(crate) fn into_first_pass(mut pass: CompactFirstPass, fallback_only: bool) -> CompactFirstPass {
    if fallback_only {
        let answer = match std::mem::replace(&mut pass.preferred, Err(RouteError::NoPath)) {
            Ok(route) => FirstFallbackCandidate::Routed(route),
            Err(error) => FirstFallbackCandidate::Failed(error),
        };
        pass.fallback = Some(answer);
    }
    pass
}

pub(crate) async fn into_compact_first_search(
    pass: CompactFirstPass,
    graph: &TransportGraph,
    settles: usize,
) -> Result<CompactFirstRouteSearch, SearchCursorError> {
    let preferred = match pass.preferred {
        Ok(route) => Ok(route.into_compact_route(graph, settles).await?),
        Err(error) => Err(error),
    };
    let fallback = match pass.fallback {
        Some(FirstFallbackCandidate::Routed(route)) => Some(CompactFallbackRoute::Routed(
            route.into_compact_route(graph, settles).await?,
        )),
        Some(FirstFallbackCandidate::Failed(error)) => Some(CompactFallbackRoute::Failed(error)),
        Some(FirstFallbackCandidate::Undecided) => Some(CompactFallbackRoute::Undecided),
        None => None,
    };
    Ok(CompactFirstRouteSearch {
        preferred,
        fallback,
        settled: pass.settled,
        capacities: pass.capacities,
        proof: pass.proof,
        completion_partitions: pass.completion_partitions,
    })
}

/// The policy every first-goal core pass runs with: find options, the edge
/// relaxation and the settle allowance.
#[derive(Clone, Copy)]
pub(crate) struct CorePolicy<'a> {
    pub(crate) options: FindOptions,
    pub(crate) relax: Relax,
    pub(crate) flimits: FirstLimits<'a>,
}

/// The capacities and proof a zone goal proof leaves, or `None` when no zone
/// filter is active and no proof runs.
async fn zone_goal_proof_capacity(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    options: FindOptions,
    relax: Relax,
    zones: Option<&ZoneFilter<'_>>,
) -> Result<Option<(SearchCapacities, ReverseProof)>, SearchCursorError> {
    let Some(zones) = zones else {
        return Ok(None);
    };
    let proof = zone_goal_proof_cooperative(ZoneGoalProof {
        env,
        from,
        targets,
        opts: options,
        relax,
        zones,
        cooperative_storage: true,
    })
    .await?;
    Ok(Some((
        SearchCapacities {
            reverse: proof.seen,
            reverse_queue: proof.queue,
            zone_mask_words: zones.mask_words(),
            ..SearchCapacities::default()
        },
        proof.proof,
    )))
}

/// Whether any admissible edge returns items, which lets the inventory grow
/// mid-search and widens the reachability proof.
async fn inventory_can_grow_scan(
    graph: &TransportGraph,
    state: &WorldState,
    relax: Relax,
    allow_teleports: bool,
) -> bool {
    for edge in graph
        .edges()
        .chain(graph.teleports().filter(|_| allow_teleports))
    {
        work_unit().await;
        if !edge.item_returns().is_empty() && edge_allowed(state, edge, relax) {
            return true;
        }
    }
    false
}

/// The preferred and fallback answers one completed first-goal search leaves.
async fn first_pass_answers(
    materialization: FirstRouteMaterialization,
    from: WorldTile,
    first: &FirstGoals<'_>,
    outcome: &KernelOutcome,
    options: FindOptions,
    fallback: &[WorldTile],
) -> Result<
    (
        Result<FirstRouteCandidate, RouteError>,
        Option<FirstFallbackCandidate>,
    ),
    SearchCursorError,
> {
    let preferred = if let Some((destination, cost)) = first.preferred.found {
        Ok(first_route_candidate_from_predecessors(
            materialization,
            from,
            destination,
            cost.ticks,
            &outcome.came_from,
            options.essence,
        )
        .await?)
    } else {
        Err(first.preferred.closed.unwrap_or(RouteError::NoPath))
    };
    let fallback_result = if preferred.is_ok() || fallback.is_empty() {
        None
    } else {
        match (first.fallback.found, first.fallback.closed) {
            (Some((destination, cost)), _) => Some(FirstFallbackCandidate::Routed(
                first_route_candidate_from_predecessors(
                    materialization,
                    from,
                    destination,
                    cost.ticks,
                    &outcome.came_from,
                    options.essence,
                )
                .await?,
            )),
            (None, Some(error)) => Some(FirstFallbackCandidate::Failed(error)),
            (None, None) => Some(FirstFallbackCandidate::Undecided),
        }
    };
    Ok((preferred, fallback_result))
}

/// The empty-target pass: no path, with an undecided fallback when goals
/// exist.
fn empty_target_pass(fallback: &[WorldTile]) -> CompactFirstPass {
    CompactFirstPass {
        preferred: Err(RouteError::NoPath),
        fallback: (!fallback.is_empty()).then_some(FirstFallbackCandidate::Undecided),
        settled: 0,
        capacities: SearchCapacities::default(),
        proof: ReverseProof::NotRun,
        completion_partitions: 0,
    }
}

/// The zero-tick route for a target that is the origin tile itself.
async fn origin_target_pass(
    materialization: FirstRouteMaterialization,
    from: WorldTile,
    options: FindOptions,
) -> Result<CompactFirstPass, SearchCursorError> {
    let route = first_route_candidate_from_predecessors(
        materialization,
        from,
        from,
        0.0,
        &Predecessors::empty(),
        options.essence,
    )
    .await?;
    Ok(CompactFirstPass {
        preferred: Ok(route),
        fallback: None,
        settled: 0,
        capacities: SearchCapacities::default(),
        proof: ReverseProof::NotRun,
        completion_partitions: 0,
    })
}

/// Assemble the finished pass from the kernel outcome, the goal answers and
/// the goal-side proof capacity.
fn finish_first_pass(
    preferred: Result<FirstRouteCandidate, RouteError>,
    fallback_result: Option<FirstFallbackCandidate>,
    search: &KernelOutcome,
    proof_capacities: SearchCapacities,
) -> CompactFirstPass {
    let mut capacities = search.capacities;
    capacities.include(proof_capacities);
    CompactFirstPass {
        preferred,
        fallback: fallback_result,
        settled: search.settled,
        capacities,
        proof: search.proof,
        completion_partitions: 0,
    }
}

pub(crate) async fn first_search_core_compact(
    env: SearchEnv<'_, '_>,
    query: TargetQuery<'_>,
    core: CorePolicy<'_>,
    zones: Option<&ZoneFilter<'_>>,
    materialization: FirstRouteMaterialization,
) -> Result<CompactFirstPass, SearchCursorError> {
    let CorePolicy {
        options,
        relax,
        flimits,
    } = core;
    let SearchEnv {
        collision,
        graph,
        state,
        ..
    } = env;
    let from = query.from;
    let (targets, fallback) = (query.targets, query.fallback);
    if targets.is_empty() {
        return Ok(empty_target_pass(fallback));
    }
    for &target in targets {
        work_unit().await;
        if target == from {
            return origin_target_pass(materialization, from, options).await;
        }
    }

    let mut goal_proof_capacity = SearchCapacities::default();
    if fallback.is_empty() {
        if let Some((capacities, proof)) =
            zone_goal_proof_capacity(env, from, targets, options, relax, zones).await?
        {
            goal_proof_capacity = capacities;
            if proof == ReverseProof::Unreachable {
                return Ok(CompactFirstPass {
                    preferred: Err(RouteError::NoPath),
                    fallback: None,
                    settled: 0,
                    capacities: goal_proof_capacity,
                    proof,
                    completion_partitions: 0,
                });
            }
        }
    }

    let first = FirstGoals::new_cooperative(
        ProofGates {
            collision,
            graph,
            state,
            essence: options.essence.as_ref(),
            from,
            use_teleports: options.allow_teleports,
            allow_wilderness: options.allow_wilderness,
            relax,
            inventory_can_grow: inventory_can_grow_scan(
                graph,
                state,
                relax,
                options.allow_teleports,
            )
            .await,
            cooperative_storage: true,
        },
        targets,
        fallback,
        flimits.budget,
        flimits.reachable_budget,
        options.prefer_target_order,
    )
    .await?;
    let mut goals = Goals::First(Box::new(first));
    let search = search_kernel(
        env,
        from,
        KernelPolicy {
            model: CostModel::running(),
            budget: flimits.reachable_budget,
            use_teleports: options.allow_teleports,
            allow_wilderness: options.allow_wilderness,
            essence: options.essence.as_ref(),
            relax,
        },
        zones,
        &mut goals,
        KernelLimits {
            deadline: None,
            cooperative_table_init: true,
            progress: flimits.progress,
        },
    )
    .await;
    if search.stop == SearchStop::Allocation {
        return Err(SearchCursorError::Allocation);
    }
    let Goals::First(first) = goals else {
        unreachable!("a first-goal search keeps its goals");
    };
    let (preferred, fallback_result) =
        first_pass_answers(materialization, from, &first, &search, options, fallback).await?;
    Ok(finish_first_pass(
        preferred,
        fallback_result,
        &search,
        goal_proof_capacity,
    ))
}

// First-zone partition indices address the source goal slices; their key
// offsets and sorted IDs live in contiguous vectors owned by the search.

pub(crate) async fn first_cursor_search(
    env: SearchEnv<'_, '_>,
    query: TargetQuery<'_>,
    options: FindOptions,
    relax: Relax,
    flimits: FirstLimits<'_>,
) -> Result<CompactFirstRouteSearch, SearchCursorError> {
    let SearchEnv { graph, .. } = env;
    let pass = first_cursor_search_with_output(
        env,
        query,
        options,
        relax,
        flimits,
        FirstRouteMaterialization::Compact,
    )
    .await?;
    into_compact_first_search(pass, graph, flimits.reachable_budget).await
}

/// Complete the owned safe filter when the graph has a zone table.
async fn complete_safe_filter(
    graph: &TransportGraph,
    owned: Option<&mut ZoneFilterOwned>,
) -> Result<(), SearchCursorError> {
    if let (Some(filter), Some(table)) = (owned, graph.zones.as_ref()) {
        complete_owned_zone_filter(filter, table).await?;
    }
    Ok(())
}

/// Whether any target is the origin tile itself.
async fn first_target_is_origin(targets: &[WorldTile], from: WorldTile) -> bool {
    for &target in targets {
        work_unit().await;
        if target == from {
            return true;
        }
    }
    false
}

/// One core pass folded into the fallback-only answer shape.
async fn core_first_pass(
    env: SearchEnv<'_, '_>,
    query: TargetQuery<'_>,
    core: CorePolicy<'_>,
    zones: Option<&ZoneFilter<'_>>,
    materialization: FirstRouteMaterialization,
    fallback_only: bool,
) -> Result<CompactFirstPass, SearchCursorError> {
    let pass = first_search_core_compact(env, query, core, zones, materialization).await?;
    Ok(into_first_pass(pass, fallback_only))
}

pub(crate) async fn first_cursor_search_with_output(
    env: SearchEnv<'_, '_>,
    query: TargetQuery<'_>,
    options: FindOptions,
    relax: Relax,
    flimits: FirstLimits<'_>,
    materialization: FirstRouteMaterialization,
) -> Result<CompactFirstPass, SearchCursorError> {
    let SearchEnv { graph, state, .. } = env;
    let TargetQuery {
        from,
        targets,
        fallback,
    } = query;
    let fallback_only = targets.is_empty() && !fallback.is_empty();
    let (targets, fallback) = if fallback_only {
        (fallback, &[] as &[WorldTile])
    } else {
        (targets, fallback)
    };

    let mut safe_owned = new_owned_zone_filter(graph, state, &[from], ZoneExempt::NONE).await?;
    complete_safe_filter(graph, safe_owned.as_mut()).await?;
    let safe_view = owned_zone_filter_view(graph, safe_owned.as_ref())?;
    let core_origin = first_target_is_origin(targets, from).await;
    let core = CorePolicy {
        options,
        relax,
        flimits,
    };
    let Some(filter) = safe_view.as_ref() else {
        return core_first_pass(env, query, core, None, materialization, fallback_only).await;
    };
    if targets.is_empty() || core_origin {
        return core_first_pass(
            env,
            query,
            core,
            Some(filter),
            materialization,
            fallback_only,
        )
        .await;
    }

    let (partitions, zone_keys) =
        partitions::first_zone_table(graph, filter, targets, fallback, core.options.zones).await?;
    if partitions.is_empty() {
        return core_first_pass(
            env,
            query,
            core,
            Some(filter),
            materialization,
            fallback_only,
        )
        .await;
    }

    let mut merged =
        core_first_pass(env, query, core, Some(filter), materialization, false).await?;
    if !core.options.prefer_target_order
        && (matches!(
            merged.fallback.as_ref(),
            Some(FirstFallbackCandidate::Routed(_))
        ) || !matches!(
            merged.preferred.as_ref(),
            Err(RouteError::NoPath | RouteError::BudgetExhausted)
        ))
    {
        return Ok(merged);
    }

    for granted in [ZoneExempt::NONE, core.options.zones]
        .into_iter()
        .take(1 + usize::from(core.options.zones != ZoneExempt::NONE))
    {
        if !partitions::granted_sweep(
            partitions::SweepInputs {
                merged: &mut merged,
                env,
                core,
                materialization,
                graph,
                state,
                from,
                filter,
                targets,
                fallback,
                partitions: &partitions,
                zone_keys: &zone_keys,
            },
            granted,
        )
        .await?
        {
            break;
        }
    }
    Ok(into_first_pass(merged, fallback_only))
}
