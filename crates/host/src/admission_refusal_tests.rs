//! The refusal a search outcome carries: an incomplete search reports its
//! settled budget, and a search that found no route keeps no refusal — the
//! caller's zone and fare diagnosis names the cause, never a survivability
//! claim over a search that never ran (Bug A).
use nav_planner::world::NavWorld;
use script::combat::risk::RiskInput;

use super::{search_refusal, Admission, WalkRefusal};
use crate::walk_plan::RouteSearchResultKind;
use crate::DangerLevel;

/// The 2×1 all-open synthetic world of the v10 pack fixture: enough
/// geometry for `from_parts`, and no content — the no-route refusal below
/// never reads the world.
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
        DangerLevel::Never.decide(
            Default::default(),
            Default::default(),
            nav_planner::zones::ZoneExempt::NONE,
        ),
        RiskInput::default(),
        1,
    )
}

/// A search that found no route keeps no refusal, so no reader can mistake
/// the walk for a survivability search that ran zero searches: the zones
/// that walled it (or the fare a detour needs) are the caller's report.
#[test]
fn no_path_search_keeps_no_refusal() {
    assert_eq!(
        search_refusal(
            &crate::RouteOutcome::NoPath,
            None,
            &tiny_world(),
            &never_admission(),
            &None,
        ),
        None
    );
}

/// A search that stopped on its budget still reports the settled count.
#[test]
fn budget_exhausted_search_reports_its_settled_budget() {
    assert_eq!(
        search_refusal(
            &crate::RouteOutcome::IncompleteSearch {
                search_result: RouteSearchResultKind::BudgetExhausted { settled: Some(5) },
            },
            None,
            &tiny_world(),
            &never_admission(),
            &None,
        ),
        Some(WalkRefusal::SearchIncomplete {
            nodes_settled: Some(5)
        })
    );
}
