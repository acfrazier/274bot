//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::Leg;
use super::compact::Route;
use super::edge_relax::inventory_can_grow;
use super::edge_relax::ProofGates;
use super::edge_relax::Relax;
use super::first_pass::target_precedes;
use super::first_route::goal_zone_key;
use super::first_route::zone_filter;
use super::first_route::zone_goal_proof;
use super::first_route::FirstRouteSearch;
use super::goals::FirstGoals;
use super::goals::Goals;
use super::goals::SearchStop;
use super::kernel::search_kernel;
use super::reconstruct::reconstruct;
use super::route_errors::RouteError;
use super::search_options::CostModel;
use super::search_options::FindOptions;
use super::search_options::KernelLimits;
use super::search_options::KernelPolicy;
use super::search_options::SearchEnv;
use super::search_options::TargetQuery;
use super::sync::drive_to_completion;
use super::target_costs::FallbackRoute;
use super::target_costs::ReverseProof;
use super::target_costs::SearchCapacities;
use super::target_costs::TargetCost;
use super::*;

pub(crate) fn first_search(
    env: SearchEnv<'_, '_>,
    query: TargetQuery<'_>,
    opts: FindOptions,
    relax: Relax,
    budget: usize,
    reachable_budget: usize,
) -> FirstRouteSearch {
    let SearchEnv { graph, state, .. } = env;
    let TargetQuery {
        from,
        targets,
        fallback,
    } = query;
    if targets.is_empty() && !fallback.is_empty() {
        let mut result = first_search(
            env,
            TargetQuery {
                from,
                targets: fallback,
                fallback: &[],
            },
            opts,
            relax,
            budget,
            reachable_budget,
        );
        result.fallback = Some(
            match std::mem::replace(&mut result.route, Err(RouteError::NoPath)) {
                Ok(route) => FallbackRoute::Routed(route),
                Err(error) => FallbackRoute::Failed(error),
            },
        );
        return result;
    }
    // Grants are fallback permissions, never permission to skip safe routing.
    let Some(filter) = zone_filter(graph, state, &[from], &ZoneExempt::NONE) else {
        return first_search_core(env, query, opts, relax, budget, reachable_budget, None);
    };
    if targets.is_empty() || targets.contains(&from) {
        return first_search_core(
            env,
            query,
            opts,
            relax,
            budget,
            reachable_budget,
            Some(&filter),
        );
    }
    let mut partitions =
        std::collections::BTreeMap::<Vec<u16>, (Vec<WorldTile>, Vec<WorldTile>)>::new();
    for (goal, preferred) in targets
        .iter()
        .map(|&goal| (goal, true))
        .chain(fallback.iter().map(|&goal| (goal, false)))
    {
        let key = goal_zone_key(&filter, &graph.wilderness, goal);
        if !key.is_empty() || opts.zones != ZoneExempt::NONE {
            let partition = partitions.entry(key).or_default();
            if preferred {
                partition.0.push(goal);
            } else {
                partition.1.push(goal);
            }
        }
    }
    if partitions.is_empty() {
        return first_search_core(
            env,
            query,
            opts,
            relax,
            budget,
            reachable_budget,
            Some(&filter),
        );
    }
    let run = |preferred: &[WorldTile], fallbacks: &[WorldTile], zones: Option<&ZoneFilter<'_>>| {
        if preferred.is_empty() {
            let pass = first_search_core(
                env,
                TargetQuery {
                    from,
                    targets: fallbacks,
                    fallback: &[],
                },
                opts,
                relax,
                budget,
                reachable_budget,
                zones,
            );
            FirstRouteSearch {
                route: Err(RouteError::NoPath),
                fallback: (!fallback.is_empty()).then_some(match pass.route {
                    Ok(route) => FallbackRoute::Routed(route),
                    Err(error) => FallbackRoute::Failed(error),
                }),
                settled: pass.settled,
                capacities: pass.capacities,
                proof: pass.proof,
                completion_partitions: 0,
            }
        } else {
            first_search_core(
                env,
                TargetQuery {
                    from,
                    targets: preferred,
                    fallback: fallbacks,
                },
                opts,
                relax,
                budget,
                reachable_budget,
                zones,
            )
        }
    };
    let mut merged = run(targets, fallback, Some(&filter));
    // Ordinary first-goal searches prefer safe arrivals. Ordered bank goals
    // also compare each destination's own-zone completion before transit grants.
    if !opts.prefer_target_order
        && (matches!(merged.fallback.as_ref(), Some(FallbackRoute::Routed(_)))
            || !matches!(
                merged.route,
                Err(RouteError::NoPath | RouteError::BudgetExhausted)
            ))
    {
        return merged;
    }
    for exemptions in [ZoneExempt::NONE, opts.zones]
        .into_iter()
        .take(1 + usize::from(opts.zones != ZoneExempt::NONE))
    {
        for (key, (preferred, fallbacks)) in &partitions {
            if key.is_empty() && exemptions == ZoneExempt::NONE {
                continue;
            }
            let endpoint = preferred
                .first()
                .or_else(|| fallbacks.first())
                .expect("a completion partition is nonempty");
            let completion = zone_filter(graph, state, &[from, *endpoint], &exemptions);
            merged.completion_partitions += 1;
            let mut result = run(preferred, fallbacks, completion.as_ref());
            // The shared mask remains live while this completion runs.
            result.capacities.zone_mask_words += filter.mask_words();
            merged.settled += result.settled;
            merged.capacities.include(result.capacities);
            if opts.prefer_target_order
                && matches!((&merged.route, &result.route), (Ok(old), Ok(new))
                    if old.ticks == new.ticks)
            {
                if let (Ok(old), Ok(new)) = (&merged.route, &result.route) {
                    if drive_to_completion(target_precedes(targets, new.dest, old.dest)) {
                        merged.route = result.route;
                    }
                }
            } else {
                choose_route(&mut merged.route, result.route);
            }
            if let Some(answer) = result.fallback {
                merge_fallback(&mut merged.fallback, answer);
            }
        }
        // Goal entry never requires granting unrelated danger-zone transit.
        if merged.route.is_ok() {
            merged.fallback = None;
            break;
        }
        if matches!(merged.fallback.as_ref(), Some(FallbackRoute::Routed(_))) {
            break;
        }
    }
    merged
}

pub(crate) fn route_order(route: &Route) -> (i32, i32, i32) {
    (route.dest.x, route.dest.z, route.dest.level)
}

pub(crate) fn choose_route(
    current: &mut Result<Route, RouteError>,
    candidate: Result<Route, RouteError>,
) {
    match candidate {
        Ok(route) => {
            if current.as_ref().map_or(true, |old| {
                route.ticks < old.ticks
                    || (route.ticks == old.ticks && route_order(&route) > route_order(old))
            }) {
                *current = Ok(route);
            }
        }
        Err(RouteError::BudgetExhausted) if current.is_err() => {
            *current = Err(RouteError::BudgetExhausted);
        }
        Err(_) => {}
    }
}

pub(crate) fn merge_fallback(current: &mut Option<FallbackRoute>, candidate: FallbackRoute) {
    match candidate {
        FallbackRoute::Routed(route) => {
            if !matches!(current, Some(FallbackRoute::Routed(old))
                if old.ticks < route.ticks || (old.ticks == route.ticks && route_order(old) >= route_order(&route)))
            {
                *current = Some(FallbackRoute::Routed(route));
            }
        }
        FallbackRoute::Undecided if !matches!(current, Some(FallbackRoute::Routed(_))) => {
            *current = Some(FallbackRoute::Undecided)
        }
        FallbackRoute::Failed(error)
            if current.is_none()
                || matches!(current, Some(FallbackRoute::Failed(RouteError::NoPath))) =>
        {
            *current = Some(FallbackRoute::Failed(error))
        }
        _ => {}
    }
}

/// The proof-carrying goal search behind [`find_first_with_fallback`]
/// (strict gates) and the single-target diagnoses ([`Relax`]). The
/// backward closures honor the same gates as the
/// forward search, so a strict proof never hides a relaxed route. Each goal
/// set's `budget` holds while its proof is open. A reachable goal or an
/// abandoned proof permits `reachable_budget` ([`FirstGoals`]).
pub(crate) fn first_search_core(
    env: SearchEnv<'_, '_>,
    query: TargetQuery<'_>,
    opts: FindOptions,
    relax: Relax,
    budget: usize,
    reachable_budget: usize,
    zones: Option<&ZoneFilter<'_>>,
) -> FirstRouteSearch {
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
    if targets.is_empty() {
        return FirstRouteSearch {
            route: Err(RouteError::NoPath),
            fallback: (!fallback.is_empty()).then_some(FallbackRoute::Undecided),
            settled: 0,
            capacities: SearchCapacities::default(),
            proof: ReverseProof::NotRun,
            completion_partitions: 0,
        };
    }
    if targets.contains(&from) {
        return FirstRouteSearch {
            route: Ok(Route {
                legs: vec![Leg::Walk { tiles: vec![from] }],
                dest: from,
                ticks: 0.0,
            }),
            fallback: None,
            settled: 0,
            capacities: SearchCapacities::default(),
            proof: ReverseProof::NotRun,
            completion_partitions: 0,
        };
    }

    let mut goal_proof_capacity = SearchCapacities::default();
    if fallback.is_empty() {
        if let Some(zones) = zones {
            let proof = zone_goal_proof(env, from, targets, opts, relax, zones);
            goal_proof_capacity = SearchCapacities {
                reverse: proof.seen,
                reverse_queue: proof.queue,
                zone_mask_words: zones.mask_words(),
                ..SearchCapacities::default()
            };
            if proof.proof == ReverseProof::Unreachable {
                return FirstRouteSearch {
                    route: Err(RouteError::NoPath),
                    fallback: None,
                    settled: 0,
                    capacities: goal_proof_capacity,
                    proof: proof.proof,
                    completion_partitions: 0,
                };
            }
        }
    }

    let gates = ProofGates {
        collision,
        graph,
        state,
        essence: opts.essence.as_ref(),
        from,
        use_teleports: opts.allow_teleports,
        allow_wilderness: opts.allow_wilderness,
        relax,
        inventory_can_grow: inventory_can_grow(graph, state, relax, opts.allow_teleports),
        cooperative_storage: false,
    };
    let first = match drive_to_completion(FirstGoals::new_cooperative(
        gates,
        targets,
        fallback,
        budget,
        reachable_budget,
        opts.prefer_target_order,
    )) {
        Ok(first) => first,
        Err(_) => {
            return FirstRouteSearch {
                route: Err(RouteError::BudgetExhausted),
                fallback: (!fallback.is_empty()).then_some(FallbackRoute::Undecided),
                settled: 0,
                capacities: SearchCapacities::default(),
                proof: ReverseProof::Open,
                completion_partitions: 0,
            };
        }
    };
    let mut goals = Goals::First(Box::new(first));
    // The goal sets hold the budgets.
    let search = drive_to_completion(search_kernel(
        env,
        from,
        KernelPolicy {
            model: CostModel::running(),
            budget: reachable_budget,
            use_teleports: opts.allow_teleports,
            allow_wilderness: opts.allow_wilderness,
            essence: opts.essence.as_ref(),
            relax,
        },
        zones,
        &mut goals,
        KernelLimits {
            deadline: None,
            cooperative_table_init: false,
            progress: None,
        },
    ));
    let Goals::First(mut first) = goals else {
        unreachable!("a first-goal search keeps its goals");
    };
    if search.stop == SearchStop::Allocation {
        first.preferred.closed = Some(RouteError::BudgetExhausted);
        first.fallback.closed = Some(RouteError::BudgetExhausted);
    }
    let route_to = |(dest, cost): (WorldTile, TargetCost)| {
        let (legs, ticks) = reconstruct(
            dest,
            &search.came_from,
            graph,
            CostModel::running(),
            opts.essence.as_ref(),
        );
        debug_assert_eq!(ticks, cost.ticks);
        Route { legs, dest, ticks }
    };
    let route = match first.preferred.found {
        Some(goal) => Ok(route_to(goal)),
        None => Err(first.preferred.closed.unwrap_or(RouteError::NoPath)),
    };
    let fallback_route = if route.is_ok() || fallback.is_empty() {
        None
    } else {
        Some(match (first.fallback.found, first.fallback.closed) {
            (Some(goal), _) => FallbackRoute::Routed(route_to(goal)),
            (None, Some(error)) => FallbackRoute::Failed(error),
            (None, None) => FallbackRoute::Undecided,
        })
    };
    let mut capacities = search.capacities;
    capacities.include(goal_proof_capacity);
    FirstRouteSearch {
        route,
        fallback: fallback_route,
        settled: search.settled,
        capacities,
        proof: search.proof,
        completion_partitions: 0,
    }
}
