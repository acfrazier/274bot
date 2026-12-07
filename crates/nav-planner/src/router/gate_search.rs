//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::Leg;
use super::edge_relax::Relax;
use super::entry_points::crossing_id;
use super::first_search::first_search;
use super::route_errors::NODE_BUDGET;
use super::search_options::FindOptions;
use super::search_options::GateRelaxation;
use super::search_options::SearchEnv;
use super::search_options::TargetQuery;
use super::*;

/// Diagnose a strict search that could not route through a quest-stage gate:
/// search again crossing every gate the state's evidence leaves `Unknown`,
/// keeping all other requirements strict, and return undecided gates on the
/// cheapest such route. The search never routes through an `Unknown` gate.
pub fn find_unresolved_quest_gates(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    opts: FindOptions,
) -> Option<Arc<[QuestGate]>> {
    let SearchEnv {
        collision,
        graph,
        state,
        avoid,
    } = env;
    let search = |relax| {
        first_search(
            SearchEnv {
                collision,
                graph,
                state,
                avoid,
            },
            TargetQuery {
                from,
                targets,
                fallback: &[],
            },
            opts,
            relax,
            NODE_BUDGET,
            NODE_BUDGET,
        )
        .into_route()
        .ok()
    };
    let route = search(Relax::UnknownQuest).or_else(|| search(Relax::CarryWornUnknownQuest))?;
    let mut unresolved: Vec<QuestGate> = Vec::new();
    let evidence = state.quest_evidence.as_ref();
    for leg in &route.legs {
        let Leg::Transport { edge } = leg else {
            continue;
        };
        let gates = edge.quest_gates();
        if gates.is_empty() {
            continue;
        }
        for gate in gates {
            let truth = evidence.map_or(Truth::Unknown, |evidence| evidence.test(gate));
            if truth == Truth::Unknown && !unresolved.contains(gate) {
                unresolved.push(gate.clone());
            }
        }
    }
    (!unresolved.is_empty()).then(|| unresolved.into())
}
/// Diagnose a strict `NoPath` by allowing only gates for which an API-owned
/// prerequisite window proves an establishment implication. Every snapshot
/// requirement remains strict, and this search is never used to route.
pub fn find_actionable_quest_gates(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    opts: FindOptions,
) -> Option<Arc<[ActionableGate]>> {
    let SearchEnv {
        collision,
        graph,
        state,
        avoid,
    } = env;
    let route = first_search(
        SearchEnv {
            collision,
            graph,
            state,
            avoid,
        },
        TargetQuery {
            from,
            targets,
            fallback: &[],
        },
        opts,
        Relax::ActionableQuest(GateRelaxation::EstablishableFalse),
        NODE_BUDGET,
        NODE_BUDGET,
    )
    .into_route()
    .ok()?;

    let mut actionable = Vec::new();
    let evidence = state.quest_evidence.as_ref();
    for (leg_index, leg) in route.legs.iter().enumerate() {
        let Leg::Transport { edge } = leg else {
            continue;
        };
        let gates = edge.quest_gates();
        if gates.is_empty() {
            continue;
        }
        for gate in gates {
            let truth = evidence.map_or(Truth::Unknown, |evidence| evidence.test(gate));
            if truth == Truth::True || !state.gate_actionable(gate) {
                continue;
            }
            let leg = u16::try_from(leg_index).ok()?;
            let crossing = crossing_id(edge)?;
            actionable.push(ActionableGate {
                gate: gate.clone(),
                truth,
                leg,
                crossing,
            });
        }
    }
    (!actionable.is_empty()).then(|| actionable.into())
}

/// Capture every API-establishable quest gate on the accepted route, in
/// original route-leg and canonical edge-gate order.
///
/// Unlike [`find_actionable_quest_gates`], this retains gates whose current
/// evidence is already `True`: a live refusal can contradict that evidence.
/// `None` means the route has no such gates or cannot be represented exactly.
pub fn route_establishable_quest_gates(
    route: RouteView<'_>,
    state: &WorldState,
) -> Option<Arc<[ActionableGate]>> {
    let windows = state.establishable.as_deref()?;
    let evidence = state.quest_evidence.as_ref();
    let mut result = Vec::new();
    for (leg_index, leg) in route.legs().enumerate() {
        let Some(transport) = leg.transport() else {
            continue;
        };
        let Some(gates) = transport.quest_gates() else {
            continue;
        };
        if !gates.iter().any(|gate| gate_established(windows, gate)) {
            continue;
        }
        let leg = u16::try_from(leg_index).ok()?;
        let crossing = transport.crossing_id()?;
        for gate in gates {
            if !gate_established(windows, gate) {
                continue;
            }
            result.push(ActionableGate {
                gate: gate.clone(),
                truth: evidence.map_or(Truth::Unknown, |evidence| evidence.test(gate)),
                leg,
                crossing,
            });
        }
    }
    (!result.is_empty()).then(|| result.into())
}

/// Whether one of the state's establishment windows proves this gate.
fn gate_established(windows: &[api_read::selected::StageWindow], gate: &QuestGate) -> bool {
    windows
        .iter()
        .any(|window| api_read::prereq_steps::proves(window, gate))
}
