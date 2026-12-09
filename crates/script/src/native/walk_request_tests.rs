//! The honesty contract of a danger-zone refusal: it never claims a
//! survivability search ran, and a search refusal never claims zones.
use super::*;

/// The zone-walled refusal reports its own cause; it never reads as a
/// survivability search that found nothing.
#[test]
fn danger_zones_blocked_never_claims_a_search() {
    let text = WalkRefusal::DangerZonesBlocked.to_string();
    assert_eq!(text, "no route without crossing a danger zone");
    assert!(
        !text.contains("search") && !text.contains("bounds"),
        "the zone refusal must not read like a bound search: {text}"
    );
}

/// A refusal from a real survivability search keeps its attempt count and
/// bounds claim; the zone refusal never borrows them.
#[test]
fn no_route_within_bounds_keeps_its_own_report() {
    assert_eq!(
        WalkRefusal::NoRouteWithinBounds {
            tried: 0,
            last: None
        }
        .to_string(),
        "no route within bounds after 0 search attempts"
    );
}

/// A denial without detail falls back to the refusal's own text, so the
/// zone refusal names its cause wherever it is formatted.
#[test]
fn denial_without_detail_shows_the_zone_cause() {
    let denial = WalkDenial {
        reason: WalkRefusal::DangerZonesBlocked,
        detail: None,
    };
    assert_eq!(
        denial.to_string(),
        "no route without crossing a danger zone"
    );
}
