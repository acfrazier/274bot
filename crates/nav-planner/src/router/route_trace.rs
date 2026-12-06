//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::CompactRoute;
use super::edge_relax::Relax;
use super::first_route::zone_goal_proof_cooperative;
use super::first_route::ZoneGoalProof;
use super::goals::FirstTargets;
use super::goals::Goals;
use super::goals::SearchStop;
use super::kernel::search_kernel;
use super::outcome::SearchCursorError;
use super::route_errors::RouteError;
use super::route_errors::STEPS;
use super::search_options::CostModel;
use super::search_options::CursorLimits;
use super::search_options::FindOptions;
use super::search_options::KernelLimits;
use super::search_options::KernelPolicy;
use super::search_options::SearchEnv;
use super::sync::{reverse_cooperative, work_unit};
use super::target_costs::ReverseProof;
use super::target_costs::SearchCapacities;
use super::*;

/// A partition candidate keeps only predecessor actions, not expanded walk
/// slices. This permits the next full-budget search to coexist with the
/// candidate; only the final winner materializes the public compact route.
/// The exact i32 origin and original graph landings preserve every coordinate.
pub(crate) struct RouteTrace {
    origin: WorldTile,
    destination: WorldTile,
    pub(crate) ticks: f64,
    steps: Vec<u32>,
    essence: Option<EssenceSession>,
}

impl RouteTrace {
    pub(crate) async fn from_predecessors(
        origin: WorldTile,
        destination: WorldTile,
        ticks: f64,
        came_from: &Predecessors,
        essence: Option<EssenceSession>,
    ) -> Result<Self, SearchCursorError> {
        let count = count_trace_steps(origin, destination, came_from).await?;
        let mut steps = pack_trace_steps(origin, destination, came_from, count).await?;
        reverse_cooperative(&mut steps).await;
        Ok(Self {
            origin,
            destination,
            ticks,
            steps,
            essence,
        })
    }

    pub(crate) async fn materialize(
        self,
        graph: &TransportGraph,
        settles: usize,
    ) -> Result<CompactRoute, SearchCursorError> {
        let mut size = EncodingSize::default();
        for &step in &self.steps {
            work_unit().await;
            size.count(graph, (step >> 30) as u8, (step & ((1 << 30) - 1)) as usize)?;
        }
        let mut encoding = RouteEncoding::new(size, graph, settles, Some(self.origin)).await?;
        let mut tile = self.origin;
        for &step in &self.steps {
            work_unit().await;
            let tag = (step >> 30) as u8;
            let row = step & ((1 << 30) - 1);
            let value = row as usize;
            tile = match tag {
                0 => {
                    let &(dx, dz) = STEPS
                        .get(value)
                        .ok_or(SearchCursorError::ResultNotRepresentable)?;
                    WorldTile {
                        x: tile
                            .x
                            .checked_add(dx)
                            .ok_or(SearchCursorError::ResultNotRepresentable)?,
                        z: tile
                            .z
                            .checked_add(dz)
                            .ok_or(SearchCursorError::ResultNotRepresentable)?,
                        level: tile.level,
                    }
                }
                1 | 2 => {
                    let edge = transport_row(graph, tag, value)
                        .ok_or(SearchCursorError::ResultNotRepresentable)?;
                    if let Some((action, path, crossing)) = graph.sequence_parts(edge) {
                        if tile != action.stand {
                            return Err(SearchCursorError::ResultNotRepresentable);
                        }
                        tile = crossing
                            .landing_from(path[path.len() - 1])
                            .ok_or(SearchCursorError::ResultNotRepresentable)?;
                        encoding.push_sequence(row, path, crossing, tile).await?;
                        continue;
                    }
                    edge.landing_from(tile)
                        .ok_or(SearchCursorError::ResultNotRepresentable)?
                }
                _ => {
                    ESSENCE_MINE_PORTALS
                        .get(value)
                        .ok_or(SearchCursorError::ResultNotRepresentable)?;
                    self.essence
                        .as_ref()
                        .ok_or(SearchCursorError::ResultNotRepresentable)?
                        .return_tile
                }
            };
            encoding.push(tile, tag, row)?;
        }
        if tile != self.destination {
            return Err(SearchCursorError::ResultNotRepresentable);
        }
        encoding
            .finish(
                self.origin,
                self.destination,
                self.ticks,
                self.essence,
                graph,
            )
            .await
    }
}

/// The inputs one compact route's predecessor reconstruction runs with.
pub(crate) struct CompactRouteFromPredecessors<'a> {
    pub(crate) origin: WorldTile,
    pub(crate) destination: WorldTile,
    pub(crate) ticks: f64,
    pub(crate) came_from: &'a Predecessors,
    pub(crate) graph: &'a TransportGraph,
    pub(crate) essence: Option<EssenceSession>,
    pub(crate) settles: usize,
}

pub(crate) async fn compact_route_from_predecessors(
    route: CompactRouteFromPredecessors<'_>,
) -> Result<CompactRoute, SearchCursorError> {
    let CompactRouteFromPredecessors {
        origin,
        destination,
        ticks,
        came_from,
        graph,
        essence,
        settles,
    } = route;
    let size = count_compact_route_size(origin, destination, came_from, graph).await?;
    let mut encoding = RouteEncoding::new(size, graph, settles, None).await?;
    encode_compact_route_steps(&mut encoding, origin, destination, came_from, graph).await?;
    encoding
        .finish(origin, destination, ticks, essence, graph)
        .await
}

/// Count the encoding size of one predecessor backtrack, verifying it ends
/// at the route origin.
async fn count_compact_route_size(
    origin: WorldTile,
    destination: WorldTile,
    came_from: &Predecessors,
    graph: &TransportGraph,
) -> Result<EncodingSize, SearchCursorError> {
    let mut trace = came_from
        .backtrace(destination)
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    let mut size = EncodingSize::default();
    while let Some(step) = trace.next() {
        work_unit().await;
        let (tag, index) = match step {
            BacktraceStep::Walk { .. } => (0, 0),
            BacktraceStep::Transport { index, .. } => (1, index),
            BacktraceStep::Teleport { index, .. } => (2, index),
            BacktraceStep::EssenceReturn { portal, .. } => (3, portal),
        };
        size.count(graph, tag, index)?;
    }
    if trace.current_tile() != origin {
        return Err(SearchCursorError::ResultNotRepresentable);
    }
    Ok(size)
}

/// Push every predecessor backtrack step into the route encoding, resolving
/// sequence crossings, and verify the trace ends at the route origin.
async fn encode_compact_route_steps(
    encoding: &mut RouteEncoding,
    origin: WorldTile,
    destination: WorldTile,
    came_from: &Predecessors,
    graph: &TransportGraph,
) -> Result<(), SearchCursorError> {
    let mut trace = came_from
        .backtrace(destination)
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    while let Some(step) = trace.next() {
        work_unit().await;
        let (tile, tag, row) = match step {
            BacktraceStep::Walk { tile } => (tile, 0, 0),
            BacktraceStep::Transport { tile, index } => (tile, 1, index),
            BacktraceStep::Teleport { tile, index } => (tile, 2, index),
            BacktraceStep::EssenceReturn { tile, portal } => (tile, 3, portal),
        };
        let row = u32::try_from(row).map_err(|_| SearchCursorError::ResultNotRepresentable)?;
        if tag == 1 && graph.state.is_some() {
            let edge = graph
                .edge(row as usize)
                .ok_or(SearchCursorError::ResultNotRepresentable)?;
            if let Some((action, path, crossing)) = graph.sequence_parts(edge) {
                if trace.current_tile() != action.stand {
                    return Err(SearchCursorError::ResultNotRepresentable);
                }
                encoding.push_sequence(row, path, crossing, tile).await?;
                continue;
            }
        }
        encoding.push(tile, tag, row)?;
    }
    if trace.current_tile() != origin {
        return Err(SearchCursorError::ResultNotRepresentable);
    }
    Ok(())
}

/// Count the steps of a predecessor backtrack, verifying it ends at the
/// route origin.
async fn count_trace_steps(
    origin: WorldTile,
    destination: WorldTile,
    came_from: &Predecessors,
) -> Result<usize, SearchCursorError> {
    let mut trace = came_from
        .backtrace(destination)
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    let mut count = 0usize;
    while trace.next().is_some() {
        work_unit().await;
        count = count
            .checked_add(1)
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
    }
    if trace.current_tile() != origin {
        return Err(SearchCursorError::ResultNotRepresentable);
    }
    Ok(count)
}

/// Pack every predecessor backtrack step into tag/value words, verifying the
/// trace ends at the route origin and yields exactly `count` steps.
async fn pack_trace_steps(
    origin: WorldTile,
    destination: WorldTile,
    came_from: &Predecessors,
    count: usize,
) -> Result<Vec<u32>, SearchCursorError> {
    let mut steps = Vec::new();
    steps
        .try_reserve_exact(count)
        .map_err(|_| SearchCursorError::Allocation)?;
    let mut trace = came_from
        .backtrace(destination)
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    while let Some(step) = trace.next() {
        work_unit().await;
        let (tag, value) = match step {
            BacktraceStep::Walk { tile } => {
                let parent = trace.current_tile();
                let direction = STEPS
                    .iter()
                    .position(|&(dx, dz)| {
                        parent.level == tile.level
                            && parent.x.checked_add(dx) == Some(tile.x)
                            && parent.z.checked_add(dz) == Some(tile.z)
                    })
                    .ok_or(SearchCursorError::ResultNotRepresentable)?;
                (0u32, direction)
            }
            BacktraceStep::Transport { index, .. } => (1, index),
            BacktraceStep::Teleport { index, .. } => (2, index),
            BacktraceStep::EssenceReturn { portal, .. } => (3, portal),
        };
        let value = u32::try_from(value).map_err(|_| SearchCursorError::ResultNotRepresentable)?;
        if value >= 1 << 30 {
            return Err(SearchCursorError::ResultNotRepresentable);
        }
        steps.push((tag << 30) | value);
    }
    if steps.len() != count || trace.current_tile() != origin {
        return Err(SearchCursorError::ResultNotRepresentable);
    }
    Ok(steps)
}
/// The inputs one single-target compact search runs with.
pub(crate) struct SingleCompactSearch<'a> {
    pub(crate) env: SearchEnv<'a, 'a>,
    pub(crate) from: WorldTile,
    pub(crate) to: WorldTile,
    pub(crate) options: FindOptions,
    pub(crate) limits: CursorLimits<'a>,
    pub(crate) zones: Option<&'a ZoneFilter<'a>>,
    pub(crate) deadline: Option<Instant>,
}

pub(crate) async fn run_single_compact_search(
    search: SingleCompactSearch<'_>,
) -> Result<(Result<CompactRoute, RouteError>, SearchCapacities, usize), SearchCursorError> {
    let SingleCompactSearch {
        env,
        from,
        to,
        options,
        limits,
        zones,
        deadline,
    } = search;
    let SearchEnv { graph, .. } = env;
    let CursorLimits { budget, progress } = limits;
    if from == to {
        let route = compact_route_from_predecessors(CompactRouteFromPredecessors {
            origin: from,
            destination: to,
            ticks: 0.0,
            came_from: &Predecessors::empty(),
            graph,
            essence: options.essence,
            settles: budget,
        })
        .await?;
        return Ok((Ok(route), SearchCapacities::default(), 0));
    }
    let mut goals = Goals::Single { to, cost: None };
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
        zones,
        &mut goals,
        KernelLimits {
            deadline,
            cooperative_table_init: true,
            progress,
        },
    )
    .await;
    if search.stop == SearchStop::Allocation {
        return Err(SearchCursorError::Allocation);
    }
    let route = match goals {
        Goals::Single {
            cost: Some(cost), ..
        } => Ok(
            compact_route_from_predecessors(CompactRouteFromPredecessors {
                origin: from,
                destination: to,
                ticks: cost.ticks,
                came_from: &search.came_from,
                graph,
                essence: options.essence,
                settles: budget,
            })
            .await?,
        ),
        _ if search.stop == SearchStop::Budget => Err(RouteError::BudgetExhausted),
        _ => Err(RouteError::NoPath),
    };
    Ok((route, search.capacities, search.settled))
}

/// The cheapest route to any of `targets`, found with every zone lifted. One
/// search serves all goals, so a goal no route reaches cannot spend the
/// allowance another goal needs. The result is exact: `NoPath` means no goal
/// is reachable at all, `BudgetExhausted` that the search ran out first.
pub(crate) async fn run_nearest_compact_search(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    options: FindOptions,
    limits: CursorLimits<'_>,
) -> Result<(Result<CompactRoute, RouteError>, usize), SearchCursorError> {
    let SearchEnv { graph, .. } = env;
    let CursorLimits { budget, progress } = limits;
    // No goal can be reached: answer at once, with no table, heap or search.
    if targets.is_empty() {
        return Ok((Err(RouteError::NoPath), 0));
    }
    for &target in targets {
        work_unit().await;
        if target == from {
            let route = compact_route_from_predecessors(CompactRouteFromPredecessors {
                origin: from,
                destination: from,
                ticks: 0.0,
                came_from: &Predecessors::empty(),
                graph,
                essence: options.essence,
                settles: budget,
            })
            .await?;
            return Ok((Ok(route), 0));
        }
    }
    let mut goals = Goals::Nearest {
        targets: FirstTargets::new_cooperative(targets).await?,
        found: None,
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
        None,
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
    let route = match goals {
        Goals::Nearest {
            found: Some((goal, cost)),
            ..
        } => Ok(
            compact_route_from_predecessors(CompactRouteFromPredecessors {
                origin: from,
                destination: goal,
                ticks: cost.ticks,
                came_from: &search.came_from,
                graph,
                essence: options.essence,
                settles: budget,
            })
            .await?,
        ),
        _ if search.stop == SearchStop::Budget => Err(RouteError::BudgetExhausted),
        _ => Err(RouteError::NoPath),
    };
    Ok((route, search.settled))
}

pub(crate) async fn new_owned_zone_filter(
    graph: &TransportGraph,
    state: &WorldState,
    endpoints: &[WorldTile],
    exemptions: ZoneExempt,
) -> Result<Option<ZoneFilterOwned>, SearchCursorError> {
    if exemptions.is_all() {
        return Ok(None);
    }
    let Some(table) = graph.zones.as_ref() else {
        return Ok(None);
    };
    work_unit().await;
    let filter = ZoneFilterOwned::new(
        table.zones().len(),
        state.combat_level,
        endpoints,
        exemptions,
    )
    .map_err(|_| SearchCursorError::Allocation)?;
    Ok(Some(filter))
}

pub(crate) async fn complete_owned_zone_filter(
    filter: &mut ZoneFilterOwned,
    table: &ZoneTable,
) -> Result<(), SearchCursorError> {
    if filter.zone_count() != table.zones().len() {
        return Err(SearchCursorError::ResultNotRepresentable);
    }
    while !filter.is_ready() {
        work_unit().await;
        filter.advance(table, 1);
    }
    if filter.view(table).is_none() {
        return Err(SearchCursorError::ResultNotRepresentable);
    }
    Ok(())
}

pub(crate) fn owned_zone_filter_view<'a>(
    graph: &'a TransportGraph,
    filter: Option<&'a ZoneFilterOwned>,
) -> Result<Option<ZoneFilter<'a>>, SearchCursorError> {
    match (filter, graph.zones.as_ref()) {
        (Some(filter), Some(table)) => filter
            .view(table)
            .map(Some)
            .ok_or(SearchCursorError::ResultNotRepresentable),
        (Some(_), None) => Err(SearchCursorError::ResultNotRepresentable),
        (None, _) => Ok(None),
    }
}

pub(crate) async fn goal_requires_zone_completion(
    graph: &TransportGraph,
    filter: &ZoneFilter<'_>,
    goal: WorldTile,
) -> bool {
    for zone in filter.blocking_at(&graph.wilderness, goal) {
        work_unit().await;
        if !filter.origin_active(&graph.wilderness, zone) {
            return true;
        }
    }
    false
}

/// The shared world and goal of one single-target cursor search's passes.
struct SingleCursorPass<'a> {
    env: SearchEnv<'a, 'a>,
    from: WorldTile,
    to: WorldTile,
    options: FindOptions,
    limits: CursorLimits<'a>,
}

pub(crate) async fn single_cursor_search(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    to: WorldTile,
    options: FindOptions,
    limits: CursorLimits<'_>,
) -> Result<(Result<CompactRoute, RouteError>, usize), SearchCursorError> {
    let SearchEnv { graph, .. } = env;
    if from == to {
        let (result, _, settled) = run_single_compact_search(SingleCompactSearch {
            env,
            from,
            to,
            options,
            limits,
            zones: None,
            deadline: None,
        })
        .await?;
        return Ok((result, settled));
    }

    let mut safe_owned = new_owned_zone_filter(graph, env.state, &[from], ZoneExempt::NONE).await?;
    if let (Some(filter), Some(table)) = (safe_owned.as_mut(), graph.zones.as_ref()) {
        complete_owned_zone_filter(filter, table).await?;
    }
    let safe_view = owned_zone_filter_view(graph, safe_owned.as_ref())?;
    let safe_impossible = if let Some(filter) = safe_view.as_ref() {
        zone_goal_proof_cooperative(ZoneGoalProof {
            env,
            from,
            targets: std::slice::from_ref(&to),
            opts: options,
            relax: Relax::Strict,
            zones: filter,
            cooperative_storage: true,
        })
        .await?
        .proof
            == ReverseProof::Unreachable
    } else {
        false
    };
    let mut forward_settled = 0usize;
    let safe_result = if safe_impossible {
        Err(RouteError::NoPath)
    } else {
        let (result, _, settled) = run_single_compact_search(SingleCompactSearch {
            env,
            from,
            to,
            options,
            limits,
            zones: safe_view.as_ref(),
            deadline: None,
        })
        .await?;
        forward_settled = settled;
        result
    };

    let mut result = safe_result;
    if matches!(
        result,
        Err(RouteError::NoPath | RouteError::BudgetExhausted)
    ) {
        if let Some(filter) = safe_view.as_ref() {
            let goal_completion = goal_requires_zone_completion(graph, filter, to).await;
            let (retried_result, retried_settled) = retry_single_cursor_completions(
                SingleCursorPass {
                    env,
                    from,
                    to,
                    options,
                    limits,
                },
                result,
                forward_settled,
                goal_completion,
            )
            .await?;
            result = retried_result;
            forward_settled = retried_settled;
        }
    }
    Ok((result, forward_settled))
}

/// Retry the single target under each zone-exemption grant, updating the
/// running result and settled count until a grant routes or the grants run
/// out.
async fn retry_single_cursor_completions(
    pass: SingleCursorPass<'_>,
    mut result: Result<CompactRoute, RouteError>,
    mut forward_settled: usize,
    goal_completion: bool,
) -> Result<(Result<CompactRoute, RouteError>, usize), SearchCursorError> {
    let SingleCursorPass {
        env,
        from,
        to,
        options,
        limits,
    } = pass;
    let SearchEnv { graph, state, .. } = env;
    for granted in [ZoneExempt::NONE, options.zones]
        .into_iter()
        .take(1 + usize::from(options.zones != ZoneExempt::NONE))
    {
        if granted == ZoneExempt::NONE && !goal_completion {
            continue;
        }
        let mut completion = new_owned_zone_filter(graph, state, &[from, to], granted).await?;
        if let (Some(filter), Some(table)) = (completion.as_mut(), graph.zones.as_ref()) {
            complete_owned_zone_filter(filter, table).await?;
        }
        let completion_view = owned_zone_filter_view(graph, completion.as_ref())?;
        let (completion_result, _, settled) = run_single_compact_search(SingleCompactSearch {
            env,
            from,
            to,
            options,
            limits,
            zones: completion_view.as_ref(),
            deadline: None,
        })
        .await?;
        forward_settled = forward_settled
            .checked_add(settled)
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        result = completion_result;
        if !matches!(
            result,
            Err(RouteError::NoPath | RouteError::BudgetExhausted)
        ) {
            break;
        }
    }
    Ok((result, forward_settled))
}
