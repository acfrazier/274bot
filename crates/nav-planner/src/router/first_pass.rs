//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::CompactRoute;
use super::edge_relax::edge_allowed;
use super::edge_relax::ProofGates;
use super::edge_relax::Relax;
use super::first_route::fill_goal_zone_key_cooperative;
use super::first_route::goal_zone_key_len_cooperative;
use super::first_route::zone_goal_proof_cooperative;
use super::goals::FirstGoals;
use super::goals::Goals;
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
use super::zone_index::first_zone_index_width;
use super::zone_index::FirstZonePartitions;
use super::*;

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

pub(crate) async fn first_search_core_compact(
    env: SearchEnv<'_, '_>,
    query: TargetQuery<'_>,
    options: FindOptions,
    relax: Relax,
    flimits: FirstLimits<'_>,
    zones: Option<&ZoneFilter<'_>>,
    materialization: FirstRouteMaterialization,
) -> Result<CompactFirstPass, SearchCursorError> {
    let SearchEnv {
        collision,
        graph,
        state,
        ..
    } = env;
    let TargetQuery {
        from,
        targets,
        fallback,
    } = query;
    let FirstLimits {
        budget,
        reachable_budget,
        progress,
    } = flimits;
    if targets.is_empty() {
        return Ok(CompactFirstPass {
            preferred: Err(RouteError::NoPath),
            fallback: (!fallback.is_empty()).then_some(FirstFallbackCandidate::Undecided),
            settled: 0,
            capacities: SearchCapacities::default(),
            proof: ReverseProof::NotRun,
            completion_partitions: 0,
        });
    }
    for &target in targets {
        work_unit().await;
        if target == from {
            let route = first_route_candidate_from_predecessors(
                materialization,
                from,
                from,
                0.0,
                &Predecessors::empty(),
                options.essence,
            )
            .await?;
            return Ok(CompactFirstPass {
                preferred: Ok(route),
                fallback: None,
                settled: 0,
                capacities: SearchCapacities::default(),
                proof: ReverseProof::NotRun,
                completion_partitions: 0,
            });
        }
    }

    let mut goal_proof_capacity = SearchCapacities::default();
    if fallback.is_empty() {
        if let Some(zones) = zones {
            let proof =
                zone_goal_proof_cooperative(env, from, targets, options, relax, zones, true)
                    .await?;
            goal_proof_capacity = SearchCapacities {
                reverse: proof.seen,
                reverse_queue: proof.queue,
                zone_mask_words: zones.mask_words(),
                ..SearchCapacities::default()
            };
            if proof.proof == ReverseProof::Unreachable {
                return Ok(CompactFirstPass {
                    preferred: Err(RouteError::NoPath),
                    fallback: None,
                    settled: 0,
                    capacities: goal_proof_capacity,
                    proof: proof.proof,
                    completion_partitions: 0,
                });
            }
        }
    }

    let mut inventory_can_grow = false;
    for edge in graph
        .edges()
        .chain(graph.teleports().filter(|_| options.allow_teleports))
    {
        work_unit().await;
        if !edge.item_returns().is_empty() && edge_allowed(state, edge, relax) {
            inventory_can_grow = true;
            break;
        }
    }
    let gates = ProofGates {
        collision,
        graph,
        state,
        essence: options.essence.as_ref(),
        from,
        use_teleports: options.allow_teleports,
        allow_wilderness: options.allow_wilderness,
        relax,
        inventory_can_grow,
        cooperative_storage: true,
    };
    let first = FirstGoals::new_cooperative(
        gates,
        targets,
        fallback,
        budget,
        reachable_budget,
        options.prefer_target_order,
    )
    .await?;
    let mut goals = Goals::First(Box::new(first));
    let search = search_kernel(
        env,
        from,
        KernelPolicy {
            model: CostModel::running(),
            budget: reachable_budget,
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
            progress,
        },
    )
    .await;
    if search.stop == SearchStop::Allocation {
        return Err(SearchCursorError::Allocation);
    }
    let Goals::First(first) = goals else {
        unreachable!("a first-goal search keeps its goals");
    };
    let preferred = if let Some((destination, cost)) = first.preferred.found {
        Ok(first_route_candidate_from_predecessors(
            materialization,
            from,
            destination,
            cost.ticks,
            &search.came_from,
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
                    &search.came_from,
                    options.essence,
                )
                .await?,
            )),
            (None, Some(error)) => Some(FirstFallbackCandidate::Failed(error)),
            (None, None) => Some(FirstFallbackCandidate::Undecided),
        }
    };
    let mut capacities = search.capacities;
    capacities.include(goal_proof_capacity);
    Ok(CompactFirstPass {
        preferred,
        fallback: fallback_result,
        settled: search.settled,
        capacities,
        proof: search.proof,
        completion_partitions: 0,
    })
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
    if let (Some(filter), Some(table)) = (safe_owned.as_mut(), graph.zones.as_ref()) {
        complete_owned_zone_filter(filter, table).await?;
    }
    let safe_view = owned_zone_filter_view(graph, safe_owned.as_ref())?;
    let mut target_is_origin = false;
    for &target in targets {
        work_unit().await;
        if target == from {
            target_is_origin = true;
            break;
        }
    }
    let Some(filter) = safe_view.as_ref() else {
        let pass =
            first_search_core_compact(env, query, options, relax, flimits, None, materialization)
                .await?;
        return Ok(into_first_pass(pass, fallback_only));
    };
    if targets.is_empty() || target_is_origin {
        let pass = first_search_core_compact(
            env,
            query,
            options,
            relax,
            flimits,
            Some(filter),
            materialization,
        )
        .await?;
        return Ok(into_first_pass(pass, fallback_only));
    }

    let partition_capacity = targets
        .len()
        .checked_add(fallback.len())
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    let offset_capacity = partition_capacity
        .checked_add(1)
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    let max_zone_ids = graph
        .zones
        .as_ref()
        .map_or(0, |table| table.max_zones_per_tile());
    let mut partitions = FirstZonePartitions::try_new(
        first_zone_index_width(partition_capacity, max_zone_ids),
        partition_capacity,
        offset_capacity,
    )?;
    let mut key_count = 0usize;
    for (index, &target) in targets.iter().chain(fallback.iter()).enumerate() {
        work_unit().await;
        let key_len = goal_zone_key_len_cooperative(graph, filter, target).await?;
        key_count = key_count
            .checked_add(key_len)
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        partitions.push_key_offset(key_count)?;
        if key_len != 0 || options.zones != ZoneExempt::NONE {
            partitions.push_index(index)?;
        }
    }
    let mut zone_keys = Vec::new();
    zone_keys
        .try_reserve_exact(key_count)
        .map_err(|_| SearchCursorError::Allocation)?;
    zone_keys.resize(key_count, 0);
    for (index, &target) in targets.iter().chain(fallback.iter()).enumerate() {
        work_unit().await;
        let range = partitions.target_key_range(index)?;
        fill_goal_zone_key_cooperative(graph, filter, target, &mut zone_keys[range]).await?;
    }
    partitions.sort_by_key(&zone_keys).await;
    if partitions.is_empty() {
        let pass = first_search_core_compact(
            env,
            query,
            options,
            relax,
            flimits,
            Some(filter),
            materialization,
        )
        .await?;
        return Ok(into_first_pass(pass, fallback_only));
    }

    let mut merged = first_search_core_compact(
        env,
        query,
        options,
        relax,
        flimits,
        Some(filter),
        materialization,
    )
    .await?;
    if !options.prefer_target_order
        && (matches!(
            merged.fallback.as_ref(),
            Some(FirstFallbackCandidate::Routed(_))
        ) || !matches!(
            merged.preferred.as_ref(),
            Err(RouteError::NoPath | RouteError::BudgetExhausted)
        ))
    {
        return Ok(into_first_pass(merged, fallback_only));
    }

    for granted in [ZoneExempt::NONE, options.zones]
        .into_iter()
        .take(1 + usize::from(options.zones != ZoneExempt::NONE))
    {
        let mut start = 0usize;
        while start < partitions.len() {
            work_unit().await;
            let first_index = partitions.target_index_at(start)?;
            let first_key_range = partitions.target_key_range(first_index)?;
            let first_key = &zone_keys[first_key_range];
            let mut end = start + 1;
            while end < partitions.len() {
                work_unit().await;
                let index = partitions.target_index_at(end)?;
                let key_range = partitions.target_key_range(index)?;
                let key = &zone_keys[key_range];
                if key != first_key {
                    break;
                }
                end += 1;
            }
            if first_key.is_empty() && granted == ZoneExempt::NONE {
                start = end;
                continue;
            }
            let mut preferred_count = 0usize;
            let mut fallback_count = 0usize;
            for position in start..end {
                work_unit().await;
                let index = partitions.target_index_at(position)?;
                if index < targets.len() {
                    preferred_count += 1;
                } else {
                    fallback_count += 1;
                }
            }
            let mut preferred = Vec::new();
            preferred
                .try_reserve_exact(preferred_count)
                .map_err(|_| SearchCursorError::Allocation)?;
            let mut fallbacks = Vec::new();
            fallbacks
                .try_reserve_exact(fallback_count)
                .map_err(|_| SearchCursorError::Allocation)?;
            for position in start..end {
                work_unit().await;
                let index = partitions.target_index_at(position)?;
                if index < targets.len() {
                    preferred.push(targets[index]);
                } else {
                    fallbacks.push(fallback[index - targets.len()]);
                }
            }
            let endpoint = preferred
                .first()
                .or_else(|| fallbacks.first())
                .copied()
                .ok_or(SearchCursorError::ResultNotRepresentable)?;
            let mut completion =
                new_owned_zone_filter(graph, state, &[from, endpoint], granted).await?;
            if let (Some(completion), Some(table)) = (completion.as_mut(), graph.zones.as_ref()) {
                complete_owned_zone_filter(completion, table).await?;
            }
            let completion_view = owned_zone_filter_view(graph, completion.as_ref())?;
            let mut pass = if preferred.is_empty() {
                let mut fallback_pass = first_search_core_compact(
                    env,
                    TargetQuery {
                        from,
                        targets: &fallbacks,
                        fallback: &[],
                    },
                    options,
                    relax,
                    flimits,
                    completion_view.as_ref(),
                    materialization,
                )
                .await?;
                let answer = match std::mem::replace(
                    &mut fallback_pass.preferred,
                    Err(RouteError::NoPath),
                ) {
                    Ok(route) => FirstFallbackCandidate::Routed(route),
                    Err(error) => FirstFallbackCandidate::Failed(error),
                };
                fallback_pass.fallback = Some(answer);
                fallback_pass
            } else {
                first_search_core_compact(
                    env,
                    TargetQuery {
                        from,
                        targets: &preferred,
                        fallback: &fallbacks,
                    },
                    options,
                    relax,
                    flimits,
                    completion_view.as_ref(),
                    materialization,
                )
                .await?
            };
            pass.completion_partitions = 0;
            pass.capacities.zone_mask_words = pass
                .capacities
                .zone_mask_words
                .checked_add(filter.mask_words())
                .ok_or(SearchCursorError::ResultNotRepresentable)?;
            merged.settled = merged
                .settled
                .checked_add(pass.settled)
                .ok_or(SearchCursorError::ResultNotRepresentable)?;
            merged.completion_partitions = merged
                .completion_partitions
                .checked_add(1)
                .ok_or(SearchCursorError::ResultNotRepresentable)?;
            merged.capacities.include(pass.capacities);
            choose_first_route(
                &mut merged.preferred,
                pass.preferred,
                options.prefer_target_order.then_some(targets),
            )
            .await;
            if merged.preferred.is_ok() {
                // The final result suppresses fallback whenever preferred wins.
                // Release that obsolete trace before the next partition search.
                merged.fallback = None;
            } else if let Some(answer) = pass.fallback {
                merge_first_fallback(&mut merged.fallback, answer);
            }
            start = end;
        }
        if merged.preferred.is_ok() {
            merged.fallback = None;
            break;
        }
        if matches!(
            merged.fallback.as_ref(),
            Some(FirstFallbackCandidate::Routed(_))
        ) {
            break;
        }
    }
    Ok(into_first_pass(merged, fallback_only))
}
