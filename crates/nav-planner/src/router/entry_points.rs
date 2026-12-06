//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::Route;
use super::edge_relax::Relax;
use super::find::find_with;
use super::kernel::find_bounded_impl;
use super::route_errors::RouteError;
use super::route_errors::NODE_BUDGET;
use super::search_options::AvoidRect;
use super::search_options::CostModel;
use super::search_options::FindOptions;
use super::search_options::KernelPolicy;
use super::search_options::SearchEnv;
use super::*;

pub(crate) fn crossing_id<'a>(edge: impl EdgeFacts<'a>) -> Option<CrossingId> {
    edge.crossing_id()
}

/// [`find`] with an explicit per-search cost model (the run-vs-walk rate).
pub fn find_with_model(
    collision: &WorldCollision,
    graph: &TransportGraph,
    from: WorldTile,
    to: WorldTile,
    model: CostModel,
) -> Result<Route, RouteError> {
    find_bounded_impl(
        SearchEnv {
            collision,
            graph,
            state: &WorldState::empty(),
            avoid: &[],
        },
        from,
        to,
        KernelPolicy {
            model,
            budget: NODE_BUDGET,
            use_teleports: false,
            allow_wilderness: false,
            essence: None,
            relax: Relax::Strict,
        },
        ZoneExempt::NONE,
    )
}

/// [`find`] with the any-tile teleport layer unioned in: every edge in
/// `graph.teleports` is usable from **any** node at cost `edge.ticks`, so
/// a teleport can take the route across a wall, a level boundary, or half
/// the map. Requirements stay on the edges and are gated by `state` like
/// every other transport edge. Default [`find`]/[`find_with_model`] never
/// see teleports. Wilderness stays refused (`allow_wilderness` off).
pub fn find_allow_teleports(
    collision: &WorldCollision,
    graph: &TransportGraph,
    from: WorldTile,
    to: WorldTile,
    state: &WorldState,
) -> Result<Route, RouteError> {
    find_with(
        collision,
        graph,
        from,
        to,
        FindOptions {
            allow_teleports: true,
            allow_wilderness: false,
            allow_bank_fetch: false,
            ..FindOptions::default()
        },
        state,
    )
}

/// [`find_allow_teleports`] with an explicit per-search cost model.
pub fn find_allow_teleports_with_model(
    collision: &WorldCollision,
    graph: &TransportGraph,
    from: WorldTile,
    to: WorldTile,
    model: CostModel,
    state: &WorldState,
) -> Result<Route, RouteError> {
    find_bounded_impl(
        SearchEnv {
            collision,
            graph,
            state,
            avoid: &[],
        },
        from,
        to,
        KernelPolicy {
            model,
            budget: NODE_BUDGET,
            use_teleports: true,
            allow_wilderness: false,
            essence: None,
            relax: Relax::Strict,
        },
        ZoneExempt::NONE,
    )
}

/// True when `tile` sits in any avoidance rect.
pub(crate) fn tile_in_any_avoid(tile: WorldTile, avoid: &[AvoidRect]) -> bool {
    avoid.iter().any(|r| r.contains(tile))
}
