use crate::settle::{EvidenceRef, Outcome, Settle, SettleOptionsRef};
use crate::snapshot::{GameSnapshot, ReadContext};

fn seeded(tick: u32) -> GameSnapshot {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_attached(true);
    snapshot.seed_tick(tick);
    snapshot
}

#[test]
fn borrowed_arms_match_in_order_before_expiry() {
    let before = seeded(10);
    let second = |now: &ReadContext<'_>, _before: &ReadContext<'_>| now.tick() >= 12;
    let first = |now: &ReadContext<'_>, _before: &ReadContext<'_>| now.tick() >= 11;
    let arms: [(&str, EvidenceRef<'_>); 2] = [("first", &first), ("second", &second)];
    let mut settle = Settle::new_ref(
        SettleOptionsRef {
            arms: &arms,
            budget_ticks: 5,
            budget_ms: Some(60_000),
        },
        ReadContext::new(&before),
    );
    let at10 = seeded(10);
    assert!(settle.poll(ReadContext::new(&at10)).is_none());
    let at11 = seeded(11);
    match settle.poll(ReadContext::new(&at11)) {
        Some(Outcome::Matched { arm, tick, .. }) => {
            assert_eq!(arm, "first");
            assert_eq!(tick, 11);
        }
        Some(_) => panic!("expected first arm"),
        None => panic!("expected first arm, got None"),
    }
}

#[test]
fn borrowed_arms_expire_past_budget() {
    let before = seeded(10);
    let never = |_now: &ReadContext<'_>, _before: &ReadContext<'_>| false;
    let arms: [(&str, EvidenceRef<'_>); 1] = [("never", &never)];
    let mut settle = Settle::new_ref(
        SettleOptionsRef {
            arms: &arms,
            budget_ticks: 3,
            budget_ms: Some(60_000),
        },
        ReadContext::new(&before),
    );
    let at12 = seeded(12);
    assert!(settle.poll(ReadContext::new(&at12)).is_none());
    let at13 = seeded(13);
    assert!(matches!(
        settle.poll(ReadContext::new(&at13)),
        Some(Outcome::Expired { tick: 13, .. })
    ));
}

#[test]
fn borrowed_arms_expire_when_disconnected() {
    let before = seeded(10);
    let never = |_now: &ReadContext<'_>, _before: &ReadContext<'_>| false;
    let arms: [(&str, EvidenceRef<'_>); 1] = [("never", &never)];
    let mut settle = Settle::new_ref(
        SettleOptionsRef {
            arms: &arms,
            budget_ticks: u32::MAX,
            budget_ms: None,
        },
        ReadContext::new(&before),
    );
    let mut now = seeded(11);
    now.seed_attached(false);
    assert!(matches!(
        settle.poll(ReadContext::new(&now)),
        Some(Outcome::Expired { .. })
    ));
}
