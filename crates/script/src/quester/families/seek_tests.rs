use super::*;
use crate::native::{ledger, HostEffect, InteractionReceipt, NativeTick};
use crate::quester::families::tests::{def, local_player, with_tick};
use api::game_data::SeekDirection;
use api::snapshot::{ChatLineView, GameSnapshot, ItemActionFamily, ItemContainer, ItemView};

fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}
fn facts() -> DirectionSeekFacts {
    DirectionSeekFacts {
        held: "tracker".into(),
        op: "Locate".into(),
        npc: "target".into(),
        directions: (-1..=1)
            .flat_map(|dx| {
                (-1..=1)
                    .filter(move |&dz| dx != 0 || dz != 0)
                    .map(move |dz| SeekDirection {
                        message: format!("Direction {dx},{dz}"),
                        dx,
                        dz,
                    })
            })
            .collect(),
        found_message: "Target appears".into(),
        spawn_centres: vec![[100, 100, 0], [110, 110, 0]],
        placement_radius: 20,
        reveal_distance: 4,
        lifetime_ticks: 1000,
    }
}
fn line(sequence: i32, text: &str) -> ChatLineView {
    ChatLineView {
        sequence,
        type_: 0,
        username: None,
        text: text.into(),
    }
}
fn context<R>(tick: &mut NativeTick<'_>, f: impl FnOnce(&mut StepContext<'_, '_>) -> R) -> R {
    let quests = api::quest_facts::QuestCatalog::empty();
    let required_after = tick.cx.evidence();
    f(&mut StepContext {
        tick,
        quests: &quests,
        progress: &[],
        required_after,
        banks: &Arc::new(api::named_banks::NamedBankFacts::empty()),
        choices: &crate::quester::choices::QuestChoices::default(),
    })
}
fn snapshot() -> GameSnapshot {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_local_player(local_player(tile(100, 100)));
    snapshot.seed_inventory(
        vec![ItemView {
            def: def(1, "Tracker"),
            count: 1,
            slot: 0,
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            actions: vec![Some("Locate".into())],
            component_id: 3214,
        }],
        28,
    );
    snapshot.seed_chat_lines(vec![]);
    snapshot
}
fn run() -> Run {
    let facts = facts();
    Run {
        bound: Bound::new(&facts, tile(100, 100)).unwrap(),
        facts: Arc::new(facts),
        npc_type: 2,
        held: ReachKind::Held {
            id: 1,
            obj: "Tracker".into(),
        },
        started: 1,
        legs: 0,
        reach: None,
        response_since: None,
        direction: None,
        walk: None,
        retry: WalkRetryState::default(),
        last_failure: None,
    }
}
fn poll(
    run: &mut Run,
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
) -> Poll<Result<StepOutcome, ActionError>> {
    with_tick(snapshot, ledger, tick, |tick| {
        context(tick, |cx| run.poll(cx))
    })
}
fn accept(ledger: &mut Option<Box<ledger::Ledger>>, tick: u64, chat_since: i32) {
    let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
    ledger.as_mut().unwrap().complete_interaction(
        &authority,
        InteractionReceipt {
            request_id: authority.request_id().get(),
            evidence: api::quest_progress::EvidenceStamp {
                run: authority.run(),
                tick,
                sequence: tick,
            },
            accepted: true,
            chat_since,
        },
    );
}

fn finish_walk(
    ledger: &mut Option<Box<ledger::Ledger>>,
    tick: u64,
    end: crate::native::WalkEnd,
    goal: Option<WorldTile>,
) {
    let action = ledger.as_ref().unwrap().outbox.last().unwrap();
    assert!(matches!(action.effect, HostEffect::Walk(_)));
    let authority = action.authority();
    ledger.as_mut().unwrap().walk = Some(crate::native::WalkReceipt {
        request_id: authority.request_id().get(),
        evidence: api::quest_progress::EvidenceStamp {
            run: authority.run(),
            tick,
            sequence: tick,
        },
        goal,
        end,
        blocked: None,
        detail: Some("direction walk ended".into()),
        refusal: None,
        assessment: None,
        escape: None,
        prereq_allow: None,
    });
}

#[test]
fn decodes_all_extracted_vectors_and_ignores_stale_or_player_chat() {
    let facts = facts();
    for direction in &facts.directions {
        assert_eq!(
            signal(&facts, &[line(7, &direction.message)], 6),
            Some(Some((direction.dx, direction.dz)))
        );
    }
    assert_eq!(signal(&facts, &[line(6, &facts.found_message)], 6), None);
    let mut foreign = line(7, &facts.found_message);
    foreign.username = Some("Another player".into());
    assert_eq!(signal(&facts, &[foreign], 6), None);
    assert_eq!(
        signal(
            &facts,
            &[line(7, "Direction 1,1"), line(8, &facts.found_message)],
            6
        ),
        Some(None)
    );
    assert_eq!(signal(&facts, &[line(7, "Unknown direction")], 6), None);
}

#[test]
fn placement_radius_and_lifetime_bound_both_axes_and_repeated_target_moves() {
    let facts = facts();
    let bound = Bound::new(&facts, tile(100, 100)).unwrap();
    assert_eq!(bound.legs, 60); // farthest centre 10 + radius 20, two passes
    assert_eq!(bound.ticks, 300); // 3 walking ticks + dispatch + observation per leg
    assert!(!bound.expired(299, 59));
    assert!(bound.expired(300, 59));
    assert!(bound.expired(299, 60));
    let far = Bound::new(&facts, tile(1000, 1000)).unwrap();
    assert_eq!(far.ticks, 1000);
    assert!(Bound::new(
        &facts,
        WorldTile {
            level: 1,
            ..tile(100, 100)
        }
    )
    .is_none());
}

#[test]
fn all_legs_offer_exact_planner_alternatives_within_the_reported_quadrant() {
    let here = tile(100, 100);
    for direction in &facts().directions {
        for span in [3, facts().placement_radius] {
            let goals = goals(here, (direction.dx, direction.dz), 3, span).unwrap();
            assert!(!goals.preferred().is_empty());
            for at in goals.as_slice() {
                let dx = at.x - here.x;
                let dz = at.z - here.z;
                assert_eq!(dx.signum(), direction.dx);
                assert_eq!(dz.signum(), direction.dz);
                assert!((1..=i32::from(span)).contains(&dx.abs().max(dz.abs())));
            }
            assert!(goals
                .preferred()
                .iter()
                .all(|at| (at.x - here.x).abs().max((at.z - here.z).abs()) == 3));
            assert!(!goals.fallback().is_empty());
        }
    }
}

#[test]
fn oversized_sector_is_rejected_before_allocating_goals() {
    let measured = allocation_counter::measure(|| {
        assert!(matches!(
            goals(tile(100, 100), (1, 1), 3, u16::MAX),
            Err(ActionError::WalkGoals(
                crate::native::WalkGoalsError::TooMany { .. }
            ))
        ));
    });
    assert_eq!(measured.count_total, 0);
}

#[test]
fn held_dispatch_owns_fresh_guidance_and_emits_a_multi_goal_walk() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = snapshot();
    let mut run = run();
    let mut ledger = None;
    snapshot.seed_chat_lines(vec![line(5, "Target appears")]);
    assert!(poll(&mut run, &snapshot, &mut ledger, 1).is_pending());
    assert!(matches!(
        ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        HostEffect::Interaction(_)
    ));
    accept(&mut ledger, 1, 5);
    assert!(poll(&mut run, &snapshot, &mut ledger, 2).is_pending());
    assert_eq!(run.direction, None);
    snapshot.seed_chat_lines(vec![line(6, "Direction 1,-1")]);
    assert!(poll(&mut run, &snapshot, &mut ledger, 3).is_pending());
    assert_eq!(run.direction, Some((1, -1)));
    assert!(poll(&mut run, &snapshot, &mut ledger, 4).is_pending());
    let HostEffect::Walk(request) = &ledger.as_ref().unwrap().outbox.last().unwrap().effect else {
        panic!("expected planner walk")
    };
    assert_eq!(request.radius, 0);
    assert_eq!(request.arrival, nav_planner::contract::ArrivalKind::Area);
    assert_eq!(
        request.candidate_goals.as_ref().unwrap().as_slice().len(),
        9
    );
    with_tick(&snapshot, &mut ledger, 5, |tick| run.cancel(tick.actions));
}

#[test]
fn own_appearance_message_finishes_without_a_walk_and_timeout_cancels() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = snapshot();
    let mut run = run();
    let mut ledger = None;
    assert!(poll(&mut run, &snapshot, &mut ledger, 1).is_pending());
    accept(&mut ledger, 1, 5);
    snapshot.seed_chat_lines(vec![line(6, "Target appears")]);
    assert!(matches!(
        poll(&mut run, &snapshot, &mut ledger, 2),
        Poll::Ready(Ok(_))
    ));
    let mut bounded = self::run();
    assert!(poll(&mut bounded, &snapshot, &mut ledger, 3).is_pending());
    assert!(matches!(
        poll(&mut bounded, &snapshot, &mut ledger, 301),
        Poll::Ready(Err(ActionError::Blocked(_)))
    ));
    assert!(bounded.reach.is_none());
    assert!(bounded.walk.is_none());
}

#[test]
fn failed_leg_replans_then_reads_a_new_signal_after_arrival() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = snapshot();
    let mut run = run();
    let mut ledger = None;
    assert!(poll(&mut run, &snapshot, &mut ledger, 1).is_pending());
    accept(&mut ledger, 1, 0);
    snapshot.seed_chat_lines(vec![line(1, "Direction 1,-1")]);
    assert!(poll(&mut run, &snapshot, &mut ledger, 2).is_pending());
    assert!(poll(&mut run, &snapshot, &mut ledger, 3).is_pending());
    finish_walk(&mut ledger, 3, crate::native::WalkEnd::NoPath, None);
    assert!(poll(&mut run, &snapshot, &mut ledger, 4).is_pending());
    let before_retry = ledger.as_ref().unwrap().outbox.last().unwrap().request_id;
    assert!(poll(&mut run, &snapshot, &mut ledger, 4).is_pending());
    assert_eq!(
        ledger.as_ref().unwrap().outbox.last().unwrap().request_id,
        before_retry
    );
    assert!(poll(&mut run, &snapshot, &mut ledger, 5).is_pending());
    assert_ne!(
        ledger.as_ref().unwrap().outbox.last().unwrap().request_id,
        before_retry
    );
    finish_walk(
        &mut ledger,
        5,
        crate::native::WalkEnd::Arrived,
        Some(tile(103, 97)),
    );
    snapshot.seed_local_player(local_player(tile(103, 97)));
    assert!(poll(&mut run, &snapshot, &mut ledger, 6).is_pending());
    assert_eq!(run.legs, 1);
    assert!(poll(&mut run, &snapshot, &mut ledger, 7).is_pending());
    assert!(matches!(
        ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        HostEffect::Interaction(_)
    ));
    accept(&mut ledger, 7, 1);
    snapshot.seed_chat_lines(vec![line(2, "Target appears")]);
    assert!(matches!(
        poll(&mut run, &snapshot, &mut ledger, 8),
        Poll::Ready(Ok(_))
    ));
}

#[test]
fn silent_held_response_rechecks_once_the_observed_tick_advances() {
    if api::test_support::local_asset_path(
        "",
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../api/data/game-data/289.json"
        ),
        "revision 289 game data for the seek silence test",
    )
    .is_none()
    {
        return;
    }
    let mut snapshot = snapshot();
    let mut run = run();
    let mut ledger = None;
    assert!(poll(&mut run, &snapshot, &mut ledger, 1).is_pending());
    accept(&mut ledger, 1, 0);
    assert!(poll(&mut run, &snapshot, &mut ledger, 2).is_pending());
    let first = ledger.as_ref().unwrap().outbox.last().unwrap().request_id;
    assert!(poll(&mut run, &snapshot, &mut ledger, 2).is_pending());
    assert_eq!(run.legs, 0);
    assert_eq!(
        ledger.as_ref().unwrap().outbox.last().unwrap().request_id,
        first
    );
    assert!(poll(&mut run, &snapshot, &mut ledger, 3).is_pending());
    assert_eq!(run.legs, 1);
    assert!(poll(&mut run, &snapshot, &mut ledger, 3).is_pending());
    assert_ne!(
        ledger.as_ref().unwrap().outbox.last().unwrap().request_id,
        first
    );
    accept(&mut ledger, 3, 0);
    snapshot.seed_chat_lines(vec![line(1, "Target appears")]);
    assert!(matches!(
        poll(&mut run, &snapshot, &mut ledger, 4),
        Poll::Ready(Ok(_))
    ));

    snapshot.seed_chat_lines(vec![]);
    let mut bounded = self::run();
    bounded.response_since = Some((0, 1));
    bounded.legs = bounded.bound.legs - 1;
    assert!(poll(&mut bounded, &snapshot, &mut ledger, 2).is_pending());
    assert_eq!(bounded.legs, bounded.bound.legs);
    assert!(matches!(
        poll(&mut bounded, &snapshot, &mut ledger, 2),
        Poll::Ready(Err(ActionError::Blocked(_)))
    ));
}

#[test]
fn visible_content_target_finishes_even_without_an_appearance_message() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = snapshot();
    let mut run = run();
    let mut ledger = None;
    let mut npc = api::snapshot::NpcView {
        index: 7,
        r#type: Some(3),
        name: Some("Target".into()),
        actions: vec![Some("Attack".into())],
        tile: tile(101, 100),
        distance: 1,
        animation: -1,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: -1,
        health: 1,
        total_health: 1,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
        level: 0,
        size: 1,
        network: tile(101, 100),
        x: 0,
        z: 0,
        yaw: 0,
    };
    snapshot.seed_npcs(vec![npc.clone()]);
    assert!(poll(&mut run, &snapshot, &mut ledger, 1).is_pending());
    accept(&mut ledger, 1, 0);
    assert!(poll(&mut run, &snapshot, &mut ledger, 2).is_pending());
    npc.r#type = Some(2);
    snapshot.seed_npcs(vec![npc]);
    assert!(matches!(
        poll(&mut run, &snapshot, &mut ledger, 3),
        Poll::Ready(Ok(_))
    ));
    assert!(run.reach.is_none());
    assert!(run.walk.is_none());
}

#[test]
fn unreachable_sector_spends_failed_legs_rechecks_guidance_and_keeps_last_failure() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = snapshot();
    let mut run = run();
    run.direction = Some((-1, -1));
    run.legs = run.bound.legs - 2;
    let mut ledger = None;
    for leg in 0..2 {
        for attempt in 0..3 {
            let tick = 1 + leg * 10 + attempt * 2;
            assert!(poll(&mut run, &snapshot, &mut ledger, tick).is_pending());
            assert!(matches!(request_goals(&ledger).as_slice().len(), 9 | 400));
            finish_walk(&mut ledger, tick, crate::native::WalkEnd::NoPath, None);
            ledger.as_mut().unwrap().walk.as_mut().unwrap().detail =
                Some(format!("failed leg {leg}, attempt {attempt}").into());
            assert!(poll(&mut run, &snapshot, &mut ledger, tick + 1).is_pending());
            if attempt < 2 {
                let request = ledger.as_ref().unwrap().outbox.last().unwrap().request_id;
                assert!(poll(&mut run, &snapshot, &mut ledger, tick + 1).is_pending());
                assert_eq!(
                    ledger.as_ref().unwrap().outbox.last().unwrap().request_id,
                    request
                );
            }
        }
        assert_eq!(run.legs, run.bound.legs - 1 + leg);
        assert_eq!(run.direction, None);
        assert!(run.walk.is_none());
        if leg == 0 {
            assert!(poll(&mut run, &snapshot, &mut ledger, 7).is_pending());
            assert!(matches!(
                ledger.as_ref().unwrap().outbox.last().unwrap().effect,
                HostEffect::Interaction(_)
            ));
            accept(&mut ledger, 7, 20);
            snapshot.seed_chat_lines(vec![line(20, "Direction -1,-1")]);
            assert!(poll(&mut run, &snapshot, &mut ledger, 8).is_pending());
            assert_eq!(
                run.direction, None,
                "stale guidance cannot plan another leg"
            );
            snapshot.seed_chat_lines(vec![line(21, "Direction -1,-1")]);
            assert!(poll(&mut run, &snapshot, &mut ledger, 9).is_pending());
            assert_eq!(run.direction, Some((-1, -1)));
        }
    }
    assert!(
        matches!(
            poll(&mut run, &snapshot, &mut ledger, 17),
            Poll::Ready(Err(ActionError::Blocked(detail)))
                if detail.contains("content-derived") && detail.ends_with("failed leg 1, attempt 2")
        ),
        "only the exhausted seek bound is terminal, with the last walk failure"
    );
}

fn request_goals(ledger: &Option<Box<ledger::Ledger>>) -> &crate::native::WalkGoals {
    let HostEffect::Walk(request) = &ledger.as_ref().unwrap().outbox.last().unwrap().effect else {
        panic!("expected the normal walk owner")
    };
    let goals = request.candidate_goals.as_ref().unwrap();
    assert!(goals.as_slice().iter().all(|goal| {
        goal.x < 100 && goal.z < 100 && goal.x >= 80 && goal.z >= 80 && goal.level == 0
    }));
    goals
}

#[test]
fn no_path_retries_with_a_wider_goal_set_before_accepting_arrival() {
    if !api::test_support::game_data_available() {
        return;
    }
    let snapshot = snapshot();
    let mut run = run();
    run.direction = Some((-1, -1));
    let mut ledger = None;
    assert!(poll(&mut run, &snapshot, &mut ledger, 1).is_pending());
    assert_eq!(request_goals(&ledger).as_slice().len(), 9);
    finish_walk(&mut ledger, 1, crate::native::WalkEnd::NoPath, None);
    assert!(poll(&mut run, &snapshot, &mut ledger, 2).is_pending());
    assert!(poll(&mut run, &snapshot, &mut ledger, 3).is_pending());
    let goals = request_goals(&ledger);
    assert_eq!(goals.as_slice().len(), 400);
    assert_eq!(goals.preferred().len(), 5);
    assert!(goals
        .preferred()
        .iter()
        .all(|goal| { goal.x.abs_diff(100).max(goal.z.abs_diff(100)) == 3 }));
    let arrived = tile(95, 95);
    assert!(goals.fallback().contains(&arrived));
    // Geometry and detour routing are proved in the planner's own tests.
    // Here the script accepts only its current walk owner's arrival receipt.
    finish_walk(
        &mut ledger,
        3,
        crate::native::WalkEnd::Arrived,
        Some(arrived),
    );
    assert!(poll(&mut run, &snapshot, &mut ledger, 4).is_pending());
    assert_eq!(run.legs, 1);
    assert_eq!(run.direction, None);
}

#[test]
fn unchanged_signal_polls_allocate_nothing_and_state_stays_small() {
    // The size tripwire reads no game data, so it runs in every lane.
    let bytes = std::mem::size_of::<Run>();
    eprintln!("SeekRun={bytes}");
    // Measured 1048 bytes on macOS arm64 with the last failure retained (the
    // obstacle-aware leg), plus 64 B headroom.
    assert!(bytes <= 1112, "seek run grew to {bytes} bytes");
    if !api::test_support::game_data_available() {
        return;
    }
    let snapshot = snapshot();
    let mut run = run();
    run.response_since = Some((0, 2));
    let mut ledger = None;
    with_tick(&snapshot, &mut ledger, 2, |tick| {
        context(tick, |cx| {
            let measured = allocation_counter::measure(|| {
                for _ in 0..1000 {
                    assert!(run.poll(cx).is_pending());
                }
            });
            assert_eq!(measured.count_total, 0);
        })
    });
}
