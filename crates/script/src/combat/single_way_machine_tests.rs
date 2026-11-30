//! Single-way combat against an NPC. While an NPC attacked the bot less than
//! 8 ticks ago, the content refuses an attack on any other NPC with "I'm
//! already under attack" (`player_combat.rs2:112-118`; `npc_combat.rs2:367-370`
//! sets the attacker on every NPC attack). These tests pin the machine's
//! reaction: attack the NPC that is hitting the bot when the request may fight
//! it, otherwise hold the attack for the 8-tick window, and end the fight after
//! three refusals with no confirmed attack in between.
use super::*;
use api::snapshot::ChatLineView;

fn say(scene: &mut Scene, sequence: i32, text: &str) {
    scene.snapshot.seed_chat_lines(vec![ChatLineView {
        type_: 0,
        username: None,
        text: text.into(),
        sequence,
    }]);
}

fn attack_on(effect: Option<HostEffect>, index: i32) {
    assert!(
        matches!(&effect, Some(HostEffect::Interaction(InteractReq::Npc { action, index: Some(row), .. }))
            if action == "Attack" && *row == index),
        "expected an Attack on npc {index}, got {:?}",
        effect.map(|_| "another effect")
    );
}

fn has_attack(batch: &DrainedBatch) -> bool {
    (0..batch.len()).any(|index| {
        matches!(
            batch.get(index),
            Some(HostEffect::Interaction(InteractReq::Npc { action, .. })) if action == "Attack"
        )
    })
}

/// Poll once and take the batch; a fight that ended on this poll fails the
/// test with its end and tick instead of a bare "not pending".
fn pending_unless_ended(harness: &mut Harness, scene: &Scene, tick: u64) -> DrainedBatch {
    match harness.poll(&scene.snapshot, tick) {
        Poll::Pending => harness.drain(None),
        other => panic!(
            "the fight ended at tick {tick} after {} counted windows: {other:?}",
            harness.machine.single_way_lines
        ),
    }
}

fn faces_the_bot(row: &mut NpcView) {
    row.target = Some(ActorTargetView {
        kind: ActorKind::Player,
        index: 1,
    });
    row.in_combat = true;
}

/// Two imps: index 7 beside the bot and index 8 three tiles away, so the
/// nearest pick engages 7 first.
fn two_imps() -> Scene {
    let mut scene = Scene::new("imp");
    let mut far = scene.npcs[0].clone();
    far.index = 8;
    far.tile = tile(2603, 3200);
    far.network = far.tile;
    far.distance = 3;
    scene.npcs.push(far);
    scene.refresh();
    scene
}

const REFUSAL: &str = "I'm already under attack!";

#[test]
fn a_refusal_retargets_the_npc_that_is_hitting_the_bot() {
    if !api::test_support::game_data_available() {
        return;
    }
    // Revision 289 says it with "!", the revision-377 check and
    // `player_in_combat_check2` without a mark.
    for (sequence, text) in SINGLE_WAY_NPC_LINES.iter().enumerate() {
        let mut scene = two_imps();
        let mut harness = Harness::new(&scene, scene.request());
        attack_on(harness.pending(&scene, 1), 7);
        faces_the_bot(&mut scene.npcs[1]);
        scene.refresh();
        say(&mut scene, sequence as i32 + 1, text);
        attack_on(harness.pending(&scene, 2), 8);
        assert_eq!(
            harness.machine.engaged,
            Some(ActorRef {
                kind: ActorKind::Npc,
                index: 8
            }),
            "{text:?}"
        );
        assert!(harness.machine.end.is_none(), "{text:?}");
    }
}

/// The NPC in combat with the bot is the one the content allows, so it comes
/// before a nearer NPC that only faces the bot; a later refusal moves on to
/// the other attacker instead of repeating the refused one.
#[test]
fn a_refusal_prefers_the_npc_in_combat_and_then_moves_to_the_other_attacker() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = two_imps();
    let mut chaser = scene.npcs[0].clone();
    chaser.index = 9;
    chaser.tile = tile(2602, 3200);
    chaser.network = chaser.tile;
    chaser.distance = 2;
    scene.npcs.push(chaser);
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
    // 9 is nearer but only faces the bot; 8 is farther and fighting it.
    faces_the_bot(&mut scene.npcs[1]);
    scene.npcs[2].target = scene.npcs[1].target;
    scene.refresh();
    say(&mut scene, 1, REFUSAL);
    attack_on(harness.pending(&scene, 2), 8);
    say(&mut scene, 2, REFUSAL);
    attack_on(harness.pending(&scene, 3), 9);
    // The second refusal falls in the window the first one opened: it
    // retargets but does not count.
    assert_eq!(harness.machine.single_way_lines, 1);
}

#[test]
fn single_way_attacker_retarget_uses_network_coords_for_bounds() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = two_imps();
    let rendered = tile(2601, 3200);
    scene.npcs[1].tile = rendered;
    scene.npcs[1].network = tile(2604, 3200);
    faces_the_bot(&mut scene.npcs[0]);
    scene.refresh();
    let mut request = scene.request();
    request.target = Target::Attacker {
        npcs: true,
        players: false,
    };
    request.search_bounds = Some(Arc::from([api::gather_methods::SceneRegionInput {
        min_x: 2600,
        min_z: 3200,
        max_x: 2601,
        max_z: 3200,
        level: rendered.level,
    }]));
    let mut harness = Harness::new(&scene, request);
    attack_on(harness.pending(&scene, 1), 7);

    faces_the_bot(&mut scene.npcs[1]);
    scene.refresh();
    say(&mut scene, 1, REFUSAL);
    let batch = pending_unless_ended(&mut harness, &scene, 2);
    assert!(
        !has_attack(&batch),
        "the out-of-bounds network attacker is not a retarget"
    );
    assert_eq!(
        harness.machine.engaged,
        Some(ActorRef {
            kind: ActorKind::Npc,
            index: 7,
        })
    );
}

/// The stand gates starting an engagement; an NPC already hitting the bot is
/// reached without it.
#[test]
fn a_refusal_retargets_even_when_the_bot_is_off_its_stand() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = two_imps();
    let mut request = scene.request();
    request.stand = Some(scene.local.player.network);
    let mut harness = Harness::new(&scene, request);
    attack_on(harness.pending(&scene, 1), 7);
    scene.local.player.network = tile(2604, 3200);
    scene.local.player.actor.tile = tile(2604, 3200);
    faces_the_bot(&mut scene.npcs[1]);
    scene.refresh();
    say(&mut scene, 1, REFUSAL);
    attack_on(harness.pending(&scene, 2), 8);
}

#[test]
fn a_refusal_with_no_attacker_holds_the_attack_for_the_eight_tick_window() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
    say(&mut scene, 1, REFUSAL);
    // The line is read at tick 2: no Attack row on ticks 2..=9.
    for tick in 2..=9 {
        let batch = harness.pending_batch(&scene, tick);
        assert!(
            !has_attack(&batch),
            "an attack inside the hold at tick {tick}"
        );
    }
    attack_on(harness.pending(&scene, 10), 7);
    assert!(harness.machine.end.is_none(), "the engagement is kept");
}

#[test]
fn an_attacker_the_request_may_not_fight_is_not_retargeted() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    let mut other = scene.npcs[0].clone();
    other.index = 8;
    other.r#type = Some(scene.data.npc_by_config("cow").unwrap().id as usize);
    other.tile = tile(2599, 3200);
    other.network = other.tile;
    faces_the_bot(&mut other);
    scene.npcs.push(other);
    scene.refresh();
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
    say(&mut scene, 1, REFUSAL);
    for tick in 2..=9 {
        let batch = harness.pending_batch(&scene, tick);
        assert!(
            !has_attack(&batch),
            "an attack inside the hold at tick {tick}"
        );
    }
    assert_eq!(
        harness.machine.engaged,
        Some(ActorRef {
            kind: ActorKind::Npc,
            index: 7
        })
    );
}

#[test]
fn the_third_window_without_a_confirmed_attack_ends_the_fight() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
    // One refusal per hold window: ticks 2, 10 and 18 each open a window, and
    // the third one closes at tick 26.
    for (tick, sequence) in [(2, 1), (10, 2)] {
        say(&mut scene, sequence, REFUSAL);
        pending_unless_ended(&mut harness, &scene, tick);
        assert!(harness.machine.end.is_none(), "ended early at tick {tick}");
    }
    say(&mut scene, 3, REFUSAL);
    for tick in 18..26 {
        pending_unless_ended(&mut harness, &scene, tick);
        assert!(harness.machine.end.is_none(), "ended early at tick {tick}");
    }
    let report = match harness.poll(&scene.snapshot, 26) {
        Poll::Ready(Ok(report)) => report,
        other => panic!("the third window must end the fight, got {other:?}"),
    };
    assert_eq!(
        report.end,
        CombatEnd::Aborted(AbortReason::SingleWayBlocked)
    );
    assert_eq!(
        report.engaged_npc_type,
        scene.npcs[0].r#type.unwrap() as i32
    );
}

/// The live state: a refused click leaves the player's target on the engaged
/// NPC, and no hit lands. The target alone confirms nothing, so the third
/// refusal still ends the fight.
#[test]
fn the_third_window_ends_the_fight_while_the_player_target_stays_the_engaged_npc() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    scene.local.player.actor.target = Some(ActorTargetView {
        kind: ActorKind::Npc,
        index: 7,
    });
    scene.refresh();
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
    for (tick, sequence) in [(2, 1), (10, 2)] {
        say(&mut scene, sequence, REFUSAL);
        pending_unless_ended(&mut harness, &scene, tick);
        assert!(harness.machine.end.is_none(), "ended early at tick {tick}");
        assert_eq!(harness.machine.single_way_lines, sequence as u8);
    }
    say(&mut scene, 3, REFUSAL);
    for tick in 18..26 {
        pending_unless_ended(&mut harness, &scene, tick);
        assert!(harness.machine.end.is_none(), "ended early at tick {tick}");
    }
    let report = match harness.poll(&scene.snapshot, 26) {
        Poll::Ready(Ok(report)) => report,
        other => panic!("the third window must end the fight, got {other:?}"),
    };
    assert_eq!(
        report.end,
        CombatEnd::Aborted(AbortReason::SingleWayBlocked)
    );
}

/// The same refusals with a confirmed attack between them: the count restarts
/// and the fight goes on. The first hit opens the NPC's health-bar window; the
/// second only lowers its health inside an open window.
#[test]
fn a_confirmed_attack_between_refusals_resets_the_count_and_the_fight_continues() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    scene.local.player.actor.target = Some(ActorTargetView {
        kind: ActorKind::Npc,
        index: 7,
    });
    scene.refresh();
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
    say(&mut scene, 1, REFUSAL);
    harness.pending_batch(&scene, 2);
    assert_eq!(harness.machine.single_way_lines, 1);
    // The window opens and the first hit lands: the health bar opens.
    scene.npcs[0].in_combat = true;
    scene.npcs[0].health = 24;
    scene.refresh();
    harness.pending_batch(&scene, 3);
    assert_eq!(harness.machine.single_way_lines, 0);
    say(&mut scene, 2, REFUSAL);
    harness.pending_batch(&scene, 10);
    say(&mut scene, 3, REFUSAL);
    harness.pending_batch(&scene, 18);
    assert_eq!(harness.machine.single_way_lines, 2);
    assert!(harness.machine.end.is_none());
    // A later hit inside the open window lowers the health: the count restarts
    // again, so a fourth and fifth refusal do not end the fight.
    scene.npcs[0].health = 20;
    scene.refresh();
    harness.pending_batch(&scene, 19);
    assert_eq!(harness.machine.single_way_lines, 0);
    say(&mut scene, 4, REFUSAL);
    harness.pending_batch(&scene, 26);
    say(&mut scene, 5, REFUSAL);
    harness.pending_batch(&scene, 34);
    assert_eq!(harness.machine.single_way_lines, 2);
    assert!(harness.machine.end.is_none());
}

/// An open health-bar window with an unchanged health is not a new hit, and
/// neither is a hit seen while the bot targets another NPC.
#[test]
fn an_old_window_and_a_hit_on_a_target_the_bot_does_not_attack_confirm_nothing() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
    // The imp's health bar opens while the bot does not target it (another
    // hit, not ours); then the bot targets it and the first refusal arrives.
    scene.npcs[0].in_combat = true;
    scene.refresh();
    harness.pending_batch(&scene, 2);
    scene.local.player.actor.target = Some(ActorTargetView {
        kind: ActorKind::Npc,
        index: 7,
    });
    scene.refresh();
    say(&mut scene, 1, REFUSAL);
    harness.pending_batch(&scene, 3);
    harness.pending_batch(&scene, 4);
    assert_eq!(harness.machine.single_way_lines, 1);
    // Health drops, but the bot's target is another NPC.
    scene.local.player.actor.target = Some(ActorTargetView {
        kind: ActorKind::Npc,
        index: 8,
    });
    scene.npcs[0].health = 20;
    scene.refresh();
    harness.pending_batch(&scene, 5);
    assert_eq!(harness.machine.single_way_lines, 1);
}

#[test]
fn refusals_inside_a_hold_belong_to_the_attack_the_hold_answers() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
    // The engine can refuse an attack on several ticks of one window.
    for (tick, sequence) in (2..=9).zip(1..) {
        say(&mut scene, sequence, REFUSAL);
        harness.pending_batch(&scene, tick);
        assert!(harness.machine.end.is_none(), "ended at tick {tick}");
    }
    assert_eq!(harness.machine.single_way_lines, 1);
}

#[test]
fn a_hit_on_the_engaged_npc_ends_the_run_of_refusals() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
    say(&mut scene, 1, REFUSAL);
    harness.pending_batch(&scene, 2);
    assert_eq!(harness.machine.single_way_lines, 1);
    // The window lapsed and the attack landed: the player's target is the imp
    // and the imp's health bar opened.
    scene.install();
    scene.npcs[0].in_combat = true;
    scene.npcs[0].health = 26;
    scene.refresh();
    harness.pending_batch(&scene, 3);
    assert_eq!(harness.machine.single_way_lines, 0);
}

#[test]
fn a_refusal_line_is_matched_whole_and_the_player_line_is_not_an_npc_line() {
    if !api::test_support::game_data_available() {
        return;
    }
    for (sequence, text) in [
        // The PvP line has a period and belongs to a player fight.
        "I'm already under attack.",
        "I'm already under attack by a goblin",
        "Someone else is fighting that.",
    ]
    .into_iter()
    .enumerate()
    {
        let mut scene = two_imps();
        let mut harness = Harness::new(&scene, scene.request());
        attack_on(harness.pending(&scene, 1), 7);
        faces_the_bot(&mut scene.npcs[1]);
        scene.refresh();
        say(&mut scene, sequence as i32 + 1, text);
        harness.pending_batch(&scene, 2);
        assert_eq!(
            harness.machine.engaged,
            Some(ActorRef {
                kind: ActorKind::Npc,
                index: 7
            }),
            "{text:?} must not retarget"
        );
        assert_eq!(harness.machine.single_way_lines, 0, "{text:?}");
    }
}

#[test]
fn a_refusal_read_after_the_fight_ended_changes_nothing() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = two_imps();
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
    harness.machine.finish(CombatEnd::Killed, 1);
    faces_the_bot(&mut scene.npcs[1]);
    scene.refresh();
    say(&mut scene, 1, REFUSAL);
    // The wind-down poll may complete the run; the refusal is read either way.
    let _ = harness.poll(&scene.snapshot, 2);
    assert_eq!(harness.machine.single_way_lines, 0);
    assert_eq!(
        harness.machine.engaged,
        Some(ActorRef {
            kind: ActorKind::Npc,
            index: 7
        })
    );
}

/// Four knights hit the bot, as in live run 2 of round 2: the engine allows
/// only the one that attacked last, and that one changes from tick to tick.
fn four_attackers() -> Scene {
    let mut scene = two_imps();
    for (index, x) in [(9, 2602), (10, 2604)] {
        let mut extra = scene.npcs[0].clone();
        extra.index = index;
        extra.tile = tile(x, 3200);
        extra.network = extra.tile;
        extra.distance = (x - 2600).abs();
        scene.npcs.push(extra);
    }
    for row in &mut scene.npcs {
        faces_the_bot(row);
        row.health = 30;
        row.total_health = 30;
    }
    scene.refresh();
    scene
}

/// Refusals on consecutive ticks inside one engine window count once, and the
/// machine still retargets on each of them. Before the window rule the third
/// refusal (tick 4) ended the fight.
#[test]
fn refusals_on_consecutive_ticks_inside_one_window_count_once() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = four_attackers();
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
    // The first refusal is read at tick 2; its window runs through tick 9.
    for (tick, sequence) in (2..=9).zip(1..) {
        say(&mut scene, sequence, REFUSAL);
        let batch = pending_unless_ended(&mut harness, &scene, tick);
        assert!(
            harness.machine.end.is_none(),
            "the fight ended at tick {tick} after {} counted refusals",
            harness.machine.single_way_lines
        );
        assert!(has_attack(&batch), "no retarget attack at tick {tick}");
    }
    assert_eq!(
        harness.machine.single_way_lines, 1,
        "eight refusals in one window count once"
    );
}

/// Three windows in a row with a refusal and no landed hit end the fight, about
/// 24 ticks after the first refusal; refusals inside a window retarget and do
/// not count.
#[test]
fn three_windows_with_refusals_and_no_hit_end_as_single_way_blocked() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = four_attackers();
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
    let mut sequence = 0;
    // Windows open at ticks 2, 10 and 18 (each closes 8 ticks later); a second
    // refusal follows one tick after each opening.
    for tick in 2..26 {
        if matches!(tick, 2 | 3 | 10 | 11 | 18 | 19) {
            sequence += 1;
            say(&mut scene, sequence, REFUSAL);
        }
        pending_unless_ended(&mut harness, &scene, tick);
        assert!(
            harness.machine.end.is_none(),
            "the fight ended at tick {tick}, before the third window closed"
        );
    }
    assert_eq!(harness.machine.single_way_lines, 3);
    let report = match harness.poll(&scene.snapshot, 26) {
        Poll::Ready(Ok(report)) => report,
        other => panic!("the third window must end the fight at tick 26, got {other:?}"),
    };
    assert_eq!(
        report.end,
        CombatEnd::Aborted(AbortReason::SingleWayBlocked)
    );
    assert_eq!(
        report.engaged_npc_type,
        scene.npcs[0].r#type.unwrap() as i32
    );
}

/// A landed hit on the engaged NPC resets the count of windows: two windows,
/// a hit, then two more windows do not end the fight.
#[test]
fn a_landed_hit_resets_the_window_count() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = four_attackers();
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
    let mut sequence = 0;
    for tick in 2..=11 {
        if matches!(tick, 2 | 10) {
            sequence += 1;
            say(&mut scene, sequence, REFUSAL);
        }
        pending_unless_ended(&mut harness, &scene, tick);
        assert!(harness.machine.end.is_none(), "ended at tick {tick}");
    }
    assert_eq!(harness.machine.single_way_lines, 2);
    // The bot targets the engaged NPC and its health drops: a hit landed.
    let engaged = usize::from(harness.machine.engaged.unwrap().index);
    scene.local.player.actor.target = Some(ActorTargetView {
        kind: ActorKind::Npc,
        index: engaged,
    });
    scene
        .npcs
        .iter_mut()
        .find(|row| row.index == engaged)
        .unwrap()
        .health = 20;
    scene.refresh();
    harness.pending_batch(&scene, 12);
    assert_eq!(harness.machine.single_way_lines, 0);
    // Two more windows, with no hit, are one window short of the end.
    for tick in 13..=41 {
        if matches!(tick, 18 | 26) {
            sequence += 1;
            say(&mut scene, sequence, REFUSAL);
        }
        pending_unless_ended(&mut harness, &scene, tick);
        assert!(
            harness.machine.end.is_none(),
            "ended at tick {tick} with {} windows since the hit",
            harness.machine.single_way_lines
        );
    }
    assert_eq!(harness.machine.single_way_lines, 2);
}

/// In single-way combat the first pick takes the NPC that is in combat with
/// the bot over a nearer idle one: the engine would refuse the nearer one.
#[test]
fn the_first_pick_prefers_an_engaged_attacker_over_a_nearer_idle_npc() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = two_imps();
    // 8 is three tiles away and fights the bot; 7 is beside the bot and idle.
    faces_the_bot(&mut scene.npcs[1]);
    scene.refresh();
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 8);
}

/// A multiway map has no such rule, so the nearest pick stays the nearest.
#[test]
fn the_first_pick_stays_nearest_on_a_multiway_map() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = two_imps();
    faces_the_bot(&mut scene.npcs[1]);
    scene.refresh();
    scene.snapshot.seed_world(WorldStateView {
        map_base_x: 2560,
        map_base_z: 3160,
        members: true,
        multi_combat: true,
        ..WorldStateView::default()
    });
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
}

#[test]
fn nearest_npc_pick_uses_network_coords() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = two_imps();
    scene.npcs[0].network = tile(2608, 3200);
    scene.npcs[1].network = tile(2601, 3200);
    scene.refresh();
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 8);
}

/// An NPC that only faces the bot, with no health bar open, has not attacked
/// it; it does not outrank the nearest NPC.
#[test]
fn the_first_pick_ignores_an_npc_that_faces_the_bot_but_is_not_in_combat() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = two_imps();
    faces_the_bot(&mut scene.npcs[1]);
    scene.npcs[1].in_combat = false;
    scene.refresh();
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
}

/// A cow that is not in the request's types and hits the bot, as the poison
/// spider does in the Chronozon den: the imp at index 7 is the listed target.
fn with_cow_blocker(scene: &mut Scene, index: usize, x: i32) {
    let mut cow = scene.npcs[0].clone();
    cow.index = index;
    cow.r#type = Some(scene.data.npc_by_config("cow").unwrap().id as usize);
    cow.tile = tile(x, 3200);
    cow.network = cow.tile;
    cow.distance = (x - 2600).abs();
    cow.health = 8;
    cow.total_health = 8;
    faces_the_bot(&mut cow);
    scene.npcs.push(cow);
    scene.refresh();
}

fn npc_ref(index: u16) -> ActorRef {
    ActorRef {
        kind: ActorKind::Npc,
        index,
    }
}

fn fights_back_npc_intruders(scene: &Scene) -> CombatRequest {
    let mut request = scene.request();
    request.intruder.npc = IntruderRule::FightBack;
    request
}

/// While a den monster the request does not list holds the bot, every attack
/// on the listed target is refused (`player_combat.rs2:115`) and the listed
/// target cannot hit the bot (`npc_combat.rs2:63`, `372-381`). With NPC
/// intruders fought back, the refusal moves the fight to that monster, keeps
/// the listed target suspended, and returns to it when the monster dies.
#[test]
fn a_blocker_the_request_does_not_list_is_fought_and_the_listed_target_resumes() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    with_cow_blocker(&mut scene, 8, 2599);
    let mut harness = Harness::new(&scene, fights_back_npc_intruders(&scene));
    attack_on(harness.pending(&scene, 1), 7);
    say(&mut scene, 1, REFUSAL);
    attack_on(harness.pending(&scene, 2), 8);
    assert_eq!(harness.machine.engaged, Some(npc_ref(8)));
    assert_eq!(harness.machine.suspended, Some(npc_ref(7)));
    assert_eq!(harness.machine.counters.intruders, 1);
    assert!(harness.machine.end.is_none());
    // The blocker is not a listed type, and it stays engaged while it lives.
    for tick in 3..=5 {
        harness.pending_batch(&scene, tick);
        assert_eq!(harness.machine.engaged, Some(npc_ref(8)), "tick {tick}");
        assert!(harness.machine.end.is_none(), "ended at tick {tick}");
    }
    // The blocker dies: the fight returns to the listed target, not ends.
    scene.npcs[1].health = 0;
    scene.refresh();
    harness.pending_batch(&scene, 6);
    assert_eq!(harness.machine.engaged, Some(npc_ref(7)));
    assert_eq!(harness.machine.suspended, None);
    assert!(harness.machine.end.is_none());
    assert_eq!(
        harness.machine.single_way_lines, 0,
        "the refusals the blocker caused ended with it"
    );
}

/// The live Chronozon den has several Poison spiders. A refusal that follows
/// a dead blocker is a new one, so killing three blockers in a row (a refusal
/// window opens for each, with a kill between) never reads as three windows
/// without progress. Before the count restarted at the resume, the third
/// window closed at tick 32 and ended the fight as `SingleWayBlocked`.
#[test]
fn killing_blockers_one_after_another_never_ends_the_fight_as_single_way_blocked() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    for (index, x) in [(8, 2599), (9, 2598), (10, 2597)] {
        with_cow_blocker(&mut scene, index, x);
    }
    // Only the first cow hits the bot; each next one starts when one dies.
    for row in scene.npcs.iter_mut().skip(2) {
        row.target = None;
        row.in_combat = false;
    }
    scene.refresh();
    let mut harness = Harness::new(&scene, fights_back_npc_intruders(&scene));
    attack_on(harness.pending(&scene, 1), 7);
    let mut tick = 2;
    for (cycle, index) in [8_usize, 9, 10].into_iter().enumerate() {
        say(&mut scene, cycle as i32 + 1, REFUSAL);
        attack_on(harness.pending(&scene, tick), index as i32);
        assert_eq!(harness.machine.engaged, Some(npc_ref(index as u16)));
        assert_eq!(harness.machine.single_way_lines, 1, "cycle {cycle}");
        scene.npcs[index - 7].health = 0;
        if let Some(next) = scene.npcs.get_mut(index - 6) {
            faces_the_bot(next);
        }
        scene.refresh();
        tick += 1;
        harness.pending_batch(&scene, tick);
        assert_eq!(harness.machine.engaged, Some(npc_ref(7)), "cycle {cycle}");
        assert_eq!(harness.machine.single_way_lines, 0, "cycle {cycle}");
        assert!(harness.machine.end.is_none(), "cycle {cycle}");
        // The next refusal opens a window of its own.
        tick += 10;
    }
    // Past the close of the third window.
    for _ in 0..12 {
        let _ = pending_unless_ended(&mut harness, &scene, tick);
        tick += 1;
    }
    assert_eq!(harness.machine.engaged, Some(npc_ref(7)));
}

/// The blocker that vanishes without dying does not end the fight either.
#[test]
fn a_blocker_that_leaves_returns_the_fight_to_the_listed_target() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    with_cow_blocker(&mut scene, 8, 2599);
    let mut harness = Harness::new(&scene, fights_back_npc_intruders(&scene));
    attack_on(harness.pending(&scene, 1), 7);
    say(&mut scene, 1, REFUSAL);
    attack_on(harness.pending(&scene, 2), 8);
    scene.npcs.truncate(1);
    scene.refresh();
    for tick in 3..=8 {
        let _ = pending_unless_ended(&mut harness, &scene, tick);
    }
    assert_eq!(harness.machine.engaged, Some(npc_ref(7)));
    assert_eq!(harness.machine.suspended, None);
}

/// A listed NPC that hits the bot is the content-allowed target and comes
/// before an unlisted one, even when the unlisted one is nearer and in combat.
#[test]
fn a_listed_attacker_comes_before_an_unlisted_blocker() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = two_imps();
    let mut harness = Harness::new(&scene, fights_back_npc_intruders(&scene));
    // Nothing hits the bot yet: the nearest imp, 7, is engaged.
    attack_on(harness.pending(&scene, 1), 7);
    // The imp at 8 and the cow at 9 then both hit the bot; the cow is nearer.
    faces_the_bot(&mut scene.npcs[1]);
    scene.refresh();
    with_cow_blocker(&mut scene, 9, 2601);
    say(&mut scene, 1, REFUSAL);
    attack_on(harness.pending(&scene, 2), 8);
    assert_eq!(harness.machine.engaged, Some(npc_ref(8)));
    assert_eq!(harness.machine.suspended, None);
    assert_eq!(harness.machine.counters.intruders, 0);
}

/// A monster that only faces the bot, as the skeleton behind the den's
/// closed gate does, has no route to it in the posted reach flood and cannot
/// be the one that hits it. A farther monster with a route is taken instead.
#[test]
fn a_blocker_with_no_route_to_the_bot_is_not_fought() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    let here = scene.local.player.actor.tile;
    let penned = tile(here.x + 3, here.z);
    with_cow_blocker(&mut scene, 8, penned.x);
    with_cow_blocker(&mut scene, 9, here.x - 5);
    let reach = flood_view(tile(here.x - 10, here.z - 10), 32, &pen_flags(penned), here);
    let mut harness = Harness::new_with_reach(&scene, fights_back_npc_intruders(&scene), reach);
    attack_on(harness.pending(&scene, 1), 7);
    say(&mut scene, 1, REFUSAL);
    attack_on(harness.pending(&scene, 2), 9);
    assert_eq!(harness.machine.engaged, Some(npc_ref(9)));
    assert_eq!(harness.machine.suspended, Some(npc_ref(7)));
}

/// The NPC that attacked last holds the single-way lock: every other NPC is
/// refused while it attacks. It is taken before a nearer NPC that attacked
/// earlier (live run gm2: three NPCs hit the bot and the fight alternated
/// between two of them while the third held the lock).
#[test]
fn the_blocker_that_attacked_last_is_taken_before_a_nearer_one() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    with_cow_blocker(&mut scene, 8, 2599);
    with_cow_blocker(&mut scene, 9, 2596);
    let mut harness = Harness::new(&scene, fights_back_npc_intruders(&scene));
    attack_on(harness.pending(&scene, 1), 7);
    // The near cow attacks at tick 2, the far cow at tick 3.
    scene.npcs[1].animation = scene.melee_seq();
    scene.npcs[1].animation_frame = 0;
    scene.refresh();
    harness.pending_batch(&scene, 2);
    scene.npcs[1].animation = -1;
    scene.npcs[2].animation = scene.melee_seq();
    scene.npcs[2].animation_frame = 0;
    scene.refresh();
    harness.pending_batch(&scene, 3);
    say(&mut scene, 1, REFUSAL);
    attack_on(harness.pending(&scene, 4), 9);
    assert_eq!(harness.machine.engaged, Some(npc_ref(9)));
}

/// The same order holds between a listed attacker and a blocker: the one that
/// attacked last is the one that holds the lock, listed or not.
#[test]
fn a_blocker_that_attacked_after_a_listed_attacker_is_taken_first() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = two_imps();
    with_cow_blocker(&mut scene, 9, 2596);
    let mut harness = Harness::new(&scene, fights_back_npc_intruders(&scene));
    // Nothing attacks yet: the nearest imp, 7, is engaged.
    attack_on(harness.pending(&scene, 1), 7);
    // The listed imp at 8 attacks at tick 2, the cow at tick 3.
    faces_the_bot(&mut scene.npcs[1]);
    scene.npcs[1].animation = scene.melee_seq();
    scene.npcs[1].animation_frame = 0;
    scene.refresh();
    harness.pending_batch(&scene, 2);
    scene.npcs[1].animation = -1;
    scene.npcs[2].animation = scene.melee_seq();
    scene.npcs[2].animation_frame = 0;
    scene.refresh();
    harness.pending_batch(&scene, 3);
    say(&mut scene, 1, REFUSAL);
    attack_on(harness.pending(&scene, 4), 9);
    assert_eq!(harness.machine.suspended, Some(npc_ref(7)));
}

/// With the default NPC rule (`Ignore`) the same blocker is not fought: the
/// attack is held for the window and three windows end the fight.
#[test]
fn an_ignored_npc_intruder_is_not_fought() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    with_cow_blocker(&mut scene, 8, 2599);
    assert_eq!(scene.request().intruder.npc, IntruderRule::Ignore);
    let mut harness = Harness::new(&scene, scene.request());
    attack_on(harness.pending(&scene, 1), 7);
    say(&mut scene, 1, REFUSAL);
    for tick in 2..=9 {
        assert!(!has_attack(&harness.pending_batch(&scene, tick)));
    }
    assert_eq!(harness.machine.engaged, Some(npc_ref(7)));
    assert_eq!(harness.machine.suspended, None);
}

/// A monster with no Attack option is never taken as a blocker.
#[test]
fn a_blocker_without_the_attack_option_is_not_fought() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    with_cow_blocker(&mut scene, 8, 2599);
    scene.npcs[1].actions = vec![None; 5];
    scene.refresh();
    let mut harness = Harness::new(&scene, fights_back_npc_intruders(&scene));
    attack_on(harness.pending(&scene, 1), 7);
    say(&mut scene, 1, REFUSAL);
    for tick in 2..=9 {
        assert!(!has_attack(&harness.pending_batch(&scene, tick)));
    }
    assert_eq!(harness.machine.engaged, Some(npc_ref(7)));
}

/// The fight with the blocker gets the same window budget: a blocker whose
/// attacks are refused as well, with nothing to retarget, ends the fight.
#[test]
fn a_blocker_fight_that_never_lands_still_ends_as_single_way_blocked() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = Scene::new("imp");
    with_cow_blocker(&mut scene, 8, 2599);
    // The imp cannot hit the bot, so the cow is the only attacker: after the
    // retarget there is no other NPC, and every later refusal holds.
    scene.npcs[0].target = None;
    scene.npcs[0].in_combat = false;
    scene.refresh();
    let mut harness = Harness::new(&scene, fights_back_npc_intruders(&scene));
    let _ = harness.pending(&scene, 1);
    let mut sequence = 0;
    let mut ended = None;
    for tick in 2..=40 {
        if matches!(tick, 2 | 10 | 18) {
            sequence += 1;
            say(&mut scene, sequence, REFUSAL);
        }
        match harness.poll(&scene.snapshot, tick) {
            Poll::Pending => {
                harness.drain(None);
            }
            Poll::Ready(Ok(report)) => {
                ended = Some((tick, report.end));
                break;
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(
        ended.map(|(_, end)| end),
        Some(CombatEnd::Aborted(AbortReason::SingleWayBlocked)),
        "ended {ended:?}"
    );
}

/// An NPC the request lists is never a blocker. Three listed imps: 7 is
/// engaged, 8 attacks, then 9 attacks and holds the lock. The refusal makes
/// the machine fight 9 as a listed target: nothing is suspended, no intruder
/// is counted, and the spell order is not parked. Before the blocker pick
/// skipped listed types, the farther imp 9 (newer evidence) won over the
/// nearer imp 8 as a blocker and suspended imp 7.
#[test]
fn the_newest_listed_attacker_is_a_listed_target_and_never_a_blocker() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut scene = two_imps();
    let mut newest = scene.npcs[1].clone();
    newest.index = 9;
    newest.tile = tile(2605, 3200);
    newest.network = newest.tile;
    newest.distance = 5;
    scene.npcs.push(newest);
    scene.refresh();
    let mut harness = Harness::new(&scene, fights_back_npc_intruders(&scene));
    attack_on(harness.pending(&scene, 1), 7);
    faces_the_bot(&mut scene.npcs[1]);
    scene.npcs[1].animation = scene.melee_seq();
    scene.npcs[1].animation_frame = 0;
    scene.refresh();
    harness.pending_batch(&scene, 2);
    scene.npcs[1].animation = -1;
    faces_the_bot(&mut scene.npcs[2]);
    scene.npcs[2].animation = scene.melee_seq();
    scene.npcs[2].animation_frame = 0;
    scene.refresh();
    harness.pending_batch(&scene, 3);
    say(&mut scene, 1, REFUSAL);
    attack_on(harness.pending(&scene, 4), 9);
    assert_eq!(harness.machine.engaged, Some(npc_ref(9)));
    assert_eq!(
        harness.machine.suspended, None,
        "the newest attacker is in the request, so it must not become a blocker"
    );
    assert_eq!(harness.machine.counters.intruders, 0);
    // Its death is the kill of a listed target: the fight is done. Before the
    // fix it resumed the suspended imp 7 instead.
    scene.npcs[2].health = 0;
    scene.refresh();
    let report = harness.ready(&scene, 5);
    assert_eq!(report.end, CombatEnd::Killed);
}

/// One poll, measured; its effects are drained after the measurement.
fn poll_allocations(harness: &mut Harness, scene: &Scene, tick: u64) -> (u64, u64) {
    let measured = allocation_counter::measure(|| {
        assert!(matches!(harness.poll(&scene.snapshot, tick), Poll::Pending));
    });
    harness.drain(None);
    (measured.count_total, measured.bytes_total)
}

/// A scene over a small synthetic selected-data set: an imp (type 7) and a cow
/// (type 8), both with the Attack option, one melee sequence, and empty item,
/// consumption and pickpocket tables. It needs no local game data, so the
/// allocation budget below runs on hosted CI.
fn synthetic_scene() -> Scene {
    let npcs: Vec<_> = [(7, "imp"), (8, "cow")]
        .into_iter()
        .map(|(id, config)| {
            serde_json::json!({
                "id": id, "config": config, "display": config, "ops": ["Attack"],
                "size": 1, "wanderrange": 0, "maxrange": 1, "attackrange": 1,
                "huntrange": 1, "vislevel": 1, "hitpoints": 30,
                "attack": 1, "defence": 1, "magic": 1, "damagetype": null,
                "attackbonus": 0, "rangeattack": 0, "magicattack": 0,
                "stabdefence": 0, "slashdefence": 0, "crushdefence": 0,
                "magicdefence": 0, "rangedefence": 0, "max_dealt": 1000,
                "attackrate": 4
            })
        })
        .collect();
    let data: Arc<SelectedGameData> = Arc::new(
        serde_json::from_value(serde_json::json!({
            "schema_version": 5, "revision": 289,
            "items": [], "consumption": [], "pickpocket": [],
            "npc_names": {"combat_facts_version": 2, "rows": npcs},
            "style_seqs": [{"seq_id": 10, "style": 1}]
        }))
        .unwrap(),
    );
    let tables = CombatTables::build(Arc::clone(&data)).unwrap();
    let at = tile(2600, 3200);
    let npc = NpcView {
        index: 7,
        r#type: Some(7),
        name: Some("imp".into()),
        actions: vec![Some("Attack".into())],
        tile: tile(2601, 3200),
        distance: 1,
        animation: -1,
        animation_frame: -1,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: -1,
        health: 30,
        total_health: 30,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
        level: 1,
        size: 1,
        network: tile(2601, 3200),
        x: 0,
        z: 0,
        yaw: 0,
    };
    let mut scene = Scene {
        data,
        tables,
        snapshot: GameSnapshot::new(),
        npcs: vec![npc],
        players: Vec::new(),
        local: LocalPlayerView {
            player: PlayerView {
                index: 1,
                network: at,
                actor: actor(at),
                combat_level: 60,
                skill_level: 0,
                headicons: 0,
                weapon: None,
            },
            energy: 100,
            weight: 0,
            animation_update: None,
        },
        stats: (0..25)
            .map(|index| StatView {
                index,
                name: String::new(),
                effective: if index == 5 { 1 } else { 40 },
                base: if index == 5 { 1 } else { 40 },
                xp: 0,
                used: api::snapshot::stat_used(index as usize),
            })
            .collect(),
        varps: vec![VarpView {
            index: super::super::super::OPTION_NODEF,
            value: 0,
        }],
        inventory: Vec::new(),
        equipment: Vec::new(),
        wilderness: None,
        globals: crate::native::PvpGlobals::fail_closed(),
    };
    scene.refresh();
    scene
}

/// Allocation budget of the single-way paths with the debug trace off. A poll
/// that only reads a refusal (the hold) allocates nothing. A poll that sends
/// an attack (the engagement of a blocker, the return to the listed target)
/// allocates what any attack costs, the request text, and nothing more:
/// the refusal trace formats lazily and collects no threat or hitting-bot
/// list. It runs over `synthetic_scene`, so it needs no local game data and
/// runs on hosted CI too.
#[test]
fn single_way_refusal_blocker_engagement_and_resume_allocate_nothing_with_debug_off() {
    assert!(
        !api::hostlog::enabled(api::hostlog::Category::ScriptTrace),
        "the budget is for a run with the ScriptTrace category off"
    );
    // The hold: a refusal with no attacker and no blocker.
    let mut scene = synthetic_scene();
    let mut harness = Harness::new(&scene, fights_back_npc_intruders(&scene));
    attack_on(harness.pending(&scene, 1), 7);
    say(&mut scene, 1, REFUSAL);
    assert_eq!(poll_allocations(&mut harness, &scene, 2), (0, 0), "hold");
    assert_eq!(harness.machine.suspended, None);
    // A blocker: the first attack, the refusal that engages the blocker,
    // and the blocker's death that returns to the listed target.
    let mut scene = synthetic_scene();
    with_cow_blocker(&mut scene, 8, 2599);
    let mut harness = Harness::new(&scene, fights_back_npc_intruders(&scene));
    let first = poll_allocations(&mut harness, &scene, 1);
    say(&mut scene, 1, REFUSAL);
    let engage = poll_allocations(&mut harness, &scene, 2);
    assert_eq!(harness.machine.suspended, Some(npc_ref(7)));
    scene.npcs[1].health = 0;
    scene.refresh();
    let resume = poll_allocations(&mut harness, &scene, 6);
    assert_eq!(harness.machine.engaged, Some(npc_ref(7)));
    assert_eq!(harness.machine.suspended, None);
    // Budget: the hold and the resume allocate nothing. An attack request
    // costs the first poll's allocations (measured 2 allocations, 9 bytes:
    // the request text), and the engagement of the blocker adds nothing.
    assert!(first.0 <= 2 && first.1 <= 16, "first {first:?}");
    assert!(
        engage.0 <= first.0 && engage.1 <= first.1,
        "engage {engage:?} first {first:?}"
    );
    assert_eq!(resume, (0, 0), "resume");
}
