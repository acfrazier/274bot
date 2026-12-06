//! Split from the monolithic router; see [`super`] for the module docs.
use super::first_search::first_search;
use super::missing_diag::diagnostic_variant;
use super::missing_diag::missing_item_reqs_over;
use super::search_options::TargetQuery;
use super::sync::drive_to_completion;
use super::*;

/// A missing `item_req`/`worn_req` fact the BankBudget session must
/// supply before a strict [`find_with`] can route: an `item_req` stack
/// count the state cannot prove, or a `worn_req` list (any-of) with no
/// worn alternative. A missing `worn_all_req` is not fetchable and remains
/// strict in every diagnostic search. [`missing_item_reqs`] names only the
/// carryable facts; [`find`]/[`find_with`] never relax an edge.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MissingReq {
    /// The edge needs `count` of obj `id` carried (`item_req`).
    Carry { id: i32, count: i32 },
    /// The edge needs any one of `ids` worn (`worn_req` is any-of): the
    /// session fetches whichever alternative the player can obtain.
    WearAny { ids: Vec<i32> },
    /// The crossing needs any one of `ids`, carried or worn: content accepts
    /// the tool in the inventory or in the hand (the Legends jungle axe),
    /// and the pack holds a carried variant beside the worn-any one. Carry
    /// is not a separate row: no single id is needed, any one of `ids`
    /// meets it.
    CarryOrWearAny { ids: Vec<i32> },
}

/// Diagnose a strict [`find_with`] `NoPath`: run the same search with
/// only the `item_req`/`worn_req` gates ignored, and collect every such
/// fact on the relaxed route that `state` could not prove. `worn_all_req`
/// stays strict: an inventory or bank alternative cannot satisfy a
/// conjunctive equipment prerequisite. When that search fails too, a
/// crossing may need a fetched item *and* a quest-stage gate the evidence
/// leaves `Unknown`: the search runs once more also crossing `Unknown`
/// gates, and names only the carry/wear facts on that route
/// ([`find_unresolved_quest_gates`] names its gates), so neither diagnosis
/// hides behind the other's gate. Returns `None` when no relaxed search
/// routes, or the one that does needs no item — a skill/quest/varp gate, a
/// `False` stage gate or a plain hole in the graph blocks, or only a journal
/// read can help, and no fetch-and-wear session can. This is the BankBudget
/// session's diagnosis arm ([`crate::bank_fetch::plan_bank_fetch`]);
/// [`find`] and [`find_with`] themselves never ignore an item gate — missing
/// facts still fail closed. The relaxed search carries the backward
/// [`ReverseProof`], so an unreachable diagnosis target (a solid tile no
/// transport lands on, a sealed pocket) costs about its own backward region
/// instead of a relaxed flood of everything reachable from `from`.
pub fn find_missing_item_reqs(
    collision: &WorldCollision,
    graph: &TransportGraph,
    from: WorldTile,
    to: WorldTile,
    opts: FindOptions,
    state: &WorldState,
) -> Option<Vec<MissingReq>> {
    find_missing_item_reqs_with_avoid(collision, graph, from, to, opts, state, &[])
}

/// [`find_missing_item_reqs`] with the same avoidance semantics as
/// [`find_with_avoid`].
pub fn find_missing_item_reqs_with_avoid(
    collision: &WorldCollision,
    graph: &TransportGraph,
    from: WorldTile,
    to: WorldTile,
    opts: FindOptions,
    state: &WorldState,
    avoid: &[AvoidRect],
) -> Option<Vec<MissingReq>> {
    find_missing_item_reqs_with_avoid_bounded(MissingReqsBounded {
        env: SearchEnv {
            collision,
            graph,
            state,
            avoid,
        },
        from,
        to,
        opts,
        budget: NODE_BUDGET,
    })
}

/// The bounded diagnostic search's inputs.
pub struct MissingReqsBounded<'a> {
    /// The search world: collision, graph, state and avoidance rects.
    pub env: SearchEnv<'a, 'a>,
    /// The tile the search starts from.
    pub from: WorldTile,
    /// The tile the search aims at.
    pub to: WorldTile,
    /// The caller's find options.
    pub opts: FindOptions,
    /// The node-expansion cap both passes share.
    pub budget: usize,
}

/// [`find_missing_item_reqs_with_avoid`] with an injectable node-expansion
/// cap. Production inspect uses the default-budget form.
pub fn find_missing_item_reqs_with_avoid_bounded(
    search: MissingReqsBounded<'_>,
) -> Option<Vec<MissingReq>> {
    let MissingReqsBounded {
        env,
        from,
        to,
        opts,
        budget,
    } = search;
    let SearchEnv { graph, state, .. } = env;
    let search = |relax| {
        first_search(
            env,
            TargetQuery {
                from,
                targets: std::slice::from_ref(&to),
                fallback: &[],
            },
            opts,
            relax,
            budget,
            budget,
        )
        .into_route()
        .ok()
    };
    if let Some(route) = search(Relax::CarryWorn) {
        return Some(missing_item_reqs_relaxed(
            &route,
            graph,
            state,
            Relax::CarryWorn,
        ));
    }
    // Only an `Unknown` stage gate can make the combined search differ.
    if !graph
        .edges()
        .chain(graph.teleports())
        .any(|edge| state.quest_gates(edge) == Truth::Unknown)
    {
        return None;
    }
    let route = search(Relax::CarryWornUnknownQuest)?;
    let missing = missing_item_reqs_relaxed(&route, graph, state, Relax::CarryWornUnknownQuest);
    (!missing.is_empty()).then_some(missing)
}

/// [`find_missing_item_reqs_with_avoid`] over a first-goal set, as
/// [`find_first_with_fallback_avoid`] searches it: one relaxed search over
/// the preferred `targets` with the `fallback` set, plus one over the
/// fallback alone only when the shared search leaves it
/// [`FallbackRoute::Undecided`]. The diagnosis is the chosen route's: the
/// cheapest preferred goal's when one routes relaxed, else the fallback
/// set's. Each relaxed search keeps the strict first-goal budget policy:
/// an unreachable proof stops it early, while a reachable goal or abandoned
/// proof permits the full caller budget. A goal set costs what its strict
/// search may, never one diagnosis per goal. The `Unknown` stage-gate retry
/// and the `None` cases are [`find_missing_item_reqs`]'s.
pub fn find_first_missing_item_reqs_with_avoid(
    collision: &WorldCollision,
    graph: &TransportGraph,
    from: WorldTile,
    (targets, fallback): (&[WorldTile], &[WorldTile]),
    opts: FindOptions,
    state: &WorldState,
    avoid: &[AvoidRect],
) -> Option<Vec<MissingReq>> {
    let stage = MissingSearchStage {
        collision,
        graph,
        state,
        avoid,
        from,
        opts,
    };
    let search = |relax: Relax| -> Option<Route> {
        match first_missing_routes(stage, targets, fallback, relax) {
            (Ok(route), _) | (Err(_), Some(FallbackRoute::Routed(route))) => Some(route),
            (Err(_), Some(FallbackRoute::Undecided)) => {
                first_missing_routes(stage, fallback, &[], relax).0.ok()
            }
            (Err(_), Some(FallbackRoute::Failed(_)) | None) => None,
        }
    };
    if let Some(route) = search(Relax::CarryWorn) {
        return Some(missing_item_reqs_relaxed(
            &route,
            graph,
            state,
            Relax::CarryWorn,
        ));
    }
    if !graph
        .edges()
        .chain(graph.teleports())
        .any(|edge| state.quest_gates(edge) == Truth::Unknown)
    {
        return None;
    }
    let route = search(Relax::CarryWornUnknownQuest)?;
    let missing = missing_item_reqs_relaxed(&route, graph, state, Relax::CarryWornUnknownQuest);
    (!missing.is_empty()).then_some(missing)
}

/// Initial carry supply needed by the whole route, and missing worn gates.
/// Consumed counts accumulate; credits from charge downgrades reduce later
/// demand. A held gate needs its stack intact at the point where it is used.
/// If anything is missing, carry targets include already held gates so the
/// bank planner can reserve a carried copy when choosing a worn alternative.
/// Counts are total initial supply; BankBudget withdraws only the shortage.
pub fn missing_item_reqs(route: &Route, state: &WorldState) -> Vec<MissingReq> {
    missing_item_reqs_over(
        route_transport_edges_rev(route).map(|edge| (EdgeFactsRef::Owned(edge), false)),
        state,
    )
}

pub(crate) fn route_transport_edges_rev(route: &Route) -> impl Iterator<Item = &TransportEdge> {
    route.legs.iter().rev().filter_map(|leg| match leg {
        Leg::Transport { edge } => Some(&**edge),
        Leg::Walk { .. } | Leg::Operate { .. } => None,
    })
}

/// [`missing_item_reqs`] for a route found under `relax`: each crossing is
/// reported through the variant of it that needs the fewest facts the state
/// lacks ([`diagnostic_variant`]), not whichever variant the relaxed search
/// happened to meet first.
pub(crate) fn missing_item_reqs_relaxed(
    route: &Route,
    graph: &TransportGraph,
    state: &WorldState,
    relax: Relax,
) -> Vec<MissingReq> {
    missing_item_reqs_over(
        route
            .legs
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(index, leg)| {
                let Leg::Transport { edge } = leg else {
                    return None;
                };
                let actions = preceding_operate_actions(route, index);
                let edge = EdgeFactsRef::Owned(edge);
                let variant =
                    drive_to_completion(diagnostic_variant(graph, state, relax, edge, actions));
                Some(match variant {
                    Some(variant) => (
                        graph
                            .edge(variant.index)
                            .map(EdgeFactsRef::Compact)
                            .unwrap_or(edge),
                        variant.carried_too,
                    ),
                    None => (edge, false),
                })
            }),
        state,
    )
}

/// The fixed context both stages of a missing-requirement search share.
#[derive(Clone, Copy)]
struct MissingSearchStage<'a> {
    collision: &'a WorldCollision,
    graph: &'a TransportGraph,
    state: &'a WorldState,
    avoid: &'a [AvoidRect],
    from: WorldTile,
    opts: FindOptions,
}

/// One strict first-route attempt for a missing-requirement search stage.
fn first_missing_routes(
    stage: MissingSearchStage<'_>,
    targets: &[WorldTile],
    fallback: &[WorldTile],
    relax: Relax,
) -> (Result<Route, RouteError>, Option<FallbackRoute>) {
    first_search(
        SearchEnv {
            collision: stage.collision,
            graph: stage.graph,
            state: stage.state,
            avoid: stage.avoid,
        },
        TargetQuery {
            from: stage.from,
            targets,
            fallback,
        },
        stage.opts,
        relax,
        FIRST_TARGET_BUDGET,
        NODE_BUDGET,
    )
    .into_routes()
}

/// The operate actions preceding a route leg, latest first.
fn preceding_operate_actions(
    route: &Route,
    index: usize,
) -> impl Iterator<Item = Option<&OperateAction>> + Clone + '_ {
    route.legs[..index].iter().rev().map(|leg| match leg {
        Leg::Operate { action } => Some(action.as_ref()),
        _ => None,
    })
}
