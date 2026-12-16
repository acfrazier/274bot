use super::*;
use api::snapshot::GameSnapshot;

/// Gating facts for a native walk: reuse the arm's observe-time [`WorldState`]
/// when it exists, and rebuild from the snapshot only when the arm is `None`.
/// That rebuild lets posted skills open a skill-gated door (Fishing Guild 68)
/// instead of routing on the fail-closed empty state.
pub(crate) fn route_world_state(
    snapshot: &GameSnapshot,
    armed: Option<Arc<WorldState>>,
) -> Arc<WorldState> {
    armed.unwrap_or_else(|| Arc::new(WorldState::from_snapshot(snapshot)))
}

/// Attach the loc-state observations of the snapshot to a route state.
/// Worlds without state variables keep the existing state and allocation.
pub(crate) fn observe_route_world_state(
    world: &Arc<NavWorld>,
    snapshot: &GameSnapshot,
    state: Option<Arc<WorldState>>,
) -> Option<Arc<WorldState>> {
    if !world.graph.has_state_vars() {
        return state;
    }
    let base = match state {
        Some(state) => Arc::try_unwrap(state).unwrap_or_else(|shared| (*shared).clone()),
        None => WorldState::empty(),
    };
    Some(Arc::new(snapshot_route_state(world, base, snapshot)))
}

/// The state of one snapshot-backed route request: `base` with the completed
/// loc observations of `snapshot` attached under the lease of `world`, the
/// pack the request routes on (§5.4). When no lease can be minted no
/// observation is attached, so every `state_is` row stays Unknown.
pub(crate) fn snapshot_route_state(
    world: &Arc<NavWorld>,
    base: WorldState,
    snapshot: &GameSnapshot,
) -> WorldState {
    match nav_planner::producer::lease(world) {
        Ok(lease) => base.with_loc_state(&lease, snapshot),
        Err(_) => WorldState {
            loc_state: None,
            ..base
        },
    }
}
