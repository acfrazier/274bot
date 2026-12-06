//! Split from the monolithic router; see [`super`] for the module docs.
use super::first_route::goal_zone_key;
use super::first_route::goal_zone_key_cooperative;
use super::first_route::zone_filter;
use super::goals::FirstTargets;
use super::goals::Goals;
use super::goals::SearchStop;
use super::kernel::run_single_search;
use super::kernel::search_kernel;
use super::route_trace::complete_owned_zone_filter;
use super::route_trace::run_nearest_compact_search;
use super::route_trace::run_single_compact_search;
use super::route_trace::single_cursor_search;
use super::route_trace::SingleCompactSearch;
use super::search_options::CursorLimits;
use super::search_options::KernelLimits;
use super::search_options::KernelPolicy;
use super::sync::dedup_sorted_by_cooperative;
use super::sync::drive_to_completion;
use super::sync::sort_unstable_by_cooperative;
use super::target_costs::FRONTIER_CAP_RESERVE;
use super::*;

/// Diagnose a refused single-target route with zones active along the best
/// route after lifting zone restrictions. The strict search must fail with
/// `NoPath`, and an all-zone-exempt search must find a route before its
/// transitions can serve as the witness.
pub fn find_blocking_zones(
    collision: &WorldCollision,
    graph: &TransportGraph,
    from: WorldTile,
    to: WorldTile,
    opts: FindOptions,
    state: &WorldState,
    avoid: &[AvoidRect],
) -> Option<Vec<ZoneKey>> {
    let filter = zone_filter(graph, state, &[from, to], &opts.zones)?;
    if !matches!(
        find_with_avoid(collision, graph, from, to, opts, state, avoid),
        Err(RouteError::NoPath)
    ) {
        return None;
    }
    // The strict call has already exhausted its safe and completion stages;
    // run only the final no-zone search instead of repeating those stages.
    let route = run_single_search(
        SearchEnv {
            collision,
            graph,
            state,
            avoid,
        },
        from,
        to,
        KernelPolicy {
            model: CostModel::running(),
            budget: NODE_BUDGET,
            use_teleports: opts.allow_teleports,
            allow_wilderness: opts.allow_wilderness,
            essence: opts.essence.as_ref(),
            relax: Relax::Strict,
        },
        None,
    )
    .ok()?;
    let mut blockers = HashSet::new();
    let mut previous = from;
    for leg in &route.legs {
        match leg {
            Leg::Walk { tiles } => {
                for &arrival in tiles.iter().skip(1) {
                    blockers.extend(filter.blocking_transition_at(
                        &graph.wilderness,
                        previous,
                        arrival,
                        &|| arrival == to,
                    ));
                    previous = arrival;
                }
            }
            Leg::Transport { edge } => {
                let arrival = edge.to;
                blockers.extend(filter.blocking_transition_at(
                    &graph.wilderness,
                    previous,
                    arrival,
                    &|| arrival == to,
                ));
                previous = arrival;
            }
            Leg::Operate { .. } => {}
        }
    }
    blocking_zone_keys(graph.zones.as_ref()?, blockers)
}

/// Multi-goal refusal attribution uses the union of reachable frontiers for
/// the selected target set, grouped by active destination zones. A goal's
/// own zones allow arrival, never transit to targets outside those zones.
pub fn find_first_blocking_zones(
    collision: &WorldCollision,
    graph: &TransportGraph,
    from: WorldTile,
    targets: &[WorldTile],
    opts: FindOptions,
    state: &WorldState,
    avoid: &[AvoidRect],
) -> Option<Vec<ZoneKey>> {
    let mut filter = zone_filter(graph, state, &[from], &opts.zones)?;
    if !matches!(
        find_first_with_avoid(collision, graph, from, targets, opts, state, avoid).into_route(),
        Err(RouteError::NoPath)
    ) {
        return None;
    }
    let relaxed = FindOptions {
        zones: ZoneExempt::all(),
        ..opts
    };
    find_first_with_avoid(collision, graph, from, targets, relaxed, state, avoid)
        .into_route()
        .ok()?;
    let mut partitions: std::collections::BTreeMap<Vec<u16>, Vec<WorldTile>> =
        std::collections::BTreeMap::new();
    for &goal in targets {
        partitions
            .entry(goal_zone_key(&filter, &graph.wilderness, goal))
            .or_default()
            .push(goal);
    }
    let mut blockers = HashSet::new();
    for (key, goals) in partitions {
        filter.select_destination((!key.is_empty()).then_some(goals[0]));
        if !blocking_frontier(
            SearchEnv {
                collision,
                graph,
                state,
                avoid,
            },
            from,
            &goals,
            opts,
            &filter,
            &mut blockers,
        ) {
            return None;
        }
    }
    blocking_zone_keys(graph.zones.as_ref()?, blockers)
}

pub(crate) fn blocking_frontier(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    opts: FindOptions,
    filter: &ZoneFilter<'_>,
    blockers: &mut HashSet<u16>,
) -> bool {
    let mut goals = Goals::Frontier {
        targets: FirstTargets::new(targets),
        blockers,
    };
    let search = drive_to_completion(search_kernel(
        env,
        from,
        KernelPolicy {
            model: CostModel::running(),
            budget: NODE_BUDGET,
            use_teleports: opts.allow_teleports,
            allow_wilderness: opts.allow_wilderness,
            essence: opts.essence.as_ref(),
            relax: Relax::Strict,
        },
        Some(filter),
        &mut goals,
        KernelLimits {
            deadline: None,
            cooperative_table_init: false,
            progress: None,
        },
    ));
    search.stop == SearchStop::Exhausted
}

pub(crate) fn blocking_zone_keys(
    table: &ZoneTable,
    blockers: HashSet<u16>,
) -> Option<Vec<ZoneKey>> {
    let mut keys: Vec<_> = blockers.into_iter().map(|index| table.key(index)).collect();
    keys.sort_unstable_by_key(|key| match key {
        ZoneKey::Zone(index) => (0, *index),
        ZoneKey::Group(index) => (1, *index),
    });
    keys.dedup();
    (!keys.is_empty()).then_some(keys)
}

/// The inputs one blocking-zone frontier flood runs with.
pub(crate) struct BlockingFrontier<'a> {
    env: SearchEnv<'a, 'a>,
    from: WorldTile,
    targets: &'a [WorldTile],
    options: FindOptions,
    filter: &'a ZoneFilter<'a>,
    blockers: &'a mut HashSet<u16>,
    limits: CursorLimits<'a>,
}

pub(crate) async fn blocking_frontier_cooperative(
    flood: BlockingFrontier<'_>,
) -> Result<(SearchStop, usize), SearchCursorError> {
    let BlockingFrontier {
        env,
        from,
        targets,
        options,
        filter,
        blockers,
        limits,
    } = flood;
    let CursorLimits { budget, progress } = limits;
    let mut goals = Goals::Frontier {
        targets: FirstTargets::new_cooperative(targets).await?,
        blockers,
    };
    let search = search_kernel(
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
        Some(filter),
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
    Ok((search.stop, search.settled))
}

pub(crate) async fn blocking_zone_keys_cooperative(
    table: &ZoneTable,
    blockers: HashSet<u16>,
) -> Result<Option<Box<[ZoneKey]>>, SearchCursorError> {
    let mut keys = Vec::new();
    keys.try_reserve_exact(blockers.len())
        .map_err(|_| SearchCursorError::Allocation)?;
    for index in blockers {
        work_unit().await;
        keys.push(table.key(index));
    }
    sort_unstable_by_cooperative(&mut keys, |left, right| match (left, right) {
        (ZoneKey::Zone(left), ZoneKey::Zone(right))
        | (ZoneKey::Group(left), ZoneKey::Group(right)) => left.cmp(right),
        (ZoneKey::Zone(_), ZoneKey::Group(_)) => Ordering::Less,
        (ZoneKey::Group(_), ZoneKey::Zone(_)) => Ordering::Greater,
    })
    .await;
    dedup_sorted_by_cooperative(&mut keys).await;
    Ok((!keys.is_empty()).then(|| keys.into_boxed_slice()))
}

/// Collect the zones that block each transition of `route`, a route found
/// with every zone exempt. The filter carries the origin and, when the goal
/// lies inside an active zone, the destination of `target`.
pub(crate) async fn route_blockers_cooperative(
    graph: &TransportGraph,
    filter: &ZoneFilter<'_>,
    route: &CompactRoute,
    from: WorldTile,
    target: WorldTile,
    blockers: &mut HashSet<u16>,
) -> Result<(), SearchCursorError> {
    let mut previous = from;
    for leg in route.cursor(graph) {
        work_unit().await;
        match leg {
            CompactRouteLeg::Walk(tiles) => {
                for &arrival in tiles.iter().skip(1) {
                    work_unit().await;
                    for zone in
                        filter.blocking_transition_at(&graph.wilderness, previous, arrival, &|| {
                            arrival == target
                        })
                    {
                        work_unit().await;
                        blockers.insert(zone);
                    }
                    previous = arrival;
                }
            }
            CompactRouteLeg::Transport(step) => {
                let arrival = step.actual_to();
                for zone in
                    filter.blocking_transition_at(&graph.wilderness, previous, arrival, &|| {
                        arrival == target
                    })
                {
                    work_unit().await;
                    blockers.insert(zone);
                }
                previous = arrival;
            }
            CompactRouteLeg::Operate(_) => {}
        }
    }
    Ok(())
}

pub(crate) async fn blocking_single_target_cooperative(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    target: WorldTile,
    options: FindOptions,
    filter: &ZoneFilter<'_>,
    limits: CursorLimits<'_>,
) -> Result<(Option<ZoneCause>, usize), SearchCursorError> {
    let SearchEnv { graph, .. } = env;
    let (strict, mut forward_settled) =
        single_cursor_search(env, from, target, options, limits).await?;
    if !matches!(&strict, Err(RouteError::NoPath)) {
        return Ok((None, forward_settled));
    }
    drop(strict);

    let (relaxed, _, relaxed_settled) = run_single_compact_search(SingleCompactSearch {
        env,
        from,
        to: target,
        options,
        limits,
        zones: None,
        deadline: None,
    })
    .await?;
    forward_settled = forward_settled
        .checked_add(relaxed_settled)
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    let Ok(route) = relaxed else {
        return Ok((None, forward_settled));
    };

    let table = graph
        .zones
        .as_ref()
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    let mut blockers = HashSet::new();
    blockers
        .try_reserve(table.zones().len())
        .map_err(|_| SearchCursorError::Allocation)?;
    route_blockers_cooperative(graph, filter, &route, from, target, &mut blockers).await?;
    drop(route);
    Ok((
        blocking_zone_keys_cooperative(table, blockers)
            .await?
            .map(ZoneCause::Proven),
        forward_settled,
    ))
}

/// The zone keys the zone-free witness route crosses, collected before the
/// frontier floods so a cut flood still has a cause to report.
async fn witness_route_blockers(
    graph: &TransportGraph,
    filter: &mut ZoneFilterOwned,
    table: &ZoneTable,
    route: &CompactRoute,
    from: WorldTile,
    goal: WorldTile,
) -> Result<HashSet<u16>, SearchCursorError> {
    let witness_key = {
        let view = filter
            .view(table)
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        goal_zone_key_cooperative(graph, &view, goal).await?
    };
    filter.select_destination((!witness_key.is_empty()).then_some(goal));
    let mut blockers = HashSet::new();
    blockers
        .try_reserve(table.zones().len())
        .map_err(|_| SearchCursorError::Allocation)?;
    let view = filter
        .view(table)
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    route_blockers_cooperative(graph, &view, route, from, goal, &mut blockers).await?;
    Ok(blockers)
}

/// Every target grouped under the zone key its goal sits in, ordered by key
/// and then input position.
async fn goal_zone_partitions(
    graph: &TransportGraph,
    filter: &ZoneFilterOwned,
    table: &ZoneTable,
    targets: &[WorldTile],
) -> Result<Vec<(Vec<u16>, usize, WorldTile)>, SearchCursorError> {
    let mut partitions = Vec::new();
    partitions
        .try_reserve_exact(targets.len())
        .map_err(|_| SearchCursorError::Allocation)?;
    for (index, &goal) in targets.iter().enumerate() {
        work_unit().await;
        let view = filter
            .view(table)
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        let key = goal_zone_key_cooperative(graph, &view, goal).await?;
        partitions.push((key, index, goal));
    }
    sort_unstable_by_cooperative(&mut partitions, |left, right| match left.0.cmp(&right.0) {
        Ordering::Equal => left.1.cmp(&right.1),
        other => other,
    })
    .await;
    Ok(partitions)
}

/// The goals of one zone-key partition, in input order.
async fn partition_goals(
    partition: &[(Vec<u16>, usize, WorldTile)],
) -> Result<Vec<WorldTile>, SearchCursorError> {
    let mut goals = Vec::new();
    goals
        .try_reserve_exact(partition.len())
        .map_err(|_| SearchCursorError::Allocation)?;
    for (_, _, goal) in partition {
        work_unit().await;
        goals.push(*goal);
    }
    Ok(goals)
}

/// What one zone-key flood proves about the blocking zones.
enum PartitionFlood {
    /// The flood ended below its cap without reaching a goal: strict failure
    /// is proved for this partition.
    Proved,
    /// A strict route reaches a goal: no zone is the cause.
    Reached,
    /// The flood ran out of allowance, so strict failure is unproved. The
    /// route that ignores the zones shows where they could be crossed, and
    /// nothing more: a safe detour may exist.
    Cut,
}

/// The remaining allowance one flood may spend: the settle budget less
/// everything the request already spent, less the frontier reserve.
struct PartitionFloodBudget<'a> {
    budget: usize,
    progress: Option<&'a AtomicUsize>,
    settled: usize,
}

/// One zone-key flood with its search inputs: the partition's goals, the
/// frontier blockers, and the allowance the request has left.
struct PartitionFloodRun<'a> {
    env: SearchEnv<'a, 'a>,
    from: WorldTile,
    options: FindOptions,
    filter: &'a mut ZoneFilterOwned,
    table: &'a ZoneTable,
    key: &'a [u16],
    goals: &'a [WorldTile],
    blockers: &'a mut HashSet<u16>,
    budget: PartitionFloodBudget<'a>,
}

/// Flood one zone-key partition and report what it proved plus the settled
/// count it adds to the request total.
async fn flood_partition(
    run: PartitionFloodRun<'_>,
) -> Result<(PartitionFlood, usize), SearchCursorError> {
    let PartitionFloodRun {
        env,
        from,
        options,
        filter,
        table,
        key,
        goals,
        blockers,
        budget,
    } = run;
    work_unit().await;
    filter.select_destination((!key.is_empty()).then_some(goals[0]));
    let view = filter
        .view(table)
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    // The shared progress counter already holds every settle this
    // request spent, the witness search included.
    let spent = budget.progress.map_or(budget.settled, |counter| {
        counter.load(AtomicOrdering::Relaxed)
    });
    let flood_cap = NODE_BUDGET.min(
        budget
            .budget
            .saturating_sub(spent)
            .saturating_sub(FRONTIER_CAP_RESERVE),
    );
    let (stop, flood_settled) = blocking_frontier_cooperative(BlockingFrontier {
        env,
        from,
        targets: goals,
        options,
        filter: &view,
        blockers,
        limits: CursorLimits {
            budget: flood_cap,
            progress: budget.progress,
        },
    })
    .await?;
    let settled = budget
        .settled
        .checked_add(flood_settled)
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    Ok((
        match stop {
            SearchStop::Exhausted => PartitionFlood::Proved,
            SearchStop::Completed => PartitionFlood::Reached,
            _ => PartitionFlood::Cut,
        },
        settled,
    ))
}

/// Validate a blocking diagnosis and prepare the owned zone filter. `None`
/// answers the request at once because no zone can block it; `Some(table)`
/// continues with `filter` complete for that table.
async fn blocking_setup<'g>(
    graph: &'g TransportGraph,
    targets: &[WorldTile],
    diagnosis: BlockerDiagnosis,
    options: &FindOptions,
    filter: &mut ZoneFilterOwned,
) -> Result<Option<&'g ZoneTable>, SearchCursorError> {
    if diagnosis == BlockerDiagnosis::SingleTarget && targets.len() != 1 {
        return Err(SearchCursorError::ResultNotRepresentable);
    }
    if options.zones.is_all() {
        return Ok(None);
    }
    let Some(table) = graph.zones.as_ref() else {
        return Ok(None);
    };
    if filter.zone_count() != table.zones().len() {
        return Err(SearchCursorError::ResultNotRepresentable);
    }
    complete_owned_zone_filter(filter, table).await?;
    Ok(Some(table))
}

/// The exclusive end of the partition run starting at `start`: every
/// following row carries the same zone key.
async fn partition_end(partitions: &[(Vec<u16>, usize, WorldTile)], start: usize) -> usize {
    let mut end = start + 1;
    while end < partitions.len() && partitions[end].0 == partitions[start].0 {
        work_unit().await;
        end += 1;
    }
    end
}

/// The frontier diagnosis inputs: every goal, the search options and the
/// request allowance.
struct FrontierDiagnosis<'a> {
    targets: &'a [WorldTile],
    options: FindOptions,
    limits: CursorLimits<'a>,
}

/// The zone-free witness proof and the partition floods over it: once every
/// strict frontier flood has run, what the blocking zones amount to.
async fn frontier_proof(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    filter: &mut ZoneFilterOwned,
    table: &ZoneTable,
    diagnosis: FrontierDiagnosis<'_>,
) -> Result<(Option<ZoneCause>, usize), SearchCursorError> {
    let FrontierDiagnosis {
        targets,
        options,
        limits,
    } = diagnosis;
    let SearchEnv { graph, .. } = env;
    let CursorLimits { budget, progress } = limits;
    // The frontier below proves strict failure while collecting its blockers.
    // Repeating the failed strict search first spends time and budget without
    // adding evidence. A reachable strict goal makes that frontier return None.
    //
    // A zone-free search over every goal at once is the cheap witness. One
    // search serves all goals, so an unreachable first goal cannot spend the
    // allowance a reachable later goal needs. Without a zone-free route to
    // any goal, zones are not the cause.
    let (witness, mut forward_settled) =
        run_nearest_compact_search(env, from, targets, options, limits).await?;
    let Ok(witness_route) = witness else {
        return Ok((None, forward_settled));
    };
    // The frontier floods every tile the zones leave reachable, which can
    // exceed the whole allowance. Name the zones on the route that ignores
    // them first, so a cut flood still has a cause to report. Drop the route
    // before the flood starts another full-budget search.
    let witness_blockers = witness_route_blockers(
        graph,
        filter,
        table,
        &witness_route,
        from,
        witness_route.destination(),
    )
    .await?;
    drop(witness_route);
    let partitions = goal_zone_partitions(graph, filter, table, targets).await?;
    let mut blockers = HashSet::new();
    blockers
        .try_reserve(table.zones().len())
        .map_err(|_| SearchCursorError::Allocation)?;
    let mut start = 0usize;
    while start < partitions.len() {
        work_unit().await;
        let end = partition_end(&partitions, start).await;
        let goals = partition_goals(&partitions[start..end]).await?;
        let result = flood_partition(PartitionFloodRun {
            env,
            from,
            options,
            filter: &mut *filter,
            table,
            key: &partitions[start].0,
            goals: &goals,
            blockers: &mut blockers,
            budget: PartitionFloodBudget {
                budget,
                progress,
                settled: forward_settled,
            },
        })
        .await?;
        forward_settled = result.1;
        match result.0 {
            PartitionFlood::Proved => {}
            PartitionFlood::Reached => return Ok((None, forward_settled)),
            PartitionFlood::Cut => {
                return Ok((
                    blocking_zone_keys_cooperative(table, witness_blockers)
                        .await?
                        .map(ZoneCause::Witness),
                    forward_settled,
                ));
            }
        }
        start = end;
    }
    // Every flood ended below its cap without reaching a goal: strict failure
    // is proved, and the zone-free witness reaches a goal.
    Ok((
        blocking_zone_keys_cooperative(table, blockers)
            .await?
            .map(ZoneCause::Proven),
        forward_settled,
    ))
}

/// The inputs of one blocking-zone diagnosis: the search environment, origin
/// and target set, the attribution rule, cost policy, the owned zone filter and
/// the request allowance.
pub(crate) struct BlockingCursorRun<'a, 'b, 'c, 'd> {
    pub(crate) env: SearchEnv<'a, 'b>,
    pub(crate) from: WorldTile,
    pub(crate) targets: &'c [WorldTile],
    pub(crate) diagnosis: BlockerDiagnosis,
    pub(crate) options: FindOptions,
    pub(crate) filter: ZoneFilterOwned,
    pub(crate) limits: CursorLimits<'d>,
}

pub(crate) async fn blocking_cursor_search(
    run: BlockingCursorRun<'_, '_, '_, '_>,
) -> Result<(Option<ZoneCause>, usize), SearchCursorError> {
    let BlockingCursorRun {
        env,
        from,
        targets,
        diagnosis,
        options,
        mut filter,
        limits,
    } = run;
    let SearchEnv { graph, .. } = env;
    let Some(table) = blocking_setup(graph, targets, diagnosis, &options, &mut filter).await?
    else {
        return Ok((None, 0));
    };
    if diagnosis == BlockerDiagnosis::SingleTarget {
        let view = filter
            .view(table)
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        return blocking_single_target_cooperative(env, from, targets[0], options, &view, limits)
            .await;
    }
    frontier_proof(
        env,
        from,
        &mut filter,
        table,
        FrontierDiagnosis {
            targets,
            options,
            limits,
        },
    )
    .await
}
