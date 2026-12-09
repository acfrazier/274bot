//! The refusal a zone-walled search reports: the zones that blocked it,
//! never a survivability search that never ran (Bug A).
use nav_planner::world::NavWorld;
use nav_planner::zones::ZoneKey;
use script::combat::risk::RiskInput;

use super::{search_refusal, Admission, WalkRefusal};
use crate::DangerLevel;

/// The 2×1 all-open synthetic world of the v10 pack fixture: enough
/// geometry for `from_parts`, and no content — the zone-walled refusal
/// below never reads the world.
fn tiny_world() -> NavWorld {
    let origin = api::snapshot::WorldTile {
        x: 3200,
        z: 3200,
        level: 0,
    };
    let (walk, blocked) = nav_planner::collision::pack_walk(&[0; 8]);
    NavWorld::from_parts(
        nav_planner::collision::WorldCollision {
            origin,
            width: 2,
            height: 1,
            walk,
            blocked,
            flags: None,
        },
        Default::default(),
        Vec::new(),
    )
}

/// The strict `Never` decision a walk with no explicit crossing runs under.
fn never_admission() -> Admission {
    Admission::manual(
        DangerLevel::Never.decide(Default::default(), Default::default(), false),
        RiskInput::default(),
        1,
    )
}

/// A `Never` search that zones walled refuses with its own variant, so no
/// reader can mistake it for a survivability search that ran zero searches.
#[test]
fn walled_search_refuses_with_danger_zones_blocked() {
    assert_eq!(
        search_refusal(
            &crate::RouteOutcome::NoPath,
            None,
            &tiny_world(),
            &never_admission(),
            &None,
            &[ZoneKey::Zone(0)],
        ),
        Some(WalkRefusal::DangerZonesBlocked)
    );
}

/// A failed search no zone witnessed keeps no refusal, so the walk's own
/// fare and zone diagnosis still decide what the operator sees.
#[test]
fn unwalled_search_keeps_no_refusal() {
    assert_eq!(
        search_refusal(
            &crate::RouteOutcome::NoPath,
            None,
            &tiny_world(),
            &never_admission(),
            &None,
            &[],
        ),
        None
    );
}
