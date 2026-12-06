//! Split from the monolithic router; see [`super`] for the module docs.
use super::edge_relax::prefer_worn_slash_for_web;
use super::entry_points::tile_in_any_avoid;
use super::goals::Goals;
use super::goals::KernelOutcome;
use super::goals::KernelStopFacts;
use super::goals::SearchStop;
use super::goals::Settle;
use super::kernel::relax_packed;
use super::kernel::PackedCandidate;
use super::reconstruct::walk_ticks;
use super::reconstruct::wildy_step_ok;
use super::route_errors::STEPS;
use super::route_errors::SYNC_FIRST_TABLE_INITIAL_SETTLES;
use super::search_options::KernelLimits;
use super::search_options::KernelPolicy;
use super::*;

pub(crate) async fn search_kernel_budget<B: Budget>(
    env: SearchEnv<'_, '_>,
    policy: KernelPolicy<'_>,
    run: KernelRun<'_, '_, '_, '_, '_, B>,
) -> KernelOutcome {
    let SearchEnv {
        collision,
        graph,
        state,
        avoid,
    } = env;
    let KernelPolicy {
        model,
        budget,
        use_teleports,
        allow_wilderness,
        essence,
        relax,
    } = policy;
    let KernelRun {
        from,
        zones,
        goals,
        klimits,
        mut resources,
    } = run;
    let KernelLimits {
        deadline,
        cooperative_table_init,
        progress,
    } = klimits;
    let record_capacities = matches!(goals, Goals::First(_) | Goals::Many { .. });
    let KernelSeed {
        table: mut came_from,
        mut heap,
        mut reached,
        allowed_teleports,
        maximum_table_capacity,
    } = match init_kernel_seed::<B>(SeedInput {
        budget,
        cooperative_table_init,
        goals: &*goals,
        graph,
        state,
        resources: &resources,
        relax,
        use_teleports,
        from,
    })
    .await
    {
        Ok(seed) => seed,
        Err(stop) => {
            return KernelOutcome {
                stop,
                ..KernelOutcome::empty()
            };
        }
    };

    let mut expanded = 0usize;
    let mut heap_pops = 0usize;
    let mut budget_spent = false;
    let mut budget_stop = SearchStop::Budget;
    let mut pending_after_limit = false;
    'search: while heap.len() != 0 {
        work_unit().await;
        if heap_pops & 255 == 0 && deadline_expired(deadline) {
            return KernelOutcome::finish(
                came_from,
                &heap,
                resources,
                reached,
                stop_facts(
                    goals,
                    zones,
                    record_capacities,
                    expanded,
                    SearchStop::Deadline,
                ),
            );
        }
        heap_pops += 1;
        let (node_id, parent_id) = heap.pop_min(&mut came_from).expect("nonempty packed heap");
        let node = *came_from.slot(node_id);
        let cur = node.tile();
        let current = B::Key::from_parts(cur, node.balance());
        let current_cost = node.cost();
        came_from.settle(node_id, parent_id);
        if let Some(progress) = progress {
            progress.fetch_add(1, AtomicOrdering::Relaxed);
        }
        expanded += 1;
        if B::METERED && goals.is_target(cur) {
            reached.entry(cur).or_insert(node.balance());
        }
        if expanded > budget && !matches!(goals, Goals::First(_)) {
            return KernelOutcome::finish(
                came_from,
                &heap,
                resources,
                reached,
                stop_facts(goals, zones, record_capacities, budget, SearchStop::Budget),
            );
        }
        let cost = TargetCost {
            ticks: current_cost,
            settled_at: expanded,
        };
        let decision = match goals {
            Goals::First(first) => first.settle(cur, cost).await,
            _ => Ok(goals.settle_non_first(cur, cost)),
        };
        let stop = match decision {
            Ok(Settle::Continue) => None,
            Ok(Settle::Stop) => Some((expanded, SearchStop::Completed)),
            Ok(Settle::Spent) => Some((expanded - 1, SearchStop::Budget)),
            Err(_) => Some((expanded - 1, SearchStop::Budget)),
        };
        if let Some((settled, stop)) = stop {
            return KernelOutcome::finish(
                came_from,
                &heap,
                resources,
                reached,
                stop_facts(
                    goals,
                    zones,
                    record_capacities,
                    settled,
                    if deadline_expired(deadline) {
                        SearchStop::Deadline
                    } else {
                        stop
                    },
                ),
            );
        }
        if expanded > budget {
            return KernelOutcome::finish(
                came_from,
                &heap,
                resources,
                reached,
                stop_facts(goals, zones, record_capacities, budget, SearchStop::Budget),
            );
        }
        if zones.is_some_and(|filter| {
            goals.is_target(cur) && filter.destination_only_at(&graph.wilderness, cur)
        }) {
            continue;
        }

        let escaping = !avoid.is_empty() && tile_in_any_avoid(cur, avoid);
        // One additional label observes whether work exists past the logical
        // budget. FirstGoals needs that ordinal to distinguish a spent
        // fallback from an exhausted component. It is never expanded.
        let pending_limit = budget.saturating_add(1).saturating_sub(expanded);

        let mut expansion = Expansion {
            table: &mut came_from,
            heap: &mut heap,
            goals: &mut *goals,
            resources: &mut resources,
            graph,
            state,
            avoid,
            zones,
            relax,
            allow_wilderness,
            model,
            maximum_table_capacity,
            pending_limit,
            pending_after_limit: &mut pending_after_limit,
            budget_spent: &mut budget_spent,
            budget_stop: &mut budget_stop,
            current,
            current_cost,
            node_id,
            cur,
            escaping,
        };
        if expand_walk_steps::<B>(&mut expansion, collision).await {
            break 'search;
        }
        if expand_footprint::<B>(&mut expansion, collision, essence).await {
            break 'search;
        }
        if expand_teleports::<B>(&mut expansion, &allowed_teleports).await {
            break 'search;
        }
    }
    let stop = resolve_stop(
        &mut *goals,
        deadline,
        budget_stop,
        budget_spent || pending_after_limit,
        expanded,
    )
    .await;
    KernelOutcome::finish(
        came_from,
        &heap,
        resources,
        reached,
        stop_facts(goals, zones, record_capacities, expanded, stop),
    )
}

/// The record table, heap, reached map and teleport gates a kernel run seeds
/// before its search loop begins.
struct KernelSeed {
    table: PackedSearchTable,
    heap: PackedMinMaxHeap,
    reached: HashMap<WorldTile, u32>,
    allowed_teleports: Vec<usize>,
    maximum_table_capacity: usize,
}

/// The knobs and inputs `init_kernel_seed` needs to allocate and seed the
/// kernel's record table, heap, reached map and teleport gates.
struct SeedInput<'a, 'b, 'c, B: Budget> {
    budget: usize,
    cooperative_table_init: bool,
    goals: &'b Goals<'c>,
    graph: &'a TransportGraph,
    state: &'a WorldState,
    resources: &'b B,
    relax: Relax,
    use_teleports: bool,
    from: WorldTile,
}

/// Allocate and seed the kernel's record table, heap, reached map and
/// teleport gates. `Err(stop)` is the stop reason when allocation or sizing
/// failed; no search happens until this succeeds.
async fn init_kernel_seed<B: Budget>(
    input: SeedInput<'_, '_, '_, B>,
) -> Result<KernelSeed, SearchStop> {
    let SeedInput {
        budget,
        cooperative_table_init,
        goals,
        graph,
        state,
        resources,
        relax,
        use_teleports,
        from,
    } = input;
    let Some(maximum_table_capacity) = PackedSearchTable::capacity_for(budget) else {
        return Err(SearchStop::Budget);
    };
    let initial_settle_budget = if cooperative_table_init {
        budget
    } else {
        budget.min(SYNC_FIRST_TABLE_INITIAL_SETTLES)
    };
    let mut table = match PackedSearchTable::try_new(initial_settle_budget) {
        Ok(table) => table,
        Err(_) => return Err(SearchStop::Allocation),
    };
    // Start the heap at the record table's initial capacity.
    let Some(mut heap) = PackedMinMaxHeap::try_new(table.capacity()) else {
        return Err(SearchStop::Budget);
    };
    let mut reached = HashMap::new();
    if B::METERED {
        let Some(target_count) = goals.target_count() else {
            return Err(SearchStop::Budget);
        };
        if reached.try_reserve(target_count).is_err() {
            return Err(SearchStop::Budget);
        }
    }
    // Teleports leave from every settled tile. Resolve their immutable gates
    // once, keeping original indexes for reconstruction; metered carried
    // requirements are checked against each label before the hop is debited.
    let allowed_teleports =
        match resolve_allowed_teleports(graph, state, resources, relax, use_teleports).await {
            Ok(allowed_teleports) => allowed_teleports,
            Err(()) => return Err(SearchStop::Budget),
        };
    if seed_origin(&mut table, &mut heap, resources, from)
        .await
        .is_none()
    {
        return Err(SearchStop::Budget);
    }
    Ok(KernelSeed {
        table,
        heap,
        reached,
        allowed_teleports,
        maximum_table_capacity,
    })
}

/// Whether the run's wall-clock deadline has passed.
fn deadline_expired(deadline: Option<Instant>) -> bool {
    match deadline {
        Some(end) => Instant::now() >= end,
        None => false,
    }
}

/// Assemble the stop facts every kernel exit records beside its settled
/// count and stop reason.
fn stop_facts(
    goals: &mut Goals<'_>,
    zones: Option<&ZoneFilter<'_>>,
    record_capacities: bool,
    settled: usize,
    stop: SearchStop,
) -> KernelStopFacts {
    KernelStopFacts {
        settled,
        stop,
        record_capacities,
        reverse: goals.finish_proofs(),
        zone_mask_words: zones.map_or(0, ZoneFilter::mask_words),
    }
}

/// The run shape one budgeted kernel search executes: where it starts, what
/// it settles, and the limits it respects.
pub(crate) struct KernelRun<'a, 'z, 'g, 'gl, 'k, B: Budget> {
    pub(crate) from: WorldTile,
    pub(crate) zones: Option<&'a ZoneFilter<'z>>,
    pub(crate) goals: &'g mut Goals<'gl>,
    pub(crate) klimits: KernelLimits<'k>,
    pub(crate) resources: B,
}

/// The state one kernel expansion phase relaxes candidates into.
struct Expansion<'a, 'zr, 'zi, 'gr, 'gl, B: Budget> {
    table: &'a mut PackedSearchTable,
    heap: &'a mut PackedMinMaxHeap,
    goals: &'gr mut Goals<'gl>,
    resources: &'a mut B,
    graph: &'a TransportGraph,
    state: &'a WorldState,
    avoid: &'a [AvoidRect],
    zones: Option<&'zr ZoneFilter<'zi>>,
    relax: Relax,
    allow_wilderness: bool,
    model: CostModel,
    maximum_table_capacity: usize,
    pending_limit: usize,
    pending_after_limit: &'a mut bool,
    budget_spent: &'a mut bool,
    budget_stop: &'a mut SearchStop,
    current: B::Key,
    current_cost: f64,
    node_id: u32,
    cur: WorldTile,
    escaping: bool,
}

impl<B: Budget> Expansion<'_, '_, '_, '_, '_, B> {
    /// Relax one packed candidate into the record table and heap. The stop
    /// reason surfaces when the budget or table capacity is exhausted.
    async fn relax_candidate(
        &mut self,
        key: B::Key,
        cost: f64,
        action: u8,
        action_index: usize,
    ) -> Result<(), SearchStop> {
        relax_packed::<B>(
            self.table,
            self.heap,
            self.maximum_table_capacity,
            PackedCandidate {
                key,
                cost,
                parent: self.node_id,
                action,
                action_index,
            },
            self.pending_limit,
            self.pending_after_limit,
        )
        .await
    }

    /// Relax the essence-mine return from `cur` through `portal`, when the
    /// session latches a mine exit near this tile.
    async fn relax_essence_portal(
        &mut self,
        session: &EssenceSession,
        portal: usize,
        at: WorldTile,
    ) -> Result<(), SearchStop> {
        if self.cur.level != at.level
            || (self.cur.x - at.x).abs().max((self.cur.z - at.z).abs()) > INTERACT_RADIUS
        {
            return Ok(());
        }
        if !self.avoid.is_empty()
            && !self.escaping
            && tile_in_any_avoid(session.return_tile, self.avoid)
        {
            return Ok(());
        }
        if !wildy_step_ok(
            self.graph,
            self.cur,
            session.return_tile,
            self.allow_wilderness,
        ) {
            return Ok(());
        }
        if let Some(filter) = self.zones {
            let mut blocked = filter.blocking_transition_at(
                &self.graph.wilderness,
                self.cur,
                session.return_tile,
                &|| self.goals.is_target(session.return_tile),
            );
            if let Some(first) = blocked.next() {
                self.goals
                    .record_blockers(std::iter::once(first).chain(blocked))
                    .await;
                return Ok(());
            }
        }
        self.relax_candidate(
            self.current.at(session.return_tile),
            self.current_cost + ESSENCE_MINE_EXIT_TICKS as f64,
            3,
            portal,
        )
        .await
    }
}

/// Charge a frontier crossing that a zone gate blocks: pay the hop when the
/// goal shape is a frontier, recording the gates then. `Err(())` means the
/// budget is spent and the search loop must stop.
async fn charge_blocked_frontier<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    edge: EdgeRef<'_>,
    blockers: impl Iterator<Item = u16>,
) -> Result<(), ()> {
    if !run.goals.is_frontier() {
        return Ok(());
    }
    match run
        .resources
        .cross(
            run.current,
            EdgeFactsRef::Compact(edge),
            run.state,
            run.relax,
        )
        .await
    {
        Ok(Some(_)) => {
            run.goals.record_blockers(blockers).await;
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(()) => {
            *run.budget_spent = true;
            Err(())
        }
    }
}

/// Resolve the teleport indexes whose gates the state currently allows.
/// `Err(())` means the index list could not be reserved.
async fn resolve_allowed_teleports<B: Budget>(
    graph: &TransportGraph,
    state: &WorldState,
    resources: &B,
    relax: Relax,
    use_teleports: bool,
) -> Result<Vec<usize>, ()> {
    let mut allowed_teleports = Vec::new();
    if !use_teleports {
        return Ok(allowed_teleports);
    }
    if allowed_teleports
        .try_reserve_exact(graph.teleport_count())
        .is_err()
    {
        return Err(());
    }
    // Teleports leave from every settled tile. Resolve their immutable gates
    // once, keeping original indexes for reconstruction; metered carried
    // requirements are checked against each label before the hop is debited.
    for (index, edge) in graph.teleports().enumerate() {
        work_unit().await;
        if resources.allowed(state, edge, relax) {
            allowed_teleports.push(index);
        }
    }
    Ok(allowed_teleports)
}

/// Seed the origin label into the record table and heap. `None` means the
/// origin could not be seated.
async fn seed_origin<B: Budget>(
    table: &mut PackedSearchTable,
    heap: &mut PackedMinMaxHeap,
    resources: &B,
    from: WorldTile,
) -> Option<()> {
    let origin = resources.start(from);
    let origin_id = match table.locate(origin.tile(), origin.tie()).await {
        Ok(PackedLookup::Vacant(id)) => id,
        _ => return None,
    };
    table.insert(origin_id, from, origin.tie(), 0, 0, 0.0);
    heap.push(table, origin_id, PACKED_ROOT_ID);
    Some(())
}

/// Relax the eight fixed collision steps around `cur`. `true` means the
/// budget is spent and the search loop must stop.
async fn expand_walk_steps<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    collision: &WorldCollision,
) -> bool {
    // Eight fixed collision steps share this expansion's work unit.
    // Variable-length hash chains and transport lists still yield.
    for d in STEPS {
        if !step_ok(collision, run.cur, d) {
            continue;
        }
        let nb = WorldTile {
            x: run.cur.x + d.0,
            z: run.cur.z + d.1,
            level: run.cur.level,
        };
        if !run.avoid.is_empty() && !run.escaping && tile_in_any_avoid(nb, run.avoid) {
            continue;
        }
        if !wildy_step_ok(run.graph, run.cur, nb, run.allow_wilderness) {
            continue;
        }
        if let Some(filter) = run.zones {
            let mut blocked =
                filter.blocking_transition_at(&run.graph.wilderness, run.cur, nb, &|| {
                    run.goals.is_target(nb)
                });
            if let Some(first) = blocked.next() {
                run.goals
                    .record_blockers(std::iter::once(first).chain(blocked))
                    .await;
                continue;
            }
        }
        let next = run.current.at(nb);
        if let Err(stop) = run
            .relax_candidate(next, run.current_cost + run.model.run_per_step, 0, 0)
            .await
        {
            *run.budget_spent = true;
            *run.budget_stop = stop;
            return true;
        }
    }
    false
}

/// A sequence crossing's takeoff, cost and landing, after every path leg
/// proved passable. `Impassable` skips the edge; `Spent` stops the search.
enum SequenceLanding {
    Crossed(WorldTile, f64, WorldTile),
    Impassable,
    Spent,
}

/// Walk a sequence's path legs, charging frontier crossings a zone gate
/// blocks. Every leg must be avoid-, wilderness- and zone-passable.
async fn sequence_landing<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    action: &OperateAction,
    path: &[WorldTile],
    edge: EdgeRef<'_>,
    crossing: EdgeRef<'_>,
) -> SequenceLanding {
    for step in path.windows(2) {
        work_unit().await;
        let (from, arrival) = (step[0], step[1]);
        if (!run.avoid.is_empty()
            && !tile_in_any_avoid(from, run.avoid)
            && tile_in_any_avoid(arrival, run.avoid))
            || !wildy_step_ok(run.graph, from, arrival, run.allow_wilderness)
        {
            return SequenceLanding::Impassable;
        }
        if let Some(filter) = run.zones {
            let target = run.goals.is_target(arrival);
            // This predecessor encodes a complete sequence, not
            // an operated prefix. Ordinary walking may settle the target.
            if target && filter.destination_only_at(&run.graph.wilderness, arrival) {
                return SequenceLanding::Impassable;
            }
            let mut blocked =
                filter.blocking_transition_at(&run.graph.wilderness, from, arrival, &|| target);
            if let Some(first) = blocked.next() {
                if charge_blocked_frontier(run, edge, std::iter::once(first).chain(blocked))
                    .await
                    .is_err()
                {
                    return SequenceLanding::Spent;
                }
                return SequenceLanding::Impassable;
            }
        }
    }
    let takeoff = path[path.len() - 1];
    match crossing.landing_from(takeoff) {
        Some(to) => SequenceLanding::Crossed(
            takeoff,
            f64::from(action.ticks) + walk_ticks(path, run.model) + f64::from(crossing.ticks()),
            to,
        ),
        None => SequenceLanding::Impassable,
    }
}

/// Process one footprint edge indexed at an admissible stand around `cur`.
/// `Ok(true)` means the budget is spent and the search loop must stop;
/// `Ok(false)` means the edge was skipped; `Err(())` a blocked charge ran
/// out of budget.
async fn footprint_edge<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    collision: &WorldCollision,
    at: WorldTile,
    ei: u32,
) -> Result<bool, ()> {
    let ei = ei as usize;
    work_unit().await;
    if at != run.cur && run.graph.approach(ei).is_some() {
        return Ok(false);
    }
    let Some(edge) = run.graph.edge(ei) else {
        return Ok(false);
    };
    let sequence = run.graph.sequence_parts(edge);
    if !footprint_edge_open(run, collision, ei, edge, sequence) {
        return Ok(false);
    }
    let (takeoff, cost, to) = if let Some((action, path, crossing)) = sequence {
        match sequence_landing(run, action, path, edge, crossing).await {
            SequenceLanding::Crossed(takeoff, cost, to) => (takeoff, cost, to),
            SequenceLanding::Impassable => return Ok(false),
            SequenceLanding::Spent => return Err(()),
        }
    } else {
        let Some(to) = edge.landing_from(run.cur) else {
            return Ok(false);
        };
        (run.cur, f64::from(edge.ticks()), to)
    };
    if !footprint_landing_clear(run, takeoff, to) {
        return Ok(false);
    }
    if let Some(filter) = run.zones {
        let mut blocked =
            filter.blocking_transition_at(&run.graph.wilderness, takeoff, to, &|| {
                run.goals.is_target(to)
            });
        if let Some(first) = blocked.next() {
            if charge_blocked_frontier(run, edge, std::iter::once(first).chain(blocked))
                .await
                .is_err()
            {
                return Err(());
            }
            return Ok(false);
        }
    }
    let next = match run
        .resources
        .cross(
            run.current,
            EdgeFactsRef::Compact(edge),
            run.state,
            run.relax,
        )
        .await
    {
        Ok(Some(next)) => next.at(to),
        Ok(None) => return Ok(false),
        Err(()) => {
            *run.budget_spent = true;
            return Err(());
        }
    };
    if let Err(stop) = run
        .relax_candidate(next, run.current_cost + cost, 1, ei)
        .await
    {
        *run.budget_spent = true;
        *run.budget_stop = stop;
        return Ok(true);
    }
    Ok(false)
}

/// Whether footprint edge `ei` (reference `edge`, sequence parts `sequence`)
/// passes its pre-budget admission gates: admissibility from `cur`, the
/// sequence state requirement, carried resources and the worn-slash
/// preference.
fn footprint_edge_open<B: Budget>(
    run: &Expansion<'_, '_, '_, '_, '_, B>,
    collision: &WorldCollision,
    ei: usize,
    edge: EdgeRef<'_>,
    sequence: Option<(&OperateAction, &[WorldTile], EdgeRef<'_>)>,
) -> bool {
    if !run.graph.admissible_from(collision, ei, run.cur) {
        return false;
    }
    if let Some((action, ..)) = sequence {
        if run
            .state
            .state_value(action.var)
            .is_some_and(|value| value != action.from)
        {
            return false;
        }
    }
    if !run.resources.allowed(run.state, edge, run.relax) {
        return false;
    }
    !prefer_worn_slash_for_web(run.graph, edge, run.state, run.relax)
}

/// Whether the footprint edge landing `to`, taking off from `takeoff`, is
/// clear of avoid regions and wilderness constraints.
fn footprint_landing_clear<B: Budget>(
    run: &Expansion<'_, '_, '_, '_, '_, B>,
    takeoff: WorldTile,
    to: WorldTile,
) -> bool {
    if !run.avoid.is_empty()
        && tile_in_any_avoid(to, run.avoid)
        && !(if takeoff == run.cur {
            run.escaping
        } else {
            tile_in_any_avoid(takeoff, run.avoid)
        })
    {
        return false;
    }
    wildy_step_ok(run.graph, takeoff, to, run.allow_wilderness)
}

/// Relax the footprint edges and essence-mine portals around `cur`. `true`
/// means the budget is spent and the search loop must stop.
async fn expand_footprint<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    collision: &WorldCollision,
    essence: Option<&EssenceSession>,
) -> bool {
    // Footprint edges are indexed at each admissible stand; process those
    // only at cur, not again through neighbouring index entries. Other
    // transports remain indexed at their radius-one target anchor.
    if !collision.standable(run.cur) {
        return false;
    }
    for dx in -INTERACT_RADIUS..=INTERACT_RADIUS {
        for dz in -INTERACT_RADIUS..=INTERACT_RADIUS {
            let at = WorldTile {
                x: run.cur.x + dx,
                z: run.cur.z + dz,
                level: run.cur.level,
            };
            for ei in run.graph.rows_at(at) {
                match footprint_edge(run, collision, at, ei).await {
                    Ok(true) => return true,
                    Ok(false) => {}
                    Err(()) => return true,
                }
            }
        }
    }
    // The essence-mine return: never packed — the pack carries
    // wizard → mine-pad entry edges only. When a session is
    // latched, each mine exit portal placement is relaxed from any
    // standable tile within the interact radius, landing on the
    // entry wizard's overworld anchor. Without a session the mine
    // is a sealed dead end, so `find` never treats it as a
    // corridor between arbitrary overworld tiles.
    if let Some(session) = essence {
        for (portal, &at) in ESSENCE_MINE_PORTALS.iter().enumerate() {
            work_unit().await;
            if let Err(stop) = run.relax_essence_portal(session, portal, at).await {
                *run.budget_spent = true;
                *run.budget_stop = stop;
                return true;
            }
        }
    }
    false
}

/// Relax the any-tile teleport layer from `cur`. `true` means the budget is
/// spent and the search loop must stop.
async fn expand_teleports<B: Budget>(
    run: &mut Expansion<'_, '_, '_, '_, '_, B>,
    allowed_teleports: &[usize],
) -> bool {
    // The any-tile teleport layer: every teleport edge leaves from the
    // current node, wherever it is. The landing is trusted like every
    // other transport `to` (no walkability filter — the content
    // declares it).
    if allowed_teleports.is_empty() {
        return false;
    }
    let wildy_level = run.graph.wilderness.level(run.cur);
    for &ti in allowed_teleports {
        work_unit().await;
        let edge = run.graph.teleport(ti).expect("teleport index in range");
        if edge.takeoff().is_some_and(|takeoff| takeoff != run.cur) {
            continue;
        }
        if !run.avoid.is_empty() && !run.escaping && tile_in_any_avoid(edge.to(), run.avoid) {
            continue;
        }
        if !wildy_step_ok(run.graph, run.cur, edge.to(), run.allow_wilderness)
            || !TransportGraph::teleport_legal_at_level(wildy_level, edge)
        {
            continue;
        }
        if let Some(filter) = run.zones {
            let mut blocked =
                filter.blocking_transition_at(&run.graph.wilderness, run.cur, edge.to(), &|| {
                    run.goals.is_target(edge.to())
                });
            if let Some(first) = blocked.next() {
                if charge_blocked_frontier(run, edge, std::iter::once(first).chain(blocked))
                    .await
                    .is_err()
                {
                    return true;
                }
                continue;
            }
        }
        let next = match run
            .resources
            .cross(
                run.current,
                EdgeFactsRef::Compact(edge),
                run.state,
                run.relax,
            )
            .await
        {
            Ok(Some(next)) => next.at(edge.to()),
            Ok(None) => continue,
            Err(()) => {
                *run.budget_spent = true;
                return true;
            }
        };
        if let Err(stop) = run
            .relax_candidate(next, run.current_cost + edge.ticks() as f64, 2, ti)
            .await
        {
            *run.budget_spent = true;
            *run.budget_stop = stop;
            return true;
        }
    }
    false
}

/// Resolve the stop reason once the heap drains or a phase stops early.
/// `budget_spent` is true when the budget ran out or labels remain past the
/// limit.
async fn resolve_stop(
    goals: &mut Goals<'_>,
    deadline: Option<Instant>,
    budget_stop: SearchStop,
    budget_spent: bool,
    expanded: usize,
) -> SearchStop {
    if budget_stop == SearchStop::Allocation {
        return SearchStop::Allocation;
    }
    if deadline_expired(deadline) {
        return SearchStop::Deadline;
    }
    if budget_spent {
        return SearchStop::Budget;
    }
    match goals.exhausted(expanded).await {
        Ok(()) => SearchStop::Exhausted,
        Err(_) => SearchStop::Budget,
    }
}
