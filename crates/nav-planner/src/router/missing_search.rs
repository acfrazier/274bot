//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::CompactRoute;
use super::edge_relax::Relax;
use super::first_pass::first_cursor_search_with_output;
use super::first_pass::FirstFallbackCandidate;
use super::first_pass::FirstRouteCandidate;
use super::first_pass::FirstRouteMaterialization;
use super::missing_diag::diagnostic_edge;
use super::missing_diag::diagnostic_variant;
use super::missing_diag::MissingReqAccumulator;
use super::missing_diag::DIAGNOSTIC_TELEPORT_BIT;
use super::outcome::MissingReqEntry;
use super::outcome::SearchCursorError;
use super::search_options::CursorLimits;
use super::search_options::FindOptions;
use super::search_options::FirstLimits;
use super::search_options::MissingCaps;
use super::search_options::SearchEnv;
use super::search_options::TargetQuery;
use super::sync::work_unit;
use super::target_costs::FIRST_TARGET_BUDGET;
use super::*;

/// The cooperative twin of [`missing_item_reqs_relaxed`]: each crossing of
/// the relaxed route is reported through [`diagnostic_variant`].
pub(crate) async fn missing_item_reqs_edges(
    route_edges: &[u32],
    graph: &TransportGraph,
    state: &WorldState,
    relax: Relax,
    caps: MissingCaps,
) -> Result<Vec<MissingReqEntry>, SearchCursorError> {
    let MissingCaps {
        max_missing_requests,
        max_missing_carry_ids,
        max_missing_worn_ids,
    } = caps;
    let mut accumulator = MissingReqAccumulator::new(
        max_missing_requests,
        max_missing_carry_ids,
        max_missing_worn_ids,
        route_edges.len(),
    )?;
    for (position, &packed_edge) in route_edges.iter().enumerate() {
        work_unit().await;
        let edge =
            diagnostic_edge(graph, packed_edge).ok_or(SearchCursorError::ResultNotRepresentable)?;
        let (edge, packed_edge) = graph
            .sequence_parts(edge)
            .map_or((edge, packed_edge), |(_, _, crossing)| {
                (crossing, crossing.row())
            });
        let variant = if packed_edge & DIAGNOSTIC_TELEPORT_BIT == 0 {
            // The diagnostic trace retains one row per search transition.
            // A sequence's own operate precedes its real crossing.
            let actions = route_edges[position..]
                .iter()
                .map(|&row| sequence_action(graph, row));
            diagnostic_variant(graph, state, relax, EdgeFactsRef::Compact(edge), actions).await
        } else {
            None
        };
        let (edge, packed_edge, carried_too) = match variant {
            Some(variant) => {
                let packed = u32::try_from(variant.index)
                    .ok()
                    .filter(|packed| packed & DIAGNOSTIC_TELEPORT_BIT == 0)
                    .ok_or(SearchCursorError::ResultNotRepresentable)?;
                let edge = graph
                    .edge(variant.index)
                    .ok_or(SearchCursorError::ResultNotRepresentable)?;
                (edge, packed, variant.carried_too)
            }
            None => (edge, packed_edge, false),
        };
        accumulator
            .include_edge(EdgeFactsRef::Compact(edge), packed_edge, carried_too, state)
            .await?;
    }
    accumulator.finish(state, graph).await
}

pub(crate) async fn missing_item_reqs_compact_route(
    route: &CompactRoute,
    graph: &TransportGraph,
    state: &WorldState,
    max_requests: usize,
    max_carry_ids: usize,
    max_worn_ids: usize,
) -> Result<Vec<MissingReqEntry>, SearchCursorError> {
    let mut accumulator = MissingReqAccumulator::new(
        max_requests,
        max_carry_ids,
        max_worn_ids,
        route.edge_ids.len(),
    )?;
    let mut edge_position = route.edge_ids.len();
    for transition in (0..route.transition_count as usize).rev() {
        work_unit().await;
        let tag = route
            .tags
            .get(transition >> 2)
            .map(|byte| (byte >> ((transition & 3) * 2)) & 0x03)
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        let (edge, packed_edge) = match tag {
            0 => continue,
            1..=3 => {
                edge_position = edge_position
                    .checked_sub(1)
                    .ok_or(SearchCursorError::ResultNotRepresentable)?;
                let packed_index = *route
                    .edge_ids
                    .get(edge_position)
                    .ok_or(SearchCursorError::ResultNotRepresentable)?;
                if tag == 3 {
                    continue;
                }
                let index = usize::try_from(packed_index)
                    .map_err(|_| SearchCursorError::ResultNotRepresentable)?;
                let edge = if tag == 1 {
                    graph.edge(index)
                } else {
                    graph.teleport(index)
                }
                .ok_or(SearchCursorError::ResultNotRepresentable)?;
                if edge.sequence().is_some() {
                    continue;
                }
                let packed_edge = if tag == 1 {
                    packed_index
                } else {
                    packed_index | DIAGNOSTIC_TELEPORT_BIT
                };
                (edge, packed_edge)
            }
            _ => return Err(SearchCursorError::ResultNotRepresentable),
        };
        accumulator
            .include_edge(EdgeFactsRef::Compact(edge), packed_edge, false, state)
            .await?;
    }
    if edge_position != 0 {
        return Err(SearchCursorError::ResultNotRepresentable);
    }
    accumulator.finish(state, graph).await
}

pub(crate) async fn missing_route_for_relaxation(
    env: SearchEnv<'_, '_>,
    query: TargetQuery<'_>,
    options: FindOptions,
    relax: Relax,
    limits: CursorLimits<'_>,
) -> Result<(Option<Vec<u32>>, usize), SearchCursorError> {
    let TargetQuery { from, fallback, .. } = query;
    let CursorLimits { budget, progress } = limits;
    let preferred_budget = FIRST_TARGET_BUDGET.min(budget);
    let search = first_cursor_search_with_output(
        env,
        query,
        options,
        relax,
        FirstLimits {
            budget: preferred_budget,
            reachable_budget: budget,
            progress,
        },
        FirstRouteMaterialization::DiagnosticEdges,
    )
    .await?;
    let mut settled = search.settled;
    let (preferred, fallback_route) = (search.preferred, search.fallback);
    match preferred {
        Ok(route) => Ok((Some(route.into_diagnostic_edges()), settled)),
        Err(_) => match fallback_route {
            Some(FirstFallbackCandidate::Routed(route)) => {
                Ok((Some(route.into_diagnostic_edges()), settled))
            }
            Some(FirstFallbackCandidate::Undecided) => {
                let fallback_search = first_cursor_search_with_output(
                    env,
                    TargetQuery {
                        from,
                        targets: fallback,
                        fallback: &[],
                    },
                    options,
                    relax,
                    FirstLimits {
                        budget: preferred_budget,
                        reachable_budget: budget,
                        progress,
                    },
                    FirstRouteMaterialization::DiagnosticEdges,
                )
                .await?;
                settled = settled
                    .checked_add(fallback_search.settled)
                    .ok_or(SearchCursorError::ResultNotRepresentable)?;
                Ok((
                    fallback_search
                        .preferred
                        .ok()
                        .map(FirstRouteCandidate::into_diagnostic_edges),
                    settled,
                ))
            }
            Some(FirstFallbackCandidate::Failed(_)) | None => Ok((None, settled)),
        },
    }
}

pub(crate) async fn missing_cursor_search(
    env: SearchEnv<'_, '_>,
    query: TargetQuery<'_>,
    options: FindOptions,
    limits: CursorLimits<'_>,
    caps: MissingCaps,
) -> Result<(Option<Vec<MissingReqEntry>>, usize), SearchCursorError> {
    let SearchEnv { graph, state, .. } = env;
    let (route_edges, mut forward_settled) =
        missing_route_for_relaxation(env, query, options, Relax::CarryWorn, limits).await?;
    if let Some(route_edges) = route_edges {
        let missing =
            missing_item_reqs_edges(&route_edges, graph, state, Relax::CarryWorn, caps).await?;
        return Ok((Some(missing), forward_settled));
    }
    for edge in graph.edges().chain(graph.teleports()) {
        work_unit().await;
        if state.quest_gates(edge) == Truth::Unknown {
            let (route_edges, settled) = missing_route_for_relaxation(
                env,
                query,
                options,
                Relax::CarryWornUnknownQuest,
                limits,
            )
            .await?;
            forward_settled = forward_settled
                .checked_add(settled)
                .ok_or(SearchCursorError::ResultNotRepresentable)?;
            let Some(route_edges) = route_edges else {
                return Ok((None, forward_settled));
            };
            let missing = missing_item_reqs_edges(
                &route_edges,
                graph,
                state,
                Relax::CarryWornUnknownQuest,
                caps,
            )
            .await?;
            return Ok(((!missing.is_empty()).then_some(missing), forward_settled));
        }
    }
    Ok((None, forward_settled))
}

/// The operate action a sequence row plans with, when the row is a sequence
/// crossing; `None` for plain crossings and rows without a sequence part.
fn sequence_action(graph: &TransportGraph, row: u32) -> Option<&OperateAction> {
    graph
        .sequence_parts(diagnostic_edge(graph, row)?)
        .map(|(action, ..)| action)
}
