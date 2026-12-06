//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::CompactCheckpoint;
use super::compact::CompactRoute;
use super::goals::FirstGoals;
use super::outcome::CompactFirstRouteSearch;
use super::outcome::MissingReqEntry;
use super::outcome::SearchCompletion;
use super::outcome::SearchOutcome;
use super::route_errors::TargetError;
use super::route_errors::NODE_BUDGET;
use super::search_options::BlockerDiagnosis;
use super::search_options::FindOptions;
use super::search_request::run_search_request;
use super::search_request::SearchRequest;
use super::search_request::SearchRequestShape;
use super::search_request::SearchReservation;
use super::target_costs::TargetCost;
use super::target_costs::REVERSE_PROOF_BUDGET;
use super::zone_index::first_zone_index_width;
use super::zone_index::FirstZoneIndexWidth;
use super::zone_index::IndexedZoneGoal;
use super::*;

pub(crate) fn search_future_layout_bytes(
    max_settles: usize,
    lease: &NavLease,
    state: &Arc<WorldState>,
) -> Option<usize> {
    if max_settles > NODE_BUDGET {
        return None;
    }
    let dummy_request = SearchRequest::Single {
        from: WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
        to: WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
        options: FindOptions::default(),
        avoid: Box::default(),
        max_settles: 0,
    };
    let future = run_search_request(
        dummy_request,
        lease.clone(),
        Arc::clone(state),
        SearchReservation::default(),
        None,
    );
    Some(std::mem::size_of_val(&future))
}

pub(crate) fn add_reserved(total: &mut usize, bytes: usize) -> Option<()> {
    *total = total.checked_add(bytes)?;
    Some(())
}

pub(crate) fn vector_storage_bound<T>(capacity: usize) -> Option<usize> {
    if capacity == 0 {
        return Some(0);
    }
    capacity
        .checked_next_power_of_two()?
        .checked_mul(std::mem::size_of::<T>())
}

pub(crate) fn hash_storage_bound<K, V>(capacity: usize) -> Option<usize> {
    crate::world_state::map_storage_bound(
        capacity,
        std::mem::size_of::<(K, V)>(),
        std::mem::align_of::<(K, V)>(),
    )
}

pub(crate) fn hash_storage_peak<K, V>(capacity: usize) -> Option<usize> {
    hash_storage_bound::<K, V>(capacity)?.checked_mul(2)
}

pub(crate) fn set_storage_peak<K>(capacity: usize) -> Option<usize> {
    crate::world_state::map_storage_bound(
        capacity,
        std::mem::size_of::<K>(),
        std::mem::align_of::<K>(),
    )?
    .checked_mul(2)
}

pub(crate) fn compact_route_backing_bytes(settles: usize) -> Option<usize> {
    let transitions = settles;
    let walk_tiles = transitions.checked_add(1)?;
    let legs = transitions.checked_mul(2)?.checked_add(1)?;
    let checkpoints = legs.div_ceil(64);
    walk_tiles
        .checked_mul(std::mem::size_of::<WorldTile>())?
        .checked_add(transitions.checked_add(3)?.checked_div(4)?)?
        .checked_add(transitions.checked_mul(std::mem::size_of::<u32>())?)?
        .checked_add(checkpoints.checked_mul(std::mem::size_of::<CompactCheckpoint>())?)
}

pub(crate) fn route_result_bytes(settles: usize) -> Option<usize> {
    std::mem::size_of::<CompactRoute>().checked_add(compact_route_backing_bytes(settles)?)
}

pub(crate) fn route_missing_requirements_reservation(
    route_bytes: usize,
    edge_capacity: usize,
    envelope: crate::contract::SearchGraphEnvelope,
) -> Option<SearchReservation> {
    if edge_capacity > NODE_BUDGET {
        return None;
    }
    let max_missing_requests = envelope.carry_rows.checked_add(edge_capacity)?;
    let max_plan_item_rows = envelope
        .carry_rows
        .checked_add(envelope.worn_rows)?
        .min(max_missing_requests);
    let max_missing_worn_ids = edge_capacity.checked_mul(envelope.max_worn_ids_per_edge)?;
    let progress_counter_bytes = std::mem::size_of::<Arc<AtomicUsize>>()
        .checked_add(std::mem::size_of::<AtomicUsize>().checked_mul(3)?)?;
    let missing_sort_scratch =
        vector_storage_bound::<usize>(max_missing_requests)?.checked_mul(2)?;
    let mut scratch_bytes = 0usize;
    for bytes in [
        hash_storage_peak::<i32, i32>(envelope.carry_rows)?,
        missing_sort_scratch,
        progress_counter_bytes,
    ] {
        add_reserved(&mut scratch_bytes, bytes)?;
    }

    let missing_items = vector_storage_bound::<MissingReqEntry>(max_missing_requests)?;
    let mut result_bytes =
        std::mem::size_of::<SearchOutcome>().checked_add(std::mem::size_of::<SearchCompletion>())?;
    add_reserved(&mut result_bytes, missing_items)?;
    add_reserved(&mut result_bytes, route_bytes)?;
    Some(SearchReservation {
        peak_bytes: scratch_bytes.checked_add(result_bytes)?,
        result_bytes,
        future_layout_bytes: 0,
        max_missing_requests,
        max_missing_carry_ids: envelope.carry_rows,
        max_missing_worn_ids,
        max_plan_item_rows,
        max_quest_gates: 0,
        zone_filter_bytes: 0,
    })
}

/// Allocation-free static bound for a search cursor's scratch and result bytes.
pub(crate) fn search_worst_case_reservation(
    shape: SearchRequestShape,
    graph: &TransportGraph,
    envelope: crate::contract::SearchGraphEnvelope,
) -> Option<SearchReservation> {
    let settles = shape.max_settles();
    if settles > NODE_BUDGET {
        return None;
    }
    if let SearchRequestShape::MissingItemReqsForRoute {
        route_bytes,
        edge_capacity,
        ..
    } = shape
    {
        return route_missing_requirements_reservation(route_bytes, edge_capacity, envelope);
    }
    let route_transitions = graph.route_transition_budget(settles)?;

    let options = shape.options();
    let carry_rows = envelope.carry_rows;
    let return_rows = envelope.return_rows;
    let max_worn_ids_per_edge = envelope.max_worn_ids_per_edge;
    let max_quest_gates = if matches!(
        shape,
        SearchRequestShape::UnresolvedQuestGates { .. }
            | SearchRequestShape::ActionableQuestGates { .. }
    ) {
        envelope.max_quest_gates
    } else {
        0
    };
    let (max_missing_requests, max_missing_carry_ids, max_missing_worn_ids, max_plan_item_rows) =
        if matches!(shape, SearchRequestShape::MissingItemReqs { .. }) {
            let max_missing_requests = carry_rows.checked_add(settles)?;
            (
                max_missing_requests,
                carry_rows,
                settles.checked_mul(max_worn_ids_per_edge)?,
                carry_rows
                    .checked_add(envelope.worn_rows)?
                    .min(max_missing_requests),
            )
        } else {
            (0, 0, 0, 0)
        };

    let teleport_edges = if options.allow_teleports {
        graph.teleport_count()
    } else {
        0
    };
    let target_count = shape.target_count()?;
    let zone_count = graph.zones.as_ref().map_or(0, |table| table.zones().len());

    let mut zone_filter_bytes = 0usize;
    if graph.zones.is_some()
        && (!matches!(shape, SearchRequestShape::BlockingZones { .. }) || !options.zones.is_all())
    {
        let one_filter = ZoneFilterOwned::worst_case_bytes(zone_count)?;
        zone_filter_bytes = one_filter.checked_mul(2)?;
    }
    let zone_partition_bytes = if graph.zones.is_some()
        && matches!(
            shape,
            SearchRequestShape::Many { .. }
                | SearchRequestShape::First { .. }
                | SearchRequestShape::MissingItemReqs { .. }
                | SearchRequestShape::BlockingZones { .. }
                | SearchRequestShape::UnresolvedQuestGates { .. }
                | SearchRequestShape::ActionableQuestGates { .. }
                | SearchRequestShape::EntranceRequirements { .. }
        ) {
        // First-family partitions use per-target indices and key offsets
        // into one flat arena. Use u32 words only when the target-index and
        // maximum aggregate key-offset bounds fit; otherwise use usize.
        // Both sorts are in place, with no duplicate key/index buffers.
        let zone_ids = graph.zones.as_ref()?.max_zones_per_tile();
        let index_width = first_zone_index_width(target_count, zone_ids);
        let word_bytes = match index_width {
            FirstZoneIndexWidth::Compact => std::mem::size_of::<u32>(),
            FirstZoneIndexWidth::Native => std::mem::size_of::<usize>(),
        };
        let row_bytes = match shape {
            SearchRequestShape::Many { .. } => std::mem::size_of::<IndexedZoneGoal>(),
            SearchRequestShape::BlockingZones { .. } => {
                std::mem::size_of::<(Vec<u16>, usize, WorldTile)>()
            }
            _ => word_bytes.checked_mul(2)?,
        };
        let goal_bytes = std::mem::size_of::<WorldTile>().checked_add(
            if matches!(shape, SearchRequestShape::Many { .. }) {
                std::mem::size_of::<usize>()
            } else {
                0
            },
        )?;
        let bytes = target_count.checked_mul(
            row_bytes
                .checked_add(zone_ids.checked_mul(std::mem::size_of::<u16>())?)?
                .checked_add(goal_bytes)?,
        )?;
        if matches!(
            shape,
            SearchRequestShape::Many { .. } | SearchRequestShape::BlockingZones { .. }
        ) {
            bytes
        } else {
            bytes.checked_add(word_bytes)?
        }
    } else {
        0
    };
    // FirstTargets reserves each set once, without growth. Small sets borrow
    // the input slice. Preferred and fallback capacities are separate.
    let target_set_bytes = |capacity| {
        if capacity <= 8 {
            Some(0)
        } else {
            hash_storage_bound::<WorldTile, ()>(capacity)
        }
    };
    let first_target_sets = match shape {
        SearchRequestShape::First {
            target_capacity,
            fallback_capacity,
            ..
        }
        | SearchRequestShape::MissingItemReqs {
            target_capacity,
            fallback_capacity,
            ..
        } => target_set_bytes(target_capacity)?
            .checked_add(target_set_bytes(fallback_capacity)?)?
            .checked_add(std::mem::size_of::<FirstGoals<'_>>())?,
        SearchRequestShape::BlockingZones { .. }
        | SearchRequestShape::UnresolvedQuestGates { .. }
        | SearchRequestShape::ActionableQuestGates { .. } => {
            target_set_bytes(target_count)?.checked_add(std::mem::size_of::<FirstGoals<'_>>())?
        }
        SearchRequestShape::EntranceRequirements {
            target_capacity, ..
        } => {
            target_set_bytes(target_capacity)?.checked_add(std::mem::size_of::<FirstGoals<'_>>())?
        }
        _ => 0,
    };

    let missing_sort_scratch = if matches!(shape, SearchRequestShape::MissingItemReqs { .. }) {
        vector_storage_bound::<usize>(max_missing_requests)?.checked_mul(2)?
    } else {
        0
    };

    let blocking_key_scratch = if matches!(shape, SearchRequestShape::BlockingZones { .. }) {
        vector_storage_bound::<ZoneKey>(zone_count)?
    } else {
        0
    };
    // A first-goal diagnosis keeps the witness route's zones in a second set
    // while the frontier flood fills the first.
    let witness_blocker_set = if matches!(
        shape,
        SearchRequestShape::BlockingZones {
            diagnosis: BlockerDiagnosis::FirstGoal,
            ..
        }
    ) {
        set_storage_peak::<u16>(zone_count)?
    } else {
        0
    };
    let progress_counter_bytes = std::mem::size_of::<Arc<AtomicUsize>>()
        .checked_add(std::mem::size_of::<AtomicUsize>().checked_mul(3)?)?;
    // RouteTrace counts its path first, then reserves exactly that many u32s.
    let trace_bytes = settles.checked_mul(std::mem::size_of::<u32>())?;
    let retained_candidates = match shape {
        SearchRequestShape::Single { .. }
        | SearchRequestShape::Many {
            reconstruct_best: false,
            ..
        }
        | SearchRequestShape::BlockingZones {
            diagnosis: BlockerDiagnosis::SingleTarget,
            ..
        } => 0usize,
        // A successful preferred candidate discards the fallback immediately.
        // Each partition therefore retains only one previous action trace.
        _ => 1,
    };
    // These buffers may live across zone partitions and across the final
    // materialization. Unlike the heap and resource model, they are not
    // released when search_kernel returns.
    let mut common_bytes = 0usize;
    for bytes in [
        // The metered reached map reserves once and stores only balances.
        hash_storage_bound::<WorldTile, u32>(target_count)?,
        zone_filter_bytes,
        progress_counter_bytes,
        zone_partition_bytes,
        first_target_sets,
        blocking_key_scratch,
        witness_blocker_set,
        set_storage_peak::<u16>(zone_count)?,
    ] {
        add_reserved(&mut common_bytes, bytes)?;
    }
    // Only Many builds a unique-goal index and per-target cost/result arrays.
    if matches!(shape, SearchRequestShape::Many { .. }) {
        for bytes in [
            hash_storage_peak::<WorldTile, usize>(target_count)?,
            vector_storage_bound::<usize>(target_count)?.checked_mul(2)?,
            vector_storage_bound::<Result<TargetCost, TargetError>>(target_count)?
                .checked_mul(3)?,
        ] {
            add_reserved(&mut common_bytes, bytes)?;
        }
    }
    let mut resource_bytes = 0usize;
    for bytes in [
        hash_storage_peak::<i32, i64>(carry_rows)?,
        hash_storage_peak::<i32, i32>(carry_rows)?,
        vector_storage_bound::<i32>(carry_rows)?,
        set_storage_peak::<i32>(return_rows)?,
        vector_storage_bound::<i32>(resources::RESOURCE_LIMIT)?,
        vector_storage_bound::<[i32; resources::RESOURCE_LIMIT]>(resources::BALANCE_LIMIT)?
            .checked_mul(2)?,
        hash_storage_peak::<[i32; resources::RESOURCE_LIMIT], u32>(resources::BALANCE_LIMIT)?,
    ] {
        add_reserved(&mut resource_bytes, bytes)?;
    }
    let reverse_entries = REVERSE_PROOF_BUDGET.checked_add(1)?;
    // ReverseClosure reserves its complete seen/queue capacities once. At
    // most one preferred/fallback proof is live, and finish_proofs drops it
    // before predecessor reconstruction.
    let reverse_bytes = crate::world_state::map_storage_bound(
        reverse_entries,
        std::mem::size_of::<WorldTile>(),
        std::mem::align_of::<WorldTile>(),
    )?
    .checked_add(vector_storage_bound::<WorldTile>(reverse_entries)?)?
    .checked_add(set_storage_peak::<WorldTile>(teleport_edges)?)?;
    let search_phase = common_bytes
        .checked_add(resources::packed_search_storage_bound(settles)?)?
        .checked_add(resource_bytes)?
        .checked_add(reverse_bytes)?
        .checked_add(vector_storage_bound::<usize>(teleport_edges)?)?
        .checked_add(trace_bytes.checked_mul(retained_candidates)?)?;
    // The heap, resource model and reverse proof are gone here. Existing
    // partition candidates coexist only with the predecessor table and one
    // newly reconstructed action trace.
    let backtrace_phase = common_bytes
        .checked_add(resources::packed_predecessor_storage_bound(settles)?)?
        .checked_add(trace_bytes.checked_mul(retained_candidates.checked_add(1)?)?)?;

    let mut result_bytes =
        std::mem::size_of::<SearchOutcome>().checked_add(std::mem::size_of::<SearchCompletion>())?;
    match shape {
        SearchRequestShape::Single { .. } => {
            add_reserved(&mut result_bytes, route_result_bytes(route_transitions)?)?;
        }
        SearchRequestShape::Many {
            reconstruct_best, ..
        } => {
            add_reserved(
                &mut result_bytes,
                target_count.checked_mul(std::mem::size_of::<Result<TargetCost, TargetError>>())?,
            )?;
            if reconstruct_best {
                add_reserved(&mut result_bytes, route_result_bytes(route_transitions)?)?;
            }
        }
        SearchRequestShape::First { .. } => {
            add_reserved(
                &mut result_bytes,
                CompactFirstRouteSearch::storage_upper_bound(route_transitions)?,
            )?;
        }
        SearchRequestShape::MissingItemReqs { .. } => {
            let missing_items = vector_storage_bound::<MissingReqEntry>(max_missing_requests)?;
            add_reserved(&mut result_bytes, missing_items)?;
        }
        SearchRequestShape::BlockingZones { .. } => {
            add_reserved(
                &mut result_bytes,
                zone_count.checked_mul(std::mem::size_of::<ZoneKey>())?,
            )?;
        }
        SearchRequestShape::UnresolvedQuestGates { .. } => {
            add_reserved(
                &mut result_bytes,
                vector_storage_bound::<QuestGate>(max_quest_gates)?,
            )?;
        }
        SearchRequestShape::ActionableQuestGates { .. } => {
            add_reserved(
                &mut result_bytes,
                vector_storage_bound::<ActionableGate>(max_quest_gates)?,
            )?;
        }
        SearchRequestShape::EntranceRequirements { .. } => {}
        SearchRequestShape::MissingItemReqsForRoute { .. } => {
            unreachable!("route-only diagnostics return before search reservation")
        }
    }
    // Single-target search and SingleTarget blocker diagnosis materialize
    // their compact route directly from the one live predecessor table.
    // First-goal searches drop partition tables before route materialization.
    let mut materialization_phase = common_bytes
        .checked_add(result_bytes)?
        .checked_add(trace_bytes.checked_mul(retained_candidates)?)?;
    match shape {
        SearchRequestShape::Single { .. } => {
            add_reserved(
                &mut materialization_phase,
                resources::packed_predecessor_storage_bound(settles)?,
            )?;
        }
        SearchRequestShape::MissingItemReqs { .. } => {
            add_reserved(&mut materialization_phase, missing_sort_scratch)?;
            add_reserved(
                &mut materialization_phase,
                hash_storage_peak::<i32, i32>(carry_rows)?,
            )?;
        }
        SearchRequestShape::BlockingZones {
            diagnosis: BlockerDiagnosis::SingleTarget,
            ..
        } => {
            add_reserved(
                &mut materialization_phase,
                resources::packed_predecessor_storage_bound(settles)?,
            )?;
            add_reserved(
                &mut materialization_phase,
                route_result_bytes(route_transitions)?,
            )?;
        }
        SearchRequestShape::BlockingZones { .. }
        | SearchRequestShape::UnresolvedQuestGates { .. }
        | SearchRequestShape::ActionableQuestGates { .. }
        | SearchRequestShape::EntranceRequirements { .. } => {
            add_reserved(
                &mut materialization_phase,
                route_result_bytes(route_transitions)?,
            )?;
        }
        SearchRequestShape::Many { .. } | SearchRequestShape::First { .. } => {}
        SearchRequestShape::MissingItemReqsForRoute { .. } => {
            unreachable!("route-only diagnostics return before search reservation")
        }
    }
    Some(SearchReservation {
        peak_bytes: search_phase.max(backtrace_phase).max(materialization_phase),
        result_bytes,
        future_layout_bytes: 0,
        max_missing_requests,
        max_missing_carry_ids,
        max_missing_worn_ids,
        max_plan_item_rows,
        max_quest_gates,
        zone_filter_bytes,
    })
}
