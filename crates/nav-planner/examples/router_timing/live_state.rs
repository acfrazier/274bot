//! Shared live-member account state for the route parity and perf corpus
//! examples.
use nav_planner::world_state::WorldState;

pub fn live_state() -> WorldState {
    let mut live = WorldState::empty();
    live.map_members = true;
    live.combat_level = Some(50);
    live.inv.insert(995, 60);
    live
}
