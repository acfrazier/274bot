use super::*;

#[test]
fn only_a_running_slot_that_is_not_held_is_active() {
    use MemberState::{Absent, Active, Suspended};
    let cases = [
        (RunState::Running, false, Active),
        (RunState::Running, true, Suspended),
        (RunState::Paused, false, Suspended),
        (RunState::Starting, false, Suspended),
        (RunState::Idle, false, Absent),
        (RunState::Stopping, false, Absent),
        (RunState::Error, true, Absent),
    ];
    for (run, held, expected) in cases {
        assert_eq!(member_state(run, held), expected, "{run:?} held={held}");
    }
}

fn join(roster: &[&str]) -> QueuedInteract {
    QueuedInteract {
        req: InteractReq::Team(TeamOp::Join {
            roster: roster.iter().map(|name| (*name).to_owned()).collect(),
        }),
        observed_walk_outcome_seq: 0,
    }
}

#[test]
fn a_solo_slot_never_reaches_the_hub_and_a_joined_one_follows_its_run() {
    let hub = TeamHub::default();
    let arm = SlotArm::new(1, false);
    let mut rows = Vec::new();
    sync(
        &hub,
        &arm,
        "Alice",
        Some(RunState::Running),
        false,
        &mut rows,
    );
    assert_eq!(hub.team_count(), 0);
    assert!(snapshot(Some(&hub), Some(&arm), "Alice").is_none());

    rows.push(join(&["alice", "BOB"]));
    sync(
        &hub,
        &arm,
        "Alice",
        Some(RunState::Running),
        false,
        &mut rows,
    );
    assert!(rows.is_empty(), "team rows never reach game dispatch");
    let view = snapshot(Some(&hub), Some(&arm), "Alice").expect("joined");
    assert_eq!((view.role, view.leader), (1, Some(1)));

    sync(
        &hub,
        &arm,
        "Alice",
        Some(RunState::Running),
        true,
        &mut rows,
    );
    assert_eq!(
        snapshot(Some(&hub), Some(&arm), "Alice").unwrap().leader,
        None
    );
    sync(
        &hub,
        &arm,
        "Alice",
        Some(RunState::Running),
        false,
        &mut rows,
    );
    assert_eq!(
        snapshot(Some(&hub), Some(&arm), "Alice").unwrap().leader,
        Some(1)
    );

    sync(&hub, &arm, "Alice", Some(RunState::Error), false, &mut rows);
    assert_eq!(
        hub.team_count(),
        0,
        "a failed run leaves and frees the team"
    );
    assert!(!arm.team_tracked.load(Ordering::Relaxed));
}
