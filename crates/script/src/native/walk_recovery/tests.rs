use super::*;
use crate::combat::guard::{EscapeAction, EscapeOwner};
use crate::combat::risk::UnknownWhy;
use crate::native::{WalkStall, WalkStallReason};
use api::prereq_knowledge::{CatalogRef, Fact, FactSource, RefusalObservation};
use api::prereq_steps::{ActionableGate, CrossingId, CrossingKind};
use api::selected::{FactKey, InclusiveRange, QuestGate, Truth};

const FROM: WorldTile = WorldTile {
    x: 3000,
    z: 3200,
    level: 0,
};
const MOVED: WorldTile = WorldTile { x: 3001, ..FROM };

fn frame(tick: u64) -> WalkRecoveryFrame<'static> {
    let evidence = EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 2,
            session: 3,
        },
        tick,
        sequence: tick,
    };
    WalkRecoveryFrame {
        evidence,
        here: Some(FROM),
        eligible: true,
        escape: None,
        context: None,
    }
}

fn receipt(id: u64, end: WalkEnd) -> WalkReceipt {
    WalkReceipt {
        request_id: id,
        evidence: frame(10).evidence,
        goal: None,
        end,
        blocked: None,
        detail: None,
        refusal: None,
        assessment: None,
        escape: None,
        prereq_allow: None,
    }
}

fn refusal(reason: WalkRefusal) -> WalkReceipt {
    WalkReceipt {
        refusal: Some(reason),
        ..receipt(1, WalkEnd::Refused)
    }
}

fn escape(generation: u64, state: EscapeState, retired: Option<RetireWhy>) -> Escape {
    Escape {
        generation,
        state,
        retired,
        action: EscapeAction::Stand,
        owner: EscapeOwner::Host,
        allow: Default::default(),
        from: FROM,
        to: MOVED,
        hp: 1,
        floor: 2,
        volley: 3,
        tick: 10,
        switches: 0,
        last_hit: 10,
    }
}

fn following(alternatives: usize) -> WalkRecovery {
    let mut recovery = WalkRecovery::new(alternatives);
    let observation = frame(9);
    assert_issue(recovery.next(observation), WalkAttempt::Initial);
    recovery.submitted(WalkAttempt::Initial, observation, Some(1));
    recovery
}

fn assert_issue(result: Poll<Result<WalkAttempt, WalkRecoveryFailure>>, expected: WalkAttempt) {
    assert!(
        matches!(result, Poll::Ready(Ok(attempt)) if attempt == expected),
        "{result:?}"
    );
}

#[test]
fn ordinary_terminals_get_one_fresh_plan_on_a_new_observed_tick() {
    let stall = |why| {
        WalkEnd::Stalled(Arc::new(WalkStall {
            at: FROM,
            aiming: MOVED,
            why,
            tries: 1,
        }))
    };
    for end in [
        WalkEnd::Blocked,
        WalkEnd::Failed,
        WalkEnd::RouteEnded,
        WalkEnd::Aborted,
        stall(WalkStallReason::Expired),
        stall(WalkStallReason::Dropped),
        stall(WalkStallReason::EndBlocked),
    ] {
        let mut recovery = following(0);
        assert!(recovery
            .observe(receipt(1, end), frame(10), false)
            .is_none());
        assert!(recovery.next(frame(10)).is_pending());
        assert_issue(recovery.next(frame(11)), WalkAttempt::Fresh);
        // An emission budget deferral does not submit an attempt.
        assert_issue(recovery.next(frame(12)), WalkAttempt::Fresh);
        recovery.submitted(WalkAttempt::Fresh, frame(12), Some(2));
        let mut duplicate = receipt(1, WalkEnd::Arrived);
        duplicate.evidence = frame(12).evidence;
        assert!(recovery.observe(duplicate, frame(12), false).is_none());
        let mut failure = receipt(2, WalkEnd::Failed);
        failure.evidence = frame(13).evidence;
        failure.detail = Some(Arc::from("the fresh route failed"));
        let terminal = recovery.observe(failure, frame(13), false);
        assert_eq!(
            terminal
                .expect("terminal receipt")
                .expect_err("failure")
                .into_action_error(),
            ActionError::Blocked(Arc::from("the fresh route failed"))
        );
        assert!(recovery.next(frame(14)).is_pending());
    }
}

#[test]
fn risk_refusals_take_ranked_targets_before_changed_position_replan() {
    for refused in [
        WalkRefusal::Unsurvivable,
        WalkRefusal::Unknown(UnknownWhy::MissingFacts),
        WalkRefusal::NoRouteWithinBounds {
            tried: 1,
            last: None,
        },
    ] {
        let mut recovery = following(2);
        for (index, tick, id) in [(0, 10, 1), (1, 12, 2)] {
            let mut failure = refusal(refused.clone());
            failure.request_id = id;
            failure.evidence = frame(tick).evidence;
            assert!(recovery.observe(failure, frame(tick), false).is_none());
            assert!(recovery.next(frame(tick)).is_pending());
            let attempt = WalkAttempt::Alternative(index);
            assert_issue(recovery.next(frame(tick + 1)), attempt);
            recovery.submitted(attempt, frame(tick + 1), Some(id + 1));
        }
        let mut failure = refusal(refused);
        failure.request_id = 3;
        failure.evidence = frame(14).evidence;
        assert!(recovery.observe(failure, frame(14), false).is_none());
        assert_issue(
            recovery.next(WalkRecoveryFrame {
                here: Some(MOVED),
                ..frame(15)
            }),
            WalkAttempt::Fresh,
        );
    }
}

#[test]
fn strict_no_path_requires_a_different_observed_tile() {
    let mut unchanged = following(0);
    assert!(unchanged
        .observe(receipt(1, WalkEnd::NoPath), frame(10), false)
        .is_none());
    let Poll::Ready(Err(error)) = unchanged.next(frame(11)) else {
        panic!("a fresh plan from the same tile is not permitted");
    };
    assert_eq!(
        error.into_action_error(),
        ActionError::Blocked(Arc::from("walk has no route"))
    );

    let mut moved = following(0);
    let observation = WalkRecoveryFrame {
        here: Some(MOVED),
        ..frame(10)
    };
    assert!(moved
        .observe(receipt(1, WalkEnd::NoPath), observation, false)
        .is_none());
    assert_issue(
        moved.next(WalkRecoveryFrame {
            here: Some(MOVED),
            ..frame(11)
        }),
        WalkAttempt::Fresh,
    );
}

#[test]
fn terminal_owner_and_prerequisite_results_do_not_recover() {
    assert!(matches!(
        following(1).observe(receipt(1, WalkEnd::Arrived), frame(10), false),
        Some(Ok(_))
    ));
    let quest = FactKey::new("quest");
    let gate = QuestGate::Complete(quest.clone());
    let crossing = CrossingId {
        loc_id: 1,
        option: 1,
        at: FROM,
        takeoff: FROM,
        to: MOVED,
        kind: CrossingKind::Door,
    };
    let possible = InclusiveRange {
        min: Some(0),
        max: Some(0),
    };
    let gate_refusal = Arc::new(RefusalObservation {
        crossing,
        leg: 0,
        gates: Arc::from([ActionableGate {
            gate: gate.clone(),
            truth: Truth::False,
            leg: 0,
            crossing,
        }]),
        matched: CatalogRef { row: 0, entry: 0 },
        fact: Fact {
            quest,
            signal: FactKey::new("stage"),
            possible,
            after: possible,
            refused: None,
            source: FactSource::Refusal { row: 0, entry: 0 },
            observed: frame(10).evidence,
        },
    });
    for (end, expected) in [
        (WalkEnd::Cancelled, ActionError::Cancelled),
        (WalkEnd::UserInput, ActionError::UserInput),
        (
            WalkEnd::NeedsEvidence(Arc::from([])),
            ActionError::NeedsEvidence(Arc::from([])),
        ),
        (
            WalkEnd::NeedsStep(Arc::from([])),
            ActionError::NeedsStep(Arc::from([])),
        ),
        (
            WalkEnd::GateRefused(gate_refusal.clone()),
            ActionError::GateRefused(gate_refusal),
        ),
    ] {
        let terminal = following(1).observe(receipt(1, end), frame(10), false);
        assert_eq!(
            terminal
                .expect("terminal receipt")
                .expect_err("failure")
                .into_action_error(),
            expected
        );
    }
    let prerequisite = Arc::new(super::super::PrereqRefusal::NoRow { gate });
    let terminal = following(1).observe(
        refusal(WalkRefusal::Prerequisite(prerequisite.clone())),
        frame(10),
        true,
    );
    assert_eq!(
        terminal
            .expect("terminal prerequisite receipt")
            .expect_err("prerequisite refused")
            .into_action_error(),
        ActionError::Prerequisite(prerequisite)
    );
    let typed = WalkRefusal::RouteTooLarge {
        required_bytes: 500,
        maximum_bytes: 256,
    };
    let mut denied = refusal(typed.clone());
    denied.detail = Some(Arc::from("route exceeds the ledger budget"));
    let error = following(1)
        .observe(denied, frame(10), true)
        .expect("terminal receipt")
        .expect_err("denial")
        .into_action_error();
    let ActionError::WalkRefused(denial) = error else {
        panic!("walk denial lost its typed reason: {error:?}");
    };
    assert_eq!(denial.reason, typed);
    assert_eq!(denial.to_string(), "route exceeds the ledger budget");
    let mut dead = receipt(1, WalkEnd::Failed);
    dead.detail = Some(Arc::from("died at (3000, 3200, 0)"));
    assert!(matches!(
        following(1).observe(dead, frame(10), true),
        Some(Err(error)) if error.is_death()
    ));
}

#[test]
fn abort_done_does_not_wait_for_retirement_and_host_abort_matches_generation() {
    let mut done = following(0);
    let mut aborted = receipt(1, WalkEnd::Aborted);
    aborted.escape = Some(escape(21, EscapeState::Done, None));
    assert!(done.observe(aborted.clone(), frame(10), false).is_none());
    assert_issue(done.next(frame(11)), WalkAttempt::Fresh);

    for retired in [
        RetireWhy::Safe,
        RetireWhy::Quiet,
        RetireWhy::Bound,
        RetireWhy::Stop,
    ] {
        let mut held = following(0);
        aborted.escape = Some(escape(21, EscapeState::Unresolved, None));
        assert!(held.observe(aborted.clone(), frame(10), false).is_none());
        for other in [
            escape(21, EscapeState::Unresolved, None),
            escape(22, EscapeState::Done, Some(RetireWhy::Safe)),
        ] {
            assert!(held
                .next(WalkRecoveryFrame {
                    escape: Some(&other),
                    ..frame(11)
                })
                .is_pending());
        }
        let state = if retired == RetireWhy::Safe {
            EscapeState::Done
        } else {
            EscapeState::Unresolved
        };
        let ending = escape(21, state, Some(retired));
        assert!(held
            .next(WalkRecoveryFrame {
                eligible: false,
                escape: Some(&ending),
                ..frame(12)
            })
            .is_pending());
        assert_issue(
            held.next(WalkRecoveryFrame {
                escape: Some(&ending),
                ..frame(12)
            }),
            WalkAttempt::Fresh,
        );
    }
}

#[test]
fn unadmitted_request_reissues_once_without_charging_the_fresh_plan() {
    let mut recovery = following(0);
    let active = escape(21, EscapeState::Unresolved, None);
    assert!(recovery
        .observe(
            refusal(WalkRefusal::EscapeInProgress),
            WalkRecoveryFrame {
                escape: Some(&active),
                ..frame(10)
            },
            false
        )
        .is_none());
    assert!(recovery.next(frame(11)).is_pending());
    let done = escape(21, EscapeState::Done, Some(RetireWhy::Safe));
    let observation = WalkRecoveryFrame {
        escape: Some(&done),
        ..frame(12)
    };
    assert_issue(recovery.next(observation), WalkAttempt::Reissue);
    recovery.submitted(WalkAttempt::Reissue, observation, Some(2));
    let mut failure = receipt(2, WalkEnd::Blocked);
    failure.evidence = frame(13).evidence;
    assert!(recovery.observe(failure, frame(13), false).is_none());
    assert_issue(recovery.next(frame(14)), WalkAttempt::Fresh);
    recovery.submitted(WalkAttempt::Fresh, frame(14), Some(3));
    let mut refused = refusal(WalkRefusal::EscapeInProgress);
    refused.request_id = 3;
    refused.evidence = frame(15).evidence;
    assert!(recovery
        .observe(
            refused.clone(),
            WalkRecoveryFrame {
                escape: Some(&active),
                ..frame(15)
            },
            false
        )
        .is_none());
    let observation = WalkRecoveryFrame {
        escape: Some(&done),
        ..frame(16)
    };
    assert_issue(recovery.next(observation), WalkAttempt::Reissue);
    recovery.submitted(WalkAttempt::Reissue, observation, Some(4));
    refused.request_id = 4;
    refused.evidence = frame(17).evidence;
    assert!(matches!(
        recovery.observe(refused, frame(17), false),
        Some(Err(_))
    ));
}

#[test]
fn dropped_escape_ends_or_replans_only_on_a_ready_new_session() {
    for why in [DropWhy::UserInput, DropWhy::Death, DropWhy::Reconnect] {
        let mut recovery = following(0);
        let mut aborted = receipt(1, WalkEnd::Aborted);
        aborted.escape = Some(escape(21, EscapeState::Unresolved, None));
        assert!(recovery.observe(aborted, frame(10), false).is_none());
        let dropped = escape(21, EscapeState::Dropped(why), None);
        let mut observation = WalkRecoveryFrame {
            escape: Some(&dropped),
            ..frame(11)
        };
        match why {
            DropWhy::UserInput => {
                assert_eq!(
                    recovery
                        .next(observation)
                        .map(|result| result.map_err(WalkRecoveryFailure::into_action_error)),
                    Poll::Ready(Err(ActionError::UserInput))
                );
            }
            DropWhy::Death => assert!(
                matches!(recovery.next(observation), Poll::Ready(Err(error)) if error.is_death())
            ),
            DropWhy::Reconnect => {
                assert!(recovery.next(observation).is_pending());
                observation.evidence.run.session += 1;
                observation.eligible = false;
                assert!(recovery.next(observation).is_pending());
                observation.eligible = true;
                assert_issue(recovery.next(observation), WalkAttempt::Fresh);
            }
        }
    }
    let mut lost = following(0);
    let mut other = frame(11);
    other.evidence.run.run += 1;
    assert_eq!(
        lost.next(other)
            .map(|result| result.map_err(WalkRecoveryFailure::into_action_error)),
        Poll::Ready(Err(ActionError::Stale))
    );
}

#[test]
fn reconnect_during_ordinary_recovery_retains_ranked_alternatives_and_last_receipt() {
    let mut recovery = following(1);
    assert!(recovery
        .observe(receipt(1, WalkEnd::Blocked), frame(10), false)
        .is_none());
    recovery.submitted(WalkAttempt::Fresh, frame(11), Some(2));
    let mut failed = receipt(2, WalkEnd::Failed);
    failed.evidence = frame(12).evidence;
    assert!(recovery.observe(failed, frame(12), false).is_none());
    let mut reconnected = frame(1);
    reconnected.evidence.run.session += 1;
    reconnected.eligible = false;
    assert!(recovery.next(reconnected).is_pending());
    reconnected.eligible = true;
    assert_issue(recovery.next(reconnected), WalkAttempt::Alternative(0));
    recovery.submitted(WalkAttempt::Alternative(0), reconnected, Some(3));

    recovery.suspend_follow();
    let mut ready = reconnected;
    ready.evidence.tick += 1;
    assert_issue(recovery.next(ready), WalkAttempt::Reissue);
    assert_eq!(recovery.last_receipt().unwrap().request_id, 2);
    recovery.submitted(WalkAttempt::Reissue, ready, Some(4));
    assert_eq!(recovery.last_receipt().unwrap().request_id, 2);
}

#[test]
fn a_new_episode_restores_the_configured_alternative_after_exhaustion() {
    let mut recovery = following(1);
    assert!(recovery
        .observe(receipt(1, WalkEnd::NoPath), frame(10), false)
        .is_none());
    assert_issue(recovery.next(frame(11)), WalkAttempt::Alternative(0));
    recovery.alternatives_exhausted();
    assert!(matches!(recovery.next(frame(11)), Poll::Ready(Err(_))));
    recovery.reset();
    assert_issue(recovery.next(frame(9)), WalkAttempt::Initial);
    recovery.submitted(WalkAttempt::Initial, frame(9), Some(2));
    assert!(recovery
        .observe(receipt(2, WalkEnd::NoPath), frame(10), false)
        .is_none());
    assert_issue(recovery.next(frame(11)), WalkAttempt::Alternative(0));
}

#[test]
fn recovery_state_size() {
    let bytes = std::mem::size_of::<WalkRecovery>();
    const CEILING: usize = 160;
    println!("WalkRecovery: {bytes} B (ceiling: {CEILING} B)");
    assert!(bytes <= CEILING);
}
