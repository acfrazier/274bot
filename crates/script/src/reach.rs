//! Native reach/door loop extracted from isolate `reach_entity` / `reach`.
//! Closed barriers open once; already-open passages use the shared native walk.

use api::WorldTile;
use std::time::Duration;

pub(crate) mod approach;
mod args;
mod chat;
mod choice;
mod chooser;
mod door;
mod ground;
mod hold;
mod machine;
pub(crate) mod use_on_action;
mod walk;

pub use args::{ReachArgs, ReachKind};
pub use chat::last_chat_seq;
pub(crate) use chat::saw_cant_reach;
pub(crate) use chat::saw_game_message;
pub use choice::{loc_area, target_available, AvailabilityQuery};
pub(crate) use chooser::npc_distance;
pub use chooser::{
    choose_loc, choose_npc, choose_npc_matching, choose_npc_sticky, Area, Avoid, AvoidKey,
    LocQuery, Pick, AVOID_TICKS, RETARGET_LIMIT, RETARGET_STEPS,
};
pub use ground::{
    choose_ground, ground_area, ground_zone_live, GroundArea, GroundChoice, GroundIds, GroundTake,
};
pub use machine::Reach;
pub(crate) use use_on_action::UseOnAction;
pub use walk::walk_request;

pub const DOOR_ATTEMPTS: u32 = 8;
pub const PROBE_RADIUS: i32 = 10;
pub const DOOR_WAIT_MS: u64 = 5_000;
pub const CANT_REACH: &str = "i can't reach that";

pub use crate::reach_rules::APPROACH_RANGE;
pub use api::game_data::ApproachMode;

fn chebyshev(a: WorldTile, b: WorldTile) -> i32 {
    if a.level != b.level {
        return i32::MAX;
    }
    (a.x - b.x).abs().max((a.z - b.z).abs())
}

pub fn within(here: WorldTile, dest: WorldTile, radius: i32) -> bool {
    chebyshev(here, dest) <= radius
}

pub fn duration_ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}
