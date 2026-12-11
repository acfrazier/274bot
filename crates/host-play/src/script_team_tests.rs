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
        Some((RunState::Running, 1)),
        false,
        &mut rows,
    );
    assert_eq!(hub.team_count(), 0);
    assert!(snapshot(Some(&hub), Some(&arm), "Alice", 1).is_none());

    rows.push(join(&["alice", "BOB"]));
    sync(
        &hub,
        &arm,
        "Alice",
        Some((RunState::Running, 1)),
        false,
        &mut rows,
    );
    assert!(rows.is_empty(), "team rows never reach game dispatch");
    let view = snapshot(Some(&hub), Some(&arm), "Alice", 1).expect("joined");
    assert_eq!((view.role, view.leader), (1, Some(1)));

    sync(
        &hub,
        &arm,
        "Alice",
        Some((RunState::Running, 1)),
        true,
        &mut rows,
    );
    assert_eq!(
        snapshot(Some(&hub), Some(&arm), "Alice", 1).unwrap().leader,
        None
    );
    sync(
        &hub,
        &arm,
        "Alice",
        Some((RunState::Running, 1)),
        false,
        &mut rows,
    );
    assert_eq!(
        snapshot(Some(&hub), Some(&arm), "Alice", 1).unwrap().leader,
        Some(1)
    );

    sync(
        &hub,
        &arm,
        "Alice",
        Some((RunState::Error, 1)),
        false,
        &mut rows,
    );
    assert_eq!(
        hub.team_count(),
        0,
        "a failed run leaves and frees the team"
    );
    assert!(!arm.team_tracked.load(Ordering::Relaxed));
}

fn op(op: TeamOp) -> QueuedInteract {
    QueuedInteract {
        req: InteractReq::Team(op),
        observed_walk_outcome_seq: 0,
    }
}

fn running(hub: &TeamHub, arm: &SlotArm, generation: u64, rows: &mut Vec<QueuedInteract>) {
    let run = Some((RunState::Running, generation));
    sync(hub, arm, "Alice", run, false, rows);
}

#[test]
fn a_replacement_run_never_inherits_the_dead_runs_team_or_signals() {
    let hub = TeamHub::default();
    let arm = SlotArm::new(1, false);
    let mut rows = vec![
        join(&["alice", "bob"]),
        op(TeamOp::Signal {
            kind: "ready".into(),
            value: script::team::SignalValue::Bool(true),
            scope: script::team::SignalScope::Member,
            latch: false,
        }),
    ];
    running(&hub, &arm, 1, &mut rows);
    let view = snapshot(Some(&hub), Some(&arm), "Alice", 1).expect("first run joined");
    assert_eq!(view.signals.len(), 1);

    assert!(
        snapshot(Some(&hub), Some(&arm), "Alice", 2).is_none(),
        "the next run reads no team before it joins"
    );
    assert_eq!(hub.team_count(), 0, "reading revoked the dead run's team");
    assert!(!arm.team_tracked.load(Ordering::Acquire));

    let mut rows = vec![join(&["alice", "bob"])];
    running(&hub, &arm, 2, &mut rows);
    let view = snapshot(Some(&hub), Some(&arm), "Alice", 2).expect("second run joined");
    assert!(view.signals.is_empty(), "the dead run's signal is gone");
}

#[test]
fn a_run_replaced_between_frames_is_revoked_by_sync_before_its_state_is_mirrored() {
    let hub = TeamHub::default();
    let arm = SlotArm::new(1, false);
    let mut rows = vec![join(&["alice", "bob"])];
    running(&hub, &arm, 1, &mut rows);
    running(&hub, &arm, 2, &mut rows);
    assert_eq!(hub.team_count(), 0);
    assert!(!arm.team_tracked.load(Ordering::Acquire));
}

#[test]
fn leaving_or_a_refused_join_restores_the_solo_fast_path() {
    let hub = TeamHub::default();
    let arm = SlotArm::new(1, false);
    let mut rows = vec![join(&["alice", "bob"])];
    running(&hub, &arm, 1, &mut rows);
    assert!(arm.team_tracked.load(Ordering::Acquire));
    let mut rows = vec![op(TeamOp::Leave)];
    running(&hub, &arm, 1, &mut rows);
    assert!(!arm.team_tracked.load(Ordering::Acquire));
    assert_eq!(hub.team_count(), 0);

    let mut rows = vec![join(&["bob", "carol"])];
    running(&hub, &arm, 1, &mut rows);
    assert!(
        !arm.team_tracked.load(Ordering::Acquire),
        "a join the hub refused never starts tracking"
    );
}

#[test]
fn a_stop_frees_a_suspended_offline_member() {
    let hub = TeamHub::default();
    let arm = SlotArm::new(1, false);
    let mut rows = vec![join(&["alice", "bob"])];
    running(&hub, &arm, 1, &mut rows);
    suspend(&hub, &arm, "Alice");
    forget(&hub, "Alice");
    assert_eq!(hub.team_count(), 0);
}

#[test]
fn a_display_name_with_a_space_and_its_underscore_account_are_one_member() {
    let hub = TeamHub::default();
    let arm = SlotArm::new(1, false);
    let mut rows = vec![join(&["kq_1", "bob"])];
    sync(
        &hub,
        &arm,
        "Kq 1",
        Some((RunState::Running, 1)),
        false,
        &mut rows,
    );
    let view = snapshot(Some(&hub), Some(&arm), "Kq 1", 1).expect("joined");
    assert_eq!(view.members.len(), 2);
    assert_eq!(view.members[1].name, "kq 1");
    assert_eq!(view.role, 2);
    let by_username = snapshot(Some(&hub), Some(&arm), "kq_1", 1).expect("same member");
    assert_eq!(by_username.role, 2);
    retire(&hub, &arm, "kq_1");
    assert_eq!(hub.team_count(), 0, "either spelling leaves the same team");
}
