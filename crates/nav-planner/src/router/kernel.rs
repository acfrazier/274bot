//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::Leg;
use super::compact::Route;
use super::edge_relax::Relax;
use super::first_route::zone_filter;
use super::first_route::zone_goal_proof;
use super::goals::Goals;
use super::goals::KernelOutcome;
use super::goals::SearchStop;
use super::kernel_budget::search_kernel_budget;
use super::kernel_budget::KernelRun;
use super::reconstruct::reconstruct;
use super::route_errors::RouteError;
use super::search_options::FindOptions;
use super::search_options::KernelLimits;
use super::search_options::KernelPolicy;
use super::search_options::SearchEnv;
use super::sync::drive_to_completion;
use super::sync::work_unit;
use super::sync::SYNCHRONOUS_WORK;
use super::target_costs::ReverseProof;
use super::*;

/// Run one single-target kernel with the supplied zone filter and rebuild
/// its route when the selected goal settles.
pub(crate) fn run_single_search(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    to: WorldTile,
    policy: KernelPolicy<'_>,
    zones: Option<&ZoneFilter<'_>>,
) -> Result<Route, RouteError> {
    let SearchEnv { graph, .. } = env;
    let KernelPolicy {
        model,
        budget,
        use_teleports,
        allow_wilderness,
        essence,
        ..
    } = policy;
    let mut goals = Goals::Single { to, cost: None };
    let search = drive_to_completion(search_kernel(
        env,
        from,
        KernelPolicy {
            model,
            budget,
            use_teleports,
            allow_wilderness,
            essence,
            relax: Relax::Strict,
        },
        zones,
        &mut goals,
        KernelLimits {
            deadline: None,
            cooperative_table_init: false,
            progress: None,
        },
    ));
    match goals {
        Goals::Single {
            cost: Some(cost), ..
        } => {
            let (legs, ticks) = reconstruct(to, &search.came_from, graph, model, essence);
            debug_assert_eq!(ticks, cost.ticks);
            Ok(Route {
                legs,
                dest: to,
                ticks,
            })
        }
        _ if matches!(search.stop, SearchStop::Budget | SearchStop::Allocation) => {
            Err(RouteError::BudgetExhausted)
        }
        _ => Err(RouteError::NoPath),
    }
}

/// The shared single-target Dijkstra behind [`find`]/[`find_with`]:
/// `use_teleports` unions the any-tile teleport layer into the relaxation
/// from every settled node. Transport edges are relaxed from any standable
/// tile within [`INTERACT_RADIUS`] of their `at` (never from `at` itself
/// when it is blocked); walk steps are the strict directional [`step_ok`]
/// test throughout. `allow_wilderness` gates stepping into (or landing in)
/// the wilderness zone; `state` gates every transport edge (walked or
/// teleported) on its requirements — an edge the state cannot prove is not
/// relaxed.
pub(crate) fn find_bounded_impl(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    to: WorldTile,
    policy: KernelPolicy<'_>,
    exemptions: ZoneExempt,
) -> Result<Route, RouteError> {
    let SearchEnv { graph, state, .. } = env;
    let KernelPolicy {
        use_teleports,
        allow_wilderness,
        essence,
        ..
    } = policy;
    if from == to {
        return Ok(Route {
            legs: vec![Leg::Walk { tiles: vec![from] }],
            dest: to,
            ticks: 0.0,
        });
    }
    let zones = zone_filter(graph, state, &[from], &ZoneExempt::NONE);

    let run = |zones: Option<&ZoneFilter<'_>>| run_single_search(env, from, to, policy, zones);
    let safe_impossible = zones.as_ref().is_some_and(|filter| {
        zone_goal_proof(
            env,
            from,
            &[to],
            FindOptions {
                allow_teleports: use_teleports,
                allow_wilderness,
                essence: essence.copied(),
                ..FindOptions::default()
            },
            Relax::Strict,
            filter,
        )
        .proof
            == ReverseProof::Unreachable
    });
    let mut result = if safe_impossible {
        Err(RouteError::NoPath)
    } else {
        run(zones.as_ref())
    };
    if let Some(filter) = zones.as_ref().filter(|_| {
        matches!(
            result,
            Err(RouteError::NoPath | RouteError::BudgetExhausted)
        )
    }) {
        let goal_completion = filter
            .blocking_at(&graph.wilderness, to)
            .any(|index| !filter.origin_active(&graph.wilderness, index));
        for granted in [ZoneExempt::NONE, exemptions]
            .into_iter()
            .take(1 + usize::from(exemptions != ZoneExempt::NONE))
        {
            if granted == ZoneExempt::NONE && !goal_completion {
                continue;
            }
            let completion = zone_filter(graph, state, &[from, to], &granted);
            result = run(completion.as_ref());
            if !matches!(
                result,
                Err(RouteError::NoPath | RouteError::BudgetExhausted)
            ) {
                break;
            }
        }
    }
    result
}

/// Count actual kernel invocations in a request, including endpoint and
/// diagnostic passes. Thread-local scope follows the route worker, not a
/// process-wide counter affected by other bots. Production has no counter.
#[cfg(any(test, feature = "test-support"))]
pub fn count_kernel_searches<T>(work: impl FnOnce() -> T) -> (T, usize) {
    struct Restore(Option<usize>);
    impl Drop for Restore {
        fn drop(&mut self) {
            KERNEL_SEARCHES.with(|count| count.set(self.0));
        }
    }
    let restore = Restore(KERNEL_SEARCHES.with(|count| count.replace(Some(0))));
    let result = work();
    let searches = KERNEL_SEARCHES.with(|count| count.get().unwrap_or(0));
    drop(restore);
    (result, searches)
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static KERNEL_SEARCHES: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// The Dijkstra kernel shared by every search shape. Ordinary routing uses
/// `Relax::Strict`. Each diagnosis uses only its declared relaxation. The
/// entrance diagnosis ignores exclusions and observation readiness while
/// keeping every positive requirement and quest-stage gate strict. `budget`
/// caps each search; `goals` decide whether it continues after each settled
/// node (first-goal searches also bound their goal sets and backward proofs).
pub(crate) async fn search_kernel(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    policy: KernelPolicy<'_>,
    zones: Option<&ZoneFilter<'_>>,
    goals: &mut Goals<'_>,
    klimits: KernelLimits<'_>,
) -> KernelOutcome {
    let SearchEnv { graph, state, .. } = env;
    let KernelPolicy {
        use_teleports,
        relax,
        ..
    } = policy;
    #[cfg(any(test, feature = "test-support"))]
    KERNEL_SEARCHES.with(|count| {
        if let Some(value) = count.get() {
            count.set(Some(value + 1));
        }
    });
    work_unit().await;
    match ResourceBudget::new(graph, state, use_teleports, relax).await {
        Ok(Some(resources)) => {
            search_kernel_budget(
                env,
                policy,
                KernelRun {
                    from,
                    zones,
                    goals,
                    klimits,
                    resources,
                },
            )
            .await
        }
        Ok(None) => {
            search_kernel_budget(
                env,
                policy,
                KernelRun {
                    from,
                    zones,
                    goals,
                    klimits,
                    resources: Unmetered,
                },
            )
            .await
        }
        Err(()) => KernelOutcome {
            stop: SearchStop::Budget,
            ..KernelOutcome::empty()
        },
    }
}

/// One candidate edge relaxation: its key and cost, the settled parent, and
/// the action that reaches it.
pub(crate) struct PackedCandidate<K> {
    pub(crate) key: K,
    pub(crate) cost: f64,
    pub(crate) parent: u32,
    pub(crate) action: u8,
    pub(crate) action_index: usize,
}

#[inline(always)]
pub(crate) fn relax_packed<'table, 'heap, 'pending, B: Budget>(
    table: &'table mut PackedSearchTable,
    heap: &'heap mut PackedMinMaxHeap,
    maximum_table_capacity: usize,
    candidate: PackedCandidate<B::Key>,
    pending_limit: usize,
    pending_after_limit: &'pending mut bool,
) -> impl Future<Output = Result<(), SearchStop>> + use<'table, 'heap, 'pending, B> {
    let PackedCandidate {
        key,
        cost,
        parent,
        action,
        action_index,
    } = candidate;
    // The pinned compiler weakens an async-fn attribute to an inline hint.
    // Put the attribute on the poll body to retain forced inlining.
    #[inline(always)]
    async move {
        let balance = key.tie();
        if balance > 0x3fff {
            return Err(SearchStop::Budget);
        }
        let action_index = u32::try_from(action_index).map_err(|_| SearchStop::Budget)?;
        if action_index > 0x00ff_ffff {
            return Err(SearchStop::Budget);
        }
        let lookup = loop {
            // Legacy searches do not construct and poll a lookup future per edge.
            // Cooperative searches retain their collision-by-collision suspension.
            let result = if SYNCHRONOUS_WORK.get() {
                table.locate_for_insert(key.tile(), balance)
            } else {
                table.locate(key.tile(), balance).await
            };
            match result {
                Ok(lookup) => break lookup,
                Err(()) if pending_limit == 0 => {
                    *pending_after_limit = true;
                    return Ok(());
                }
                Err(()) => match table.try_grow(maximum_table_capacity) {
                    Ok(true) => heap
                        .try_grow_to(table.capacity())
                        .map_err(|_| SearchStop::Allocation)?,
                    Ok(false) => return Err(SearchStop::Budget),
                    Err(_) => return Err(SearchStop::Allocation),
                },
            }
        };
        match lookup {
            PackedLookup::Found(id) => {
                if table.is_settled(id) || table.slot(id).cost() <= cost {
                    return Ok(());
                }
                table.update(id, action, action_index, cost);
                heap.decrease_key(table, id, parent);
            }
            PackedLookup::Vacant(id) => {
                let mut id = id;
                if pending_limit == 0 {
                    *pending_after_limit = true;
                    return Ok(());
                }
                if heap.len() >= pending_limit {
                    let worst = heap.worst_id(table).await.ok_or(SearchStop::Budget)?;
                    if !table
                        .compare_candidate(cost, key.tile(), balance, worst)
                        .is_lt()
                    {
                        return Ok(());
                    }
                    let removed = heap.remove_worst(table).await.ok_or(SearchStop::Budget)?;
                    table.tombstone(removed).await;
                    id = table.vacant_id().ok_or(SearchStop::Budget)?;
                }
                table.insert(id, key.tile(), balance, action, action_index, cost);
                heap.push(table, id, parent);
            }
        }
        Ok(())
    }
}
