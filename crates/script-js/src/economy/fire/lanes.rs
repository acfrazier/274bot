use super::fire_tiles;
use crate::economy::scene::Pages;
use script::production::fire;
pub use script::production::fire::{BurnLaneCandidate, LaneQuery, Plot, BURN_DIRS};
use serde_json::{json, Value};

pub fn find_burn_lane(
    pages: &dyn Pages,
    query: &LaneQuery<'_>,
) -> Result<Option<BurnLaneCandidate>, &'static str> {
    fire::find_burn_lane(pages.reach_bits(), || fire_tiles(pages), query)
}

/// `dispatch("next-tile")`: the lane as the shim's tagged answer.
pub(super) fn next_tile(pages: &dyn Pages, query: &LaneQuery<'_>) -> Value {
    match find_burn_lane(pages, query) {
        Err(reason) => json!({ "kind": "notImpl", "reason": reason }),
        Ok(None) => json!({ "kind": "none" }),
        Ok(Some(lane)) => json!({
            "kind": "tile",
            "x": lane.start.x,
            "z": lane.start.z,
            "level": lane.start.level,
            "run": lane.run,
            "dir": { "dx": lane.direction.0, "dz": lane.direction.1 },
        }),
    }
}
