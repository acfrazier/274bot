use super::*;
use std::sync::Arc;

fn names(raw: &[&str]) -> Vec<String> {
    raw.iter().map(|name| (*name).to_owned()).collect()
}

fn join(hub: &TeamHub, account: &str, roster: &[&str], state: MemberState) {
    hub.apply(
        account,
        TeamOp::Join {
            roster: names(roster),
        },
        state,
    )
    .expect("join");
}

fn put(
    hub: &TeamHub,
    account: &str,
    kind: &str,
    value: SignalValue,
    scope: SignalScope,
    latch: bool,
) -> Result<(), TeamError> {
    let op = TeamOp::Signal {
        kind: kind.into(),
        value,
        scope,
        latch,
    };
    hub.apply(account, op, MemberState::Active)
}

fn signal_kinds(hub: &TeamHub, account: &str) -> Vec<String> {
    hub.snapshot(account)
        .map(|snapshot| snapshot.signals.into_iter().map(|s| s.kind).collect())
        .unwrap_or_default()
}

const FOUR: [&str; 4] = ["alice", "bob", "carol", "dave"];

fn four_active() -> TeamHub {
    let hub = TeamHub::default();
    for account in FOUR {
        join(&hub, account, &FOUR, MemberState::Active);
    }
    hub
}

#[test]
fn roster_is_trimmed_lowercased_deduplicated_and_sorted_into_one_key() {
    let a = normalize_roster(&names(&[" Dave ", "alice", "ALICE", "bob", "", "carol"]));
    let b = normalize_roster(&names(&["carol", "bob", "dave", "Alice"]));
    assert_eq!(a, Ok(names(&FOUR)));
    assert_eq!(a, b);
}

#[test]
fn underscore_and_space_spellings_are_one_account() {
    assert_eq!(canonical_account_name("  Kq_1 "), "kq 1");
    assert_eq!(canonical_account_name("kq__1"), "kq 1");
    assert_eq!(
        canonical_account_name("KQ 1"),
        canonical_account_name("kq_1")
    );
    let plan = TeamOp::join(&names(&["kq_1", "Bob"]), Some("Kq 1")).expect("joins");
    assert_eq!((plan.role, plan.size), (Some(2), 2));
    assert_eq!(
        plan.op,
        TeamOp::Join {
            roster: names(&["bob", "kq 1"])
        }
    );
    let hub = TeamHub::default();
    let me = canonical_account_name("Kq 1");
    let other = canonical_account_name("kq_1");
    join(&hub, &me, &["kq_1", "bob"], MemberState::Active);
    join(&hub, "bob", &["Kq 1", "bob"], MemberState::Active);
    let view = hub
        .snapshot(&other)
        .expect("same member under either spelling");
    assert_eq!((view.role, view.members.len()), (2, 2));
    assert_eq!(
        normalize_roster(&["x_".repeat(16)]),
        Ok(vec![["x"; 16].join(" ")]),
        "the length cap counts canonical characters"
    );
}

#[test]
fn roster_refuses_empty_oversized_long_named_and_outsider_joins() {
    assert_eq!(
        normalize_roster(&names(&["  ", ""])),
        Err(TeamError::EmptyRoster)
    );
    let nine: Vec<String> = (0..9).map(|i| format!("m{i}")).collect();
    assert_eq!(normalize_roster(&nine), Err(TeamError::TooManyMembers));
    assert_eq!(normalize_roster(&nine[..8]).map(|r| r.len()), Ok(8));
    assert_eq!(
        normalize_roster(&["x".repeat(33)]),
        Err(TeamError::NameTooLong)
    );
    assert!(normalize_roster(&["x".repeat(32)]).is_ok());
    let hub = TeamHub::default();
    let outsider = TeamOp::Join {
        roster: names(&FOUR),
    };
    assert_eq!(
        hub.apply("eve", outsider, MemberState::Active),
        Err(TeamError::NotInRoster)
    );
    assert_eq!(hub.team_count(), 0);
}

#[test]
fn leader_is_the_lowest_active_index_and_none_without_active_members() {
    let hub = TeamHub::default();
    join(&hub, "carol", &FOUR, MemberState::Suspended);
    assert_eq!(hub.snapshot("carol").unwrap().leader, None);
    join(&hub, "dave", &FOUR, MemberState::Active);
    let snapshot = hub.snapshot("carol").unwrap();
    assert_eq!((snapshot.role, snapshot.leader), (3, Some(4)));
    join(&hub, "bob", &FOUR, MemberState::Active);
    assert_eq!(hub.snapshot("carol").unwrap().leader, Some(2));
}

#[test]
fn suspension_hands_the_lead_on_and_resuming_takes_it_back() {
    let hub = four_active();
    assert_eq!(hub.snapshot("dave").unwrap().leader, Some(1));
    hub.set_state("alice", MemberState::Suspended);
    assert_eq!(hub.snapshot("dave").unwrap().leader, Some(2));
    hub.set_state("alice", MemberState::Active);
    assert_eq!(hub.snapshot("dave").unwrap().leader, Some(1));
}

#[test]
fn lead_rotates_through_the_active_subset_and_keeps_roles() {
    let hub = four_active();
    hub.set_state("bob", MemberState::Suspended);
    let mut seen = Vec::new();
    for _ in 0..4 {
        hub.apply("carol", TeamOp::Lead, MemberState::Active)
            .unwrap();
        seen.push(hub.snapshot("carol").unwrap().leader.unwrap());
    }
    assert_eq!(
        seen,
        [3, 4, 1, 3],
        "rotation visits alice, carol, dave only"
    );
    let roles: Vec<u8> = FOUR.iter().map(|a| hub.snapshot(a).unwrap().role).collect();
    assert_eq!(roles, [1, 2, 3, 4]);
}

#[test]
fn a_follower_suspending_or_rejoining_never_moves_a_rotated_leader() {
    let hub = four_active();
    hub.apply("alice", TeamOp::Lead, MemberState::Active)
        .unwrap();
    let leader = |account: &str| hub.snapshot(account).unwrap().leader;
    assert_eq!(leader("dave"), Some(2));
    hub.set_state("alice", MemberState::Suspended);
    assert_eq!(leader("dave"), Some(2), "an earlier follower suspends");
    hub.set_state("dave", MemberState::Suspended);
    assert_eq!(leader("carol"), Some(2), "a later follower suspends");
    hub.set_state("alice", MemberState::Active);
    hub.set_state("dave", MemberState::Active);
    assert_eq!(leader("dave"), Some(2), "both rejoin");
    hub.set_state("bob", MemberState::Suspended);
    assert_eq!(
        leader("dave"),
        Some(3),
        "only the leader's own exit moves it"
    );
}

#[test]
fn member_signals_survive_suspension_and_clear_on_absence() {
    let hub = four_active();
    let at = SignalValue::Record(vec![("x".into(), Primitive::Number(3.0))]);
    put(&hub, "bob", "at", at, SignalScope::Member, false).unwrap();
    put(
        &hub,
        "carol",
        "ready",
        SignalValue::Bool(true),
        SignalScope::Member,
        false,
    )
    .unwrap();
    hub.set_state("bob", MemberState::Suspended);
    assert_eq!(signal_kinds(&hub, "alice"), ["at", "ready"]);
    hub.set_state("bob", MemberState::Active);
    assert_eq!(signal_kinds(&hub, "alice"), ["at", "ready"]);
    hub.leave("bob");
    assert_eq!(signal_kinds(&hub, "alice"), ["ready"]);
    assert_eq!(
        hub.snapshot("alice").unwrap().members[1].state,
        MemberState::Absent
    );
}

#[test]
fn team_signal_dies_with_its_writer_unless_latched() {
    let hub = four_active();
    let team = SignalScope::Team;
    put(
        &hub,
        "alice",
        "stage",
        SignalValue::Str("rope".into()),
        team,
        false,
    )
    .unwrap();
    put(&hub, "alice", "finish", SignalValue::Bool(true), team, true).unwrap();
    put(&hub, "bob", "note", SignalValue::Number(1.0), team, false).unwrap();
    hub.set_state("alice", MemberState::Suspended);
    assert_eq!(signal_kinds(&hub, "bob"), ["stage", "finish", "note"]);
    hub.leave("alice");
    assert_eq!(signal_kinds(&hub, "bob"), ["finish", "note"]);
    assert!(hub.snapshot("bob").unwrap().signals[0].latched);
}

#[test]
fn the_team_drops_with_its_last_member_and_a_rejoin_starts_clean() {
    let hub = four_active();
    put(
        &hub,
        "alice",
        "finish",
        SignalValue::Bool(true),
        SignalScope::Team,
        true,
    )
    .unwrap();
    for account in &FOUR[..3] {
        hub.leave(account);
        assert_eq!(hub.team_count(), 1);
    }
    assert_eq!(
        signal_kinds(&hub, "dave"),
        ["finish"],
        "latch outlives its writer"
    );
    hub.leave("dave");
    assert_eq!(hub.team_count(), 0);
    assert!(hub.snapshot("dave").is_none());
    join(&hub, "alice", &FOUR, MemberState::Active);
    assert!(signal_kinds(&hub, "alice").is_empty());
}

#[test]
fn signals_are_bounded_and_nil_clears_a_kind() {
    let hub = four_active();
    let (member, team) = (SignalScope::Member, SignalScope::Team);
    let big = SignalValue::Str("x".repeat(65));
    assert_eq!(
        put(&hub, "alice", "k", big, member, false),
        Err(TeamError::BadValue)
    );
    let ok = SignalValue::Str("x".repeat(64));
    assert_eq!(put(&hub, "alice", "k", ok, member, false), Ok(()));
    let nine: Vec<_> = (0..9)
        .map(|i| (format!("f{i}"), Primitive::Bool(true)))
        .collect();
    assert_eq!(
        put(
            &hub,
            "alice",
            "k",
            SignalValue::Record(nine.clone()),
            member,
            false
        ),
        Err(TeamError::BadValue)
    );
    assert_eq!(
        put(
            &hub,
            "alice",
            "k",
            SignalValue::Record(nine[..8].to_vec()),
            member,
            false
        ),
        Ok(())
    );
    let dup = vec![
        ("a".into(), Primitive::Bool(true)),
        ("a".into(), Primitive::Bool(false)),
    ];
    assert_eq!(
        put(&hub, "alice", "k", SignalValue::Record(dup), member, false),
        Err(TeamError::BadValue)
    );
    assert_eq!(
        put(
            &hub,
            "alice",
            "k",
            SignalValue::Number(f64::NAN),
            member,
            false
        ),
        Err(TeamError::BadValue)
    );
    assert_eq!(
        put(
            &hub,
            "alice",
            &"k".repeat(33),
            SignalValue::Nil,
            member,
            false
        ),
        Err(TeamError::BadKind)
    );
    assert_eq!(
        put(&hub, "alice", "", SignalValue::Nil, member, false),
        Err(TeamError::BadKind)
    );
    assert_eq!(
        put(&hub, "alice", "k", SignalValue::Nil, member, true),
        Err(TeamError::LatchOnMember)
    );
    for scope in [member, team] {
        for i in 1..16 {
            put(
                &hub,
                "alice",
                &format!("{scope:?}{i}"),
                SignalValue::Bool(true),
                scope,
                false,
            )
            .unwrap();
        }
    }
    let extra = |scope| {
        put(
            &hub,
            "alice",
            "extra",
            SignalValue::Bool(true),
            scope,
            false,
        )
    };
    assert_eq!(extra(member), Err(TeamError::TooManyKinds));
    assert_eq!(extra(team), Ok(()));
    let past = put(&hub, "alice", "past", SignalValue::Bool(true), team, false);
    assert_eq!(past, Err(TeamError::TooManyKinds));
    assert_eq!(
        put(&hub, "bob", "k", SignalValue::Bool(true), member, false),
        Ok(())
    );
    put(&hub, "alice", "k", SignalValue::Nil, member, false).unwrap();
    assert_eq!(extra(member), Ok(()));
}

#[test]
fn joining_another_roster_moves_the_member_and_leaves_the_old_team() {
    let hub = TeamHub::default();
    join(&hub, "alice", &["alice", "bob"], MemberState::Active);
    join(&hub, "bob", &["alice", "bob"], MemberState::Active);
    put(
        &hub,
        "alice",
        "mine",
        SignalValue::Bool(true),
        SignalScope::Member,
        false,
    )
    .unwrap();
    join(&hub, "alice", &["alice", "zed"], MemberState::Active);
    assert_eq!(hub.team_count(), 2);
    assert!(signal_kinds(&hub, "bob").is_empty());
    let moved = hub.snapshot("alice").unwrap();
    assert_eq!(
        moved
            .members
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>(),
        ["alice", "zed"]
    );
    assert_eq!(
        hub.snapshot("bob").unwrap().members[0].state,
        MemberState::Absent
    );
    put(
        &hub,
        "alice",
        "keep",
        SignalValue::Bool(true),
        SignalScope::Member,
        false,
    )
    .unwrap();
    join(&hub, "alice", &["zed", "alice"], MemberState::Suspended);
    assert_eq!(signal_kinds(&hub, "alice"), ["keep"]);
    assert_eq!(
        hub.snapshot("alice").unwrap().members[0].state,
        MemberState::Suspended
    );
}

#[test]
fn an_unjoined_account_cannot_write_and_state_changes_for_it_are_ignored() {
    let hub = TeamHub::default();
    assert_eq!(
        put(
            &hub,
            "alice",
            "k",
            SignalValue::Bool(true),
            SignalScope::Team,
            false
        ),
        Err(TeamError::NotJoined)
    );
    assert_eq!(
        hub.apply("alice", TeamOp::Lead, MemberState::Active),
        Err(TeamError::NotJoined)
    );
    hub.set_state("alice", MemberState::Active);
    hub.leave("alice");
    assert_eq!(hub.team_count(), 0);
}

#[test]
fn eight_threads_churn_one_team_and_leave_nothing_behind() {
    let hub = Arc::new(TeamHub::default());
    let roster: Vec<String> = (0..8).map(|i| format!("m{i}")).collect();
    let workers: Vec<_> = roster
        .iter()
        .cloned()
        .map(|account| {
            let (hub, roster) = (Arc::clone(&hub), roster.clone());
            std::thread::spawn(move || {
                for round in 0..200_u32 {
                    let op = TeamOp::Join {
                        roster: roster.clone(),
                    };
                    hub.apply(&account, op, MemberState::Active).unwrap();
                    let latch = round % 7 == 0;
                    let signal = TeamOp::Signal {
                        kind: format!("k{}", round % 5),
                        value: SignalValue::Number(f64::from(round)),
                        scope: if latch {
                            SignalScope::Team
                        } else {
                            SignalScope::Member
                        },
                        latch,
                    };
                    let _ = hub.apply(&account, signal, MemberState::Active);
                    hub.set_state(&account, MemberState::Suspended);
                    let _ = hub.snapshot(&account);
                    hub.set_state(&account, MemberState::Active);
                    if round % 3 == 0 {
                        hub.leave(&account);
                    }
                }
                hub.leave(&account);
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    assert_eq!(hub.team_count(), 0);
    assert!(roster.iter().all(|account| hub.snapshot(account).is_none()));
}
