use super::emit::PendingEmit;
use super::exec::{StepExec, StepPoll};
use super::exec_interact::{ApproachState, UseExec};
use super::exec_lookup::find_nearest_loc;
use super::registry::bundled_quest;
use super::schema::TargetKind;
use api::obj_names::ItemDefView;
use api::quest_progress::EvidenceStamp;
use api::selected::ClientRevision;
use api::selected::RunKey;
use api::snapshot::{
    GameSnapshot, ItemActionFamily, ItemContainer, ItemView, LocLayer, LocView, SnapshotView,
    WorldTile,
};

fn make_loc(id: i32, name: &str, action: &str, tile: WorldTile) -> LocView {
    LocView {
        typecode: 0,
        info: 0,
        id,
        name: Some(name.to_owned()),
        description: None,
        actions: vec![Some(action.to_owned())],
        tile,
        layer: LocLayer::Ground,
        shape: 10,
        angle: 0,
        width: 1,
        length: 1,
        footprint_width: 1,
        footprint_length: 1,
        block_walk: true,
        block_range: true,
        active: true,
        animation: -1,
        map_function: -1,
        map_scene: -1,
        force_approach: 0,
    }
}

fn snap_view(snap: &GameSnapshot) -> SnapshotView<'_> {
    SnapshotView::new(
        Some(snap),
        EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 1,
            sequence: 1,
        },
    )
}

#[test]
fn find_nearest_loc_respects_anchor_distance_cap_and_level() {
    let mut snap = GameSnapshot::default();
    snap.seed_ingame(2);
    snap.seed_tile(WorldTile {
        x: 2764,
        z: 3403,
        level: 0,
    });
    snap.seed_locs(vec![
        make_loc(
            1530,
            "Door",
            "Open",
            WorldTile {
                x: 2816,
                z: 3438,
                level: 0,
            },
        ),
        make_loc(
            1531,
            "Door",
            "Open",
            WorldTile {
                x: 2763,
                z: 3402,
                level: 1,
            },
        ),
    ]);
    let view = snap_view(&snap);
    let anchor = WorldTile {
        x: 2763,
        z: 3402,
        level: 0,
    };
    assert!(
        find_nearest_loc(&view, None, None, Some("Door"), Some("Open"), Some(anchor)).is_none(),
        "distant or wrong-level doors must not match an anchored lookup"
    );

    snap.seed_locs(vec![make_loc(
        71,
        "Large door",
        "Open",
        WorldTile {
            x: 2763,
            z: 3402,
            level: 0,
        },
    )]);
    let view = snap_view(&snap);
    let found = find_nearest_loc(
        &view,
        None,
        None,
        Some("Large door"),
        Some("Open"),
        Some(anchor),
    );
    assert_eq!(found.map(|l| l.id), Some(71));
}

#[test]
fn use_exec_repeat_zero_stops_when_unconsumed_without_skip_if() {
    let Ok(selected) = api::game_data::for_revision(ClientRevision::R289) else {
        return;
    };
    let key_id = super::schema::resolve_item_id(&selected, "excalibur").expect("excalibur id");
    let mut snap = GameSnapshot::default();
    snap.seed_ingame(2);
    snap.seed_inventory(
        vec![ItemView {
            def: ItemDefView {
                id: key_id,
                name: Some("Excalibur".to_owned()),
                stackable: false,
                members: true,
                base_value: 1,
                noted: false,
                certificate_link: -1,
                certificate_template: -1,
            },
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 1,
            actions: vec![None, None, None, None, Some("Drop".to_owned())],
            component_id: 3214,
        }],
        28,
    );
    let view = snap_view(&snap);

    let mut unconsumed_no_skip = UseExec {
        item: "excalibur".to_owned(),
        target_kind: TargetKind::Loc,
        target: Some("Giant crystal".to_owned()),
        target_id: None,
        tile: None,
        radius: 3,
        approach: ApproachState {
            approached: true,
            ..ApproachState::default()
        },
        dialogue: None,
        choices: Vec::new(),
        accepted_tick: Some(10),
        accepted_chat_seq: 0,
        last_tile: None,
        arrived_tick: Some(10),
        retries: 0,
        repeat: Some(0),
        skip_if_missing: false,
        has_skip_if: false,
        pre_use_count: Some(1),
        pre_target_count: None,
        uses_done: 1,
        last_npc_index: None,
        unreachable_npcs: Vec::new(),
        emit: PendingEmit::new(),
    };
    assert_eq!(
        unconsumed_no_skip.after_use_cycle_for_test(&selected, &view),
        StepPoll::Done
    );

    let mut unconsumed_with_skip = UseExec {
        has_skip_if: true,
        ..unconsumed_no_skip
    };
    assert_eq!(
        unconsumed_with_skip.after_use_cycle_for_test(&selected, &view),
        StepPoll::Working {
            in_combat: false,
            neural: false,
        }
    );
    assert!(StepExec::Use(unconsumed_with_skip).can_skip_now(&view));
}

#[test]
fn barcrawl_has_all_ten_bars_and_arthur_uses_large_door() {
    let barcrawl = bundled_quest("barcrawl").expect("barcrawl bundled");
    assert!(barcrawl.extra_coins >= 350);
    let seq1 = &barcrawl.sequences[1];
    let talk_count = seq1
        .steps
        .iter()
        .filter(|s| matches!(s, super::schema::QuestStep::Talk { .. }))
        .count();
    assert_eq!(talk_count, 11, "10 bars + 1 final guard turn-in");

    let arthur = bundled_quest("arthur").expect("arthur bundled");
    let has_large_door = arthur.sequences.iter().any(|seq| {
        seq.steps.iter().any(|step| {
            matches!(
                step,
                super::schema::QuestStep::Interact {
                    name: Some(name),
                    ..
                } if name == "Large door"
            )
        })
    });
    assert!(has_large_door, "arthur exit step should target Large door");
}

#[test]
fn romeojuliet_does_not_bank_acquire_quest_items_and_covers_cadava_spawn() {
    let doc = bundled_quest("romeojuliet").expect("romeojuliet bundled");
    let forbidden_bank_items = ["julietmessage", "cadava", "cadavaberries"];
    for seq in &doc.sequences {
        for step in &seq.steps {
            if let super::schema::QuestStep::Acquire { item, method, .. } = step {
                if *method == crate::acquire::AcquireMethod::Bank {
                    assert!(
                        !forbidden_bank_items.contains(&item.as_str()),
                        "romeojuliet must not hard-require bank stock for {item}"
                    );
                }
            }
        }
    }

    let stage50 = doc
        .sequences
        .iter()
        .find(|seq| seq.stage == 50)
        .expect("romeojuliet stage 50");
    let covers_real_cadava_spawn = stage50.steps.iter().any(|step| match step {
        super::schema::QuestStep::Interact {
            target_kind: TargetKind::Ground,
            name: Some(name),
            tile: Some([x, z, level]),
            radius,
            ..
        } if name == "Cadava berries" && *level == 0 => {
            (3277_i32 - *x).abs().max((3370_i32 - *z).abs()) <= *radius
        }
        _ => false,
    });
    assert!(
        covers_real_cadava_spawn,
        "romeojuliet stage 50 cadavaberries ground-take must cover real 289 spawn (3277, 3370, 0)"
    );
}

#[test]
fn quester_card_reads_031_schema_version_3_and_ignores_removed_fields() {
    use super::card::{parse_quest_list, parse_walk_opts, CARD};
    use crate::native::{SettingsBag, WalkBit};
    assert!(CARD.reads_saved_schema(3));
    assert!(CARD.reads_saved_schema(4));
    assert!(!CARD.reads_saved_schema(2));
    let mut bag = SettingsBag::new();
    bag.insert("max_deaths".into(), serde_json::json!(3));
    bag.insert("include_draft_guides".into(), serde_json::json!(false));
    bag.insert("quests".into(), serde_json::json!([]));
    bag.insert("allow_teleports".into(), serde_json::json!(true));
    bag.insert("allow_wilderness".into(), serde_json::json!(false));
    assert_eq!(
        parse_quest_list(&bag).expect("parse empty quest list"),
        Vec::<String>::new()
    );
    let opts = parse_walk_opts(&bag);
    assert_eq!(opts.allow_teleports, WalkBit::Allow);
    assert_eq!(opts.allow_wilderness, WalkBit::Forbid);
}

#[test]
fn imp_catcher_skips_equip_and_combat_and_requires_no_preflight_food_when_beads_held() {
    let doc = bundled_quest("imp").expect("imp bundled");
    assert!(
        doc.food_hp.is_none(),
        "imp preflight must not require food when beads are already held"
    );
    assert!(
        doc.gear.is_none(),
        "imp preflight must not require melee gear when beads are already held"
    );
    let seq1 = doc
        .sequences
        .iter()
        .find(|seq| seq.stage == 1)
        .expect("imp stage 1");
    let expect_all_four = |skip: Option<&super::schema::SkipCondition>, label: &str| {
        let cond = skip.unwrap_or_else(|| panic!("imp stage 1 {label} must have skip_if"));
        assert_eq!(
            cond.all.len(),
            4,
            "imp stage 1 {label} skip_if must require all 4 beads"
        );
        assert!(
            cond.any.is_empty(),
            "imp stage 1 {label} skip_if must not use inverted any/lacks"
        );
        for item in ["red_bead", "yellow_bead", "black_bead", "white_bead"] {
            assert!(
                cond.all.iter().any(|c| c.has_item.as_deref() == Some(item)),
                "imp stage 1 {label} skip_if missing has_item {item}"
            );
        }
    };
    let equip = seq1
        .steps
        .iter()
        .find_map(|s| match s {
            super::schema::QuestStep::Equip { skip_if, .. } => Some(skip_if.as_ref()),
            _ => None,
        })
        .expect("imp stage 1 equip step");
    expect_all_four(equip, "equip");
    let combat = seq1
        .steps
        .iter()
        .find_map(|s| match s {
            super::schema::QuestStep::Combat { skip_if, .. } => Some(skip_if.as_ref()),
            _ => None,
        })
        .expect("imp stage 1 combat step");
    expect_all_four(combat, "combat");
}

struct QuietOutput;

impl crate::native::NativeOutput for QuietOutput {
    fn status(&mut self, _status: crate::native::ScriptStatus) {}
    fn paint(&mut self, _paint: std::sync::Arc<crate::paint::ScriptPaint>) {}
    fn log(&mut self, _level: api::hostlog::Level, _message: &str) {}
    fn settings_applied(&mut self, _revision: u64) {}
}

fn poll_dialogue_at(
    drive: &mut super::dialogue::DialogueDrive,
    snapshot: &GameSnapshot,
    tick: u64,
) -> super::dialogue::DialoguePoll {
    let run = RunKey {
        slot: 1,
        run: 1,
        session: 1,
    };
    let mut ledger = None;
    let mut output = QuietOutput;
    crate::native::with_test_tick(
        crate::native::HostFrame::for_test(
            None,
            Some(snapshot),
            None,
            crate::CompiledTick::default(),
        ),
        (
            EvidenceStamp {
                run,
                tick,
                sequence: tick,
            },
            ClientRevision::R289,
        ),
        (std::time::Duration::ZERO, std::time::Instant::now()),
        &mut ledger,
        &mut output,
        |native| drive.poll(native.actions, &mut native.cx),
    )
}

#[test]
fn unrelated_chat_does_not_restart_the_closed_dialogue_timer() {
    use super::dialogue::{DialogueDrive, DialoguePoll};
    let mut drive = DialogueDrive::new(Vec::new());
    let mut open = GameSnapshot::default();
    open.seed_ingame(2);
    open.seed_chat_modal(1, vec!["Hello there".to_owned()]);
    assert_eq!(
        poll_dialogue_at(&mut drive, &open, 1),
        DialoguePoll::Working
    );
    assert!(drive.saw_open());

    let closed_at = 2;
    let mut sequence = 0;
    let mut outcomes = Vec::new();
    for tick in closed_at..=10 {
        let mut closed = GameSnapshot::default();
        closed.seed_ingame(2);
        closed.seed_chat_modal(-1, Vec::new());
        if (tick - closed_at) % 3 == 0 {
            sequence += 1;
        }
        closed.seed_chat_lines(vec![api::snapshot::ChatLineView {
            type_: 0,
            username: None,
            text: "Someone shouted".into(),
            sequence,
        }]);
        outcomes.push(poll_dialogue_at(&mut drive, &closed, tick));
    }
    let finished = outcomes.iter().position(|o| *o == DialoguePoll::Done);
    assert_eq!(finished, Some(8), "{outcomes:?}");
}

#[test]
fn use_exec_skips_unreachable_npc_and_resets_retries_on_repeat_progress() {
    let Ok(selected) = api::game_data::for_revision(ClientRevision::R289) else {
        return;
    };
    let shears_id = super::schema::resolve_item_id(&selected, "shears").expect("shears id");
    let mut snap = GameSnapshot::default();
    snap.seed_ingame(2);
    snap.seed_tile(WorldTile {
        x: 3196,
        z: 3267,
        level: 0,
    });
    let sheep = |index: usize, x: i32, z: i32| api::snapshot::NpcView {
        index,
        r#type: Some(43),
        name: Some("Sheep".to_owned()),
        actions: vec![Some("Shear".to_owned())],
        tile: WorldTile { x, z, level: 0 },
        distance: 1,
        animation: -1,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: 0,
        health: 0,
        total_health: 0,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
        level: 0,
        size: 1,
        network: WorldTile { x, z, level: 0 },
        x: 0,
        z: 0,
        yaw: 0,
    };
    snap.seed_npcs(vec![sheep(7, 3197, 3267), sheep(11, 3199, 3267)]);
    snap.seed_inventory(
        vec![ItemView {
            def: ItemDefView {
                id: shears_id,
                name: Some("Shears".to_owned()),
                stackable: false,
                members: false,
                base_value: 1,
                noted: false,
                certificate_link: -1,
                certificate_template: -1,
            },
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 1,
            actions: vec![],
            component_id: 3214,
        }],
        28,
    );
    let view = snap_view(&snap);

    let first =
        super::exec_lookup::find_npc_excluding(&view, Some(&selected), "Sheep", None, None, &[])
            .expect("nearest sheep");
    assert_eq!(first.index, 7);

    let second =
        super::exec_lookup::find_npc_excluding(&view, Some(&selected), "Sheep", None, None, &[7])
            .expect("reachable sheep");
    assert_eq!(second.index, 11);

    let fallback = super::exec_lookup::find_npc_excluding(
        &view,
        Some(&selected),
        "Sheep",
        None,
        None,
        &[7, 11],
    )
    .expect("fallback sheep");
    assert_eq!(fallback.index, 7);

    let mut exec = UseExec {
        item: "shears".to_owned(),
        target_kind: TargetKind::Npc,
        target: Some("Sheep".to_owned()),
        target_id: None,
        tile: None,
        radius: 1,
        approach: ApproachState {
            approached: true,
            ..ApproachState::default()
        },
        dialogue: None,
        choices: Vec::new(),
        accepted_tick: Some(10),
        accepted_chat_seq: 0,
        last_tile: None,
        arrived_tick: Some(10),
        retries: 5,
        repeat: Some(0),
        skip_if_missing: false,
        has_skip_if: true,
        pre_use_count: Some(1),
        pre_target_count: None,
        uses_done: 1,
        last_npc_index: Some(11),
        unreachable_npcs: vec![7],
        emit: PendingEmit::new(),
    };
    assert_eq!(
        exec.after_use_cycle_for_test(&selected, &view),
        StepPoll::Working {
            in_combat: false,
            neural: false,
        }
    );
    assert_eq!(exec.retries, 0);
    assert!(exec.unreachable_npcs.is_empty());
}
