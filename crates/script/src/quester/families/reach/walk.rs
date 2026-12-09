use crate::native::WalkRequest;
use api::quest_progress::EvidenceStamp;
use api::WorldTile;

/// Build a walk request; `None` preserves tile-anchor arrival, while
/// `Some(loc_id)` explicitly opts into that loc's footprint arrival rule.
pub fn walk_request(
    tile: WorldTile,
    radius: u16,
    loc_id: Option<i32>,
    required_after: EvidenceStamp,
) -> WalkRequest {
    WalkRequest {
        dialogue_prefer: None,
        target: tile,
        candidate_goals: None,
        loc_id,
        radius,
        arrival: nav_planner::contract::ArrivalKind::Reach,
        options: crate::native::WalkOptions {
            allow_bank_fetch: crate::native::WalkBit::Allow,
            ..crate::native::WalkOptions::default()
        },
        required_after,
        evidence: None,
        cross: Vec::new().into_boxed_slice(),
        avoid: Box::new([]),
        protect: false,
        food_guard: true,
        cure_guard: false,
        allow: crate::native::WalkAllow {
            food: true,
            ..Default::default()
        },
    }
}
