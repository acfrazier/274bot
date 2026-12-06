//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::Route;
use super::edge_relax::Relax;
use super::first_route::goal_zone_key;
use super::first_route::zone_filter;
use super::first_route::zone_goal_proof;
use super::first_route::ZoneGoalProof;
use super::goals::Goals;
use super::goals::KernelOutcome;
use super::goals::SearchStop;
use super::kernel::search_kernel;
use super::reconstruct::reconstruct;
use super::route_errors::TargetError;
use super::route_errors::NODE_BUDGET;
use super::search_options::AvoidRect;
use super::search_options::CostModel;
use super::search_options::FindOptions;
use super::search_options::KernelLimits;
use super::search_options::KernelPolicy;
use super::search_options::SearchEnv;
use super::sync::drive_to_completion;
use super::target_costs::ReverseProof;
use super::target_costs::SearchCapacities;
use super::target_costs::TargetCost;
use super::*;

/// Per-input results in caller order, with one predecessor tree for lazy
/// reconstruction. The graph is borrowed, not copied, and the heap/dist/done
/// scratch is dropped when the search returns.
pub struct RoutesToTargets<'a> {
    targets: &'a [WorldTile],
    results: Vec<Result<TargetCost, TargetError>>,
    came_from: Predecessors,
    graph: &'a TransportGraph,
    essence: Option<EssenceSession>,
    settled: usize,
    complete: bool,
    capacities: SearchCapacities,
    completions: Vec<(Vec<usize>, Predecessors)>,
}

impl RoutesToTargets<'_> {
    pub fn results(&self) -> &[Result<TargetCost, TargetError>] {
        &self.results
    }

    pub fn settled(&self) -> usize {
        self.settled
    }

    /// False only if the caller's deadline interrupted the all-target flood.
    pub fn complete(&self) -> bool {
        self.complete
    }

    /// Per-request peak scratch entry capacities (the scratch is already
    /// dropped except for the predecessor tree needed by [`Self::route`]).
    pub fn scratch_capacities(&self) -> SearchCapacities {
        self.capacities
    }

    pub fn completion_partitions(&self) -> usize {
        self.completions.len()
    }

    /// Reconstruct only the chosen target, without cloning paths for the rest.
    pub fn route(&self, target_index: usize) -> Result<Route, TargetError> {
        let cost = self.results[target_index]?;
        let dest = self.targets[target_index];
        let tree = self
            .completions
            .iter()
            .rev()
            .find(|(indices, _)| indices.contains(&target_index))
            .map_or(&self.came_from, |(_, tree)| tree);
        let (legs, ticks) = reconstruct(
            dest,
            tree,
            self.graph,
            CostModel::running(),
            self.essence.as_ref(),
        );
        debug_assert_eq!(ticks, cost.ticks);
        Ok(Route { legs, dest, ticks })
    }
}

/// Search all targets with the same native options and 4M cap as [`find_with`].
pub fn find_many_with<'a>(
    collision: &WorldCollision,
    graph: &'a TransportGraph,
    from: WorldTile,
    targets: &'a [WorldTile],
    opts: FindOptions,
    state: &WorldState,
) -> RoutesToTargets<'a> {
    find_many_with_avoid_bounded(
        collision,
        graph,
        from,
        targets,
        opts,
        state,
        &[],
        NODE_BUDGET,
    )
}

/// Shared bounded search. Duplicate targets retain separate input rows.
#[expect(
    clippy::too_many_arguments,
    reason = "Keeps collision, transports, targets, policy, and search limits separate."
)]
pub fn find_many_with_avoid_bounded<'a>(
    collision: &WorldCollision,
    graph: &'a TransportGraph,
    from: WorldTile,
    targets: &'a [WorldTile],
    opts: FindOptions,
    state: &WorldState,
    avoid: &[AvoidRect],
    budget: usize,
) -> RoutesToTargets<'a> {
    find_many_with_avoid_bounded_until(
        SearchEnv {
            collision,
            graph,
            state,
            avoid,
        },
        from,
        targets,
        opts,
        budget,
        None,
    )
}

/// As above, with a caller-supplied completion deadline. The wall-clock
/// bound is caller policy; the search checks it every 256 heap pops and at
/// exit, reports unsettled targets, and leaves fallback choice to the caller.
pub fn find_many_with_avoid_bounded_until<'a>(
    env: SearchEnv<'a, '_>,
    from: WorldTile,
    targets: &'a [WorldTile],
    opts: FindOptions,
    budget: usize,
    deadline: Option<Instant>,
) -> RoutesToTargets<'a> {
    let SearchEnv { graph, state, .. } = env;
    let Some(filter) = zone_filter(graph, state, &[from], &ZoneExempt::NONE) else {
        return many_search(
            env,
            ManySearchQuery {
                from,
                targets,
                opts,
                budget,
                deadline,
                zones: None,
            },
        );
    };
    let partitions = zone_partitions(&filter, &graph.wilderness, targets, opts);
    if partitions.is_empty() {
        return many_search(
            env,
            ManySearchQuery {
                from,
                targets,
                opts,
                budget,
                deadline,
                zones: Some(&filter),
            },
        );
    }
    let shared = many_search(
        env,
        ManySearchQuery {
            from,
            targets,
            opts,
            budget,
            deadline,
            zones: Some(&filter),
        },
    );
    let mut results = shared.results;
    let mut settled = shared.settled;
    let mut complete = shared.complete;
    let mut capacities = shared.capacities;
    let shared_tree = if results.iter().any(Result::is_ok) {
        shared.came_from
    } else {
        Predecessors::empty()
    };
    let mut completions = Vec::with_capacity(partitions.len());
    let ctx = SweepCtx {
        env,
        from,
        targets,
        opts,
        budget,
        deadline,
        graph,
        state,
        filter: &filter,
    };
    let mut fold = PartitionFold {
        results: &mut results,
        settled: &mut settled,
        complete: &mut complete,
        capacities: &mut capacities,
        retained_capacity: shared_tree.capacity(),
        completions: &mut completions,
    };
    for exemptions in [ZoneExempt::NONE, opts.zones]
        .into_iter()
        .take(1 + usize::from(opts.zones != ZoneExempt::NONE))
    {
        for (key, partition) in &partitions {
            partition_sweep(&ctx, &mut fold, key, partition, exemptions);
        }
    }
    RoutesToTargets {
        targets,
        results,
        came_from: shared_tree,
        graph,
        essence: opts.essence,
        settled,
        complete,
        capacities,
        completions,
    }
}

/// The zone-key partition table of the targets, keyed by packed zone key.
fn zone_partitions(
    filter: &ZoneFilter<'_>,
    wilderness: &crate::transport::WildernessRules,
    targets: &[WorldTile],
    opts: FindOptions,
) -> std::collections::BTreeMap<Vec<u16>, Vec<usize>> {
    let mut partitions = std::collections::BTreeMap::<Vec<u16>, Vec<usize>>::new();
    for (index, &target) in targets.iter().enumerate() {
        let key = goal_zone_key(filter, wilderness, target);
        if !key.is_empty() || opts.zones != ZoneExempt::NONE {
            partitions.entry(key).or_default().push(index);
        }
    }
    partitions
}

/// The input positions of one partition whose safe result is still
/// unresolved.
fn unresolved_indices(
    partition: &[usize],
    results: &[Result<TargetCost, TargetError>],
) -> Vec<usize> {
    partition
        .iter()
        .copied()
        .filter(|&index| {
            matches!(
                results[index],
                Err(TargetError::NoPath | TargetError::BudgetExhausted)
            )
        })
        .collect()
}

/// The fixed search inputs one [`many_search`] call runs with.
pub(crate) struct ManySearchQuery<'a, 'f> {
    from: WorldTile,
    targets: &'a [WorldTile],
    opts: FindOptions,
    budget: usize,
    deadline: Option<Instant>,
    zones: Option<&'f ZoneFilter<'f>>,
}

/// The fixed inputs every partition sweep runs with.
struct SweepCtx<'g, 'w, 'f> {
    env: SearchEnv<'g, 'w>,
    from: WorldTile,
    targets: &'g [WorldTile],
    opts: FindOptions,
    budget: usize,
    deadline: Option<Instant>,
    graph: &'g TransportGraph,
    state: &'w WorldState,
    filter: &'f ZoneFilter<'f>,
}

/// The mutable fold state the partition sweeps accumulate into.
struct PartitionFold<'a> {
    results: &'a mut Vec<Result<TargetCost, TargetError>>,
    settled: &'a mut usize,
    complete: &'a mut bool,
    capacities: &'a mut SearchCapacities,
    retained_capacity: usize,
    completions: &'a mut Vec<(Vec<usize>, Predecessors)>,
}

/// One exemption/partition sweep: searches the run's unresolved goals under
/// the partition's completion filter and folds the fresh costs, settled
/// count, completeness and capacity peaks into the shared answer.
fn partition_sweep(
    ctx: &SweepCtx<'_, '_, '_>,
    fold: &mut PartitionFold<'_>,
    key: &[u16],
    partition: &[usize],
    exemptions: ZoneExempt,
) {
    if key.is_empty() && exemptions == ZoneExempt::NONE {
        return;
    }
    let indices = unresolved_indices(partition, fold.results);
    if indices.is_empty() {
        return;
    }
    let goals: Vec<_> = indices.iter().map(|&index| ctx.targets[index]).collect();
    let completion = zone_filter(ctx.graph, ctx.state, &[ctx.from, goals[0]], &exemptions);
    let pass = many_search(
        ctx.env,
        ManySearchQuery {
            from: ctx.from,
            targets: &goals,
            opts: ctx.opts,
            budget: ctx.budget,
            deadline: ctx.deadline,
            zones: completion.as_ref(),
        },
    );
    for (&index, &result) in indices.iter().zip(&pass.results) {
        fold.results[index] = result;
    }
    *fold.settled += pass.settled;
    *fold.complete &= pass.complete;
    let mut peak = pass.capacities;
    peak.predecessors += fold.retained_capacity;
    peak.zone_mask_words += ctx.filter.mask_words();
    fold.capacities.include(peak);
    let tree = if pass.results.iter().any(Result::is_ok) {
        fold.retained_capacity += pass.came_from.capacity();
        pass.came_from
    } else {
        Predecessors::empty()
    };
    fold.completions.push((indices, tree));
}

pub(crate) fn many_search<'a>(
    env: SearchEnv<'a, '_>,
    query: ManySearchQuery<'a, '_>,
) -> RoutesToTargets<'a> {
    let SearchEnv { graph, .. } = env;
    let ManySearchQuery {
        from,
        targets,
        opts,
        budget,
        deadline,
        zones,
    } = query;
    let mut seed = CostSeed {
        unique: HashMap::with_capacity(targets.len()),
        costs: Vec::new(),
        proof_capacity: SearchCapacities::default(),
        input_indices: Vec::with_capacity(targets.len()),
    };
    seed_many_costs(env, from, targets, opts, zones, &mut seed);
    let CostSeed {
        unique,
        mut costs,
        mut proof_capacity,
        input_indices,
    } = seed;
    let remaining = costs
        .iter()
        .filter(|&&result| result == Err(TargetError::NotSettled))
        .count();
    let mut goals = Goals::Many {
        unique: &unique,
        costs: &mut costs,
        remaining,
    };
    let mut search = if remaining == 0 {
        KernelOutcome::empty()
    } else {
        drive_to_completion(search_kernel(
            env,
            from,
            KernelPolicy {
                model: CostModel::running(),
                budget,
                use_teleports: opts.allow_teleports,
                allow_wilderness: opts.allow_wilderness,
                essence: opts.essence.as_ref(),
                relax: Relax::Strict,
            },
            zones,
            &mut goals,
            KernelLimits {
                deadline,
                cooperative_table_init: false,
                progress: None,
            },
        ))
    };
    proof_capacity.zone_mask_words = zones.map_or(0, ZoneFilter::mask_words);
    search.capacities.include(proof_capacity);
    let error = match search.stop {
        SearchStop::Exhausted => TargetError::NoPath,
        SearchStop::Budget | SearchStop::Allocation => TargetError::BudgetExhausted,
        SearchStop::Deadline | SearchStop::Completed => TargetError::NotSettled,
    };
    for result in &mut costs {
        if *result == Err(TargetError::NotSettled) {
            *result = Err(error);
        }
    }
    RoutesToTargets {
        targets,
        results: input_indices
            .into_iter()
            .map(|index| costs[index])
            .collect(),
        came_from: search.came_from,
        graph,
        essence: opts.essence,
        settled: search.settled,
        capacities: search.capacities,
        complete: search.stop != SearchStop::Deadline,
        completions: Vec::new(),
    }
}

/// The deduped target-cost seed state: unique positions, per-goal costs,
/// the proof capacity and the input index list.
struct CostSeed {
    unique: HashMap<WorldTile, usize>,
    costs: Vec<Result<TargetCost, TargetError>>,
    proof_capacity: SearchCapacities,
    input_indices: Vec<usize>,
}

/// Seeds the deduped target costs: the origin is free, a zone filter turns
/// unreachable goals into NoPath, and every other goal stays unsettled.
fn seed_many_costs(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    opts: FindOptions,
    zones: Option<&ZoneFilter<'_>>,
    seed: &mut CostSeed,
) {
    let CostSeed {
        unique,
        costs,
        proof_capacity,
        input_indices,
    } = seed;
    for &target in targets {
        let index = *unique.entry(target).or_insert_with(|| {
            costs.push(if target == from {
                Ok(TargetCost {
                    ticks: 0.0,
                    settled_at: 0,
                })
            } else if let Some(zones) = zones {
                let proof = zone_goal_proof(ZoneGoalProof {
                    env,
                    from,
                    targets: std::slice::from_ref(&target),
                    opts,
                    relax: Relax::Strict,
                    zones,
                    cooperative_storage: false,
                });
                proof_capacity.reverse = proof_capacity.reverse.max(proof.seen);
                proof_capacity.reverse_queue = proof_capacity.reverse_queue.max(proof.queue);
                if proof.proof == ReverseProof::Unreachable {
                    Err(TargetError::NoPath)
                } else {
                    Err(TargetError::NotSettled)
                }
            } else {
                Err(TargetError::NotSettled)
            });
            costs.len() - 1
        });
        input_indices.push(index);
    }
}
