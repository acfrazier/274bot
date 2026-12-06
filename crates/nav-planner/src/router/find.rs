//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::Route;
use super::edge_relax::Relax;
use super::kernel::find_bounded_impl;
use super::route_errors::RouteError;
use super::route_errors::NODE_BUDGET;
use super::search_options::AvoidRect;
use super::search_options::CostModel;
use super::search_options::FindOptions;
use super::search_options::KernelPolicy;
use super::search_options::SearchEnv;
use super::*;

/// Dijkstra over `collision` walk steps (each costing the search's run
/// rate) and `graph` transport edges (each costing `edge.ticks`), all in
/// one heap minimizing total ticks. Walk steps are 8-directional and stay
/// on `from`'s level; transports may change level.
///
/// The origin may sit on a blocked tile (a loc-blocked tele landing); only
/// the tiles stepped *onto* are tested. Destinations are reached exactly:
/// a blocked destination is `NoPath` unless a transport lands on it.
/// Edges are gated by the fail-closed empty [`WorldState`] — an edge
/// whose requirements nothing proves is never relaxed. Callers that know
/// the player's facts use [`find_with`].
pub fn find(
    collision: &WorldCollision,
    graph: &TransportGraph,
    from: WorldTile,
    to: WorldTile,
) -> Result<Route, RouteError> {
    find_with(
        collision,
        graph,
        from,
        to,
        FindOptions::default(),
        &WorldState::empty(),
    )
}

/// [`find`] with explicit opt-ins ([`FindOptions::allow_teleports`],
/// [`FindOptions::allow_wilderness`], and [`FindOptions::allow_bank_fetch`])
/// and the gating [`WorldState`]: an edge is relaxed only when
/// every skill / quest / varp / worn gate is satisfied and every quest-stage
/// gate is `True`. Held item gates remain reusable; consumed requirements are
/// debited along the path (including returned charge variants), so later gates
/// see the remaining stacks. Resource labels are bounded and shared by balance;
/// ordinary walk expansions allocate no per-node inventory. Missing facts fail
/// closed — the flag alone
/// never fetches ([`find_missing_item_reqs`] is the session's diagnosis
/// arm, and the session itself lives in [`crate::bank_fetch`]); an
/// `Unknown` stage gate is named by [`find_unresolved_quest_gates`].
pub fn find_with(
    collision: &WorldCollision,
    graph: &TransportGraph,
    from: WorldTile,
    to: WorldTile,
    opts: FindOptions,
    state: &WorldState,
) -> Result<Route, RouteError> {
    find_with_avoid(collision, graph, from, to, opts, state, &[])
}

/// [`find_with`] with inspect-local avoidance rectangles. Walk steps never
/// enter a rect from outside; a start already inside any rect stays
/// searchable until the route leaves the union. Transport, any-tile
/// teleport, and essence-return landings follow the same outside-in rule;
/// takeoff `at` tiles are not independently filtered.
pub fn find_with_avoid(
    collision: &WorldCollision,
    graph: &TransportGraph,
    from: WorldTile,
    to: WorldTile,
    opts: FindOptions,
    state: &WorldState,
    avoid: &[AvoidRect],
) -> Result<Route, RouteError> {
    find_with_avoid_bounded(
        SearchEnv {
            collision,
            graph,
            state,
            avoid,
        },
        from,
        to,
        opts,
        NODE_BUDGET,
    )
}

/// [`find_with_avoid`] with an injectable node-expansion cap. Production
/// inspect uses [`find_with_avoid`] (the default [`NODE_BUDGET`]); tests
/// may pass a smaller bound to distinguish `BudgetExhausted` from `NoPath`.
pub fn find_with_avoid_bounded(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    to: WorldTile,
    opts: FindOptions,
    budget: usize,
) -> Result<Route, RouteError> {
    find_bounded_impl(
        env,
        from,
        to,
        KernelPolicy {
            model: CostModel::running(),
            budget,
            use_teleports: opts.allow_teleports,
            allow_wilderness: opts.allow_wilderness,
            essence: opts.essence.as_ref(),
            relax: Relax::Strict,
        },
        opts.zones,
    )
}
