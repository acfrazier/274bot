//! Zone partition sweep for the first-goal cursor search: the sorted
//! zone-key partition table, the per-partition core pass, and the
//! granted-exemption sweeps that fold partition results together.
use api_read::snapshot::WorldTile;

use super::choose_first_route;
use super::first_search_core_compact;
use super::merge_first_fallback;
use super::CompactFirstPass;
use super::CorePolicy;
use super::FirstFallbackCandidate;
use super::FirstRouteMaterialization;
use crate::router::first_route::fill_goal_zone_key_cooperative;
use crate::router::first_route::goal_zone_key_len_cooperative;
use crate::router::outcome::SearchCursorError;
use crate::router::route_errors::RouteError;
use crate::router::route_trace::complete_owned_zone_filter;
use crate::router::route_trace::new_owned_zone_filter;
use crate::router::route_trace::owned_zone_filter_view;
use crate::router::search_options::FindOptions;
use crate::router::search_options::SearchEnv;
use crate::router::search_options::TargetQuery;
use crate::router::sync::work_unit;
use crate::router::zone_index::first_zone_index_width;
use crate::router::zone_index::FirstZonePartitions;
use crate::router::{TransportGraph, WorldState, ZoneExempt, ZoneFilter};

/// The zone-key partition table over every target and fallback goal, with
/// each goal's packed zone key, sorted by key.
pub(super) async fn first_zone_table(
    graph: &TransportGraph,
    filter: &ZoneFilter<'_>,
    targets: &[WorldTile],
    fallback: &[WorldTile],
    grants: (ZoneExempt, ZoneExempt),
) -> Result<(FirstZonePartitions, Vec<u16>), SearchCursorError> {
    let partition_capacity = targets
        .len()
        .checked_add(fallback.len())
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    let offset_capacity = partition_capacity
        .checked_add(1)
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    let max_zone_ids = graph
        .zones
        .as_ref()
        .map_or(0, |table| table.max_zones_per_tile());
    let mut partitions = FirstZonePartitions::try_new(
        first_zone_index_width(partition_capacity, max_zone_ids),
        partition_capacity,
        offset_capacity,
    )?;
    let key_count =
        count_goal_zone_keys(&mut partitions, graph, filter, targets, fallback, grants).await?;
    let mut zone_keys = Vec::new();
    zone_keys
        .try_reserve_exact(key_count)
        .map_err(|_| SearchCursorError::Allocation)?;
    zone_keys.resize(key_count, 0);
    fill_goal_zone_keys(
        &partitions,
        &mut zone_keys,
        graph,
        filter,
        targets,
        fallback,
    )
    .await?;
    partitions.sort_by_key(&zone_keys).await;
    Ok((partitions, zone_keys))
}

/// Counts every goal's packed zone-key length in input order, pushing the
/// key offsets and the indexed goal rows into the partition table.
async fn count_goal_zone_keys(
    partitions: &mut FirstZonePartitions,
    graph: &TransportGraph,
    filter: &ZoneFilter<'_>,
    targets: &[WorldTile],
    fallback: &[WorldTile],
    grants: (ZoneExempt, ZoneExempt),
) -> Result<usize, SearchCursorError> {
    let mut key_count = 0usize;
    for (index, &target) in targets.iter().chain(fallback.iter()).enumerate() {
        work_unit().await;
        let key_len = goal_zone_key_len_cooperative(graph, filter, target).await?;
        key_count = key_count
            .checked_add(key_len)
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        partitions.push_key_offset(key_count)?;
        if key_len != 0 || grants.0 != grants.1 {
            partitions.push_index(index)?;
        }
    }
    Ok(key_count)
}

/// Fills every goal's packed zone key into the table's key buffer.
async fn fill_goal_zone_keys(
    partitions: &FirstZonePartitions,
    zone_keys: &mut [u16],
    graph: &TransportGraph,
    filter: &ZoneFilter<'_>,
    targets: &[WorldTile],
    fallback: &[WorldTile],
) -> Result<(), SearchCursorError> {
    for (index, &target) in targets.iter().chain(fallback.iter()).enumerate() {
        work_unit().await;
        let range = partitions.target_key_range(index)?;
        fill_goal_zone_key_cooperative(graph, filter, target, &mut zone_keys[range]).await?;
    }
    Ok(())
}

/// The exclusive end of the partition run starting at `start`: every
/// following row carries the same zone key.
async fn partition_run_end(
    partitions: &FirstZonePartitions,
    zone_keys: &[u16],
    start_index: usize,
    start_key: &[u16],
) -> Result<usize, SearchCursorError> {
    let mut end = start_index + 1;
    while end < partitions.len() {
        work_unit().await;
        let index = partitions.target_index_at(end)?;
        let key_range = partitions.target_key_range(index)?;
        if &zone_keys[key_range] != start_key {
            break;
        }
        end += 1;
    }
    Ok(end)
}

/// Split one partition run into its preferred targets and fallback goals by
/// input position.
async fn split_partition_goals(
    partitions: &FirstZonePartitions,
    start: usize,
    end: usize,
    targets: &[WorldTile],
    fallback: &[WorldTile],
) -> Result<(Vec<WorldTile>, Vec<WorldTile>), SearchCursorError> {
    let mut preferred_count = 0usize;
    let mut fallback_count = 0usize;
    for position in start..end {
        work_unit().await;
        let index = partitions.target_index_at(position)?;
        if index < targets.len() {
            preferred_count += 1;
        } else {
            fallback_count += 1;
        }
    }
    let mut preferred = Vec::new();
    preferred
        .try_reserve_exact(preferred_count)
        .map_err(|_| SearchCursorError::Allocation)?;
    let mut fallbacks = Vec::new();
    fallbacks
        .try_reserve_exact(fallback_count)
        .map_err(|_| SearchCursorError::Allocation)?;
    for position in start..end {
        work_unit().await;
        let index = partitions.target_index_at(position)?;
        if index < targets.len() {
            preferred.push(targets[index]);
        } else {
            fallbacks.push(fallback[index - targets.len()]);
        }
    }
    Ok((preferred, fallbacks))
}

/// The core pass for one granted partition: the completion filter over the
/// partition endpoint, then a fallback-only or preferred+fallback search.
async fn partition_core_pass(
    ctx: &CorePassCtx<'_>,
    granted: ZoneExempt,
    preferred: &[WorldTile],
    fallbacks: &[WorldTile],
) -> Result<CompactFirstPass, SearchCursorError> {
    let endpoint = preferred
        .first()
        .or_else(|| fallbacks.first())
        .copied()
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    let mut completion =
        new_owned_zone_filter(ctx.graph, ctx.state, &[ctx.from, endpoint], granted).await?;
    if let (Some(completion), Some(table)) = (completion.as_mut(), ctx.graph.zones.as_ref()) {
        complete_owned_zone_filter(completion, table).await?;
    }
    let completion_view = owned_zone_filter_view(ctx.graph, completion.as_ref())?;
    if preferred.is_empty() {
        let mut fallback_pass = first_search_core_compact(
            ctx.env,
            TargetQuery {
                from: ctx.from,
                targets: fallbacks,
                fallback: &[],
            },
            ctx.core,
            completion_view.as_ref(),
            ctx.materialization,
        )
        .await?;
        let answer = match std::mem::replace(&mut fallback_pass.preferred, Err(RouteError::NoPath))
        {
            Ok(route) => FirstFallbackCandidate::Routed(route),
            Err(error) => FirstFallbackCandidate::Failed(error),
        };
        fallback_pass.fallback = Some(answer);
        return Ok(fallback_pass);
    }
    first_search_core_compact(
        ctx.env,
        TargetQuery {
            from: ctx.from,
            targets: preferred,
            fallback: fallbacks,
        },
        ctx.core,
        completion_view.as_ref(),
        ctx.materialization,
    )
    .await
}

/// The fixed search context one partition core pass runs with.
struct CorePassCtx<'a> {
    env: SearchEnv<'a, 'a>,
    core: CorePolicy<'a>,
    materialization: FirstRouteMaterialization,
    graph: &'a TransportGraph,
    state: &'a WorldState,
    from: WorldTile,
}

/// Fold one partition pass into the merged answer: capacities, settled
/// count, preferred route and fallback candidate.
async fn merge_partition_pass(
    merged: &mut CompactFirstPass,
    mut pass: CompactFirstPass,
    filter: &ZoneFilter<'_>,
    options: FindOptions,
    targets: &[WorldTile],
) -> Result<(), SearchCursorError> {
    pass.completion_partitions = 0;
    pass.capacities.zone_mask_words = pass
        .capacities
        .zone_mask_words
        .checked_add(filter.mask_words())
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    merged.settled = merged
        .settled
        .checked_add(pass.settled)
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    merged.completion_partitions = merged
        .completion_partitions
        .checked_add(1)
        .ok_or(SearchCursorError::ResultNotRepresentable)?;
    merged.capacities.include(pass.capacities);
    choose_first_route(
        &mut merged.preferred,
        pass.preferred,
        options.prefer_target_order.then_some(targets),
    )
    .await;
    if merged.preferred.is_ok() {
        merged.fallback = None;
    } else if let Some(answer) = pass.fallback {
        merge_first_fallback(&mut merged.fallback, answer);
    }
    Ok(())
}

/// The fixed inputs every granted sweep runs with: the merged answer, the
/// search policy and the sorted partition table.
pub(super) struct SweepInputs<'a> {
    pub(super) merged: &'a mut CompactFirstPass,
    pub(super) env: SearchEnv<'a, 'a>,
    pub(super) core: CorePolicy<'a>,
    pub(super) materialization: FirstRouteMaterialization,
    pub(super) graph: &'a TransportGraph,
    pub(super) state: &'a WorldState,
    pub(super) from: WorldTile,
    pub(super) filter: &'a ZoneFilter<'a>,
    pub(super) targets: &'a [WorldTile],
    pub(super) fallback: &'a [WorldTile],
    pub(super) partitions: &'a FirstZonePartitions,
    pub(super) zone_keys: &'a [u16],
}

/// Sweep every applicable exemption level over the sorted partition table.
pub(super) async fn run_granted_sweeps(sweep: SweepInputs<'_>) -> Result<(), SearchCursorError> {
    let base = sweep
        .core
        .relax
        .initial_zone_exemptions(sweep.core.options.zones);
    let zones = sweep.core.options.zones;
    for granted in [base, zones]
        .into_iter()
        .take(1 + usize::from(zones != base))
    {
        let next = granted_sweep(
            SweepInputs {
                merged: &mut *sweep.merged,
                env: sweep.env,
                core: sweep.core,
                materialization: sweep.materialization,
                graph: sweep.graph,
                state: sweep.state,
                from: sweep.from,
                filter: sweep.filter,
                targets: sweep.targets,
                fallback: sweep.fallback,
                partitions: sweep.partitions,
                zone_keys: sweep.zone_keys,
            },
            granted,
            base,
        )
        .await?;
        if !next {
            break;
        }
    }
    Ok(())
}

/// One granted-exemption sweep over the sorted partition table: every
/// partition run gets its completion filter and core pass, folded into
/// `merged`. Returns whether a later sweep can still change the answer.
async fn granted_sweep(
    sweep: SweepInputs<'_>,
    granted: ZoneExempt,
    base_exempt: ZoneExempt,
) -> Result<bool, SearchCursorError> {
    let ctx = CorePassCtx {
        env: sweep.env,
        core: sweep.core,
        materialization: sweep.materialization,
        graph: sweep.graph,
        state: sweep.state,
        from: sweep.from,
    };
    let mut start = 0usize;
    while start < sweep.partitions.len() {
        work_unit().await;
        let first_index = sweep.partitions.target_index_at(start)?;
        let first_key_range = sweep.partitions.target_key_range(first_index)?;
        let first_key = &sweep.zone_keys[first_key_range];
        let end = partition_run_end(sweep.partitions, sweep.zone_keys, start, first_key).await?;
        if first_key.is_empty() && granted == base_exempt {
            start = end;
            continue;
        }
        let (preferred, fallbacks) =
            split_partition_goals(sweep.partitions, start, end, sweep.targets, sweep.fallback)
                .await?;
        let pass = partition_core_pass(&ctx, granted, &preferred, &fallbacks).await?;
        merge_partition_pass(
            &mut *sweep.merged,
            pass,
            sweep.filter,
            sweep.core.options,
            sweep.targets,
        )
        .await?;
        start = end;
    }
    if sweep.merged.preferred.is_ok() {
        sweep.merged.fallback = None;
        return Ok(false);
    }
    if matches!(
        sweep.merged.fallback.as_ref(),
        Some(FirstFallbackCandidate::Routed(_))
    ) {
        return Ok(false);
    }
    Ok(true)
}
