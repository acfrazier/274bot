//! Quest-gate diagnosis over a finished route: which unknown gates a route
//! leaves unresolved, and which gates the route can actually act on.
use crate::router::compact::{CompactRoute, CompactRouteLeg};
use crate::router::edge_relax::Relax;
use crate::router::entry_points::crossing_id;
use crate::router::first_pass::first_cursor_search;
use crate::router::outcome::SearchCursorError;
use crate::router::search_options::{
    CursorLimits, FindOptions, FirstLimits, GateRelaxation, SearchEnv, TargetQuery,
};
use crate::router::sync::work_unit;
use crate::router::target_costs::FIRST_TARGET_BUDGET;
use crate::transport::{EdgeFacts, TransportGraph};
use crate::world_state::WorldState;
use api_read::prereq_steps::ActionableGate;
use api_read::selected::{QuestGate, Truth};
use api_read::snapshot::WorldTile;

pub(crate) async fn unresolved_quest_cursor_search(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    options: FindOptions,
    limits: CursorLimits<'_>,
    max_quest_gates: usize,
) -> Result<(Option<Box<[QuestGate]>>, usize), SearchCursorError> {
    let SearchEnv { graph, state, .. } = env;
    let (selected, forward_settled) =
        select_unresolved_route(env, from, targets, options, limits).await?;
    let Some(route) = selected else {
        return Ok((None, forward_settled));
    };
    let unresolved = collect_unresolved_gates(graph, state, &route, max_quest_gates).await?;
    Ok((
        (!unresolved.is_empty()).then(|| unresolved.into_boxed_slice()),
        forward_settled,
    ))
}

/// Try the unknown-gate relaxations in order and keep the first route that
/// completes, accumulating the settled count of every attempt.
async fn select_unresolved_route(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    options: FindOptions,
    limits: CursorLimits<'_>,
) -> Result<(Option<CompactRoute>, usize), SearchCursorError> {
    let CursorLimits { budget, progress } = limits;
    let mut forward_settled = 0usize;
    let mut selected = None;
    for relax in [Relax::UnknownQuest, Relax::CarryWornUnknownQuest] {
        let search = first_cursor_search(
            env,
            TargetQuery {
                from,
                targets,
                fallback: &[],
            },
            options,
            relax,
            FirstLimits {
                budget: FIRST_TARGET_BUDGET.min(budget),
                reachable_budget: budget,
                progress,
            },
        )
        .await?;
        forward_settled = forward_settled
            .checked_add(search.settled())
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        let (preferred, _) = search.into_routes();
        if let Ok(route) = preferred {
            selected = Some(route);
            break;
        }
    }
    Ok((selected, forward_settled))
}

/// Collect the distinct quest gates the route leaves unresolved, in route
/// order, up to the reservation bound.
async fn collect_unresolved_gates(
    graph: &TransportGraph,
    state: &WorldState,
    route: &CompactRoute,
    max_quest_gates: usize,
) -> Result<Vec<QuestGate>, SearchCursorError> {
    let mut unresolved = Vec::new();
    unresolved
        .try_reserve_exact(max_quest_gates)
        .map_err(|_| SearchCursorError::Allocation)?;
    for leg in route.cursor(graph) {
        work_unit().await;
        let CompactRouteLeg::Transport(step) = leg else {
            continue;
        };
        let Some(edge) = step.source() else {
            continue;
        };
        let gates = edge.quest_gates();
        if gates.is_empty() {
            continue;
        }
        let evidence = state.quest_evidence.as_ref();
        for gate in gates {
            work_unit().await;
            let truth = evidence.map_or(Truth::Unknown, |evidence| evidence.test(gate));
            if truth != Truth::Unknown {
                continue;
            }
            let mut duplicate = false;
            for previous in &unresolved {
                work_unit().await;
                if previous == gate {
                    duplicate = true;
                    break;
                }
            }
            if !duplicate {
                if unresolved.len() == max_quest_gates {
                    return Err(SearchCursorError::ResultNotRepresentable);
                }
                unresolved.push(gate.clone());
            }
        }
    }
    Ok(unresolved)
}

/// Search the route that can act on quest gates, then report the gates the
/// route can actually act on under the supplied relaxation.
pub(crate) async fn actionable_quest_cursor_search(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    options: FindOptions,
    limits: CursorLimits<'_>,
    reservation: ActionableReservation,
) -> Result<(Option<Box<[ActionableGate]>>, usize), SearchCursorError> {
    let SearchEnv { graph, state, .. } = env;
    let CursorLimits { budget, progress } = limits;
    let ActionableReservation {
        max_quest_gates,
        relaxation,
    } = reservation;
    let search = first_cursor_search(
        env,
        TargetQuery {
            from,
            targets,
            fallback: &[],
        },
        options,
        Relax::ActionableQuest(relaxation),
        FirstLimits {
            budget: FIRST_TARGET_BUDGET.min(budget),
            reachable_budget: budget,
            progress,
        },
    )
    .await?;
    let forward_settled = search.settled();
    let (preferred, _) = search.into_routes();
    let Ok(route) = preferred else {
        return Ok((None, forward_settled));
    };
    let actionable =
        collect_actionable_gates(graph, state, &route, max_quest_gates, relaxation).await?;
    Ok((
        (!actionable.is_empty()).then(|| actionable.into_boxed_slice()),
        forward_settled,
    ))
}

/// The reservation-driven bounds of one actionable-gate diagnosis: how many
/// gates may be reported, and which relaxation reads them.
pub(crate) struct ActionableReservation {
    pub(crate) max_quest_gates: usize,
    pub(crate) relaxation: GateRelaxation,
}

/// Collect the quest gates the route can act on, in route order, up to the
/// reservation bound.
async fn collect_actionable_gates(
    graph: &TransportGraph,
    state: &WorldState,
    route: &CompactRoute,
    max_quest_gates: usize,
    relaxation: GateRelaxation,
) -> Result<Vec<ActionableGate>, SearchCursorError> {
    let mut actionable = Vec::new();
    actionable
        .try_reserve_exact(max_quest_gates)
        .map_err(|_| SearchCursorError::Allocation)?;
    for (leg_index, leg) in route.cursor(graph).enumerate() {
        work_unit().await;
        let CompactRouteLeg::Transport(step) = leg else {
            continue;
        };
        let Some(edge) = step.source() else {
            continue;
        };
        let gates = edge.quest_gates();
        if gates.is_empty() {
            continue;
        }
        let evidence = state.quest_evidence.as_ref();
        for gate in gates {
            work_unit().await;
            let truth = evidence.map_or(Truth::Unknown, |evidence| evidence.test(gate));
            if truth == Truth::True
                || (relaxation == GateRelaxation::UnknownOnly && truth == Truth::False)
                || !state.gate_actionable(gate)
            {
                continue;
            }
            let leg =
                u16::try_from(leg_index).map_err(|_| SearchCursorError::ResultNotRepresentable)?;
            let crossing = crossing_id(edge).ok_or(SearchCursorError::ResultNotRepresentable)?;
            if actionable.len() == max_quest_gates {
                return Err(SearchCursorError::ResultNotRepresentable);
            }
            actionable.push(ActionableGate {
                gate: gate.clone(),
                truth,
                leg,
                crossing,
            });
        }
    }
    Ok(actionable)
}
