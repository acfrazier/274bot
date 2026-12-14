//! A slot's script binds to its worker arm's slot key, so stray arms minted
//! before the spawn (opening a live bot used to mint one) never split the
//! script from the session gate its seat aligns to.

use std::sync::Arc;

use api::identity::SessionKey;

use super::{script_slot_bind_incarnation, script_slot_or_insert, ScriptWall};
use crate::SlotArm;

fn seat_held_logs(logs: &[String]) -> usize {
    logs.iter()
        .filter(|line| line.starts_with("seat held:"))
        .count()
}

#[test]
fn stray_arms_before_spawn_keep_the_script_on_its_arm_incarnation() {
    let wall = ScriptWall::default();
    let early = script_slot_or_insert(&wall, "alice");
    let _stray = [SlotArm::new(1, false), SlotArm::new(1, false)];
    let arm = SlotArm::new(1, false);

    let slot = script_slot_bind_incarnation(&wall, "alice", arm.slot_incarnation());

    assert!(Arc::ptr_eq(&early, &slot), "the helper's slot is rebound");
    let mut script = slot.lock().expect("slot lock");
    assert_eq!(script.slot_key_for_test(), Some(arm.slot()));
    script.align_seat_session(Some(SessionKey::first(arm.slot())));
    assert!(!script.seat_session_held_for_test());
    assert_eq!(seat_held_logs(&script.take_pending_logs()), 0);
}

#[test]
fn a_foreign_gate_session_holds_the_seat_and_says_so_once() {
    let wall = ScriptWall::default();
    let arm = SlotArm::new(1, false);
    let stray = SlotArm::new(1, false);
    let slot = script_slot_bind_incarnation(&wall, "bob", arm.slot_incarnation());
    let mut script = slot.lock().expect("slot lock");

    for _ in 0..3 {
        script.align_seat_session(Some(SessionKey::first(stray.slot())));
    }

    assert!(script.seat_session_held_for_test());
    let logs = script.take_pending_logs();
    let expected = format!(
        "seat held: gate slot {} != script slot {}",
        stray.slot_incarnation(),
        arm.slot_incarnation()
    );
    assert_eq!(seat_held_logs(&logs), 1, "{logs:?}");
    assert!(logs.contains(&expected), "{logs:?}");
}
