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
use super::first_route::ZoneGoalProof;
use super::goals::FirstGoals;
use super::goals::Goals;
use super::goals::KernelOutcome;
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

/// The settled answer of one first-search pass, as the partition merge folds
/// pass results into the whole search's result.
struct PartitionMerge {
    route: Result<Route, RouteError>,
    fallback: Option<FallbackRoute>,
    settled: usize,
    capacities: SearchCapacities,
    proof: ReverseProof,
}

/// One zone-exemption grant level of a completion partition pass.
struct FirstExemptionPass {
    /// `None` is the shared safe pass; `Some` the caller's own exemptions.
    exemptions: Option<ZoneExempt>,
}

/// One goal of a first search with its role, feeding the partition map.
struct FirstZonePartition {
    goal: WorldTile,
    /// `true` for a preferred goal, `false` for a fallback goal.
    preferred: bool,
}

/// The per-run state one completion partition pass shares: the origin, the
/// preferred and fallback goal sets, the partition map and the search knobs.
struct FirstPartitionRun<'a> {
    env: SearchEnv<'a, 'a>,
    from: WorldTile,
    targets: &'a [WorldTile],
    fallback: &'a [WorldTile],
    opts: FindOptions,
    relax: Relax,
    budget: usize,
    reachable_budget: usize,
    filter: &'a ZoneFilter<'a>,
    partitions: &'a std::collections::BTreeMap<Vec<u16>, (Vec<WorldTile>, Vec<WorldTile>)>,
}

/// One completion partition's goal slice: its preferred and fallback goals.
struct FirstCompletionPartition<'a> {
    preferred: &'a [WorldTile],
    fallbacks: &'a [WorldTile],
}

/// The shared answer a first search keeps while partition passes merge in.
struct FirstPartitionMerge {
    merged: PartitionMerge,
    completion_partitions: usize,
}

impl<'a> FirstPartitionRun<'a> {
    /// Run one goal-slice pass with its zone filter, mapping the pass's own
    /// result shape onto the merge shape.
    fn run(
        &self,
        targets: &'a [WorldTile],
        fallback: &'a [WorldTile],
        zones: Option<&'a ZoneFilter<'_>>,
    ) -> PartitionMerge {
        let pass = first_search_core(FirstSearchCore {
            env: self.env,
            query: TargetQuery {
                from: self.from,
                targets,
                fallback,
            },
            opts: self.opts,
            relax: self.relax,
            budget: self.budget,
            reachable_budget: self.reachable_budget,
            zones,
        });
        PartitionMerge {
            route: pass.route,
            fallback: pass.fallback,
            settled: pass.settled,
            capacities: pass.capacities,
            proof: pass.proof,
        }
    }

    /// Run one partition's slice as its preferred goals, or — when the slice
    /// has none — as fallback-only goals whose answer becomes the merge's
    /// fallback.
    fn run_partition(
        &self,
        partition: FirstCompletionPartition<'a>,
        zones: Option<&'a ZoneFilter<'_>>,
    ) -> PartitionMerge {
        if partition.preferred.is_empty() {
            let mut merge = self.run(partition.fallbacks, &[], zones);
            let fallback = match std::mem::replace(&mut merge.route, Err(RouteError::NoPath)) {
                Ok(route) => FallbackRoute::Routed(route),
                Err(error) => FallbackRoute::Failed(error),
            };
            merge.fallback = Some(fallback);
            return merge;
        }
        self.run(partition.preferred, partition.fallbacks, zones)
    }

    /// The merge before any partition pass: the shared safe pass.
    fn shared_pass(&self) -> PartitionMerge {
        self.run(self.targets, self.fallback, Some(self.filter))
    }

    /// Whether a pass's merge already settled without a partition retry: any
    /// routed fallback, or a preferred route other than `NoPath` or
    /// `BudgetExhausted`. Ordered searches always retry.
    fn settled_enough(merge: &PartitionMerge) -> bool {
        matches!(merge.fallback.as_ref(), Some(FallbackRoute::Routed(_)))
            || !matches!(
                merge.route,
                Err(RouteError::NoPath | RouteError::BudgetExhausted)
            )
    }

    /// Fold one partition pass into the shared merge. Ordered searches
    /// compare each destination's own-zone completion on equal tick counts.
    fn merge_pass(&self, merge: &mut FirstPartitionMerge, result: PartitionMerge, ordered: bool) {
        merge.completion_partitions += 1;
        // The shared mask remains live while this completion runs.
        let mut result = result;
        result.capacities.zone_mask_words += self.filter.mask_words();
        merge.merged.settled += result.settled;
        merge.merged.capacities.include(result.capacities);
        if ordered
            && matches!((&merge.merged.route, &result.route), (Ok(old), Ok(new))
                if old.ticks == new.ticks)
        {
            if let (Ok(old), Ok(new)) = (&merge.merged.route, &result.route) {
                if drive_to_completion(target_precedes(self.targets, new.dest, old.dest)) {
                    merge.merged.route = result.route;
                }
            }
        } else {
            choose_route(&mut merge.merged.route, result.route);
        }
        if let Some(answer) = result.fallback {
            merge_fallback(&mut merge.merged.fallback, answer);
        }
    }

    /// Run one partition pass at one grant level and merge it. The empty-key
    /// partition is skipped on the shared safe pass only.
    fn run_and_merge_partition(
        &self,
        key: &[u16],
        partition: FirstCompletionPartition<'a>,
        granted: &FirstExemptionPass,
        merge: &mut FirstPartitionMerge,
    ) {
        if key.is_empty() && granted.exemptions.is_none() {
            return;
        }
        let endpoint = partition
            .preferred
            .first()
            .or_else(|| partition.fallbacks.first())
            .expect("a completion partition is nonempty");
        let exemptions = granted.exemptions.unwrap_or(ZoneExempt::NONE);
        let completion = zone_filter(
            self.env.graph,
            self.env.state,
            &[self.from, *endpoint],
            &exemptions,
        );
        let result = self.run_partition(partition, completion.as_ref());
        self.merge_pass(merge, result, self.opts.prefer_target_order);
    }
}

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
        return fallback_only_first_search(env, query, opts, relax, budget, reachable_budget);
    }
    // Grants are fallback permissions, never permission to skip safe routing.
    let Some(filter) = zone_filter(graph, state, &[from], &ZoneExempt::NONE) else {
        return first_search_core(FirstSearchCore {
            env,
            query,
            opts,
            relax,
            budget,
            reachable_budget,
            zones: None,
        });
    };
    if targets.is_empty() || targets.contains(&from) {
        return first_search_core(FirstSearchCore {
            env,
            query,
            opts,
            relax,
            budget,
            reachable_budget,
            zones: Some(&filter),
        });
    }
    let mut partitions =
        std::collections::BTreeMap::<Vec<u16>, (Vec<WorldTile>, Vec<WorldTile>)>::new();
    for partition in partition_goals(targets, fallback) {
        let key = goal_zone_key(&filter, &graph.wilderness, partition.goal);
        if !key.is_empty() || opts.zones != ZoneExempt::NONE {
            let slot = partitions.entry(key).or_default();
            if partition.preferred {
                slot.0.push(partition.goal);
            } else {
                slot.1.push(partition.goal);
            }
        }
    }
    if partitions.is_empty() {
        return first_search_core(FirstSearchCore {
            env,
            query,
            opts,
            relax,
            budget,
            reachable_budget,
            zones: Some(&filter),
        });
    }
    run_first_partitions(FirstPartitionRun {
        env,
        from,
        targets,
        fallback,
        opts,
        relax,
        budget,
        reachable_budget,
        filter: &filter,
        partitions: &partitions,
    })
}

/// Every goal of a first search, preferred first, each with its role.
fn partition_goals<'a>(
    targets: &'a [WorldTile],
    fallback: &'a [WorldTile],
) -> impl Iterator<Item = FirstZonePartition> + 'a {
    targets
        .iter()
        .map(|&goal| FirstZonePartition {
            goal,
            preferred: true,
        })
        .chain(fallback.iter().map(|&goal| FirstZonePartition {
            goal,
            preferred: false,
        }))
}

/// The fallback-only first search: one pass over the fallback set, whose
/// answer becomes the search's fallback.
fn fallback_only_first_search(
    env: SearchEnv<'_, '_>,
    query: TargetQuery<'_>,
    opts: FindOptions,
    relax: Relax,
    budget: usize,
    reachable_budget: usize,
) -> FirstRouteSearch {
    let TargetQuery { from, fallback, .. } = query;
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
    result
}

/// Run the completion partitions of a first search over the shared safe
/// pass, merging each partition's result into the shared merge.
fn run_first_partitions(run: FirstPartitionRun<'_>) -> FirstRouteSearch {
    let mut merge = FirstPartitionMerge {
        merged: run.shared_pass(),
        completion_partitions: 0,
    };
    // Ordinary first-goal searches prefer safe arrivals. Ordered bank goals
    // also compare each destination's own-zone completion before transit
    // grants.
    if !run.opts.prefer_target_order && FirstPartitionRun::settled_enough(&merge.merged) {
        return merge_into_search(merge);
    }
    for granted in exemption_passes(run.opts.zones) {
        for (key, (preferred, fallbacks)) in run.partitions {
            run.run_and_merge_partition(
                key,
                FirstCompletionPartition {
                    preferred,
                    fallbacks,
                },
                &granted,
                &mut merge,
            );
        }
        // Goal entry never requires granting unrelated danger-zone transit.
        if merge.merged.route.is_ok() {
            merge.merged.fallback = None;
            break;
        }
        if matches!(
            merge.merged.fallback.as_ref(),
            Some(FallbackRoute::Routed(_))
        ) {
            break;
        }
    }
    merge_into_search(merge)
}

/// The exemption grant levels a completion pass tries: the shared safe pass
/// first, then the caller's own exemptions when they differ.
fn exemption_passes(zones: ZoneExempt) -> impl Iterator<Item = FirstExemptionPass> {
    let grants = [ZoneExempt::NONE, zones]
        .into_iter()
        .take(1 + usize::from(zones != ZoneExempt::NONE));
    grants.map(|exemptions| FirstExemptionPass {
        exemptions: (exemptions != ZoneExempt::NONE).then_some(exemptions),
    })
}

/// Shape the finished partition merge into the public search result.
fn merge_into_search(merge: FirstPartitionMerge) -> FirstRouteSearch {
    FirstRouteSearch {
        route: merge.merged.route,
        fallback: merge.merged.fallback,
        settled: merge.merged.settled,
        capacities: merge.merged.capacities,
        proof: merge.merged.proof,
        completion_partitions: merge.completion_partitions,
    }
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

/// The inputs one `first_search_core` pass runs with.
pub(crate) struct FirstSearchCore<'a> {
    pub(crate) env: SearchEnv<'a, 'a>,
    pub(crate) query: TargetQuery<'a>,
    pub(crate) opts: FindOptions,
    pub(crate) relax: Relax,
    pub(crate) budget: usize,
    pub(crate) reachable_budget: usize,
    pub(crate) zones: Option<&'a ZoneFilter<'a>>,
}

/// The settled goal sets one core pass returns: `found` and `closed` per
/// goal set, with the allocation stop flag the caller reads.
struct SettledGoals {
    preferred_found: Option<(WorldTile, TargetCost)>,
    preferred_closed: Option<RouteError>,
    fallback_found: Option<(WorldTile, TargetCost)>,
    fallback_closed: Option<RouteError>,
}

/// The proof-carrying goal search behind [`find_first_with_fallback`]
/// (strict gates) and the single-target diagnoses ([`Relax`]). The
/// backward closures honor the same gates as the
/// forward search, so a strict proof never hides a relaxed route. Each goal
/// set's `budget` holds while its proof is open. A reachable goal or an
/// abandoned proof permits `reachable_budget` ([`FirstGoals`]).
pub(crate) fn first_search_core(core: FirstSearchCore<'_>) -> FirstRouteSearch {
    let mut core = core;
    let TargetQuery {
        from,
        targets,
        fallback,
    } = core.query;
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

    let (goal_proof_capacity, unreachable) = goal_proof_phase(&mut core);
    if unreachable {
        return FirstRouteSearch {
            route: Err(RouteError::NoPath),
            fallback: None,
            settled: 0,
            capacities: goal_proof_capacity,
            proof: ReverseProof::Unreachable,
            completion_partitions: 0,
        };
    }

    let (search, goals, goal_proof_capacity) =
        match core_kernel_outcome(&mut core, goal_proof_capacity) {
            Ok(outcome) => outcome,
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
    finalize_core(
        search,
        goals,
        goal_proof_capacity,
        core.env,
        core.opts,
        core.query.fallback,
    )
}

/// The zone goal-proof phase: the goal-proof capacity it spent, and whether
/// the proof proved every goal unreachable (a `NoPath` short-circuit). The
/// pass's fallback set is cleared once the proof runs, so the phase reads
/// and writes the bundled query.
fn goal_proof_phase(core: &mut FirstSearchCore<'_>) -> (SearchCapacities, bool) {
    let TargetQuery {
        from,
        targets,
        fallback,
    } = core.query;
    if !fallback.is_empty() {
        return (SearchCapacities::default(), false);
    }
    let Some(zones) = core.zones else {
        return (SearchCapacities::default(), false);
    };
    core.query.fallback = &[];
    let proof = zone_goal_proof(ZoneGoalProof {
        env: core.env,
        from,
        targets,
        opts: core.opts,
        relax: core.relax,
        zones,
        cooperative_storage: false,
    });
    let goal_proof_capacity = SearchCapacities {
        reverse: proof.seen,
        reverse_queue: proof.queue,
        zone_mask_words: zones.mask_words(),
        ..SearchCapacities::default()
    };
    (
        goal_proof_capacity,
        proof.proof == ReverseProof::Unreachable,
    )
}

/// Build the goal sets and run the kernel for one core pass. The `Err`
/// carries the kernel outcome of a goal-set allocation failure, whose
/// caller answers with `BudgetExhausted`.
fn core_kernel_outcome(
    core: &mut FirstSearchCore<'_>,
    goal_proof_capacity: SearchCapacities,
) -> Result<(KernelOutcome, SettledGoals, SearchCapacities), SearchCursorError> {
    let FirstSearchCore {
        env,
        opts,
        relax,
        budget,
        reachable_budget,
        zones,
        ..
    } = *core;
    let TargetQuery {
        from,
        targets,
        fallback,
        ..
    } = core.query;
    let gates = ProofGates {
        collision: env.collision,
        graph: env.graph,
        state: env.state,
        essence: opts.essence.as_ref(),
        from,
        use_teleports: opts.allow_teleports,
        allow_wilderness: opts.allow_wilderness,
        relax,
        inventory_can_grow: inventory_can_grow(env.graph, env.state, relax, opts.allow_teleports),
        cooperative_storage: false,
    };
    let first = drive_to_completion(FirstGoals::new_cooperative(
        gates,
        targets,
        fallback,
        budget,
        reachable_budget,
        opts.prefer_target_order,
    ))?;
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
    let Goals::First(first) = goals else {
        unreachable!("a first-goal search keeps its goals");
    };
    let mut first = *first;
    if search.stop == SearchStop::Allocation {
        first.preferred.closed = Some(RouteError::BudgetExhausted);
        first.fallback.closed = Some(RouteError::BudgetExhausted);
    }
    let settled = SettledGoals {
        preferred_found: first.preferred.found,
        preferred_closed: first.preferred.closed,
        fallback_found: first.fallback.found,
        fallback_closed: first.fallback.closed,
    };
    Ok((search, settled, goal_proof_capacity))
}

/// Reconstruct the core pass's route and fallback from its settled goal
/// sets, folding in the goal-proof capacity.
fn finalize_core(
    search: KernelOutcome,
    goals: SettledGoals,
    goal_proof_capacity: SearchCapacities,
    env: SearchEnv<'_, '_>,
    opts: FindOptions,
    fallback: &[WorldTile],
) -> FirstRouteSearch {
    let SearchEnv { graph, .. } = env;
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
    let route = match goals.preferred_found {
        Some(goal) => Ok(route_to(goal)),
        None => Err(goals.preferred_closed.unwrap_or(RouteError::NoPath)),
    };
    let fallback_route = if route.is_ok() || fallback.is_empty() {
        None
    } else {
        Some(match (goals.fallback_found, goals.fallback_closed) {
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
