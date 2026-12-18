//! The budgeted kernel search loop: seed the run, settle popped labels,
//! drive the expansion phases and resolve the stop reason.
use std::sync::atomic::Ordering as AtomicOrdering;
use std::time::Instant;

use api::snapshot::WorldTile;

use crate::collision::WorldCollision;
use crate::essence::EssenceSession;
use crate::router::edge_relax::inventory_can_grow_scan;
use crate::router::edge_relax::ProofGates;
use crate::router::edge_relax::ReverseClosure;
use crate::router::entry_points::tile_in_any_avoid;
use crate::router::goals::Goals;
use crate::router::goals::KernelOutcome;
use crate::router::goals::KernelStopFacts;
use crate::router::goals::SearchStop;
use crate::router::goals::Settle;
use crate::router::kernel_budget::expansion::expand_walk_steps;
use crate::router::kernel_budget::expansion::Expansion;
use crate::router::kernel_budget::footprint::expand_footprint;
use crate::router::kernel_budget::seed::init_kernel_seed;
use crate::router::kernel_budget::seed::KernelSeed;
use crate::router::kernel_budget::seed::SeedInput;
use crate::router::kernel_budget::teleports::expand_teleports;
use crate::router::outcome::SearchCursorError;
use crate::router::resources::Budget;
use crate::router::resources::PackedSearchSlotExt;
use crate::router::resources::SearchKey;
use crate::router::search_options::AvoidRect;
use crate::router::search_options::KernelLimits;
use crate::router::search_options::KernelPolicy;
use crate::router::search_options::SearchEnv;
use crate::router::sync::work_unit;
use crate::router::sync::SYNCHRONOUS_WORK;
use crate::router::target_costs::ReverseProof;
use crate::router::target_costs::TargetCost;
use crate::transport::TransportGraph;
use crate::world_state::WorldState;
use crate::zones::ZoneFilter;

/// The run shape one budgeted kernel search executes: where it starts, what
/// it settles, and the limits it respects.
pub(crate) struct KernelRun<'a, 'z, 'g, 'gl, 'k, B: Budget> {
    pub(crate) from: WorldTile,
    pub(crate) zones: Option<&'a ZoneFilter<'z>>,
    pub(crate) goals: &'g mut Goals<'gl>,
    pub(crate) klimits: KernelLimits<'k>,
    pub(crate) resources: B,
}

/// The state one budgeted kernel run carries through its search loop: the
/// search inputs, the seeded table state and the loop's mutable flags.
struct BudgetRun<'a, 'z, 'g, 'gl, 'k, B: Budget> {
    collision: &'a WorldCollision,
    graph: &'a TransportGraph,
    state: &'a WorldState,
    avoid: &'a [AvoidRect],
    goals: &'g mut Goals<'gl>,
    zones: Option<&'a ZoneFilter<'z>>,
    policy: KernelPolicy<'a>,
    klimits: KernelLimits<'k>,
    record_capacities: bool,
    seed: KernelSeed,
    resources: B,
    budget_spent: bool,
    budget_stop: SearchStop,
    pending_after_limit: bool,
}

/// The loop's running tallies: labels settled.
struct LoopCounters {
    expanded: usize,
}

/// One popped label's settled position: its record id, tile, key and cost.
struct PoppedLabel<B: Budget> {
    node_id: u32,
    cur: WorldTile,
    current: B::Key,
    current_cost: f64,
}

/// What settling one popped label decided: the label continues the search,
/// or the search ends at a settled count and stop reason.
enum PopOutcome<B: Budget> {
    Continue(PoppedLabel<B>),
    Stop(usize, SearchStop),
}

/// What settling one popped label decided: keep searching, or the label
/// settled a goal.
enum SettleOutcome {
    Continue,
    Settled(usize, SearchStop),
}

async fn step_reverse_proof(
    proof: &mut Option<ReverseClosure<'_>>,
    budget_stop: &mut SearchStop,
) -> bool {
    let Some(closure) = proof.as_mut() else {
        return true;
    };
    match closure.step().await {
        Ok(Some(ReverseProof::Unreachable)) => false,
        Ok(None) => true,
        Ok(Some(_)) => {
            *proof = None;
            true
        }
        Err(_) => {
            *budget_stop = SearchStop::Allocation;
            false
        }
    }
}

pub(crate) async fn search_kernel_budget<B: Budget>(
    env: SearchEnv<'_, '_>,
    policy: KernelPolicy<'_>,
    run: KernelRun<'_, '_, '_, '_, '_, B>,
) -> KernelOutcome {
    let from = run.from;
    let mut run = match seed_kernel_run::<B>(env, policy, run).await {
        Ok(run) => run,
        Err(stop) => {
            return KernelOutcome {
                stop,
                ..KernelOutcome::empty()
            }
        }
    };
    let single = match run.goals {
        Goals::Single { to, .. } => Some(*to),
        _ => None,
    };
    let Ok(mut proof) = single_zone_proof(&run, from, single.as_slice()).await else {
        return KernelOutcome {
            stop: SearchStop::Allocation,
            ..KernelOutcome::empty()
        };
    };
    let sync_mode = SYNCHRONOUS_WORK.get();
    let mut counters = LoopCounters { expanded: 0 };
    'search: while run.seed.heap.len() != 0 {
        if !sync_mode {
            work_unit().await;
        }
        match settle_popped::<B>(&mut run, &mut counters).await {
            PopOutcome::Stop(settled, stop) => {
                return KernelOutcome::finish(
                    run.seed.table,
                    &run.seed.heap,
                    run.resources,
                    run.seed.reached,
                    stop_facts(run.goals, run.zones, run.record_capacities, settled, stop),
                );
            }
            PopOutcome::Continue(label) => {
                if !step_reverse_proof(&mut proof, &mut run.budget_stop).await {
                    break 'search;
                }
                if run.zones.is_some_and(|filter| {
                    run.goals.is_target(label.cur)
                        && filter.destination_only_at(&run.graph.wilderness, label.cur)
                }) {
                    continue;
                }
                let escaping = !run.avoid.is_empty() && tile_in_any_avoid(label.cur, run.avoid);
                let pending_limit = run
                    .policy
                    .budget
                    .saturating_add(1)
                    .saturating_sub(counters.expanded);
                let mut expansion = Expansion {
                    table: &mut run.seed.table,
                    heap: &mut run.seed.heap,
                    goals: &mut *run.goals,
                    resources: &mut run.resources,
                    graph: run.graph,
                    state: run.state,
                    avoid: run.avoid,
                    zones: run.zones,
                    relax: run.policy.relax,
                    allow_wilderness: run.policy.allow_wilderness,
                    model: run.policy.model,
                    maximum_table_capacity: run.seed.maximum_table_capacity,
                    pending_limit,
                    pending_after_limit: &mut run.pending_after_limit,
                    budget_spent: &mut run.budget_spent,
                    budget_stop: &mut run.budget_stop,
                    current: label.current,
                    current_cost: label.current_cost,
                    node_id: label.node_id,
                    cur: label.cur,
                    escaping,
                    sync_mode,
                };
                if expand_label::<B>(
                    &mut expansion,
                    run.collision,
                    run.policy.essence,
                    &run.seed.allowed_teleports,
                )
                .await
                {
                    break 'search;
                }
            }
        }
    }
    let stop = resolve_stop(
        &mut *run.goals,
        run.klimits.deadline,
        run.budget_stop,
        run.budget_spent || run.pending_after_limit,
        counters.expanded,
    )
    .await;
    KernelOutcome::finish(
        run.seed.table,
        &run.seed.heap,
        run.resources,
        run.seed.reached,
        stop_facts(
            run.goals,
            run.zones,
            run.record_capacities,
            counters.expanded,
            stop,
        ),
    )
}

/// A teleport can connect a sealed local walk to the whole world. Prove the
/// goal pocket closed in parallel with Dijkstra, never instead of a safe route.
async fn single_zone_proof<'a, B: Budget>(
    run: &BudgetRun<'a, '_, '_, '_, '_, B>,
    from: WorldTile,
    targets: &'a [WorldTile],
) -> Result<Option<ReverseClosure<'a>>, SearchCursorError> {
    let ([goal], Some(zones)) = (targets, run.zones) else {
        return Ok(None);
    };
    if run.seed.allowed_teleports.is_empty() {
        return Ok(None);
    }
    let gates = ProofGates {
        collision: run.collision,
        graph: run.graph,
        state: run.state,
        essence: run.policy.essence,
        from,
        use_teleports: true,
        allow_wilderness: run.policy.allow_wilderness,
        relax: run.policy.relax,
        inventory_can_grow: inventory_can_grow_scan(run.graph, run.state, run.policy.relax, true)
            .await,
        zones: Some(zones),
        cooperative_storage: run.klimits.cooperative_table_init,
    };
    let mut closure = ReverseClosure::new(gates, targets).await?;
    Ok(closure.admit(*goal).await?.is_none().then_some(closure))
}

/// Destructure the search inputs, seed the kernel run and assemble the
/// state the loop carries. `Err` is the stop reason when seeding failed.
async fn seed_kernel_run<'a, 'z, 'g, 'gl, 'k, B: Budget>(
    env: SearchEnv<'a, 'a>,
    policy: KernelPolicy<'a>,
    run: KernelRun<'a, 'z, 'g, 'gl, 'k, B>,
) -> Result<BudgetRun<'a, 'z, 'g, 'gl, 'k, B>, SearchStop> {
    let SearchEnv {
        collision,
        graph,
        state,
        avoid,
    } = env;
    let KernelRun {
        from,
        zones,
        goals,
        klimits,
        resources,
    } = run;
    let record_capacities = matches!(goals, Goals::First(_) | Goals::Many { .. });
    let seed = match init_kernel_seed::<B>(SeedInput {
        budget: policy.budget,
        cooperative_table_init: klimits.cooperative_table_init,
        goals: &*goals,
        graph,
        state,
        resources: &resources,
        relax: policy.relax,
        use_teleports: policy.use_teleports,
        from,
    })
    .await
    {
        Ok(seed) => seed,
        Err(stop) => return Err(stop),
    };
    Ok(BudgetRun {
        collision,
        graph,
        state,
        avoid,
        goals,
        zones,
        policy,
        klimits,
        record_capacities,
        seed,
        resources,
        budget_spent: false,
        budget_stop: SearchStop::Budget,
        pending_after_limit: false,
    })
}

/// Settle one popped label: check the deadline, pop and seat the label,
/// record its reached balance and ask the goals whether the search is done.
/// `PopOutcome::Continue` carries the label into the expansion phases.
#[inline]
async fn settle_popped<B: Budget>(
    run: &mut BudgetRun<'_, '_, '_, '_, '_, B>,
    counters: &mut LoopCounters,
) -> PopOutcome<B> {
    if counters.expanded & 255 == 0 && deadline_expired(run.klimits.deadline) {
        return PopOutcome::Stop(counters.expanded, SearchStop::Deadline);
    }
    let (node_id, parent_id) = run
        .seed
        .heap
        .pop_min(&mut run.seed.table)
        .expect("nonempty packed heap");
    let node = *run.seed.table.slot(node_id);
    let cur = node.tile();
    let current = B::Key::from_parts(cur, node.balance());
    let current_cost = node.cost();
    run.seed.table.settle(node_id, parent_id);
    if let Some(progress) = run.klimits.progress {
        progress.fetch_add(1, AtomicOrdering::Relaxed);
    }
    counters.expanded += 1;
    if B::METERED && run.goals.is_target(cur) {
        run.seed.reached.entry(cur).or_insert(node.balance());
    }
    if budget_stop_pending(run.goals, counters.expanded, run.policy.budget) {
        return PopOutcome::Stop(run.policy.budget, SearchStop::Budget);
    }
    if let SettleOutcome::Settled(settled, stop) =
        settle_label(run.goals, cur, current_cost, counters.expanded).await
    {
        let stop = if deadline_expired(run.klimits.deadline) {
            SearchStop::Deadline
        } else {
            stop
        };
        return PopOutcome::Stop(settled, stop);
    }
    if counters.expanded > run.policy.budget {
        return PopOutcome::Stop(run.policy.budget, SearchStop::Budget);
    }
    PopOutcome::Continue(PoppedLabel {
        node_id,
        cur,
        current,
        current_cost,
    })
}

/// Run the three expansion phases for one settled label. `true` means a
/// phase spent the budget and the search loop must stop.
#[inline]
async fn expand_label<B: Budget>(
    expansion: &mut Expansion<'_, '_, '_, '_, '_, B>,
    collision: &WorldCollision,
    essence: Option<&EssenceSession>,
    allowed_teleports: &[usize],
) -> bool {
    if expand_walk_steps::<B>(expansion, collision).await {
        return true;
    }
    if (essence.is_some() || expansion.graph.may_have_near(expansion.cur))
        && expand_footprint::<B>(expansion, collision, essence).await
    {
        return true;
    }
    !allowed_teleports.is_empty() && expand_teleports::<B>(expansion, allowed_teleports).await
}

/// Whether the logical budget is already exceeded for a non-first goal
/// shape: the loop must stop before settling another label.
#[inline]
fn budget_stop_pending(goals: &Goals<'_>, expanded: usize, budget: usize) -> bool {
    expanded > budget && !matches!(goals, Goals::First(_))
}

/// Settle one popped label and decide what the loop does next. The label's
/// cost is charged at the settle ordinal the goals observe.
#[inline]
async fn settle_label(
    goals: &mut Goals<'_>,
    cur: WorldTile,
    current_cost: f64,
    expanded: usize,
) -> SettleOutcome {
    let cost = TargetCost {
        ticks: current_cost,
        settled_at: expanded,
    };
    let decision = match goals {
        Goals::First(first) => first.settle(cur, cost).await,
        _ => Ok(goals.settle_non_first(cur, cost)),
    };
    match decision {
        Ok(Settle::Continue) => SettleOutcome::Continue,
        Ok(Settle::Stop) => SettleOutcome::Settled(expanded, SearchStop::Completed),
        Ok(Settle::Spent) => SettleOutcome::Settled(expanded - 1, SearchStop::Budget),
        Err(_) => SettleOutcome::Settled(expanded - 1, SearchStop::Budget),
    }
}

/// Whether the run's wall-clock deadline has passed.
#[inline]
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
