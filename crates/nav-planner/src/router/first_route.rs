//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::Route;
use super::edge_relax::edge_allowed;
use super::edge_relax::ProofGates;
use super::edge_relax::Relax;
use super::edge_relax::ReverseClosure;
use super::edge_relax::ReverseReport;
use super::first_search::first_search;
use super::outcome::SearchCursorError;
use super::route_errors::RouteError;
use super::route_errors::NODE_BUDGET;
use super::search_options::AvoidRect;
use super::search_options::FindOptions;
use super::search_options::SearchEnv;
use super::search_options::TargetQuery;
use super::sync::drive_to_completion;
use super::sync::sort_unstable_by_cooperative;
use super::sync::work_unit;
use super::target_costs::FallbackRoute;
use super::target_costs::ReverseProof;
use super::target_costs::SearchCapacities;
use super::target_costs::FIRST_TARGET_BUDGET;
use super::*;

/// One first-settled-target search. Dijkstra settles nodes in increasing
/// route cost, so the route is the cheapest reachable input target without
/// paying to prove whether every other target is reachable. A search with a
/// fallback goal set ([`find_first_with_fallback`]) also reports what it
/// established about that set when no preferred goal routes.
pub struct FirstRouteSearch {
    pub(crate) route: Result<Route, RouteError>,
    pub(crate) fallback: Option<FallbackRoute>,
    pub(crate) settled: usize,
    pub(crate) capacities: SearchCapacities,
    pub(crate) proof: ReverseProof,
    pub(crate) completion_partitions: usize,
}

impl FirstRouteSearch {
    pub fn route(&self) -> Result<&Route, RouteError> {
        self.route.as_ref().map_err(|error| *error)
    }

    /// The fallback set's answer, when no preferred goal routed and the
    /// search had a fallback set; `None` otherwise.
    pub fn fallback(&self) -> Option<&FallbackRoute> {
        self.fallback.as_ref()
    }

    pub fn into_route(self) -> Result<Route, RouteError> {
        self.route
    }

    /// The preferred route and, as for [`Self::fallback`], the fallback's.
    pub fn into_routes(self) -> (Result<Route, RouteError>, Option<FallbackRoute>) {
        (self.route, self.fallback)
    }

    /// Forward nodes settled (the backward proof's tiles are not counted).
    pub fn settled(&self) -> usize {
        self.settled
    }

    /// Peak scratch entry capacities at the point the search stopped.
    pub fn scratch_capacities(&self) -> SearchCapacities {
        self.capacities
    }

    /// The preferred goals' backward proof.
    pub fn proof(&self) -> ReverseProof {
        self.proof
    }
    /// Additional searches grouped by the chosen endpoint's zone set.
    pub fn completion_partitions(&self) -> usize {
        self.completion_partitions
    }
}

/// Search until the cheapest reachable target settles, under the same
/// native gates as [`find_with`]. Dijkstra alone reports an unreachable goal
/// set only after flooding everything reachable from `from`, so a backward
/// closure from the targets ([`ReverseProof`]) runs one step per settled
/// node: a goal set sealed in a small region (a dead-end pocket, a gated
/// room) is proven unreachable after about twice that region's size. The
/// search initially allows [`FIRST_TARGET_BUDGET`] settles. A reachable goal
/// or an abandoned closure keeps [`find_with`]'s full [`NODE_BUDGET`] bound.
/// Small goal sets are scanned inline without allocation; larger fallback
/// sets build one membership map instead of scanning every target for every
/// settled node.
pub fn find_first_with(
    collision: &WorldCollision,
    graph: &TransportGraph,
    from: WorldTile,
    targets: &[WorldTile],
    opts: FindOptions,
    state: &WorldState,
) -> FirstRouteSearch {
    find_first_with_fallback(collision, graph, from, targets, &[], opts, state)
}

/// [`find_first_with`] with avoidance rectangles ([`find_with_avoid`]).
pub fn find_first_with_avoid(
    collision: &WorldCollision,
    graph: &TransportGraph,
    from: WorldTile,
    targets: &[WorldTile],
    opts: FindOptions,
    state: &WorldState,
    avoid: &[AvoidRect],
) -> FirstRouteSearch {
    find_first_with_fallback_avoid(
        SearchEnv {
            collision,
            graph,
            state,
            avoid,
        },
        from,
        targets,
        &[],
        opts,
    )
}

/// First-goal search with explicit initial and full settle caps.
pub(crate) fn find_first_with_avoid_budgets(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    opts: FindOptions,
    budget: usize,
    reachable_budget: usize,
) -> FirstRouteSearch {
    first_search(
        env,
        TargetQuery {
            from,
            targets,
            fallback: &[],
        },
        opts,
        Relax::Strict,
        budget,
        reachable_budget,
    )
}

/// [`find_first_with`] over preferred `targets` with a `fallback` goal set,
/// sharing one search: the cheapest reachable preferred goal wins even over
/// a cheaper fallback goal, and the search records the first fallback goal
/// it settles on the way ([`FallbackRoute`]). The search stops as it would
/// over the preferred goals alone; the fallback set keeps its own budget
/// and backward proof, and whatever it reports is what a search over the
/// fallback alone reports, as far as the shared settles decide it. Its
/// proof starts only when one of its goals settles past its unproven budget
/// or the preferred set stops without a goal, caught up to one step per
/// settle spent (so a fallback goal within that budget, or a preferred goal,
/// costs it nothing, and only one proof's scratch is live at a time). A
/// reachable goal or abandoned proof permits the caller's full budget. A
/// proven unreachable set, or one past that full budget, has failed;
/// otherwise it is [`FallbackRoute::Undecided`] for the caller to search alone.
pub fn find_first_with_fallback(
    collision: &WorldCollision,
    graph: &TransportGraph,
    from: WorldTile,
    targets: &[WorldTile],
    fallback: &[WorldTile],
    opts: FindOptions,
    state: &WorldState,
) -> FirstRouteSearch {
    find_first_with_fallback_avoid(
        SearchEnv {
            collision,
            graph,
            state,
            avoid: &[],
        },
        from,
        targets,
        fallback,
        opts,
    )
}

/// [`find_first_with_fallback`] with avoidance rectangles
/// ([`find_with_avoid`]). The backward proofs ignore the rectangles: they
/// over-approximate reachability, so a goal they prove unreachable stays
/// unreachable with the rectangles too.
pub fn find_first_with_fallback_avoid(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    fallback: &[WorldTile],
    opts: FindOptions,
) -> FirstRouteSearch {
    first_search(
        env,
        TargetQuery {
            from,
            targets,
            fallback,
        },
        opts,
        Relax::Strict,
        FIRST_TARGET_BUDGET,
        NODE_BUDGET,
    )
}

pub(crate) fn zone_filter<'a>(
    graph: &'a TransportGraph,
    state: &WorldState,
    endpoints: &[WorldTile],
    exemptions: &ZoneExempt,
) -> Option<ZoneFilter<'a>> {
    if exemptions.is_all() {
        return None;
    }
    graph
        .zones
        .as_ref()
        .map(|table| ZoneFilter::new(table, state.combat_level, endpoints, exemptions))
}

/// Partition only active destination zones that need completion permission.
/// Inactive wilderness portions and continuously escapable origin zones
/// retain the shared safe pass.
pub(crate) fn goal_zone_key(
    filter: &ZoneFilter<'_>,
    wilderness: &crate::transport::WildernessRules,
    goal: WorldTile,
) -> Vec<u16> {
    let mut key: Vec<_> = filter
        .blocking_at(wilderness, goal)
        .filter(|&index| !filter.origin_active(wilderness, index))
        .collect();
    key.sort_unstable();
    key
}

pub(crate) async fn goal_zone_key_cooperative(
    graph: &TransportGraph,
    filter: &ZoneFilter<'_>,
    goal: WorldTile,
) -> Result<Vec<u16>, SearchCursorError> {
    let mut key_len = 0usize;
    for index in filter.blocking_at(&graph.wilderness, goal) {
        work_unit().await;
        if !filter.origin_active(&graph.wilderness, index) {
            key_len = key_len
                .checked_add(1)
                .ok_or(SearchCursorError::ResultNotRepresentable)?;
        }
    }
    let mut key = Vec::new();
    key.try_reserve_exact(key_len)
        .map_err(|_| SearchCursorError::Allocation)?;
    for index in filter.blocking_at(&graph.wilderness, goal) {
        work_unit().await;
        if !filter.origin_active(&graph.wilderness, index) {
            key.push(index);
        }
    }
    sort_unstable_by_cooperative(&mut key, |left, right| left.cmp(right)).await;
    Ok(key)
}

pub(crate) async fn goal_zone_key_len_cooperative(
    graph: &TransportGraph,
    filter: &ZoneFilter<'_>,
    goal: WorldTile,
) -> Result<usize, SearchCursorError> {
    let mut key_len = 0usize;
    for index in filter.blocking_at(&graph.wilderness, goal) {
        work_unit().await;
        if !filter.origin_active(&graph.wilderness, index) {
            key_len = key_len
                .checked_add(1)
                .ok_or(SearchCursorError::ResultNotRepresentable)?;
        }
    }
    Ok(key_len)
}

pub(crate) async fn fill_goal_zone_key_cooperative(
    graph: &TransportGraph,
    filter: &ZoneFilter<'_>,
    goal: WorldTile,
    key: &mut [u16],
) -> Result<(), SearchCursorError> {
    let mut key_len = 0usize;
    for index in filter.blocking_at(&graph.wilderness, goal) {
        work_unit().await;
        if !filter.origin_active(&graph.wilderness, index) {
            *key.get_mut(key_len)
                .ok_or(SearchCursorError::ResultNotRepresentable)? = index;
            key_len += 1;
        }
    }
    if key_len != key.len() {
        return Err(SearchCursorError::ResultNotRepresentable);
    }
    sort_unstable_by_cooperative(key, |left, right| left.cmp(right)).await;
    Ok(())
}

/// Bound the goal-side proof, not the safe route. Deep zone goals usually
/// close after the goal and its eight neighbours, avoiding a world exhaust.
/// An open proof always leaves the full forward-search budget intact.
pub(crate) const ZONE_GOAL_PROOF_STEPS: usize = 64;

/// The inputs one goal-side backward proof runs with: the search's world,
/// the goal set, its gates and the cooperative storage choice.
pub(crate) struct ZoneGoalProof<'a> {
    pub(crate) env: SearchEnv<'a, 'a>,
    pub(crate) from: WorldTile,
    pub(crate) targets: &'a [WorldTile],
    pub(crate) opts: FindOptions,
    pub(crate) relax: Relax,
    pub(crate) zones: &'a ZoneFilter<'a>,
    pub(crate) cooperative_storage: bool,
}

pub(crate) fn zone_goal_proof(proof: ZoneGoalProof<'_>) -> ReverseReport {
    drive_to_completion(zone_goal_proof_cooperative(proof)).unwrap_or_default()
}

pub(crate) async fn zone_goal_proof_cooperative(
    proof: ZoneGoalProof<'_>,
) -> Result<ReverseReport, SearchCursorError> {
    let ZoneGoalProof {
        env,
        from,
        targets,
        opts,
        relax,
        zones,
        cooperative_storage,
    } = proof;
    let SearchEnv {
        collision,
        graph,
        state,
        ..
    } = env;
    if targets.is_empty() {
        return Ok(ReverseReport::default());
    }
    for &goal in targets {
        work_unit().await;
        if !zones.destination_only_at(&graph.wilderness, goal) {
            return Ok(ReverseReport::default());
        }
    }
    let mut inventory_can_grow = false;
    for edge in graph
        .edges()
        .chain(graph.teleports().filter(|_| opts.allow_teleports))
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
        essence: opts.essence.as_ref(),
        from,
        use_teleports: opts.allow_teleports,
        allow_wilderness: opts.allow_wilderness,
        relax,
        inventory_can_grow,
        cooperative_storage,
    };
    let mut closure = ReverseClosure::new(gates).await?;
    closure.zones = Some(zones);
    closure.targets = targets;
    for &goal in targets {
        work_unit().await;
        let proof = {
            let admission = std::pin::pin!(closure.admit(goal));
            admission.await?
        };
        if let Some(proof) = proof {
            return Ok(closure.report(proof));
        }
    }
    for _ in 0..ZONE_GOAL_PROOF_STEPS {
        work_unit().await;
        if let Some(proof) = closure.step().await? {
            return Ok(closure.report(proof));
        }
    }
    Ok(closure.report(ReverseProof::Open))
}
