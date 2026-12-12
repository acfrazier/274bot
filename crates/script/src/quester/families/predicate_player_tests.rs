//! Current Prayer points before and after an altar recharge.

use super::PrayerPointsAtLeast;
use api::selected::Truth;
use api::snapshot::StatView;

#[test]
fn prayer_points_at_least_tracks_drain_and_recharge() {
    let threshold = PrayerPointsAtLeast { level: 40 };
    let mut stats = [StatView {
        index: 5,
        name: "Prayer".into(),
        effective: 5,
        base: 40,
        xp: 0,
        used: true,
    }];
    assert_eq!(threshold.check(&stats), Truth::False);
    stats[0].effective = 40;
    assert_eq!(threshold.check(&stats), Truth::True);
}
