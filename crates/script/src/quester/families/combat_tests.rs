use super::super::tests::compile_with_tree_crossing;
use super::*;
use crate::native::{WalkCancelReason, WalkEnd};
use crate::quester::compile::{decode_args, CompileContext, PredicateContext, StepOutcome};
use crate::quester::loadouts::LoadoutOverlay;
use crate::quester::progress::CompiledProgress;
use api::game_data::SelectedGameData;
use api::quest_facts::QuestCatalog;
use api::quest_progress::EvidenceStamp;
use api::selected::{ClientRevision, FactKey, RunKey, Truth};
use api::snapshot::{GameSnapshot, GroundItemView, QuestListStatus, QuestStatusView, SnapshotView};
use std::collections::HashMap;
use std::sync::Arc;

fn report(end: CombatEnd) -> CombatReport {
    CombatReport {
        end,
        evidence: EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 12,
            sequence: 5,
        },
        engaged: None,
        engaged_npc_type: -1,
        ticks: 1,
        swings: 0,
        casts: 0,
        damage_taken: 0,
        food: 0,
        prayer_doses: 0,
        boost_doses: 0,
        antifire_doses: 0,
        hits_while_protected: 0,
        protect_switches: 0,
        intruders: 0,
        ammo_pickups: 0,
        restorations: 0,
        locked_ticks: 0,
        multi_op_plans: 0,
        melee_mode_fallback: None,
        flick_resets: 0,
        flick_misses: 0,
        flick_fallback: false,
        pvp_blocked: 0,
        pvp_source: None,
        kill_line_seen: false,
        switches: 0,
        switch_failed: 0,
        active_style: crate::combat::Style::Melee,
    }
}

#[test]
fn quester_guard_food_operations_map_to_held_actions() {
    let eat = guard_interaction(&GuardOp::Eat {
        name: Arc::from("Lobster"),
    });
    assert!(matches!(
        eat,
        Some(InteractReq::Held {
            name,
            action,
            slot: None,
            target_item_id: None,
        }) if name == "Lobster" && action == "Eat"
    ));

    let drink = guard_interaction(&GuardOp::Drink {
        name: Arc::from("Prayer potion"),
        kind: crate::combat::tables::PotionKind::Prayer,
    });
    assert!(matches!(
        drink,
        Some(InteractReq::Held {
            name,
            action,
            slot: None,
            target_item_id: None,
        }) if name == "Prayer potion" && action == "Drink"
    ));
}

#[test]
fn combat_table_preparation_retains_each_selected_revision() {
    let progress = CompiledProgress {
        binding: FactKey::new("journal:combat_revision"),
        role: None,
        colour_not_started: FactKey::new("combat_revision:0"),
        colour_in_progress: FactKey::new("combat_revision:1"),
        colour_complete: FactKey::new("combat_revision:2"),
        stage_keys: Arc::from([]),
        rules: Arc::from([]),
        flags: Arc::from([]),
        monotonic: false,
    };
    let areas = HashMap::new();
    let loadouts = LoadoutOverlay::new(Arc::from([]), Arc::from([]));
    let recipes = HashMap::new();
    let path = FactKey::new("combat_revision");
    let has_local_legacy_data = api::test_support::game_data_available();
    for revision in [
        ClientRevision::R274,
        ClientRevision::R289,
        ClientRevision::R377,
    ] {
        if revision == ClientRevision::R377
            && !crate::native::has_local_game_data_for_test(revision)
        {
            continue;
        }
        if revision != ClientRevision::R377 && !has_local_legacy_data {
            continue;
        }
        let data = api::game_data::for_revision(revision).unwrap();
        let quests = QuestCatalog::from_identity(data.quest_identity()).unwrap();
        let cx = fixture_compile_context(
            &data, &quests, &progress, &areas, &loadouts, &recipes, &path,
        );
        let tables = build_tables(&cx).expect("prepare the selected revision's combat tables");
        assert!(Arc::ptr_eq(tables.selected(), &data), "{revision:?}");
    }
}

#[test]
fn open_tactic_defaults_auto_retaliate_on() {
    let args: TacticArgs = serde_json::from_value(serde_json::json!({
        "kind": "open",
        "style": "melee",
        "engage_radius": 6
    }))
    .unwrap();
    assert!(args.auto_retaliate);

    let args: TacticArgs = serde_json::from_value(serde_json::json!({
        "kind": "open",
        "style": "melee",
        "engage_radius": 6,
        "auto_retaliate": false
    }))
    .unwrap();
    assert!(!args.auto_retaliate);
}

#[test]
fn ranged_tactic_maps_each_ranged_style_and_defaults_to_rapid() {
    let tactic = |ranged_style: Option<&str>| {
        let mut value = serde_json::json!({
            "kind": "open",
            "style": "ranged",
            "engage_radius": 6
        });
        if let Some(ranged_style) = ranged_style {
            value["ranged_style"] = ranged_style.into();
        }
        serde_json::from_value::<TacticArgs>(value)
            .unwrap()
            .ranged_style
    };

    assert_eq!(tactic(None), RangedMode::Rapid);
    assert_eq!(tactic(Some("rapid")), RangedMode::Rapid);
    assert_eq!(tactic(Some("accurate")), RangedMode::Accurate);
    assert_eq!(tactic(Some("long_range")), RangedMode::LongRange);
}

#[test]
fn ranged_tactic_rejects_a_melee_mode() {
    assert!(validate_style_options(Style::Ranged, Some(MeleeMode::Accurate)).is_err());
    assert!(validate_style_options(Style::Melee, Some(MeleeMode::Accurate)).is_ok());
}

#[test]
fn mage_family_maps_selected_spell_order_and_explicit_fallback() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let progress = CompiledProgress {
        binding: FactKey::new("journal:mage_mapper"),
        role: None,
        colour_not_started: FactKey::new("mage_mapper:0"),
        colour_in_progress: FactKey::new("mage_mapper:1"),
        colour_complete: FactKey::new("mage_mapper:2"),
        stage_keys: Arc::from([]),
        rules: Arc::from([]),
        flags: Arc::from([]),
        monotonic: false,
    };
    let areas = HashMap::new();
    let loadouts = LoadoutOverlay::new(Arc::from([]), Arc::from([]));
    let recipes = HashMap::new();
    let path = FactKey::new("mage_mapper");
    let cx = fixture_compile_context(
        &data, &quests, &progress, &areas, &loadouts, &recipes, &path,
    );
    let mut args = serde_json::json!({
        "target": {"npc": "delrith", "pick": "nearest", "not_targeting_others": true},
        "tactic": {"kind": "open", "style": "mage", "engage_radius": 6},
        "lost_radius": 12,
        "kill_budget_ticks": 100,
        "spells": ["fire_bolt", "Wind Strike"],
        "fallback_spells": true,
        "cross": ["draynor-jail-guards"],
        "guard": "protect",
        "finish": {"npc": "delrith_weakened", "prefer": ["Gabindo"], "max_ticks": 100},
        "loot": [{"obj": "bones", "qty": 25}],
        "until": {"Any": []},
        "win": {"All": []}
    });
    compile(serde_json::from_value(args.clone()).unwrap(), &cx).unwrap();
    let plan = compile_plan(serde_json::from_value(args.clone()).unwrap(), &cx).unwrap();
    assert_eq!(plan.request.style, Style::Mage);
    assert!(plan.request.fallback_spells);
    // A den monster that blocks the listed target in single-way combat is
    // fought, and a player intruder keeps the default.
    assert_eq!(plan.request.intruder.npc, IntruderRule::FightBack);
    assert_eq!(plan.request.intruder.player, IntruderRule::FightBack);
    let order = plan.request.spells.as_ref().unwrap();
    assert_eq!(order.len(), 2);
    assert_eq!(order[0].alias.as_ref(), "magic_spell_fire_bolt");
    assert_eq!(order[1].alias.as_ref(), "magic_spell_wind_strike");
    assert_eq!(plan.cross.as_ref(), &[Arc::from("draynor-jail-guards")]);
    assert!(plan.protect);
    assert!(plan.until.is_some());
    assert!(plan.win.is_some());
    let finish = plan.finish.as_ref().unwrap();
    assert_eq!(
        finish.npc_type,
        data.npc_by_config("delrith_weakened").unwrap().id
    );
    assert_eq!(finish.options.prefer[0].as_ref(), "Gabindo");
    assert_eq!(finish.max_ticks, 100);
    assert_eq!(plan.loot.len(), 1);
    assert_eq!(plan.loot[0].id, data.item_by_alias("bones").unwrap().id);
    assert_eq!(plan.loot[0].qty, 25);

    args["spells"] = serde_json::Value::Null;
    args.as_object_mut().unwrap().remove("fallback_spells");
    let automatic = compile_plan(serde_json::from_value(args.clone()).unwrap(), &cx).unwrap();
    assert!(automatic.request.spells.is_none());
    assert!(!automatic.request.fallback_spells);
    args["spells"] = serde_json::json!([]);
    assert_eq!(
        compile(serde_json::from_value(args.clone()).unwrap(), &cx)
            .err()
            .unwrap()
            .code
            .as_ref(),
        "invalid-combat-spells"
    );
    args["spells"] = serde_json::json!(["not_a_selected_spell"]);
    assert_eq!(
        compile(serde_json::from_value(args.clone()).unwrap(), &cx)
            .err()
            .unwrap()
            .code
            .as_ref(),
        "unresolved-combat-spell"
    );
    args["spells"] = serde_json::json!(["fire_bolt"]);
    args["tactic"]["style"] = serde_json::json!("melee");
    assert_eq!(
        compile(serde_json::from_value(args).unwrap(), &cx)
            .err()
            .unwrap()
            .code
            .as_ref(),
        "unsupported-combat-spells"
    );
}

#[test]
fn authored_combat_walk_permissions_reach_initial_return_and_abort_requests() {
    if !api::test_support::game_data_available() {
        return;
    }
    // The compiled run is erased, but combat walk storage must stay a bare native handle.
    let _: fn(crate::native::ActionHandle<Walk>) -> Action = Action::Walk;
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let progress = CompiledProgress {
        binding: FactKey::new("journal:combat_walk_policy"),
        role: None,
        colour_not_started: FactKey::new("combat_walk_policy:0"),
        colour_in_progress: FactKey::new("combat_walk_policy:1"),
        colour_complete: FactKey::new("combat_walk_policy:2"),
        stage_keys: Arc::from([]),
        rules: Arc::from([]),
        flags: Arc::from([]),
        monotonic: false,
    };
    let areas = HashMap::new();
    let loadouts = LoadoutOverlay::new(Arc::from([]), Arc::from([]));
    let recipes = HashMap::new();
    let path = FactKey::new("combat_walk_policy");
    let cx = CompileContext {
        path: &path,
        kind: crate::quester::path::PathKind::Quest,
        pair: None,
        progress: &progress,
        selected: &data,
        quests: &quests,
        gathering: None,
        bank: None,
        bank_required: false,
        keep_ids: &[],
        areas: &areas,
        loadouts: &loadouts,
        loadout_carry: crate::quester::compile::empty_loadout_carry(),
        recipes: &recipes,
    };
    let stand = api::WorldTile {
        x: 3125,
        z: 3246,
        level: 0,
    };
    let args = serde_json::json!({
        "target": {"npc": "jailguard", "pick": "nearest", "not_targeting_others": true},
        "tactic": {"kind": "open", "style": "melee", "engage_radius": 12},
        "stand": {"tile": [3125, 3246, 0], "source": "native Prince live return-walk regression"},
        "lost_radius": 16,
        "kill_budget_ticks": 400,
        "until": {"Any": []},
        "cross": ["draynor-jail-guards"],
        "guard": "protect"
    });
    for cross in [false, true] {
        for guard in [
            None,
            Some(serde_json::Value::Null),
            Some(serde_json::json!("")),
            Some(serde_json::json!("protect")),
        ] {
            let protect = guard
                .as_ref()
                .is_some_and(|value| value.as_str() == Some("protect"));
            let mut input = args.clone();
            if !cross {
                input.as_object_mut().unwrap().remove("cross");
            }
            if let Some(guard) = guard {
                input["guard"] = guard;
            } else {
                input.as_object_mut().unwrap().remove("guard");
            }
            let plan = compile_plan(decode_args::<CombatArgs>(&input).unwrap(), &cx).unwrap();
            assert!(Arc::ptr_eq(
                plan.request.cross.as_ref().unwrap(),
                &plan.cross
            ));
            for (initial_approach, aborted) in [(true, false), (false, false), (false, true)] {
                // Drive the real compiled plan and native combat machine, not
                // a CombatRun with its permission fields assigned by the test.
                let mut snapshot = GameSnapshot::new();
                snapshot.seed_ingame(2);
                snapshot.seed_world(api::snapshot::WorldStateView::default());
                let here = if initial_approach {
                    api::WorldTile {
                        x: stand.x - 20,
                        ..stand
                    }
                } else {
                    stand
                };
                snapshot.seed_local_player(super::super::tests::local_player(here));
                snapshot.seed_inventory(vec![], 28);
                snapshot.seed_equipment(vec![]);
                snapshot.seed_players(vec![]);
                snapshot.seed_projectiles(vec![]);
                snapshot.seed_chat_lines(vec![]);
                snapshot.seed_hitmarks(api::snapshot::HitmarksView {
                    marks: [api::snapshot::HitmarkView {
                        value: 0,
                        kind: 0,
                        cycle: 0,
                    }; 4],
                    loop_cycle: 0,
                });
                snapshot.seed_varps(
                    (0..api::prayer::PRAYER_COUNT)
                        .map(|index| api::snapshot::VarpView {
                            index: api::prayer::PRAYER_VARP0 + index as i32,
                            value: 0,
                        })
                        .chain([api::snapshot::VarpView {
                            index: crate::combat::OPTION_NODEF,
                            value: 0,
                        }])
                        .collect(),
                );
                snapshot.seed_stats(
                    (0..25)
                        .map(|index| api::snapshot::StatView {
                            index,
                            name: String::new(),
                            effective: if index == 5 {
                                43
                            } else if aborted && index == 3 {
                                1
                            } else {
                                40
                            },
                            base: if index == 5 { 43 } else { 40 },
                            xp: 0,
                            used: api::snapshot::stat_used(index as usize),
                        })
                        .collect(),
                );
                let row = data.npc_by_config("jailguard").unwrap();
                let at = api::WorldTile {
                    x: stand.x + 1,
                    ..stand
                };
                snapshot.seed_npcs(vec![api::snapshot::NpcView {
                    index: 7,
                    r#type: Some(row.id as usize),
                    name: row.display.clone(),
                    actions: vec![Some("Attack".into())],
                    tile: at,
                    distance: 1,
                    animation: -1,
                    animation_frame: 0,
                    pose_animation: -1,
                    orientation: 0,
                    target_orientation: 0,
                    overhead_text: None,
                    spot_animation: -1,
                    spot_animation_stamp: -1,
                    health: 10,
                    total_health: 10,
                    face_entity: -1,
                    target: aborted.then_some(api::snapshot::ActorTargetView {
                        kind: api::snapshot::ActorKind::Player,
                        index: 0,
                    }),
                    moving: false,
                    running: false,
                    in_combat: aborted,
                    level: 1,
                    size: 1,
                    network: at,
                    x: 0,
                    z: 0,
                    yaw: 0,
                }]);
                if initial_approach {
                    snapshot.seed_npcs(vec![]);
                }
                let mut ledger = None;
                let mut run =
                    with_step_context(&snapshot, &mut ledger, 1, |cx| plan.begin(cx).unwrap());
                if initial_approach {
                    assert!(
                        with_step_context(&snapshot, &mut ledger, 2, |cx| run.poll(cx))
                            .is_pending()
                    );
                    let outbox = &ledger.as_ref().unwrap().outbox;
                    assert_eq!(outbox.len(), 1, "initial approach: cross={cross}");
                    let crate::native::HostEffect::Walk(request) = &outbox[0].effect else {
                        panic!("the compiled combat initial approach must submit a native walk");
                    };
                    assert_eq!(request.target, stand);
                    if cross {
                        assert_eq!(request.cross.as_ref(), &[Arc::from("draynor-jail-guards")]);
                    } else {
                        assert!(
                            request.cross.is_empty(),
                            "initial approach has no authored cross"
                        );
                    }
                    let mut previous_request = last_walk(&ledger).request_id;
                    for (attempt, tick, detail) in [
                        (1, 3, "first compiled approach failure"),
                        (2, 5, "second compiled approach failure"),
                        (3, 7, "last compiled approach failure"),
                    ] {
                        post_walk_end(&mut ledger, tick, WalkEnd::NoPath, Some(detail));
                        let result =
                            with_step_context(&snapshot, &mut ledger, tick, |cx| run.poll(cx));
                        if attempt == 3 {
                            assert!(matches!(
                                result,
                                Poll::Ready(Err(ActionError::Blocked(reason)))
                                    if reason.as_ref() == "last compiled approach failure"
                            ));
                            break;
                        }
                        assert!(result.is_pending());
                        assert!(with_step_context(&snapshot, &mut ledger, tick, |cx| {
                            run.poll(cx)
                        })
                        .is_pending());
                        assert!(ledger.as_ref().unwrap().outbox.is_empty());
                        assert!(with_step_context(&snapshot, &mut ledger, tick + 1, |cx| {
                            run.poll(cx)
                        })
                        .is_pending());
                        let retry = last_walk(&ledger);
                        assert_eq!(retry.target, stand);
                        assert_ne!(retry.request_id, previous_request);
                        previous_request = retry.request_id;
                    }
                    drop(run);

                    let mut ledger = None;
                    let mut refused_run =
                        with_step_context(&snapshot, &mut ledger, 20, |cx| plan.begin(cx).unwrap());
                    assert!(with_step_context(&snapshot, &mut ledger, 21, |cx| {
                        refused_run.poll(cx)
                    })
                    .is_pending());
                    post_walk_end(
                        &mut ledger,
                        22,
                        WalkEnd::NoPath,
                        Some("compiled approach policy refusal"),
                    );
                    ledger.as_mut().unwrap().walk.as_mut().unwrap().refusal =
                        Some(crate::native::WalkRefusal::Unsurvivable);
                    assert!(matches!(
                        with_step_context(&snapshot, &mut ledger, 22, |cx| {
                            refused_run.poll(cx)
                        }),
                        Poll::Ready(Err(ActionError::Blocked(reason)))
                            if reason.as_ref() == "compiled approach policy refusal"
                    ));
                    assert!(ledger.as_ref().unwrap().outbox.is_empty());
                    continue;
                }
                if !aborted {
                    snapshot.seed_npcs(vec![]);
                }
                let expected = if aborted {
                    CombatEnd::Aborted(AbortReason::Unprotected(crate::combat::Unprotected::NoFood))
                } else {
                    CombatEnd::TargetGone
                };
                // TargetGone has a three-tick disappearance grace. The
                // low-HP, empty-inventory attacker fixture aborts immediately.
                for tick in 2..=if aborted { 2 } else { 5 } {
                    assert!(
                        with_step_context(&snapshot, &mut ledger, tick, |cx| run.poll(cx))
                            .is_pending()
                    );
                }
                let receipt = run
                    .in_flight_outcome()
                    .and_then(|outcome| outcome.receipt.as_ref())
                    .and_then(|receipt| receipt.as_any().downcast_ref::<CombatReceipt>())
                    .expect("native combat must publish its report before the owned walk");
                assert_eq!(receipt.report.end, expected);
                let outbox = &ledger.as_ref().unwrap().outbox;
                assert_eq!(
                    outbox.len(),
                    1,
                    "{expected:?}: cross={cross}, protect={protect}"
                );
                let crate::native::HostEffect::Walk(request) = &outbox[0].effect else {
                    panic!("the compiled combat transition must submit a native walk");
                };
                assert_eq!(request.protect, protect, "{expected:?}: cross={cross}");
                assert!(request.food_guard, "every runner walk has a food guard");
                assert!(request.allow.food, "every runner walk permits food");
                if aborted {
                    assert_eq!(request.allow.prayer, protect);
                }
                if cross {
                    assert_eq!(request.cross.as_ref(), &[Arc::from("draynor-jail-guards")]);
                } else {
                    assert!(request.cross.is_empty(), "{expected:?}: protect={protect}");
                }
                if !aborted {
                    assert_eq!(request.target, stand);
                }
                if aborted {
                    // The attacker stands beside the stand, so the stand is
                    // inside its chase envelope and the walk names goal tiers
                    // beyond it.
                    assert_eq!(request.arrival, nav_planner::contract::ArrivalKind::Area);
                    assert_eq!(request.radius, 0);
                    assert!(request.candidate_goals.is_some());
                } else {
                    assert_eq!(request.radius, 1);
                }
            }
        }
    }
    let mut invalid = args;
    invalid["guard"] = serde_json::json!("off");
    assert_eq!(
        compile(decode_args::<CombatArgs>(&invalid).unwrap(), &cx)
            .err()
            .unwrap()
            .code
            .as_ref(),
        "invalid-args"
    );
}

#[test]
fn combat_finish_and_mixed_loot_compile_selected_configs_and_quantities() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let progress = CompiledProgress {
        binding: FactKey::new("journal:combat_finish"),
        role: None,
        colour_not_started: FactKey::new("combat_finish:0"),
        colour_in_progress: FactKey::new("combat_finish:1"),
        colour_complete: FactKey::new("combat_finish:2"),
        stage_keys: Arc::from([]),
        rules: Arc::from([]),
        flags: Arc::from([]),
        monotonic: false,
    };
    let areas = HashMap::new();
    let loadouts = LoadoutOverlay::new(Arc::from([]), Arc::from([]));
    let recipes = HashMap::new();
    let path = FactKey::new("combat_finish_loot");
    let cx = fixture_compile_context(
        &data, &quests, &progress, &areas, &loadouts, &recipes, &path,
    );
    let prefer = "Carlem Aber Camerinthum Purchai Gabindo";
    let args = serde_json::json!({
        "target": {"npc": "delrith", "pick": "nearest", "not_targeting_others": true},
        "tactic": {"kind": "open", "style": "melee", "engage_radius": 6},
        "lost_radius": 12,
        "kill_budget_ticks": 100,
        "finish": {
            "npc": "delrith_weakened",
            "prefer": [prefer],
            "choose": 4,
            "line_rules": [{
                "when_line": "Choose the incantation",
                "choose": "Option two"
            }],
            "strict": true,
            "max_ticks": 100
        },
        "loot": ["white_bead", {"obj": "bones", "qty": 25}]
    });

    compile_json(&args, &cx).unwrap();
    let parsed: CombatArgs = decode_args(&args).unwrap();
    let target = compile_target(parsed.target, &cx).unwrap();
    let finish = compile_finish(parsed.finish.unwrap(), &target, &cx).unwrap();
    let loot = compile_loot(&parsed.loot, &cx).unwrap();

    let weakened = data.npc_by_config("delrith_weakened").unwrap();
    assert_eq!(finish.npc_type, weakened.id);
    assert_eq!(
        finish.npc_name.as_ref(),
        weakened.display.as_deref().unwrap()
    );
    assert_eq!(finish.options.prefer[0].as_ref(), prefer);
    assert_eq!(finish.options.choose, Some(4));
    assert_eq!(
        finish.options.line_rules[0].when_line.as_ref(),
        "Choose the incantation"
    );
    assert_eq!(finish.options.line_rules[0].choose.as_ref(), "Option two");
    assert!(finish.options.strict);
    assert_eq!(finish.max_ticks, 100);

    let white_bead = data.item_by_alias("white_bead").unwrap();
    let bones = data.item_by_alias("bones").unwrap();
    assert_eq!(loot.len(), 2);
    assert_eq!((loot[0].id, loot[0].qty), (white_bead.id, 1));
    assert_eq!(loot[0].name.as_ref(), white_bead.name.as_deref().unwrap());
    assert_eq!((loot[1].id, loot[1].qty), (bones.id, 25));
    assert_eq!(loot[1].name.as_ref(), bones.name.as_deref().unwrap());

    for bad_qty in [serde_json::json!(0), serde_json::json!(-1)] {
        let mut invalid = args.clone();
        invalid["loot"] = serde_json::json!([{"obj": "bones", "qty": bad_qty}]);
        assert!(compile_json(&invalid, &cx).is_err());
    }
    for bad_choose in [serde_json::json!(0), serde_json::json!(-1)] {
        let mut invalid = args.clone();
        invalid["finish"]["choose"] = bad_choose;
        assert!(compile_json(&invalid, &cx).is_err());
    }
    for bad_rule in [
        serde_json::json!([{"when_line": "", "choose": "Option two"}]),
        serde_json::json!([{"when_line": "Choose the incantation", "choose": " "}]),
    ] {
        let mut invalid = args.clone();
        invalid["finish"]["line_rules"] = bad_rule;
        assert!(compile_json(&invalid, &cx).is_err());
    }
    let mut invalid = args;
    invalid["finish"]["max_ticks"] = serde_json::json!(0);
    assert!(compile_json(&invalid, &cx).is_err());
}
#[test]
fn combat_until_drop_compiles_selected_item_and_rejects_invalid_forms() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let progress = CompiledProgress {
        binding: FactKey::new("journal:combat_until_drop"),
        role: None,
        colour_not_started: FactKey::new("combat_until_drop:0"),
        colour_in_progress: FactKey::new("combat_until_drop:1"),
        colour_complete: FactKey::new("combat_until_drop:2"),
        stage_keys: Arc::from([]),
        rules: Arc::from([]),
        flags: Arc::from([]),
        monotonic: false,
    };
    let areas = HashMap::new();
    let loadouts = LoadoutOverlay::new(Arc::from([]), Arc::from([]));
    let recipes = HashMap::new();
    let path = FactKey::new("combat_until_drop");
    let cx = fixture_compile_context(
        &data, &quests, &progress, &areas, &loadouts, &recipes, &path,
    );
    let args = serde_json::json!({
        "target": {"npc": "delrith", "pick": "nearest", "not_targeting_others": true},
        "tactic": {"kind": "open", "style": "melee", "engage_radius": 6},
        "lost_radius": 12,
        "kill_budget_ticks": 100,
        "until_drop": {
            "obj": "bones",
            "max_kills": 2,
            "stop": "bones_not_found"
        }
    });
    let plan = compile_plan(decode_args(&args).unwrap(), &cx).unwrap();
    let bones = data.item_by_alias("bones").unwrap();
    assert_eq!(plan.loot.len(), 1);
    assert_eq!(plan.loot[0].id, bones.id);
    assert_eq!(plan.loot[0].name.as_ref(), bones.name.as_deref().unwrap());

    for (until_drop, code) in [
        (
            serde_json::json!({
                "obj": "not_a_selected_item",
                "max_kills": 2,
                "stop": "bones_not_found"
            }),
            "unresolved-loadout-item",
        ),
        (
            serde_json::json!({"obj": "bones", "max_kills": 0, "stop": "bones_not_found"}),
            "invalid-combat-until-drop-kill-budget",
        ),
        (
            serde_json::json!({"obj": "bones", "max_kills": 2, "stop": ""}),
            "invalid-combat-until-drop-stop",
        ),
        (
            serde_json::json!({"obj": "bones", "max_kills": 2, "stop": "   "}),
            "invalid-combat-until-drop-stop",
        ),
    ] {
        let mut invalid = args.clone();
        invalid["until_drop"] = until_drop;
        assert_eq!(
            compile_json(&invalid, &cx).err().unwrap().code.as_ref(),
            code
        );
    }
    for (field, value) in [
        (
            "finish",
            serde_json::json!({"npc": "delrith_weakened", "max_ticks": 100}),
        ),
        ("until", serde_json::json!({"Any": []})),
        ("win", serde_json::json!({"All": []})),
    ] {
        let mut invalid = args.clone();
        invalid[field] = value;
        assert_eq!(
            compile_json(&invalid, &cx).err().unwrap().code.as_ref(),
            "conflicting-combat-until-drop"
        );
    }
}

fn fixture_compile_context<'a>(
    data: &'a SelectedGameData,
    quests: &'a QuestCatalog,
    progress: &'a CompiledProgress,
    areas: &'a HashMap<String, Vec<[i32; 5]>>,
    loadouts: &'a LoadoutOverlay,
    recipes: &'a HashMap<String, Arc<[crate::quester::families::CompiledAcquireStep]>>,
    path: &'a FactKey,
) -> CompileContext<'a> {
    CompileContext {
        path,
        kind: crate::quester::path::PathKind::Quest,
        pair: None,
        progress,
        selected: data,
        quests,
        gathering: None,
        bank: None,
        bank_required: false,
        keep_ids: &[],
        areas,
        loadouts,
        loadout_carry: crate::quester::compile::empty_loadout_carry(),
        recipes,
    }
}

fn compile_json(
    args: &serde_json::Value,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn crate::quester::compile::StepPlan>, crate::quester::compile::CompileError> {
    let args = decode_args::<CombatArgs>(args)?;
    compile(args, cx)
}

#[test]
fn imp_and_melee_paths_resolve_observed_quest_colour_on_r289() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_quest_statuses(
        vec![QuestStatusView {
            name: "Imp Catcher".into(),
            component_id: 0,
            colour: 0xf80000,
        }],
        true,
    );
    let view = SnapshotView::new(
        Some(&snapshot),
        EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 1,
            sequence: 1,
        },
    );
    for bytes in [
        &include_bytes!("../../../paths/289/imp.json")[..],
        &include_bytes!("../../../paths/289/fixtures/combat_melee_upkeep.json")[..],
        &include_bytes!("../../../paths/289/fixtures/combat_melee_food_only.json")[..],
        &include_bytes!("../../../paths/289/fixtures/combat_unattackable.json")[..],
    ] {
        let path =
            compile_with_tree_crossing(&serde_json::from_slice(bytes).unwrap(), &data, &quests)
                .unwrap();
        assert_eq!(
            crate::quester::progress::quest_colour(&path, &quests, view),
            Some(QuestListStatus::NotStarted),
        );
    }
}

#[test]
fn combat_end_predicate_distinguishes_unattackable_report() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let progress = CompiledProgress {
        binding: FactKey::new("journal:imp"),
        role: None,
        colour_not_started: FactKey::new("imp:0"),
        colour_in_progress: FactKey::new("imp:1"),
        colour_complete: FactKey::new("imp:2"),
        stage_keys: Arc::from([]),
        rules: Arc::from([]),
        flags: Arc::from([]),
        monotonic: false,
    };
    let areas = HashMap::new();
    let loadouts = LoadoutOverlay::new(Arc::from([]), Arc::from([]));
    let recipes = HashMap::new();
    let path = FactKey::new("combat_unattackable");
    let cx = fixture_compile_context(
        &data, &quests, &progress, &areas, &loadouts, &recipes, &path,
    );
    let args = serde_json::from_value::<CombatEndArgs>(
        serde_json::json!({ "end": "aborted_unattackable" }),
    )
    .unwrap();
    let predicate = compile_end_predicate(args, &cx).unwrap();
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    let mut ledger = None;
    let aborted = report(CombatEnd::Aborted(AbortReason::Unattackable));
    let outcome = StepOutcome {
        progress: None,
        evidence: aborted.evidence,
        receipt: Some(Arc::new(CombatReceipt {
            report: aborted,
            target_gone_restarts: 0,
            kills: 0,
        })),
    };
    super::super::tests::with_tick(&snapshot, &mut ledger, 12, |tick| {
        let context = PredicateContext {
            cx: &tick.cx,
            pairs: tick.pairs,
            quests: &quests,
            progress: &[],
            required_after: tick.cx.evidence(),
            chat_since: 0,
            outcome: Some(&outcome),
        };
        assert_eq!(predicate.evaluate(&context), Truth::True);

        let killed = report(CombatEnd::Killed);
        let other = StepOutcome {
            progress: None,
            evidence: killed.evidence,
            receipt: Some(Arc::new(CombatReceipt {
                report: killed,
                target_gone_restarts: 0,
                kills: 1,
            })),
        };
        let context = PredicateContext {
            cx: &tick.cx,
            pairs: tick.pairs,
            quests: &quests,
            progress: &[],
            required_after: tick.cx.evidence(),
            chat_since: 0,
            outcome: Some(&other),
        };
        assert_eq!(predicate.evaluate(&context), Truth::False);
        let context = PredicateContext {
            cx: &tick.cx,
            pairs: tick.pairs,
            quests: &quests,
            progress: &[],
            required_after: tick.cx.evidence(),
            chat_since: 0,
            outcome: None,
        };
        assert_eq!(predicate.evaluate(&context), Truth::False);
    });
}

#[test]
fn unattackable_approach_is_not_reselected_after_observed_arrival() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let path = compile_with_tree_crossing(
        &serde_json::from_slice(include_bytes!(
            "../../../paths/289/fixtures/combat_unattackable.json"
        ))
        .unwrap(),
        &data,
        &quests,
    )
    .unwrap();
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_players(Vec::new());
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    let mut local = snapshot.local_player().unwrap().clone();
    let mut ledger = None;
    for (x, expected_kind) in [(3110, "walk"), (3109, "combat")] {
        let here = api::WorldTile {
            x,
            z: 3346,
            level: 0,
        };
        local.player.actor.tile = here;
        local.player.network = here;
        snapshot.seed_local_player(local.clone());
        super::super::tests::with_tick(&snapshot, &mut ledger, x as u64, |tick| {
            let context = PredicateContext {
                cx: &tick.cx,
                pairs: tick.pairs,
                quests: &quests,
                progress: &[],
                required_after: tick.cx.evidence(),
                chat_since: 0,
                outcome: None,
            };
            let crate::quester::select::SelectionDecision::Selected(selected) =
                crate::quester::select::select(&path, 0, 0, &context)
            else {
                panic!("the observed safe/arrived tile must select its next real family");
            };
            assert_eq!(selected.step.kind.as_ref(), expected_kind);
        });
    }
}

#[test]
fn unattackable_walk_out_is_selected_after_aborted_unattackable() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let path = compile_with_tree_crossing(
        &serde_json::from_slice(include_bytes!(
            "../../../paths/289/fixtures/combat_unattackable.json"
        ))
        .unwrap(),
        &data,
        &quests,
    )
    .unwrap();
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_players(Vec::new());
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    let mut local = snapshot.local_player().unwrap().clone();
    local.player.actor.tile = api::WorldTile {
        x: 3109,
        z: 3346,
        level: 0,
    };
    snapshot.seed_local_player(local);
    let aborted = report(CombatEnd::Aborted(AbortReason::Unattackable));
    let outcome = StepOutcome {
        progress: None,
        evidence: aborted.evidence,
        receipt: Some(Arc::new(CombatReceipt {
            report: aborted,
            target_gone_restarts: 0,
            kills: 0,
        })),
    };
    let mut ledger = None;
    super::super::tests::with_tick(&snapshot, &mut ledger, 40, |tick| {
        let context = PredicateContext {
            cx: &tick.cx,
            pairs: tick.pairs,
            quests: &quests,
            progress: &[],
            required_after: tick.cx.evidence(),
            chat_since: 0,
            outcome: Some(&outcome),
        };
        let crate::quester::select::SelectionDecision::Selected(selected) =
            crate::quester::select::select(&path, 0, 0, &context)
        else {
            panic!("Aborted(Unattackable) must select the Path walk-out step");
        };
        assert_eq!(
            selected.step.id.0.as_ref(),
            "walk-out-after-unattackable",
            "the caller-owned Quester walk step must run after Unattackable"
        );
    });
}

fn unattackable_outcome() -> StepOutcome {
    let aborted = report(CombatEnd::Aborted(AbortReason::Unattackable));
    StepOutcome {
        progress: None,
        evidence: aborted.evidence,
        receipt: Some(Arc::new(CombatReceipt {
            report: aborted,
            target_gone_restarts: 0,
            kills: 0,
        })),
    }
}

#[test]
fn unattackable_approach_stays_skipped_after_abort_even_when_leaving_the_tree() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let path = compile_with_tree_crossing(
        &serde_json::from_slice(include_bytes!(
            "../../../paths/289/fixtures/combat_unattackable.json"
        ))
        .unwrap(),
        &data,
        &quests,
    )
    .unwrap();
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_players(Vec::new());
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    let mut local = snapshot.local_player().unwrap().clone();
    local.player.actor.tile = api::WorldTile {
        x: 3100,
        z: 3300,
        level: 0,
    };
    snapshot.seed_local_player(local);
    let outcome = unattackable_outcome();
    let mut ledger = None;
    super::super::tests::with_tick(&snapshot, &mut ledger, 50, |tick| {
        let context = PredicateContext {
            cx: &tick.cx,
            pairs: tick.pairs,
            quests: &quests,
            progress: &[],
            required_after: tick.cx.evidence(),
            chat_since: 0,
            outcome: Some(&outcome),
        };
        let crate::quester::select::SelectionDecision::Selected(selected) =
            crate::quester::select::select(&path, 0, 0, &context)
        else {
            panic!("leaving the tree after Unattackable must keep the caller walk-out selected");
        };
        assert_eq!(
            selected.step.id.0.as_ref(),
            "walk-out-after-unattackable",
            "sticky combat_end must skip approach once the abort report exists"
        );
    });
}

#[test]
fn unattackable_walk_out_is_skipped_once_the_caller_has_arrived() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let path = compile_with_tree_crossing(
        &serde_json::from_slice(include_bytes!(
            "../../../paths/289/fixtures/combat_unattackable.json"
        ))
        .unwrap(),
        &data,
        &quests,
    )
    .unwrap();
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_players(Vec::new());
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    let mut local = snapshot.local_player().unwrap().clone();
    let here = api::WorldTile {
        x: 3093,
        z: 3243,
        level: 0,
    };
    local.player.actor.tile = here;
    local.player.network = here;
    snapshot.seed_local_player(local);
    let outcome = unattackable_outcome();
    let mut ledger = None;
    super::super::tests::with_tick(&snapshot, &mut ledger, 60, |tick| {
        let context = PredicateContext {
            cx: &tick.cx,
            pairs: tick.pairs,
            quests: &quests,
            progress: &[],
            required_after: tick.cx.evidence(),
            chat_since: 0,
            outcome: Some(&outcome),
        };
        assert!(
            matches!(
                crate::quester::select::select(&path, 0, 0, &context),
                crate::quester::select::SelectionDecision::Exhausted
            ),
            "arrived walk-out after Unattackable must not loop the walk step"
        );
    });
}

struct NeverStop;

impl PredicatePlan for NeverStop {
    fn evaluate(&self, _: &PredicateContext<'_, '_>) -> Truth {
        Truth::False
    }
}
struct HasItem(i32);

impl PredicatePlan for HasItem {
    fn evaluate(&self, context: &PredicateContext<'_, '_>) -> Truth {
        if context.cx.snapshot().inventory().is_some_and(|rows| {
            rows.value
                .iter()
                .any(|row| row.def.id == self.0 && row.count > 0)
        }) {
            Truth::True
        } else {
            Truth::False
        }
    }
}

fn combat_test_run(
    target: Target,
    stand: Option<api::WorldTile>,
    until: Option<Arc<dyn PredicatePlan>>,
    loot: Vec<LootItem>,
) -> CombatRun {
    combat_test_run_with_radius(target, stand, until, loot, 12)
}

fn combat_test_run_with_radius(
    target: Target,
    stand: Option<api::WorldTile>,
    until: Option<Arc<dyn PredicatePlan>>,
    loot: Vec<LootItem>,
    lost_radius: u8,
) -> CombatRun {
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let tables = CombatTables::build(selected).unwrap();
    let request = CombatRequest {
        target,
        stand,
        lost_radius,
        ..CombatRequest::default()
    };
    let reengage_budget = super::content_reengagement_budget(request.budget_ticks);
    CombatRun {
        request: Arc::new(request),
        tables,
        cross: Arc::from([]),
        reengage_budget,
        protect: false,
        until,
        win: None,
        loot: Arc::from(loot),
        until_drop: None,
        action: None,
        phase: Phase::Combat,
        loot_index: 0,
        loot_wait_deadline: None,
        loot_missing_this_kill: false,
        loot_retake_tick: None,
        last_report: None,
        kills: 0,
        last_outcome: None,
        nonkill_reengagements: 0,
        target_gone_restarts: 0,
        stand_walk_failures: 0,
        manual_takeover_watch: crate::native::ManualTakeoverWatch::default(),
        raised_prayers: crate::combat::RaisedPrayers::empty(),
        finish: None,
        finish_target_index: None,
        finish_ticks_elapsed: 0,
        finish_last_tick: None,
        trace_event: None,
        abort_escape: AbortEscape::new(),
        return_retry: crate::native::WalkRetryState::default(),
    }
}

#[test]
fn combat_run_size_stays_within_retained_budget() {
    let size = std::mem::size_of::<CombatRun>();
    println!(
        "combat state sizes: CombatRun={size} Action={} UntilDropConfig={} CombatReceipt={} bytes",
        std::mem::size_of::<Action>(),
        std::mem::size_of::<UntilDropConfig>(),
        std::mem::size_of::<CombatReceipt>(),
    );
    assert!(
        size <= 1_480,
        "CombatRun is {size} bytes. The source Elemental R1 head measured 1,192 bytes, including the 16-byte Option<u64> loot deadline. This integration also retains the bounded UntilDropConfig and confirmed-kill count. The one-byte miss flag records a missing drop until the until predicate check. The nested Action stayed 680 bytes in the source measurements. The dialogue-open-r2 head measured 1,224 bytes against a 1,280-byte limit. The combat escape retry fix grew AbortEscape from 56 to 256 bytes (fixed retry regions, asserted in combat_escape.rs), so the merged head measures 1,424 bytes. The limit keeps the same 56-byte headroom: 1,480 bytes."
    );
}

pub(crate) fn policy_s2_run_for_runner(cx: &mut StepContext<'_, '_>) -> Box<dyn StepRun> {
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let mut run = combat_test_run(imp_target(&data), None, None, Vec::new());
    run.begin_combat(cx).unwrap();
    Box::new(run)
}

/// The real `CombatPlan::begin`: it stamps the walk outcome sequence the step
/// began at, so a takeover before the begin cannot end the step.
pub(crate) fn imp_plan_run_for_runner(cx: &mut StepContext<'_, '_>) -> Box<dyn StepRun> {
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let run = combat_test_run(imp_target(&data), None, None, Vec::new());
    CombatPlan {
        request: run.request,
        tables: run.tables,
        cross: run.cross,
        protect: false,
        until: None,
        win: None,
        loot: run.loot,
        finish: None,
        until_drop: None,
        reengage_budget: 0,
    }
    .begin(cx)
    .unwrap()
}

#[test]
fn manual_takeover_watch_ends_the_combat_step_after_begin() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    let mut ledger = None;
    let at_begin = publish_walk_outcome(7, WalkCancelReason::None);
    let mut run = with_step_context_at_walk_outcome(&snapshot, &mut ledger, 10, at_begin, |cx| {
        imp_plan_run_for_runner(cx)
    });
    assert!(
        with_step_context_at_walk_outcome(&snapshot, &mut ledger, 11, at_begin, |cx| run.poll(cx))
            .is_pending(),
        "no takeover yet"
    );
    // The machine's own walk already arrived: the host moves only the
    // sequence and names the takeover's outcome UserInput.
    let takeover = publish_walk_outcome(8, WalkCancelReason::UserInput);
    let result =
        with_step_context_at_walk_outcome(&snapshot, &mut ledger, 12, takeover, |cx| run.poll(cx));
    assert!(matches!(result, Poll::Ready(Err(ActionError::UserInput))));
}

#[test]
fn manual_takeover_watch_ignores_takeover_before_begin() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    let mut ledger = None;
    // An earlier step's takeover is the latest observed outcome at begin.
    let earlier = publish_walk_outcome(8, WalkCancelReason::UserInput);
    let mut run = with_step_context_at_walk_outcome(&snapshot, &mut ledger, 10, earlier, |cx| {
        imp_plan_run_for_runner(cx)
    });
    for tick in 11..=13 {
        let result =
            with_step_context_at_walk_outcome(&snapshot, &mut ledger, tick, earlier, |cx| {
                run.poll(cx)
            });
        assert!(
            !matches!(result, Poll::Ready(Err(ActionError::UserInput))),
            "a stale takeover ended the step at tick {tick}"
        );
    }
    // A later outcome that is not a takeover does not end it either.
    let later = publish_walk_outcome(9, WalkCancelReason::None);
    let result =
        with_step_context_at_walk_outcome(&snapshot, &mut ledger, 14, later, |cx| run.poll(cx));
    assert!(!matches!(result, Poll::Ready(Err(ActionError::UserInput))));
}

pub(crate) fn no_food_abort_run_for_runner(
    cx: &mut StepContext<'_, '_>,
    stand: api::WorldTile,
) -> Box<dyn StepRun> {
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let warlord = data.npc_by_config("khazard_warlord").unwrap();
    let mut run = combat_test_run(
        Target::Npc {
            types: Arc::from([warlord.id]),
            pick: Pick::Nearest,
            not_targeting_others: true,
        },
        Some(stand),
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    let mut aborted = report(CombatEnd::Aborted(AbortReason::Unprotected(
        crate::combat::Unprotected::NoFood,
    )));
    aborted.engaged = Some(crate::combat::ActorRef {
        kind: api::snapshot::ActorKind::Npc,
        index: 0,
    });
    aborted.engaged_npc_type = warlord.id;

    assert!(
        run.on_combat_report(aborted, cx).is_pending(),
        "a boss abort must keep the real CombatRun alive while its walk settles"
    );
    Box::new(run)
}

fn imp_target(data: &SelectedGameData) -> Target {
    Target::Npc {
        types: Arc::from([data.npc_by_config("imp").unwrap().id]),
        pick: Pick::Random,
        not_targeting_others: true,
    }
}

fn finish_test_run(data: &SelectedGameData, max_ticks: u32) -> CombatRun {
    let original = data.npc_by_config("delrith").unwrap();
    let weakened = data.npc_by_config("delrith_weakened").unwrap();
    let mut run = combat_test_run(
        Target::Npc {
            types: Arc::from([original.id]),
            pick: Pick::Nearest,
            not_targeting_others: true,
        },
        None,
        None,
        Vec::new(),
    );
    run.finish = Some(FinishConfig {
        npc_type: weakened.id,
        npc_name: Arc::from(weakened.display.as_deref().unwrap()),
        original_npc_types: Arc::from([original.id]),
        options: DialogueOptions {
            prefer: Arc::from([Arc::from("Carlem Aber Camerinthum Purchai Gabindo")]),
            strict: true,
            ..DialogueOptions::default()
        },
        max_ticks,
    });
    run
}

fn start_finish_wait(run: &mut CombatRun, tick: u64) {
    run.phase = Phase::FinishWait;
    run.finish_target_index = Some(42);
    run.finish_ticks_elapsed = 0;
    run.finish_last_tick = Some(tick);
}

fn finish_npc(index: usize, npc_type: i32) -> api::snapshot::NpcView {
    api::snapshot::NpcView {
        index,
        r#type: usize::try_from(npc_type).ok(),
        name: None,
        actions: vec![Some("Attack".into())],
        tile: api::WorldTile {
            x: 3254,
            z: 3401,
            level: 0,
        },
        distance: 1,
        animation: -1,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: -1,
        health: 10,
        total_health: 10,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: true,
        level: 1,
        size: 1,
        network: api::WorldTile {
            x: 3254,
            z: 3401,
            level: 0,
        },
        x: 0,
        z: 0,
        yaw: 0,
    }
}

fn seed_finish_target(snapshot: &mut GameSnapshot, index: Option<usize>, in_combat: bool) {
    let mut local = super::super::tests::local_player(api::WorldTile {
        x: 3253,
        z: 3401,
        level: 0,
    });
    local.player.actor.in_combat = in_combat;
    local.player.actor.target = index.map(|index| api::snapshot::ActorTargetView {
        kind: api::snapshot::ActorKind::Npc,
        index,
    });
    snapshot.seed_local_player(local);
}

fn inventory_item(id: i32, name: &str, count: i32) -> api::snapshot::ItemView {
    api::snapshot::ItemView {
        def: api::obj_names::ItemDefView {
            id,
            name: Some(name.to_owned()),
            stackable: false,
            members: false,
            base_value: 1,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        container: api::snapshot::ItemContainer::Inventory,
        action_family: api::snapshot::ItemActionFamily::Held,
        slot: 0,
        count,
        actions: vec![],
        component_id: 3214,
    }
}

fn ground_item(id: i32, name: &str, tile: api::WorldTile, distance: i32) -> GroundItemView {
    GroundItemView {
        def: api::obj_names::ItemDefView {
            id,
            name: Some(name.to_owned()),
            stackable: false,
            members: false,
            base_value: 1,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        count: 1,
        actions: vec![Some("Take".into())],
        tile,
        distance,
    }
}

fn with_step_context<R>(
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<crate::native::ledger::Ledger>>,
    tick: u64,
    f: impl FnOnce(&mut StepContext<'_, '_>) -> R,
) -> R {
    with_step_context_at_walk_outcome(snapshot, ledger, tick, WalkOutcomeFact::default(), f)
}

fn with_step_context_at_walk_outcome<R>(
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<crate::native::ledger::Ledger>>,
    tick: u64,
    outcome: WalkOutcomeFact,
    f: impl FnOnce(&mut StepContext<'_, '_>) -> R,
) -> R {
    super::super::tests::with_tick(snapshot, ledger, tick, |native| {
        native.cx.observed_walk_outcome_seq = outcome.seq;
        native.cx.observed_walk_cancel_reason = outcome.cancel_reason;
        let quests = QuestCatalog::empty();
        let required_after = native.cx.evidence();
        let banks = Arc::new(api::named_banks::NamedBankFacts::empty());
        f(&mut StepContext {
            tick: native,
            quests: &quests,
            progress: &[],
            required_after,
            banks: &banks,
            choices: &crate::quester::choices::QuestChoices::default(),
        })
    })
}

/// The host's walk outcome as the slot observes it (`observe_walk_outcome`).
#[derive(Debug, Clone, Copy, Default)]
struct WalkOutcomeFact {
    seq: u64,
    cancel_reason: WalkCancelReason,
}

fn publish_walk_outcome(seq: u64, cancel_reason: WalkCancelReason) -> WalkOutcomeFact {
    WalkOutcomeFact { seq, cancel_reason }
}

#[test]
fn boss_abort_blocks_but_m4_unattackable_report_completes_for_walkout() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let target = imp_target(&data);
    let never_stop = || Arc::new(NeverStop) as Arc<dyn PredicatePlan>;
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    let mut ledger = None;

    let mut boss = combat_test_run(target, None, Some(never_stop()), Vec::new());
    let result = with_step_context(&snapshot, &mut ledger, 12, |cx| {
        boss.on_combat_report(report(CombatEnd::Aborted(AbortReason::Unattackable)), cx)
    });
    assert!(matches!(result, Poll::Ready(Err(ActionError::Blocked(_)))));
    assert_eq!(
        boss.last_report.map(|report| report.end),
        Some(CombatEnd::Aborted(AbortReason::Unattackable))
    );

    let mut m4 = combat_test_run(
        Target::Attacker {
            npcs: true,
            players: false,
        },
        None,
        Some(never_stop()),
        Vec::new(),
    );
    let result = with_step_context(&snapshot, &mut ledger, 13, |cx| {
        m4.on_combat_report(report(CombatEnd::Aborted(AbortReason::Unattackable)), cx)
    });
    let Poll::Ready(Ok(outcome)) = result else {
        panic!("M4 Unattackable must complete so the caller walk-out can run");
    };
    let receipt = outcome
        .receipt
        .as_ref()
        .and_then(|receipt| receipt.as_any().downcast_ref::<CombatReceipt>())
        .expect("M4 must retain its Combat report");
    assert_eq!(
        receipt.report.end,
        CombatEnd::Aborted(AbortReason::Unattackable)
    );
}

type TestLedger = Option<Box<crate::native::ledger::Ledger>>;

/// The recorded M4 geometry (DIAG-M4-1027): the player at (3109,3346) one tile
/// east of the static hostile tree at (3108,3346).
const M4_HERE: api::WorldTile = api::WorldTile {
    x: 3109,
    z: 3346,
    level: 0,
};
const M4_TREE: api::WorldTile = api::WorldTile {
    x: 3108,
    z: 3346,
    level: 0,
};
/// The tile 17 tiles east of the player, which the old escape chose. A dead
/// tree thicket leaves it no legal Reach arrival goal.
const M4_THICKET: api::WorldTile = api::WorldTile {
    x: 3126,
    z: 3346,
    level: 0,
};
/// Chase envelope of the tree: `2 * maxrange + attackrange` is 14, and the
/// escape tiers count tiles beyond it from 16 on.
const M4_ENVELOPE: i32 = 15;

/// Open ground around the recorded tiles (x 3069..3150, z 3306..3387) with
/// every tile for which `blocked` holds closed.
fn m4_grid(blocked: impl Fn(i32, i32) -> bool) -> nav_planner::collision::WorldCollision {
    let origin = api::WorldTile {
        x: 3069,
        z: 3306,
        level: 0,
    };
    let size = 81usize;
    let mut flags = vec![0u32; 4 * size * size];
    let block = client::dash3d::CollisionFlag::SQ_BLOCKED as u32;
    for dz in 0..size {
        for dx in 0..size {
            let (x, z) = (origin.x + dx as i32, origin.z + dz as i32);
            if blocked(x, z) {
                flags[dz * size + dx] = block;
            }
        }
    }
    let (walk, packed) = nav_planner::collision::pack_walk(&flags);
    nav_planner::collision::WorldCollision {
        origin,
        width: size,
        height: size,
        walk,
        blocked: packed,
        flags: None,
    }
}

/// The thicket blocks every tile of (3125..=3127, 3345..=3347) except the
/// diagonal (3127,3347), the only standable tile of the 3-by-3 area around the
/// old destination.
fn m4_collision() -> nav_planner::collision::WorldCollision {
    m4_grid(|x, z| {
        (3125..=3127).contains(&x) && (3345..=3347).contains(&z) && (x, z) != (3127, 3347)
    })
}

/// The player stands in a corridor that runs 6 tiles north and then 37 tiles
/// east, walled in on every side. The first tiles outside the tree's chase
/// envelope lie 21 steps away, on no straight line from the player.
fn corridor_collision() -> nav_planner::collision::WorldCollision {
    m4_grid(|x, z| {
        let walled = (3107..=3146).contains(&x) && (3338..=3354).contains(&z);
        let corridor =
            (x == 3109 && (3340..=3352).contains(&z)) || (z == 3352 && (3109..=3146).contains(&x));
        walled && !corridor
    })
}

/// Open ground with a closed room around `stand`: the stand and its
/// neighbours are standable, and no step leads into them.
fn pocket_collision(stand: api::WorldTile) -> nav_planner::collision::WorldCollision {
    m4_grid(move |x, z| (x - stand.x).abs().max((z - stand.z).abs()) == 2)
}

fn with_step_context_collision<R>(
    snapshot: &GameSnapshot,
    collision: nav_planner::contract::CollisionView<'_>,
    ledger: &mut TestLedger,
    tick: u64,
    f: impl FnOnce(&mut StepContext<'_, '_>) -> R,
) -> R {
    super::super::tests::with_tick_collision(snapshot, collision, ledger, tick, |native| {
        let quests = QuestCatalog::empty();
        let required_after = native.cx.evidence();
        let banks = Arc::new(api::named_banks::NamedBankFacts::empty());
        f(&mut StepContext {
            tick: native,
            quests: &quests,
            progress: &[],
            required_after,
            banks: &banks,
            choices: &crate::quester::choices::QuestChoices::default(),
        })
    })
}

struct WalkOut {
    request_id: u64,
    target: api::WorldTile,
    food_guard: bool,
    cure_guard: bool,
    allow_food: bool,
    arrival: nav_planner::contract::ArrivalKind,
    radius: u16,
    goals: Option<crate::native::WalkGoals>,
}

/// The walk the run requested last, when its newest outbox entry is a walk.
fn pending_walk(ledger: &TestLedger) -> Option<WalkOut> {
    let action = ledger.as_ref()?.outbox.last()?;
    let crate::native::HostEffect::Walk(request) = &action.effect else {
        return None;
    };
    Some(WalkOut {
        request_id: action.request_id.get(),
        target: request.target,
        food_guard: request.food_guard,
        cure_guard: request.cure_guard,
        allow_food: request.allow.food,
        arrival: request.arrival,
        radius: request.radius,
        goals: request.candidate_goals.clone(),
    })
}

/// The host takes the newest walk request, plans its route and posts the
/// follower's tick allowance for it, so the walk's own deadline is far beyond
/// the escape's observed-tick budget that these tests measure.
fn host_plans_the_walk(ledger: &mut TestLedger) {
    let ledger = ledger.as_mut().expect("native ledger");
    let authority = ledger.outbox.last().expect("a queued walk").authority();
    assert!(ledger.post_walk_progress(&authority, 0, 100_000));
}

fn last_walk(ledger: &TestLedger) -> WalkOut {
    pending_walk(ledger).expect("the abort must have requested a native walk")
}

/// The walk's goals. The adapter names exact Area goals and the host router
/// owns reachability, as in the Gatherer's observation walks.
fn goals_of(walk: &WalkOut) -> &crate::native::WalkGoals {
    assert_eq!(
        walk.arrival,
        nav_planner::contract::ArrivalKind::Area,
        "the escape must name exact Area goals for the shared router"
    );
    assert_eq!(walk.radius, 0, "exact goals need no arrival margin");
    walk.goals
        .as_ref()
        .expect("the escape must hand the router exact goal tiers")
}

/// A tile where the walk can arrive: its first goal, or its target.
fn arrival_goal(walk: &WalkOut) -> api::WorldTile {
    walk.goals
        .as_ref()
        .and_then(|goals| goals.as_slice().first().copied())
        .unwrap_or(walk.target)
}

/// The router's choice for `walk` over the baked collision it routes on: the
/// nearest goal of the first tier with a goal on the player's component, or,
/// for a single-target Reach walk, the nearest legal arrival goal on it. This
/// stands in for the host router, so a test can tell whether the first walk
/// of an escape can route at all.
fn routed_goal(
    collision: &nav_planner::collision::WorldCollision,
    lease: &nav_planner::contract::NavLease,
    walk: &WalkOut,
) -> Option<api::WorldTile> {
    let reachable = nav_planner::paint::flood_components(collision, &[M4_HERE]).swap_remove(0);
    let nearest = |tiles: Vec<api::WorldTile>| {
        tiles
            .into_iter()
            .filter(|tile| lease.collision().standable(*tile) && reachable.contains(tile))
            .min_by_key(|tile| tile_distance(M4_HERE, *tile))
    };
    match &walk.goals {
        Some(goals) => {
            nearest(goals.preferred().to_vec()).or_else(|| nearest(goals.fallback().to_vec()))
        }
        None => {
            let radius = i32::from(walk.radius);
            let spec = nav_planner::contract::ArrivalSpec::reach(walk.radius);
            nearest(
                (-radius..=radius)
                    .flat_map(|dx| {
                        (-radius..=radius).map(move |dz| api::WorldTile {
                            x: walk.target.x + dx,
                            z: walk.target.z + dz,
                            level: walk.target.level,
                        })
                    })
                    .filter(|goal| lease.collision().arrived(*goal, walk.target, spec) == Ok(true))
                    .collect(),
            )
        }
    }
}

/// The host's terminal receipt for the walk the run requested last.
fn post_walk_receipt(
    ledger: &mut TestLedger,
    tick: u64,
    end: WalkEnd,
    detail: Option<&str>,
    goal: Option<api::WorldTile>,
) {
    let request_id = last_walk(ledger).request_id;
    let ledger = ledger.as_mut().unwrap();
    ledger.outbox.clear();
    ledger.walk = Some(WalkReceipt {
        goal,
        request_id,
        evidence: EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick,
            sequence: tick,
        },
        end,
        blocked: None,
        detail: detail.map(Arc::from),
        refusal: None,
        assessment: None,
        escape: None,
        prereq_allow: None,
    });
}

fn post_walk_end(ledger: &mut TestLedger, tick: u64, end: WalkEnd, detail: Option<&str>) {
    post_walk_receipt(ledger, tick, end, detail, None);
}

/// Fail every escape walk the run requests at `tick`, as the router does when
/// no goal of a request routes. The pass spends its requests, and then the
/// guarded hold begins.
fn fail_escape_walks_until_hold(
    run: &mut CombatRun,
    snapshot: &GameSnapshot,
    ledger: &mut TestLedger,
    tick: u64,
) -> Vec<Vec<api::WorldTile>> {
    let mut goal_sets = Vec::new();
    for _ in 0..=escape::ESCAPE_PASS_ATTEMPTS {
        let Some(walk) = pending_walk(ledger) else {
            return goal_sets;
        };
        if let Some(goals) = walk.goals {
            goal_sets.push(goals.as_slice().to_vec());
        }
        post_walk_end(ledger, tick, WalkEnd::Failed, Some("route fixture failure"));
        assert!(with_step_context(snapshot, ledger, tick, |cx| run.poll(cx)).is_pending());
    }
    panic!("the escape pass must end in the guarded hold");
}

fn m4_run_with_stand(stand: Option<api::WorldTile>) -> CombatRun {
    combat_test_run(
        Target::Attacker {
            npcs: true,
            players: false,
        },
        stand,
        Some(Arc::new(NeverStop)),
        Vec::new(),
    )
}

fn m4_run() -> CombatRun {
    m4_run_with_stand(None)
}

fn m4_report(data: &SelectedGameData) -> CombatReport {
    let mut aborted = report(CombatEnd::Aborted(AbortReason::Unattackable));
    aborted.engaged = Some(crate::combat::ActorRef {
        kind: api::snapshot::ActorKind::Npc,
        index: 4328,
    });
    aborted.engaged_npc_type = data.npc_by_config("nasty_tree").unwrap().id;
    aborted
}

/// HP 8, low Prayer, lobsters when `food`, and the static tree (type 152, no
/// operations) attacking when `attacked`.
fn seed_m4_scene(
    snapshot: &mut GameSnapshot,
    here: api::WorldTile,
    attacked: bool,
    attack_animation: i32,
    food: bool,
) {
    seed_m4_scene_at(snapshot, here, M4_TREE, attacked, attack_animation, food);
}

fn seed_m4_scene_at(
    snapshot: &mut GameSnapshot,
    here: api::WorldTile,
    tree_tile: api::WorldTile,
    attacked: bool,
    attack_animation: i32,
    food: bool,
) {
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let tree = data.npc_by_config("nasty_tree").unwrap();
    let lobster = data.item_by_alias("lobster").unwrap();
    let mut attackers = Vec::new();
    if attacked {
        let mut npc = aborting_npc(4328, tree.id, tree_tile);
        npc.actions = Vec::new();
        npc.animation = attack_animation;
        attackers.push(npc);
    }
    seed_abort_scene(
        snapshot,
        here,
        8,
        attackers,
        food.then_some(lobster.id),
        food.then_some("Lobster"),
    );
    snapshot.seed_stats(
        (0..25)
            .map(|index| api::snapshot::StatView {
                index,
                name: String::new(),
                effective: if index == 3 { 8 } else { 40 },
                base: match index {
                    3 => 40,
                    5 => 1,
                    _ => 40,
                },
                xp: 0,
                used: api::snapshot::stat_used(index as usize),
            })
            .collect(),
    );
}

/// The M4 abort report, polled once with the tree attacking.
fn start_m4_abort(
    run: &mut CombatRun,
    lease: &nav_planner::contract::NavLease,
    snapshot: &GameSnapshot,
    ledger: &mut TestLedger,
) {
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    assert!(
        with_step_context_collision(snapshot, lease.collision(), ledger, 12, |cx| {
            run.on_combat_report(m4_report(&data), cx)
        })
        .is_pending()
    );
}

#[test]
fn m4_escape_hands_the_router_exact_standable_goals_in_one_tier() {
    if !api::test_support::game_data_available() {
        return;
    }
    let collision = m4_collision();
    let lease = crate::gatherer::select::tests::test_nav_lease_for_collision(&collision);
    let mut run = m4_run();
    let mut snapshot = GameSnapshot::new();
    seed_m4_scene(
        &mut snapshot,
        M4_HERE,
        true,
        live_attack_animation(&run),
        true,
    );
    let mut ledger = None;
    start_m4_abort(&mut run, &lease, &snapshot, &mut ledger);

    let first = last_walk(&ledger);
    let goals = goals_of(&first);
    assert!(
        first.food_guard,
        "low Prayer: the escape runs under the food guard"
    );
    assert!(!goals.preferred().is_empty() && goals.fallback().is_empty());
    for goal in goals.as_slice() {
        assert!(lease.collision().standable(*goal), "{goal:?} is standable");
    }
    assert!(
        !goals.as_slice().contains(&M4_THICKET),
        "the dead-tree thicket tile is not a standable goal"
    );
    for goal in goals.preferred() {
        assert!(
            tile_distance(*goal, M4_TREE) > M4_ENVELOPE,
            "{goal:?} lies outside the chase envelope"
        );
    }
    let routed = routed_goal(&collision, &lease, &first).expect("the router finds a goal");
    assert!(tile_distance(routed, M4_TREE) > M4_ENVELOPE);
}

#[test]
fn m4_escape_keeps_a_goal_beyond_a_closed_door_in_the_live_flood() {
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let stand = api::WorldTile {
        x: here.x + 5,
        ..here
    };
    let door_x = here.x + 3;
    let mut reach = open_flood(here, 8);
    // The closed door blocks the only route into the flood region to its east.
    for x in door_x..reach.base_x + reach.width {
        for z in reach.base_z..reach.base_z + reach.height {
            let index = ((x - reach.base_x) * reach.height + z - reach.base_z) as usize;
            let word = index / u32::BITS as usize;
            let mask = !(1u32 << (index % u32::BITS as usize));
            if x == door_x {
                reach.walkable[word] &= mask;
            }
            reach.reachable[word] &= mask;
            reach.reachable_adj[word] &= mask;
            reach.exact_rank[index] = u16::MAX;
            reach.adjacent_rank[index] = u16::MAX;
            reach.step[index] = 0;
        }
    }
    let door = api::WorldTile { x: door_x, ..here };
    assert!(!crate::reach_rules::flood::reach_bit(
        &reach,
        &reach.walkable,
        door
    ));
    assert!(
        crate::reach_rules::flood::nearest_depth(&reach, std::slice::from_ref(&stand)).is_none(),
        "the closed door keeps the goal outside the live flood"
    );

    let geometry = escape::EscapeGeometry {
        here,
        threat: None,
        stand: Some(stand),
        chase_range: 0,
    };
    let goals = escape::AbortEscape::new()
        .next_goals(&geometry, None, Some(&reach))
        .expect("the route planner receives the goal beyond the closed door");
    assert!(
        goals.goals.preferred().contains(&stand),
        "the live flood does not remove a goal the router can evaluate"
    );
}

#[test]
fn m4_failed_escape_walk_replans_one_tier_lower_before_food_runs_out() {
    if !api::test_support::game_data_available() {
        return;
    }
    let collision = m4_collision();
    let lease = crate::gatherer::select::tests::test_nav_lease_for_collision(&collision);
    let mut run = m4_run();
    let mut snapshot = GameSnapshot::new();
    seed_m4_scene(
        &mut snapshot,
        M4_HERE,
        true,
        live_attack_animation(&run),
        true,
    );
    let mut ledger = None;
    start_m4_abort(&mut run, &lease, &snapshot, &mut ledger);
    let first = last_walk(&ledger);

    post_walk_end(
        &mut ledger,
        13,
        WalkEnd::Failed,
        Some("route fixture failure"),
    );
    assert!(
        with_step_context_collision(&snapshot, lease.collision(), &mut ledger, 13, |cx| {
            run.poll(cx)
        })
        .is_pending()
    );
    assert!(
        matches!(&run.phase, Phase::WalkingOutAfterAbort),
        "a failed first walk starts another guarded escape, not a hold that eats in place"
    );
    let second = last_walk(&ledger);
    let (first_goals, second_goals) = (goals_of(&first), goals_of(&second));
    assert!(
        first_goals.fallback().is_empty() && second_goals.fallback().is_empty(),
        "each request sends one tier"
    );
    assert!(
        second_goals
            .as_slice()
            .iter()
            .all(|goal| !first_goals.as_slice().contains(goal)),
        "a retry uses goals from a distinct tier"
    );
    assert!(
        second.food_guard,
        "food protection continues on the retry while food remains"
    );

    // The pass has no tier left: the next failure starts the guarded hold.
    post_walk_end(
        &mut ledger,
        14,
        WalkEnd::Failed,
        Some("route fixture failure"),
    );
    assert!(
        with_step_context_collision(&snapshot, lease.collision(), &mut ledger, 14, |cx| {
            run.poll(cx)
        })
        .is_pending()
    );
    assert!(matches!(&run.phase, Phase::HoldingAfterAbort));
}

#[test]
fn m4_safe_escape_completes_with_the_unattackable_receipt_and_selects_the_caller_walk() {
    if !api::test_support::game_data_available() {
        return;
    }
    let collision = m4_collision();
    let lease = crate::gatherer::select::tests::test_nav_lease_for_collision(&collision);
    let mut run = m4_run();
    let attack_animation = live_attack_animation(&run);
    let mut snapshot = GameSnapshot::new();
    seed_m4_scene(&mut snapshot, M4_HERE, true, attack_animation, true);
    let mut ledger = None;
    start_m4_abort(&mut run, &lease, &snapshot, &mut ledger);
    let first = last_walk(&ledger);
    let escape = routed_goal(&collision, &lease, &first).expect("the router finds a goal");

    // The walk arrives and no attacker remains in view.
    post_walk_receipt(&mut ledger, 13, WalkEnd::Arrived, None, Some(escape));
    let mut safe = GameSnapshot::new();
    seed_m4_scene(&mut safe, escape, false, attack_animation, true);
    let result =
        with_step_context_collision(&safe, lease.collision(), &mut ledger, 13, |cx| run.poll(cx));
    let Poll::Ready(Ok(outcome)) = result else {
        panic!(
            "a proved safe escape must complete the M4 step, got {}",
            describe_poll(&result)
        );
    };
    let receipt = outcome
        .receipt
        .as_ref()
        .and_then(|receipt| receipt.as_any().downcast_ref::<CombatReceipt>())
        .expect("the completed step retains its Combat receipt");
    assert_eq!(
        receipt.report.end,
        CombatEnd::Aborted(AbortReason::Unattackable)
    );
    assert_caller_walk_out_selected(&outcome, escape);
}

#[test]
fn m4_escape_that_still_sees_the_attacker_holds_then_completes_when_it_is_gone() {
    if !api::test_support::game_data_available() {
        return;
    }
    let collision = m4_collision();
    let lease = crate::gatherer::select::tests::test_nav_lease_for_collision(&collision);
    let mut run = m4_run();
    let attack_animation = live_attack_animation(&run);
    let mut snapshot = GameSnapshot::new();
    seed_m4_scene(&mut snapshot, M4_HERE, true, attack_animation, true);
    let mut ledger = None;
    start_m4_abort(&mut run, &lease, &snapshot, &mut ledger);
    // The walk arrives while the tree's last attack animation is still live.
    post_walk_end(&mut ledger, 13, WalkEnd::Arrived, None);
    assert!(with_step_context(&snapshot, &mut ledger, 13, |cx| run.poll(cx)).is_pending());
    assert!(matches!(&run.phase, Phase::HoldingAfterAbort));

    let mut safe = GameSnapshot::new();
    seed_m4_scene(&mut safe, M4_HERE, false, attack_animation, true);
    let mut finished = None;
    for tick in 14..=20 {
        if let Poll::Ready(result) = with_step_context(&safe, &mut ledger, tick, |cx| run.poll(cx))
        {
            finished = Some(result);
            break;
        }
    }
    let Some(Ok(outcome)) = finished else {
        panic!(
            "the threat-free hold must complete the M4 step, got {}",
            describe_poll(&finished.map_or(Poll::Pending, Poll::Ready))
        );
    };
    assert!(outcome.receipt.is_some_and(|receipt| {
        receipt
            .as_any()
            .downcast_ref::<CombatReceipt>()
            .is_some_and(|receipt| {
                receipt.report.end == CombatEnd::Aborted(AbortReason::Unattackable)
            })
    }));
}

fn describe_poll(poll: &Poll<Result<StepOutcome, ActionError>>) -> String {
    match poll {
        Poll::Pending => "still pending".to_owned(),
        Poll::Ready(Ok(_)) => "a completed step".to_owned(),
        Poll::Ready(Err(error)) => format!("the error {error:?}"),
    }
}

/// An exit that needs a walk beyond every straight line and local window: the
/// router receives goals on the far side of the corridor, and the first walk
/// routes to a tile outside the chase envelope. The old planner tried eight
/// rays from the player, found only tiles inside the envelope, and so chose a
/// tile a few steps up the corridor.
#[test]
fn m4_escape_reaches_an_exit_beyond_any_ray_or_local_window() {
    if !api::test_support::game_data_available() {
        return;
    }
    let collision = corridor_collision();
    let lease = crate::gatherer::select::tests::test_nav_lease_for_collision(&collision);
    let mut run = m4_run();
    let mut snapshot = GameSnapshot::new();
    seed_m4_scene(
        &mut snapshot,
        M4_HERE,
        true,
        live_attack_animation(&run),
        true,
    );
    let mut ledger = None;
    start_m4_abort(&mut run, &lease, &snapshot, &mut ledger);

    let first = last_walk(&ledger);
    let routed = routed_goal(&collision, &lease, &first)
        .expect("a goal of the first escape request routes from the corridor");
    assert!(
        tile_distance(routed, M4_TREE) > M4_ENVELOPE,
        "{routed:?} must leave the chase envelope, not stop inside the corridor"
    );
    assert!(
        tile_distance(routed, M4_HERE) > 12,
        "the exit is a long walk, outside any ray from the player"
    );
}

/// An authored stand can be standable but disconnected from the player. With
/// no live flood, the planner still sends that exact tier to the route planner.
#[test]
fn m4_disconnected_authored_stand_is_still_sent_to_the_router() {
    if !api::test_support::game_data_available() {
        return;
    }
    let stand = api::WorldTile {
        x: 3109,
        z: 3329,
        level: 0,
    };
    for (name, collision) in [
        ("closed room", pocket_collision(stand)),
        ("open ground", m4_collision()),
    ] {
        let lease = crate::gatherer::select::tests::test_nav_lease_for_collision(&collision);
        let mut run = m4_run_with_stand(Some(stand));
        let mut snapshot = GameSnapshot::new();
        seed_m4_scene(
            &mut snapshot,
            M4_HERE,
            true,
            live_attack_animation(&run),
            true,
        );
        let mut ledger = None;
        start_m4_abort(&mut run, &lease, &snapshot, &mut ledger);

        let first = last_walk(&ledger);
        let goals = goals_of(&first);
        assert!(goals.fallback().is_empty());
        assert!(
            goals.preferred().contains(&stand),
            "{name}: the authored stand remains in the request"
        );
        if name == "open ground" {
            let routed = routed_goal(&collision, &lease, &first)
                .unwrap_or_else(|| panic!("{name}: the route planner finds the open stand"));
            assert!(
                tile_distance(routed, stand) <= 1,
                "{name}: a reachable authored stand wins, got {routed:?}"
            );
        } else {
            assert!(
                routed_goal(&collision, &lease, &first).is_none(),
                "{name}: the route planner rejects the disconnected stand"
            );
            post_walk_end(
                &mut ledger,
                13,
                WalkEnd::Failed,
                Some("the authored stand has no route"),
            );
            let retried =
                with_step_context_collision(&snapshot, lease.collision(), &mut ledger, 13, |cx| {
                    run.poll(cx)
                });
            assert!(
                retried.is_pending(),
                "{name}: a disconnected stand must not finish the escape"
            );
            let next = last_walk(&ledger);
            assert!(
                goals_of(&next)
                    .preferred()
                    .iter()
                    .all(|goal| tile_distance(*goal, M4_TREE) > M4_ENVELOPE),
                "{name}: after a disconnected stand the run sends its next Beyond tier"
            );
            let routed = routed_goal(&collision, &lease, &next)
                .unwrap_or_else(|| panic!("{name}: the next Beyond tier must route"));
            assert!(
                tile_distance(routed, M4_TREE) > M4_ENVELOPE,
                "{name}: the route leaves the attack envelope, got {routed:?}"
            );
        }
    }
}

/// The hold ends without food and the exhausted escape walk begins. Returns
/// the run, its ledger, the snapshot and the earlier request goals.
fn m4_exhausted_escape_walk(
    lease: &nav_planner::contract::NavLease,
    move_tree: bool,
) -> (
    CombatRun,
    TestLedger,
    GameSnapshot,
    Vec<Vec<api::WorldTile>>,
) {
    let mut run = m4_run();
    let mut snapshot = GameSnapshot::new();
    seed_m4_scene(
        &mut snapshot,
        M4_HERE,
        true,
        live_attack_animation(&run),
        false,
    );
    let mut ledger = None;
    let mut earlier_goals = Vec::new();
    start_m4_abort(&mut run, lease, &snapshot, &mut ledger);
    while pending_walk(&ledger).is_some() {
        let failed = last_walk(&ledger);
        earlier_goals.push(goals_of(&failed).as_slice().to_vec());
        post_walk_end(
            &mut ledger,
            13,
            WalkEnd::Failed,
            Some("route fixture failure"),
        );
        assert!(
            with_step_context_collision(&snapshot, lease.collision(), &mut ledger, 13, |cx| {
                run.poll(cx)
            })
            .is_pending()
        );
    }
    assert!(matches!(&run.phase, Phase::HoldingAfterAbort));
    assert!(
        !earlier_goals.is_empty() && earlier_goals.len() <= escape::ESCAPE_PASS_ATTEMPTS,
        "the first pass requests each available escape tier once"
    );
    if move_tree {
        let moved_tree = api::WorldTile {
            x: M4_TREE.x + 1,
            ..M4_TREE
        };
        seed_m4_scene_at(
            &mut snapshot,
            M4_HERE,
            moved_tree,
            true,
            live_attack_animation(&run),
            false,
        );
    }
    for tick in 14..=40 {
        assert!(with_step_context_collision(
            &snapshot,
            lease.collision(),
            &mut ledger,
            tick,
            |cx| { run.poll(cx) }
        )
        .is_pending());
        if pending_walk(&ledger).is_some_and(|walk| !walk.allow_food) {
            if move_tree {
                let moved_again = api::WorldTile {
                    x: M4_TREE.x + 2,
                    ..M4_TREE
                };
                seed_m4_scene_at(
                    &mut snapshot,
                    M4_HERE,
                    moved_again,
                    true,
                    live_attack_animation(&run),
                    false,
                );
            }
            return (run, ledger, snapshot, earlier_goals);
        }
    }
    panic!("the hold must run out of supplies and start the exhausted escape");
}

/// Arrival is not safety: the exhausted pass has neither prayer nor food, and
/// the next request uses a distinct tier. An arrival with the attacker still
/// live plans that tier. The step completes only when no attacker is observed.
#[test]
fn exhausted_m4_escape_arrival_with_a_live_attacker_replans_and_completes_only_when_safe() {
    if !api::test_support::game_data_available() {
        return;
    }
    let collision = m4_collision();
    let lease = crate::gatherer::select::tests::test_nav_lease_for_collision(&collision);
    let (mut run, mut ledger, live, mut previous) = m4_exhausted_escape_walk(&lease, true);
    let first = last_walk(&ledger);
    assert!(!first.food_guard && !first.allow_food);
    assert!(first.cure_guard);
    assert!(
        !previous.is_empty(),
        "the exhausted pass follows failed walks"
    );
    assert!(
        previous.iter().all(|goals| {
            goals_of(&first)
                .as_slice()
                .iter()
                .all(|goal| !goals.contains(goal))
        }),
        "the exhausted pass does not repeat a goal from the food-supported pass"
    );
    previous.push(goals_of(&first).as_slice().to_vec());
    let goal = arrival_goal(&first);

    post_walk_receipt(&mut ledger, 41, WalkEnd::Arrived, None, Some(goal));
    let polled =
        with_step_context_collision(&live, lease.collision(), &mut ledger, 41, |cx| run.poll(cx));
    assert!(
        polled.is_pending(),
        "an arrival under a live attacker must not complete the step, got {}",
        describe_poll(&polled)
    );
    let second = last_walk(&ledger);
    assert_ne!(second.request_id, first.request_id);
    assert!(goals_of(&first).fallback().is_empty() && goals_of(&second).fallback().is_empty());
    assert!(
        !previous.is_empty(),
        "the attacker moved after the first retry"
    );
    assert!(
        previous.iter().all(|goals| {
            goals_of(&second)
                .as_slice()
                .iter()
                .all(|goal| !goals.contains(goal))
        }),
        "the moving attacker cannot make either pass repeat any earlier goal"
    );

    let mut safe = GameSnapshot::new();
    seed_m4_scene(&mut safe, goal, false, live_attack_animation(&run), false);
    post_walk_receipt(&mut ledger, 42, WalkEnd::Arrived, None, Some(goal));
    let result =
        with_step_context_collision(&safe, lease.collision(), &mut ledger, 42, |cx| run.poll(cx));
    let Poll::Ready(Ok(outcome)) = result else {
        panic!(
            "an arrival with no attacker in view completes, got {}",
            describe_poll(&result)
        );
    };
    assert!(outcome.receipt.is_some_and(|receipt| {
        receipt
            .as_any()
            .downcast_ref::<CombatReceipt>()
            .is_some_and(|receipt| {
                receipt.report.end == CombatEnd::Aborted(AbortReason::Unattackable)
            })
    }));
}

#[test]
fn stationary_m4_tree_gets_untried_goals_after_food_runs_out() {
    if !api::test_support::game_data_available() {
        return;
    }
    let collision = m4_collision();
    let lease = crate::gatherer::select::tests::test_nav_lease_for_collision(&collision);
    let (_, ledger, _, previous) = m4_exhausted_escape_walk(&lease, false);
    let exhausted = last_walk(&ledger);
    assert!(!exhausted.food_guard && !exhausted.allow_food);
    assert!(exhausted.cure_guard);
    assert!(
        previous.iter().all(|goals| {
            goals_of(&exhausted)
                .as_slice()
                .iter()
                .all(|goal| !goals.contains(goal))
        }),
        "the stationary tree's exhausted request uses only untried goals"
    );
}

#[test]
fn exhausted_m4_escape_that_never_loses_the_attacker_ends_with_the_unsafe_arrival() {
    if !api::test_support::game_data_available() {
        return;
    }
    let collision = m4_collision();
    let lease = crate::gatherer::select::tests::test_nav_lease_for_collision(&collision);
    let (mut run, mut ledger, live, _) = m4_exhausted_escape_walk(&lease, true);
    let mut tick = 41;
    let result = loop {
        let goal = arrival_goal(&last_walk(&ledger));
        post_walk_receipt(&mut ledger, tick, WalkEnd::Arrived, None, Some(goal));
        let polled =
            with_step_context_collision(&live, lease.collision(), &mut ledger, tick, |cx| {
                run.poll(cx)
            });
        if let Poll::Ready(result) = polled {
            break result;
        }
        tick += 1;
        assert!(
            tick <= 41 + escape::ESCAPE_PASS_ATTEMPTS as u64,
            "the exhausted pass must end"
        );
    };
    assert!(
        matches!(&result, Err(ActionError::Blocked(reason)) if reason.contains("without proof")),
        "the step ends with the unsafe arrival, never a completion: {}",
        describe_poll(&Poll::Ready(result))
    );
}

#[test]
fn escape_goals_never_exceed_the_router_cap_and_requests_use_distinct_tiers() {
    let mut pass = escape::AbortEscape::new();
    let stand = api::WorldTile {
        x: M4_TREE.x + 16,
        ..M4_TREE
    };
    let geometry = escape::EscapeGeometry {
        here: M4_HERE,
        threat: Some(M4_TREE),
        stand: Some(stand),
        chase_range: 14,
    };
    let mut request_goals: Vec<Vec<api::WorldTile>> = Vec::new();
    while let Some(next) = pass.next_goals(&geometry, None, None) {
        assert!(next.goals.as_slice().len() <= crate::native::WalkGoals::MAX);
        assert!(
            next.goals.fallback().is_empty(),
            "each request sends one tier"
        );
        let goals = next.goals.as_slice().to_vec();
        assert!(
            request_goals
                .iter()
                .all(|previous| { goals.iter().all(|goal| !previous.contains(goal)) }),
            "each retry names goals from a distinct tier"
        );
        request_goals.push(goals);
    }
    assert_eq!(request_goals.len(), escape::ESCAPE_PASS_ATTEMPTS);
    assert!(
        request_goals[1].len() > crate::native::WalkGoals::MAX / 2,
        "the Beyond tier must use more than the old half-cap"
    );
    assert!(
        request_goals[0].contains(&stand),
        "the authored stand is the first preference"
    );
}

#[test]
fn moving_attacker_cannot_repeat_an_earlier_failed_escape_goal() {
    let mut pass = escape::AbortEscape::new();
    let before_move = escape::EscapeGeometry {
        here: api::WorldTile {
            x: 3002,
            z: 3000,
            level: 0,
        },
        threat: Some(api::WorldTile {
            x: 3000,
            z: 3000,
            level: 0,
        }),
        stand: None,
        chase_range: 4,
    };
    let failed = pass
        .next_goals(&before_move, None, None)
        .expect("the initial geometry offers an escape region");
    let mut earlier_goals = vec![failed.goals.as_slice().to_vec()];
    let repeated_under_new_geometry = api::WorldTile {
        x: 3006,
        z: 3000,
        level: 0,
    };
    assert!(
        failed
            .goals
            .as_slice()
            .contains(&repeated_under_new_geometry),
        "the first Beyond region includes the moving-attacker probe tile"
    );

    let after_move = escape::EscapeGeometry {
        threat: Some(api::WorldTile {
            x: 3001,
            z: 3000,
            level: 0,
        }),
        ..before_move
    };
    let next = pass
        .next_goals(&after_move, None, None)
        .expect("fresh goals remain after the attacker moves");
    assert!(
        !next.goals.as_slice().contains(&repeated_under_new_geometry),
        "the failed goal is excluded even when the moving threat changes its region"
    );
    assert!(
        earlier_goals.iter().all(|goals| {
            next.goals
                .as_slice()
                .iter()
                .all(|goal| !goals.contains(goal))
        }),
        "successive requests in one escape have no repeated tiles"
    );
    earlier_goals.push(next.goals.as_slice().to_vec());

    pass.begin_pass();
    let after_supply_exhaustion = pass
        .next_goals(&after_move, None, None)
        .expect("a moving attacker exposes fresh goals after supply exhaustion");
    assert!(
        earlier_goals.iter().all(|goals| {
            after_supply_exhaustion
                .goals
                .as_slice()
                .iter()
                .all(|goal| !goals.contains(goal))
        }),
        "the second pass keeps the first pass's tile exclusions"
    );
}

#[test]
fn escape_without_a_named_attacker_offers_only_the_authored_stand() {
    let stand = api::WorldTile {
        x: 3109,
        z: 3329,
        level: 0,
    };
    let geometry = |stand| escape::EscapeGeometry {
        here: M4_HERE,
        threat: None,
        stand,
        chase_range: 0,
    };
    let mut pass = escape::AbortEscape::new();
    let next = pass
        .next_goals(&geometry(Some(stand)), None, None)
        .expect("the stand is the only candidate");
    assert!(next.goals.as_slice().contains(&stand) && next.goals.fallback().is_empty());
    assert!(pass
        .next_goals(&geometry(Some(stand)), None, None)
        .is_none());
    assert!(escape::AbortEscape::new()
        .next_goals(&geometry(None), None, None)
        .is_none());
}

#[test]
fn escape_stand_inside_the_chase_envelope_is_not_the_first_preference() {
    let near_stand = api::WorldTile {
        x: M4_TREE.x - 5,
        ..M4_TREE
    };
    let geometry = escape::EscapeGeometry {
        here: M4_HERE,
        threat: Some(M4_TREE),
        stand: Some(near_stand),
        chase_range: 14,
    };
    let first = escape::AbortEscape::new()
        .next_goals(&geometry, None, None)
        .expect("tiers beyond the envelope remain");
    for goal in first.goals.preferred() {
        assert!(tile_distance(*goal, M4_TREE) > M4_ENVELOPE);
    }
}

#[test]
fn escape_goals_on_the_reference_pack_exclude_the_dead_tree_thicket() {
    let Some(_pack) = api::test_support::local_asset_path("NAV_PACK", "", "real 289 nav pack")
    else {
        return;
    };
    let world = crate::gatherer::select::test_real_nav_world();
    let lease = crate::gatherer::select::tests::test_real_nav_lease();
    let reachable =
        nav_planner::paint::flood_components(&world.collision, &[M4_HERE]).swap_remove(0);
    let geometry = escape::EscapeGeometry {
        here: M4_HERE,
        threat: Some(M4_TREE),
        stand: None,
        chase_range: 14,
    };
    let first = escape::AbortEscape::new()
        .next_goals(&geometry, Some(lease.collision()), None)
        .expect("the reference pack leaves standable tiles around the tree");
    assert!(!first.goals.as_slice().contains(&M4_THICKET));
    for goal in first.goals.as_slice() {
        assert!(lease.collision().standable(*goal), "{goal:?}");
    }
    assert!(
        first
            .goals
            .preferred()
            .iter()
            .any(|goal| reachable.contains(goal)),
        "a goal beyond the chase envelope is reachable on the baked component"
    );
}

/// The Path's `walk-out-after-unattackable` step is the next step selected
/// from the completed step's outcome.
fn assert_caller_walk_out_selected(outcome: &StepOutcome, here: api::WorldTile) {
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let path = compile_with_tree_crossing(
        &serde_json::from_slice(include_bytes!(
            "../../../paths/289/fixtures/combat_unattackable.json"
        ))
        .unwrap(),
        &data,
        &quests,
    )
    .unwrap();
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_players(Vec::new());
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    let mut local = snapshot.local_player().unwrap().clone();
    local.player.actor.tile = here;
    local.player.network = here;
    snapshot.seed_local_player(local);
    let mut ledger = None;
    super::super::tests::with_tick(&snapshot, &mut ledger, 40, |tick| {
        let context = PredicateContext {
            cx: &tick.cx,
            pairs: tick.pairs,
            quests: &quests,
            progress: &[],
            required_after: tick.cx.evidence(),
            chat_since: 0,
            outcome: Some(outcome),
        };
        let crate::quester::select::SelectionDecision::Selected(selected) =
            crate::quester::select::select(&path, 0, 0, &context)
        else {
            panic!("the completed step must select the Path walk-out step");
        };
        assert_eq!(
            selected.step.id.0.as_ref(),
            "walk-out-after-unattackable",
            "the caller-owned walk runs after the safe escape"
        );
    });
}

#[test]
fn aborted_walk_user_input_and_failure_preserve_the_terminal_report() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let mut aborted = report(CombatEnd::Aborted(AbortReason::Unprotected(
        crate::combat::Unprotected::NoFood,
    )));
    aborted.engaged = Some(crate::combat::ActorRef {
        kind: api::snapshot::ActorKind::Npc,
        index: 4,
    });
    aborted.engaged_npc_type = 477;
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    let mut ledger = None;

    for end in [WalkEnd::UserInput, WalkEnd::Failed] {
        let mut run = combat_test_run(
            imp_target(&data),
            None,
            Some(Arc::new(NeverStop)),
            Vec::new(),
        );
        run.phase = Phase::WalkingOutAfterAbort;
        run.last_report = Some(aborted);
        run.refresh_outcome();
        let user_input = end == WalkEnd::UserInput;
        let result = with_step_context(&snapshot, &mut ledger, 14, |cx| {
            run.on_abort_walk(
                WalkReceipt {
                    goal: None,
                    request_id: 7,
                    evidence: aborted.evidence,
                    end,
                    blocked: None,
                    detail: None,
                    refusal: None,
                    assessment: None,
                    escape: None,
                    prereq_allow: None,
                },
                cx,
            )
        });

        if user_input {
            assert!(matches!(result, Poll::Ready(Err(ActionError::UserInput))));
        } else {
            assert!(matches!(result, Poll::Ready(Err(ActionError::Blocked(_)))));
        }
        assert!(run.action.is_none());
        assert_eq!(run.target_gone_restarts, 0);
        let retained = run
            .last_outcome
            .as_ref()
            .and_then(|outcome| outcome.receipt.as_ref())
            .and_then(|receipt| receipt.as_any().downcast_ref::<CombatReceipt>())
            .expect("walk terminal must not replace the combat receipt");
        assert_eq!(retained.report.end, aborted.end);
        assert_eq!(retained.report.evidence, aborted.evidence);
        assert_eq!(retained.report.engaged, aborted.engaged);
        assert_eq!(retained.report.engaged_npc_type, aborted.engaged_npc_type);
    }
}

fn aborting_npc(index: usize, npc_type: i32, tile: api::WorldTile) -> api::snapshot::NpcView {
    let mut npc = finish_npc(index, npc_type);
    npc.tile = tile;
    npc.network = tile;
    npc.target = Some(api::snapshot::ActorTargetView {
        kind: api::snapshot::ActorKind::Player,
        index: 0,
    });
    npc.in_combat = true;
    npc
}

fn seed_abort_scene(
    snapshot: &mut GameSnapshot,
    here: api::WorldTile,
    hp: i32,
    attackers: Vec<api::snapshot::NpcView>,
    food_id: Option<i32>,
    food_name: Option<&str>,
) {
    snapshot.seed_ingame(2);
    snapshot.seed_world(api::snapshot::WorldStateView::default());
    let mut local = super::super::tests::local_player(here);
    local.player.actor.health = hp;
    local.player.actor.total_health = 40;
    local.player.actor.in_combat = !attackers.is_empty();
    local.player.actor.target = attackers.first().map(|npc| api::snapshot::ActorTargetView {
        kind: api::snapshot::ActorKind::Npc,
        index: npc.index,
    });
    snapshot.seed_local_player(local);
    snapshot.seed_inventory(
        food_id
            .zip(food_name)
            .map(|(id, name)| vec![inventory_item(id, name, 2)])
            .unwrap_or_default(),
        28,
    );
    snapshot.seed_equipment(vec![]);
    snapshot.seed_players(vec![]);
    snapshot.seed_projectiles(vec![]);
    snapshot.seed_chat_lines(vec![]);
    snapshot.seed_hitmarks(api::snapshot::HitmarksView {
        marks: [api::snapshot::HitmarkView {
            value: 0,
            kind: 0,
            cycle: 0,
        }; 4],
        loop_cycle: 0,
    });
    snapshot.seed_varps(
        (0..api::prayer::PRAYER_COUNT)
            .map(|index| api::snapshot::VarpView {
                index: api::prayer::PRAYER_VARP0 + index as i32,
                value: 0,
            })
            .chain([api::snapshot::VarpView {
                index: crate::combat::OPTION_NODEF,
                value: 0,
            }])
            .collect(),
    );
    snapshot.seed_stats(
        (0..25)
            .map(|index| api::snapshot::StatView {
                index,
                name: String::new(),
                effective: match index {
                    3 => hp,
                    5 => 43,
                    _ => 40,
                },
                base: if index == 5 { 43 } else { 40 },
                xp: 0,
                used: api::snapshot::stat_used(index as usize),
            })
            .collect(),
    );
    snapshot.seed_npcs(attackers);
}

fn guard_request_from_outbox(
    ledger: &Option<Box<crate::native::ledger::Ledger>>,
) -> crate::native::WalkRequest {
    let crate::native::HostEffect::Walk(request) =
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect
    else {
        panic!("combat abort must emit its native escape walk");
    };
    let mut guard_request = super::reach::walk_request(
        request.target,
        request.radius,
        request.loc_id,
        request.required_after,
    );
    guard_request.protect = request.protect;
    guard_request.food_guard = request.food_guard;
    guard_request.cure_guard = request.cure_guard;
    guard_request.allow = request.allow;
    guard_request
}

#[test]
fn prep_abort_without_engaged_actor_uses_heaviest_live_threat_and_eats_as_hp_falls() {
    if !api::test_support::game_data_available() {
        return;
    }
    use crate::combat::{facts, GuardOp, WalkGuard};

    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let heavy = data.npc_by_config("khazard_warlord").unwrap();
    let light = data
        .npc_names()
        .unwrap()
        .rows
        .iter()
        .find(|row| facts::npc_max_hit(row) == Some(4))
        .expect("selected content includes a known-hit lower threat");
    assert!(facts::npc_max_hit(heavy).unwrap() > facts::npc_max_hit(light).unwrap());
    let lobster = data.item_by_alias("lobster").unwrap();
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let mut run = combat_test_run(
        imp_target(&data),
        None,
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    let attack_animation = run
        .tables
        .selected()
        .style_seqs()
        .first()
        .expect("selected combat data includes attack animations")
        .seq_id;
    let mut attackers = vec![
        aborting_npc(
            7,
            heavy.id,
            api::WorldTile {
                x: here.x + 1,
                ..here
            },
        ),
        aborting_npc(
            8,
            light.id,
            api::WorldTile {
                x: here.x - 1,
                ..here
            },
        ),
    ];
    for attacker in &mut attackers {
        attacker.animation = attack_animation;
    }
    let mut snapshot = GameSnapshot::new();
    seed_abort_scene(
        &mut snapshot,
        here,
        40,
        attackers,
        Some(lobster.id),
        lobster.name.as_deref(),
    );
    run.protect = true;
    let aborted = report(CombatEnd::Aborted(AbortReason::PrepFailed(
        crate::combat::PrepItem::Ammo,
    )));
    let mut ledger = None;

    assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
        run.on_combat_report(aborted, cx)
    })
    .is_pending());
    let request = guard_request_from_outbox(&ledger);
    assert!(request.protect, "abort walks must arm WalkGuard protection");
    assert!(
        request.allow.prayer,
        "abort walk must retain the step's prayer permission"
    );
    assert!(
        request.allow.food,
        "abort WalkGuard must retain food permission"
    );
    assert!(
        request.target.x < here.x,
        "the heavier Warlord must be the retreat reference"
    );

    let mut guard = with_step_context(&snapshot, &mut ledger, 13, |cx| {
        WalkGuard::begin_with(&request, &cx.tick.cx.snapshot(), Arc::clone(&run.tables))
            .expect("Prayer-43 abort walk admits WalkGuard")
    });
    let first = with_step_context(&snapshot, &mut ledger, 13, |cx| {
        let view = cx.tick.cx.snapshot();
        let op = guard.tick(
            &view,
            cx.tick.cx.condition(),
            crate::survival::CurePoison::WhenNeeded,
        );
        if let Some(op) = op.as_ref() {
            guard.admitted(op, &view);
        }
        op
    });
    assert!(matches!(first, Some(GuardOp::IfButton { .. })));

    let mut attackers = vec![
        aborting_npc(
            7,
            heavy.id,
            api::WorldTile {
                x: here.x + 1,
                ..here
            },
        ),
        aborting_npc(
            8,
            light.id,
            api::WorldTile {
                x: here.x - 1,
                ..here
            },
        ),
    ];
    for attacker in &mut attackers {
        attacker.animation = attack_animation;
    }
    seed_abort_scene(
        &mut snapshot,
        here,
        1,
        attackers,
        Some(lobster.id),
        lobster.name.as_deref(),
    );
    let falling_hp = with_step_context(&snapshot, &mut ledger, 14, |cx| {
        guard.tick(
            &cx.tick.cx.snapshot(),
            cx.tick.cx.condition(),
            crate::survival::CurePoison::WhenNeeded,
        )
    });
    assert!(matches!(falling_hp, Some(GuardOp::Eat { .. })));
}

/// First listed attacker wins a weight tie. The old unknown max hit was that tie.
fn first_strictly_heavier(weights: &[i32]) -> usize {
    weights.iter().enumerate().skip(1).fold(
        0,
        |best, (index, weight)| {
            if *weight > weights[best] {
                index
            } else {
                best
            }
        },
    )
}

#[test]
fn retreat_fallback_picks_a_cow_over_a_first_listed_chicken() {
    if !api::test_support::game_data_available() {
        return;
    }
    use crate::combat::facts;

    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let chicken = data.npc_by_config("chicken").unwrap();
    let cow = data.npc_by_config("cow").unwrap();
    assert_eq!(facts::npc_max_hit(chicken), Some(0));
    assert_eq!(facts::npc_max_hit(cow), Some(1));
    let chicken_weight = i32::from(facts::npc_max_hit(chicken).unwrap()) * 10;
    let cow_weight = i32::from(facts::npc_max_hit(cow).unwrap()) * 10;
    assert_eq!((chicken_weight, cow_weight), (0, 10));
    // The chicken is listed first. Old unknown weights were 0 and 0, so the
    // chicken stayed the reference and the retreat went the other way.
    assert_eq!(first_strictly_heavier(&[0, 0]), 0);
    assert_eq!(first_strictly_heavier(&[chicken_weight, cow_weight]), 1);

    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let mut run = combat_test_run(
        imp_target(&data),
        None,
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    let attack_animation = run
        .tables
        .selected()
        .style_seqs()
        .first()
        .expect("selected combat data includes attack animations")
        .seq_id;
    let mut attackers = vec![
        aborting_npc(
            7,
            chicken.id,
            api::WorldTile {
                x: here.x - 1,
                ..here
            },
        ),
        aborting_npc(
            8,
            cow.id,
            api::WorldTile {
                x: here.x + 1,
                ..here
            },
        ),
    ];
    for attacker in &mut attackers {
        attacker.animation = attack_animation;
    }
    let mut snapshot = GameSnapshot::new();
    seed_abort_scene(&mut snapshot, here, 40, attackers, None, None);
    let aborted = report(CombatEnd::Aborted(AbortReason::PrepFailed(
        crate::combat::PrepItem::Ammo,
    )));
    let mut ledger = None;
    assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
        run.on_combat_report(aborted, cx)
    })
    .is_pending());
    let request = guard_request_from_outbox(&ledger);
    assert!(
        request.target.x < here.x,
        "retreat must run from the cow. The old unknown weight keeps the first-listed chicken and walks the other way"
    );
}

#[test]
fn aborted_walk_to_authored_stand_arms_walk_guard() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let warlord = data.npc_by_config("khazard_warlord").unwrap();
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let stand = api::WorldTile {
        x: 3200,
        z: 3200,
        level: 0,
    };
    let mut snapshot = GameSnapshot::new();
    seed_abort_scene(
        &mut snapshot,
        here,
        40,
        vec![aborting_npc(
            7,
            warlord.id,
            api::WorldTile {
                x: here.x + 1,
                ..here
            },
        )],
        None,
        None,
    );
    let mut run = combat_test_run(
        imp_target(&data),
        Some(stand),
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    run.protect = true;
    let mut aborted = report(CombatEnd::Aborted(AbortReason::PrepFailed(
        crate::combat::PrepItem::Ammo,
    )));
    aborted.engaged = Some(crate::combat::ActorRef {
        kind: api::snapshot::ActorKind::Npc,
        index: 7,
    });
    aborted.engaged_npc_type = warlord.id;
    let mut ledger = None;

    assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
        run.on_combat_report(aborted, cx)
    })
    .is_pending());
    let crate::native::HostEffect::Walk(request) =
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect
    else {
        panic!("combat abort must emit its native stand walk");
    };
    assert_eq!(request.target, stand);
    assert!(request.protect);
    assert!(request.allow.food);
    assert!(request.allow.prayer);
}

#[test]
fn prep_abort_without_live_attacker_keeps_legacy_blocked_handoff() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let mut snapshot = GameSnapshot::new();
    seed_abort_scene(&mut snapshot, here, 40, vec![], None, None);
    let mut run = combat_test_run(
        imp_target(&data),
        None,
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    let mut ledger = None;

    let result = with_step_context(&snapshot, &mut ledger, 12, |cx| {
        run.on_combat_report(
            report(CombatEnd::Aborted(AbortReason::PrepFailed(
                crate::combat::PrepItem::Ammo,
            ))),
            cx,
        )
    });
    assert!(matches!(result, Poll::Ready(Err(ActionError::Blocked(_)))));
    assert!(ledger
        .as_ref()
        .is_none_or(|ledger| ledger.outbox.is_empty()));
}

#[test]
fn prep_abort_escapes_attack_animation_without_health_bar() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let warlord = data.npc_by_config("khazard_warlord").unwrap();
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let mut run = combat_test_run(
        imp_target(&data),
        None,
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    let attack_animation = run
        .tables
        .selected()
        .style_seqs()
        .first()
        .expect("selected combat data includes attack animations")
        .seq_id;
    let mut attacker = aborting_npc(
        7,
        warlord.id,
        api::WorldTile {
            x: here.x + 1,
            ..here
        },
    );
    attacker.in_combat = false;
    attacker.animation = attack_animation;
    attacker.health = 0;
    attacker.total_health = 0;
    let mut snapshot = GameSnapshot::new();
    seed_abort_scene(&mut snapshot, here, 40, vec![attacker], None, None);
    let mut ledger = None;

    assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
        run.on_combat_report(
            report(CombatEnd::Aborted(AbortReason::PrepFailed(
                crate::combat::PrepItem::Ammo,
            ))),
            cx,
        )
    })
    .is_pending());
    let crate::native::HostEffect::Walk(request) =
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect
    else {
        panic!("an attacking NPC without a health bar must still trigger escape");
    };
    assert!(request.target.x < here.x);
}

#[test]
fn abort_retreat_direction_uses_network_tiles_not_rendered_poses() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let warlord = data.npc_by_config("khazard_warlord").unwrap();
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    for engaged in [false, true] {
        let mut run = combat_test_run(
            imp_target(&data),
            None,
            Some(Arc::new(NeverStop)),
            Vec::new(),
        );
        let attack_animation = run
            .tables
            .selected()
            .style_seqs()
            .first()
            .expect("selected combat data includes attack animations")
            .seq_id;
        // The Warlord's packet-time tile is east of the player, while its
        // interpolated rendered pose still lags to the west.
        let mut attacker = aborting_npc(
            7,
            warlord.id,
            api::WorldTile {
                x: here.x + 1,
                ..here
            },
        );
        attacker.tile = api::WorldTile {
            x: here.x - 1,
            z: here.z + 1,
            ..here
        };
        attacker.animation = attack_animation;
        let mut snapshot = GameSnapshot::new();
        seed_abort_scene(&mut snapshot, here, 40, vec![attacker], None, None);
        let mut aborted = report(CombatEnd::Aborted(AbortReason::PrepFailed(
            crate::combat::PrepItem::Ammo,
        )));
        if engaged {
            aborted.engaged = Some(crate::combat::ActorRef {
                kind: api::snapshot::ActorKind::Npc,
                index: 7,
            });
            aborted.engaged_npc_type = warlord.id;
        }
        let mut ledger = None;

        assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
            run.on_combat_report(aborted, cx)
        })
        .is_pending());
        let crate::native::HostEffect::Walk(request) =
            &ledger.as_ref().unwrap().outbox.last().unwrap().effect
        else {
            panic!("a live attacker must trigger the abort walk");
        };
        assert!(
            request.target.x < here.x,
            "engaged={engaged}: retreat must run west, away from the network tile"
        );
        assert_eq!(
            request.target.z, here.z,
            "engaged={engaged}: the rendered z offset must not steer the retreat"
        );
    }
}

#[test]
fn failed_abort_walk_holds_protection_at_high_hp_while_attacker_is_live() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let warlord = data.npc_by_config("khazard_warlord").unwrap();
    let lobster = data.item_by_alias("lobster").unwrap();
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let mut run = combat_test_run(
        imp_target(&data),
        None,
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    run.protect = true;
    let attack_animation = run
        .tables
        .selected()
        .style_seqs()
        .first()
        .expect("selected combat data includes attack animations")
        .seq_id;
    let mut attacker = aborting_npc(
        7,
        warlord.id,
        api::WorldTile {
            x: here.x + 1,
            ..here
        },
    );
    attacker.animation = attack_animation;
    let mut snapshot = GameSnapshot::new();
    seed_abort_scene(
        &mut snapshot,
        here,
        39,
        vec![attacker],
        Some(lobster.id),
        lobster.name.as_deref(),
    );
    let mut ledger = None;
    assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
        run.on_combat_report(
            report(CombatEnd::Aborted(AbortReason::PrepFailed(
                crate::combat::PrepItem::Ammo,
            ))),
            cx,
        )
    })
    .is_pending());
    let _ = fail_escape_walks_until_hold(&mut run, &snapshot, &mut ledger, 13);

    let (protect_varp, protect_button_com) = run
        .tables
        .prayer(crate::combat::tables::PrayerRole::Protect, 2)
        .map(|prayer| (prayer.varp, prayer.button_com))
        .expect("selected content includes Protect from Melee");
    assert!(with_step_context(&snapshot, &mut ledger, 14, |cx| run.poll(cx)).is_pending());
    let raised = ledger.as_ref().unwrap().outbox.iter().find_map(|action| {
        matches!(
            action.effect,
            crate::native::HostEffect::Interaction(crate::interact::InteractReq::IfButton {
                component_id
            }) if component_id == protect_button_com
        )
        .then_some(action.request_id.get())
    });
    let Some(raised) = raised else {
        panic!("the abort hold must raise its allowed protect prayer");
    };
    let protect_clicks = ledger
        .as_ref()
        .unwrap()
        .outbox
        .iter()
        .filter(|action| {
            matches!(
                action.effect,
                crate::native::HostEffect::Interaction(crate::interact::InteractReq::IfButton {
                    component_id
                }) if component_id == protect_button_com
            )
        })
        .count();
    assert_eq!(
        protect_clicks, 1,
        "the hold must not immediately retire protection while the attacker is live"
    );

    snapshot.seed_varps(
        (0..api::prayer::PRAYER_COUNT)
            .map(|index| {
                let varp = api::prayer::PRAYER_VARP0 + index as i32;
                api::snapshot::VarpView {
                    index: varp,
                    value: i32::from(varp == protect_varp),
                }
            })
            .chain([api::snapshot::VarpView {
                index: crate::combat::OPTION_NODEF,
                value: 0,
            }])
            .collect(),
    );
    ledger.as_mut().unwrap().outbox.clear();
    ledger.as_mut().unwrap().interaction = Some(crate::native::InteractionReceipt {
        request_id: raised,
        evidence: EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 14,
            sequence: 14,
        },
        accepted: true,
        chat_since: 0,
    });
    for tick in 15..=26 {
        assert!(
            with_step_context(&snapshot, &mut ledger, tick, |cx| run.poll(cx)).is_pending(),
            "high HP and a long-running live threat must not end the hold at tick {tick}"
        );
    }
    assert!(
        ledger.as_ref().unwrap().outbox.iter().all(|action| {
            !matches!(
                action.effect,
                crate::native::HostEffect::Interaction(crate::interact::InteractReq::IfButton {
                    component_id
                }) if component_id == protect_button_com
            )
        }),
        "protection must not be dropped while the attacker remains live"
    );

    // Cancelling the hold hands its owned protection to the runner's cleanup.
    assert!(
        StepRun::prayer_cleanup(&run).contains(protect_varp),
        "the live hold reports its observed protect prayer as owned"
    );
    let mut actions = crate::native::NativeActions { _private: () };
    run.cancel(&mut actions);
    assert!(run.action.is_none());
    assert!(
        StepRun::prayer_cleanup(&run).contains(protect_varp),
        "hold cancellation must retain the protect prayer for release"
    );
}

#[test]
fn failed_abort_walk_does_not_retry_named_tiles_after_food_exhaustion() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let warlord = data.npc_by_config("khazard_warlord").unwrap();
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let mut run = combat_test_run(
        imp_target(&data),
        None,
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    let attack_animation = run
        .tables
        .selected()
        .style_seqs()
        .first()
        .expect("selected combat data includes attack animations")
        .seq_id;
    let mut attacker = aborting_npc(
        7,
        warlord.id,
        api::WorldTile {
            x: here.x + 1,
            ..here
        },
    );
    attacker.animation = attack_animation;
    let mut snapshot = GameSnapshot::new();
    seed_abort_scene(&mut snapshot, here, 1, vec![attacker], None, None);
    let mut ledger = None;
    assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
        run.on_combat_report(
            report(CombatEnd::Aborted(AbortReason::PrepFailed(
                crate::combat::PrepItem::Ammo,
            ))),
            cx,
        )
    })
    .is_pending());
    let earlier_goal_sets = fail_escape_walks_until_hold(&mut run, &snapshot, &mut ledger, 13);
    assert!(
        !earlier_goal_sets.is_empty(),
        "the guarded pass names goals before food runs out"
    );
    assert!(with_step_context(&snapshot, &mut ledger, 14, |cx| run.poll(cx)).is_pending());
    assert!(with_step_context(&snapshot, &mut ledger, 15, |cx| run.poll(cx)).is_pending());
    let exhausted = last_walk(&ledger);
    assert!(!exhausted.food_guard && !exhausted.allow_food);
    assert!(exhausted.cure_guard);
    assert!(
        earlier_goal_sets.iter().all(|goals| {
            goals_of(&exhausted)
                .as_slice()
                .iter()
                .all(|goal| !goals.contains(goal))
        }),
        "food exhaustion starts a request with only untried tiles"
    );
    let envelope = ledger.as_ref().unwrap().outbox.last().unwrap();
    let crate::native::HostEffect::Walk(request) = &envelope.effect else {
        panic!("food exhaustion must retain its bare escape walk");
    };
    assert!(!request.allow.prayer);
    assert!(!request.allow.food);
    let escape_walk = envelope.request_id.get();
    ledger.as_mut().unwrap().outbox.clear();
    ledger.as_mut().unwrap().walk = Some(WalkReceipt {
        goal: None,
        request_id: escape_walk,
        evidence: EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 16,
            sequence: 16,
        },
        end: WalkEnd::Arrived,
        blocked: None,
        detail: None,
        refusal: None,
        assessment: None,
        escape: None,
        prereq_allow: None,
    });
    assert!(matches!(
        with_step_context(&snapshot, &mut ledger, 16, |cx| run.poll(cx)),
        Poll::Ready(Err(ActionError::Blocked(reason))) if reason.contains("escape")
    ));
    assert!(ledger.as_ref().unwrap().outbox.is_empty());
}

/// Every escape walk fails. A pass makes at most one request per destination
/// tier that still has an untried goal: the authored stand, tiles beyond the
/// chase envelope, and farther-away tiles. Failed tiles remain excluded when
/// food runs out and a second pass starts. Fixed pass counters bound retries,
/// but exhaustion ends earlier when no new tile can be named.
#[test]
fn failed_escape_recovery_is_bounded_and_preserves_the_last_failure() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let warlord = data.npc_by_config("khazard_warlord").unwrap();
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let far_stand = api::WorldTile {
        x: 3000,
        z: 3200,
        level: 0,
    };
    for (stand, pass) in [(Some(far_stand), 3), (None, 2)] {
        let mut run = combat_test_run(
            imp_target(&data),
            stand,
            Some(Arc::new(NeverStop)),
            Vec::new(),
        );
        let mut attacker = aborting_npc(
            7,
            warlord.id,
            api::WorldTile {
                x: here.x + 1,
                ..here
            },
        );
        attacker.animation = live_attack_animation(&run);
        let mut snapshot = GameSnapshot::new();
        seed_abort_scene(&mut snapshot, here, 1, vec![attacker], None, None);
        let mut ledger = None;
        assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
            run.on_combat_report(
                report(CombatEnd::Aborted(AbortReason::PrepFailed(
                    crate::combat::PrepItem::Ammo,
                ))),
                cx,
            )
        })
        .is_pending());

        let mut walks = Vec::new();
        let mut tick = 13;
        let result = loop {
            if pending_walk(&ledger).is_some() {
                walks.push(last_walk(&ledger));
                let detail = format!("route fixture failure {}", walks.len());
                post_walk_end(&mut ledger, tick, WalkEnd::Failed, Some(&detail));
            } else {
                // The guarded hold runs on until the food is gone.
                tick += 1;
            }
            if let Poll::Ready(result) =
                with_step_context(&snapshot, &mut ledger, tick, |cx| run.poll(cx))
            {
                break result;
            }
            assert!(
                walks.len() <= 2 * escape::ESCAPE_PASS_ATTEMPTS && tick < 100,
                "the recovery must end: {} walks by tick {tick}",
                walks.len()
            );
        };

        let first_pass_count = walks.iter().take_while(|walk| walk.food_guard).count();
        assert_eq!(
            first_pass_count, pass,
            "the guarded pass requests each available tier"
        );
        let exhausted_count = walks.len() - first_pass_count;
        assert!(
            exhausted_count > 0 && exhausted_count <= pass,
            "stand={stand:?}: the exhausted pass requests only tiers with untried goals"
        );
        let mut earlier_goal_sets = Vec::<Vec<api::WorldTile>>::new();
        for walk in &walks {
            let goals = goals_of(walk).as_slice();
            assert!(
                earlier_goal_sets
                    .iter()
                    .all(|previous| { goals.iter().all(|goal| !previous.contains(goal)) }),
                "a request does not repeat a tile named by an earlier failed request"
            );
            earlier_goal_sets.push(goals.to_vec());
        }
        for (index, walk) in walks.iter().enumerate() {
            let food_allowed = index < first_pass_count;
            assert_eq!(walk.food_guard, food_allowed, "walk {index}");
            assert_eq!(walk.allow_food, food_allowed, "walk {index}");
            assert_eq!(walk.cure_guard, !food_allowed, "walk {index}");
        }
        for (pass_index, chunk) in walks.chunks(pass).enumerate() {
            let preferred = chunk
                .iter()
                .map(|walk| goals_of(walk).preferred().to_vec())
                .collect::<Vec<_>>();
            for (index, tier) in preferred.iter().enumerate() {
                assert!(
                    !preferred[..index].contains(tier),
                    "a pass names each tier as preferred once"
                );
            }
            assert_eq!(
                chunk[0]
                    .goals
                    .as_ref()
                    .is_some_and(|goals| goals.preferred().contains(&far_stand)),
                stand.is_some() && pass_index == 0,
                "the authored stand leads only the first pass when the Path names one"
            );
        }
        let last = format!("route fixture failure {}", walks.len());
        assert!(
            matches!(&result, Err(ActionError::Blocked(reason)) if reason.as_ref() == last),
            "the step must end with the last walk failure"
        );
        assert!(ledger.as_ref().unwrap().outbox.is_empty());
    }
}

/// An open posted flood of `radius` tiles around `here`: every step is clear
/// and a tile's rank is its Chebyshev distance from `here`, so its walking
/// depth equals its rank.
fn open_flood(here: api::WorldTile, radius: i32) -> api::query::ReachQueryView {
    let side = 2 * radius + 1;
    let n = (side * side) as usize;
    let mut exact_rank = vec![0u16; n];
    for lx in 0..side {
        for lz in 0..side {
            exact_rank[(lx * side + lz) as usize] =
                (lx - radius).abs().max((lz - radius).abs()) as u16;
        }
    }
    api::query::ReachQueryView {
        available: true,
        base_x: here.x - radius,
        base_z: here.z - radius,
        level: here.level,
        width: side,
        height: side,
        walkable: vec![u32::MAX; n.div_ceil(32)],
        reachable: vec![u32::MAX; n.div_ceil(32)],
        reachable_adj: vec![u32::MAX; n.div_ceil(32)],
        exact_rank,
        adjacent_rank: vec![0; n],
        step: vec![u8::MAX; n],
        canlight: Vec::new(),
    }
}

fn seed_loot_world(snapshot: &mut GameSnapshot, here: api::WorldTile) {
    snapshot.seed_local_player(super::super::tests::local_player(here));
    snapshot.seed_world(api::snapshot::WorldStateView {
        map_base_x: (here.x.div_euclid(8) - 6) * 8,
        map_base_z: (here.z.div_euclid(8) - 6) * 8,
        ..Default::default()
    });
}

fn seed_loot_route(
    snapshot: &mut GameSnapshot,
    here: api::WorldTile,
    radius: i32,
) -> api::query::ReachQueryView {
    seed_loot_world(snapshot, here);
    open_flood(here, radius)
}

fn with_step_context_reach<R>(
    snapshot: &GameSnapshot,
    reach: &api::query::ReachQueryView,
    ledger: &mut TestLedger,
    tick: u64,
    f: impl FnOnce(&mut StepContext<'_, '_>) -> R,
) -> R {
    super::super::tests::with_tick_reach(snapshot, reach, ledger, tick, |native| {
        let quests = QuestCatalog::empty();
        let required_after = native.cx.evidence();
        let banks = Arc::new(api::named_banks::NamedBankFacts::empty());
        f(&mut StepContext {
            tick: native,
            quests: &quests,
            progress: &[],
            required_after,
            banks: &banks,
            choices: &crate::quester::choices::QuestChoices::default(),
        })
    })
}

fn with_step_context_reach_at_walk_outcome<R>(
    snapshot: &GameSnapshot,
    reach: &api::query::ReachQueryView,
    ledger: &mut TestLedger,
    tick: u64,
    outcome: WalkOutcomeFact,
    f: impl FnOnce(&mut StepContext<'_, '_>) -> R,
) -> R {
    with_step_context_reach(snapshot, reach, ledger, tick, |cx| {
        cx.tick.cx.observed_walk_outcome_seq = outcome.seq;
        cx.tick.cx.observed_walk_cancel_reason = outcome.cancel_reason;
        f(cx)
    })
}

/// The walking depth of an escape walk in an [`open_flood`] around `here`:
/// the Chebyshev distance to the nearest goal of its preferred tier.
fn open_flood_depth(here: api::WorldTile, walk: &WalkOut) -> u64 {
    goals_of(walk)
        .preferred()
        .iter()
        .map(|goal| tile_distance(here, *goal))
        .min()
        .expect("a tier has goals") as u64
}

/// The host never posts a terminal receipt for any escape walk, so only the
/// observed-tick budget can end one. Each walk is abandoned after its flood
/// depth plus the slack, the next tier starts while the attacker is live, and
/// the whole recovery ends within the budgets of its requests.
#[test]
fn escape_walks_that_never_settle_end_on_their_observed_tick_budget() {
    if !api::test_support::game_data_available() {
        return;
    }
    const FLOOD_RADIUS: i32 = 70;
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let warlord = data.npc_by_config("khazard_warlord").unwrap();
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let far_stand = api::WorldTile {
        x: 3000,
        z: 3060,
        level: 0,
    };
    let reach = open_flood(here, FLOOD_RADIUS);
    for (stand, pass) in [(Some(far_stand), 3), (None, 2)] {
        let mut run = combat_test_run(
            imp_target(&data),
            stand,
            Some(Arc::new(NeverStop)),
            Vec::new(),
        );
        let mut attacker = aborting_npc(
            7,
            warlord.id,
            api::WorldTile {
                x: here.x + 1,
                ..here
            },
        );
        attacker.animation = live_attack_animation(&run);
        let mut snapshot = GameSnapshot::new();
        seed_abort_scene(&mut snapshot, here, 1, vec![attacker], None, None);
        let mut ledger = None;
        assert!(
            with_step_context_reach(&snapshot, &reach, &mut ledger, 12, |cx| {
                run.on_combat_report(
                    report(CombatEnd::Aborted(AbortReason::PrepFailed(
                        crate::combat::PrepItem::Ammo,
                    ))),
                    cx,
                )
            })
            .is_pending()
        );

        // Each entry is the tick a walk was requested and the walk.
        host_plans_the_walk(&mut ledger);
        let mut walks = vec![(12, last_walk(&ledger))];
        let mut tick = 12;
        let bound = 12 + 2 * pass as u64 * (FLOOD_RADIUS as u64 + escape::ESCAPE_SLACK_TICKS) + 20;
        let result = loop {
            tick += 1;
            if let Poll::Ready(result) =
                with_step_context_reach(&snapshot, &reach, &mut ledger, tick, |cx| run.poll(cx))
            {
                break result;
            }
            if let Some(walk) = pending_walk(&ledger) {
                if walk.request_id != walks.last().unwrap().1.request_id {
                    walks.push((tick, walk));
                    host_plans_the_walk(&mut ledger);
                }
            }
            assert!(
                tick <= bound,
                "stand={stand:?}: the recovery must end by tick {bound}, with {} walks",
                walks.len()
            );
        };

        let first_pass_count = walks.iter().take_while(|(_, walk)| walk.food_guard).count();
        assert_eq!(
            first_pass_count, pass,
            "the guarded pass requests each available tier"
        );
        assert!(
            walks.len() > first_pass_count && walks.len() <= 2 * pass,
            "stand={stand:?}: the exhausted pass requests only tiers with untried goals"
        );
        for chunk in walks.chunks(pass) {
            for pair in chunk.windows(2) {
                assert_eq!(
                    pair[1].0 - pair[0].0,
                    open_flood_depth(here, &pair[0].1) + escape::ESCAPE_SLACK_TICKS,
                    "a walk is abandoned after its flood depth plus the slack, in observed ticks"
                );
            }
            let preferred = chunk
                .iter()
                .map(|(_, walk)| goals_of(walk).preferred().to_vec())
                .collect::<Vec<_>>();
            for (index, tier) in preferred.iter().enumerate() {
                assert!(
                    !preferred[..index].contains(tier),
                    "each stalled walk is followed by a request for the next tier"
                );
            }
        }
        for (index, (_, walk)) in walks.iter().enumerate() {
            let food_allowed = index < first_pass_count;
            assert_eq!(walk.food_guard, food_allowed, "walk {index}");
            assert_eq!(walk.allow_food, food_allowed, "walk {index}");
            assert_eq!(walk.cure_guard, !food_allowed, "walk {index}");
        }
        assert!(
            matches!(
                &result,
                Err(ActionError::Blocked(reason)) if reason.as_ref() == ABORT_ESCAPE_STALLED_REASON
            ),
            "the step ends with the stalled-walk failure: {}",
            describe_poll(&Poll::Ready(result))
        );
    }
}

/// Without a measured depth (no flood, or none of the goals in it) the walk
/// has no tick budget and no clock. It ends by its receipt or by the existing
/// ten-minute walk deadline (`FIX-ABORT-ESCAPE/r4/MAIN-RULING.md`).
#[test]
fn an_unmeasured_escape_walk_has_no_tick_budget() {
    let geometry = escape::EscapeGeometry {
        here: M4_HERE,
        threat: Some(M4_TREE),
        stand: None,
        chase_range: 14,
    };
    let no_flood = escape::AbortEscape::new()
        .next_goals(&geometry, None, None)
        .expect("tiers beyond the envelope remain");
    assert_eq!(no_flood.budget_ticks, None);
    let small = open_flood(M4_HERE, 1);
    let no_goal_in_flood = escape::AbortEscape::new()
        .next_goals(&geometry, None, Some(&small))
        .expect("tiers beyond the envelope remain");
    assert_eq!(no_goal_in_flood.budget_ticks, None);

    let mut escape = escape::AbortEscape::new();
    escape.start_walk(10, no_flood.budget_ticks);
    assert!(
        !escape.walk_expired(10 + 10_000_000),
        "a walk with no tick budget never expires on observed ticks"
    );
}

/// A guarded escape walk that never settles, with food in the pack and the
/// hitpoints above the eat line when it starts. The attacker keeps hitting,
/// the walk guard keeps eating while the walk waits, the observed-tick budget
/// ends the walk with food and hitpoints left, the next tier is requested
/// under the same guard, and the whole first pass stays inside the sum of its
/// budgets, after which the hold takes over.
#[test]
fn a_stalled_guarded_escape_walk_keeps_eating_and_ends_with_supplies_left() {
    if !api::test_support::game_data_available() {
        return;
    }
    use crate::combat::{facts, GuardOp, WalkGuard};
    use crate::survival::CurePoison;

    /// An attack lands every this many ticks.
    const ATTACK_TICKS: u64 = 4;
    const FULL_HP: i32 = 40;
    const FLOOD_RADIUS: i32 = 70;

    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let warlord = data.npc_by_config("khazard_warlord").unwrap();
    let lobster = data.item_by_alias("lobster").unwrap();
    let lobster_name = lobster.name.clone().expect("lobster has a name");
    let hit = i32::from(facts::npc_max_hit(warlord).expect("the warlord's max hit is known"));
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let mut run = combat_test_run(
        imp_target(&data),
        None,
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    let heal = run.tables.food(lobster.id).expect("lobster is food").heal;
    let attack_animation = live_attack_animation(&run);
    let reach = open_flood(here, FLOOD_RADIUS);
    let scene = |snapshot: &mut GameSnapshot, hp: i32, food: i32| {
        let mut attacker = aborting_npc(
            7,
            warlord.id,
            api::WorldTile {
                x: here.x + 1,
                ..here
            },
        );
        attacker.animation = attack_animation;
        seed_abort_scene(snapshot, here, hp, vec![attacker], None, None);
        snapshot.seed_inventory(
            if food > 0 {
                vec![inventory_item(lobster.id, &lobster_name, food)]
            } else {
                Vec::new()
            },
            28,
        );
    };

    let (mut hp, mut food, mut eats) = (FULL_HP, 28, 0u32);
    let mut snapshot = GameSnapshot::new();
    scene(&mut snapshot, hp, food);
    let mut ledger = None;
    assert!(
        with_step_context_reach(&snapshot, &reach, &mut ledger, 12, |cx| {
            run.on_combat_report(
                report(CombatEnd::Aborted(AbortReason::PrepFailed(
                    crate::combat::PrepItem::Ammo,
                ))),
                cx,
            )
        })
        .is_pending()
    );
    let guard_for_last_walk =
        |run: &CombatRun, snapshot: &GameSnapshot, ledger: &mut TestLedger, tick: u64| {
            let request = guard_request_from_outbox(ledger);
            assert!(request.food_guard && !request.protect, "a food-only guard");
            with_step_context_reach(snapshot, &reach, ledger, tick, |cx| {
                WalkGuard::begin_food_only_with(
                    &request,
                    &cx.tick.cx.snapshot(),
                    Arc::clone(&run.tables),
                )
                .expect("the escape walk admits the food guard")
            })
        };
    let mut guard = guard_for_last_walk(&run, &snapshot, &mut ledger, 12);

    // Each entry: tick requested, the walk, meals eaten so far, food left.
    let mut walks = vec![(12u64, last_walk(&ledger), eats, food)];
    let mut tick = 12u64;
    let budget_sum = |walks: &[(u64, WalkOut, u32, i32)]| {
        walks
            .iter()
            .map(|(_, walk, _, _)| open_flood_depth(here, walk) + escape::ESCAPE_SLACK_TICKS)
            .sum::<u64>()
    };
    let handoff = loop {
        tick += 1;
        if tick.is_multiple_of(ATTACK_TICKS) {
            hp -= hit;
        }
        assert!(hp > 0, "the bot dies at tick {tick} with {food} food left");
        scene(&mut snapshot, hp, food);
        let op = with_step_context_reach(&snapshot, &reach, &mut ledger, tick, |cx| {
            let view = cx.tick.cx.snapshot();
            let op = guard.tick(&view, cx.tick.cx.condition(), CurePoison::WhenNeeded);
            if let Some(op) = op.as_ref() {
                guard.admitted(op, &view);
            }
            op
        });
        if tick == 13 {
            assert!(op.is_none(), "the first tick is above the eat line: {op:?}");
        }
        if matches!(op, Some(GuardOp::Eat { .. })) {
            eats += 1;
            food -= 1;
            hp = (hp + heal).min(FULL_HP);
        }
        let polled =
            with_step_context_reach(&snapshot, &reach, &mut ledger, tick, |cx| run.poll(cx));
        assert!(
            polled.is_pending(),
            "tick {tick}: {}",
            describe_poll(&polled)
        );
        if matches!(run.phase, Phase::HoldingAfterAbort) {
            break tick;
        }
        if let Some(walk) = pending_walk(&ledger) {
            if walk.request_id != walks.last().unwrap().1.request_id {
                walks.push((tick, walk, eats, food));
                guard = guard_for_last_walk(&run, &snapshot, &mut ledger, tick);
            }
        }
        assert!(
            tick <= 12 + budget_sum(&walks) + 40,
            "the first pass must end within its budgets: {} walks at tick {tick}",
            walks.len()
        );
    };

    assert_eq!(walks.len(), 2, "one request for each tier without a stand");
    let (first_tick, first, _, _) = &walks[0];
    let (second_tick, second, eats_at_switch, food_at_switch) = &walks[1];
    assert_eq!(
        second_tick - first_tick,
        open_flood_depth(here, first) + escape::ESCAPE_SLACK_TICKS,
        "the stalled walk ends on its observed-tick budget"
    );
    assert!(
        *eats_at_switch >= 2,
        "the guard keeps eating while the walk waits: {eats_at_switch} meals"
    );
    assert!(
        *food_at_switch > 0,
        "the next tier starts while food remains"
    );
    assert!(
        first.food_guard && second.food_guard,
        "both walks are guarded"
    );
    assert!(
        goals_of(first).fallback().is_empty() && goals_of(second).fallback().is_empty(),
        "each request sends one tier"
    );
    assert!(
        goals_of(second)
            .preferred()
            .iter()
            .all(|goal| !goals_of(first).preferred().contains(goal)),
        "the retry uses different goals"
    );
    assert_eq!(
        handoff,
        12 + budget_sum(&walks),
        "the pass ends on the sum of its observed-tick budgets, then the hold starts"
    );
    assert!(hp > 0 && food > 0, "supplies remain at the hand-off");
}

/// With a live flood, the budget is the walking depth to the nearest goal of
/// the preferred tier plus the slack, far below the router's bound.
#[test]
fn a_measured_escape_walk_is_abandoned_after_its_flood_depth_plus_the_slack() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let warlord = data.npc_by_config("khazard_warlord").unwrap();
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let mut run = combat_test_run(
        imp_target(&data),
        None,
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    let mut attacker = aborting_npc(
        7,
        warlord.id,
        api::WorldTile {
            x: here.x + 1,
            ..here
        },
    );
    attacker.animation = live_attack_animation(&run);
    let mut snapshot = GameSnapshot::new();
    seed_abort_scene(&mut snapshot, here, 1, vec![attacker], None, None);
    let reach = open_flood(here, 70);
    let mut ledger = None;
    assert!(
        with_step_context_reach(&snapshot, &reach, &mut ledger, 12, |cx| {
            run.on_combat_report(
                report(CombatEnd::Aborted(AbortReason::PrepFailed(
                    crate::combat::PrepItem::Ammo,
                ))),
                cx,
            )
        })
        .is_pending()
    );
    let first = last_walk(&ledger);
    let depth = open_flood_depth(here, &first);
    let budget = depth + escape::ESCAPE_SLACK_TICKS;
    assert!(depth > 0, "the budget is measured");

    let mut tick = 12;
    loop {
        tick += 1;
        assert!(
            with_step_context_reach(&snapshot, &reach, &mut ledger, tick, |cx| run.poll(cx))
                .is_pending()
        );
        if last_walk(&ledger).request_id != first.request_id {
            break;
        }
        assert!(tick <= 12 + budget, "the walk must expire");
    }
    assert_eq!(
        tick,
        12 + budget,
        "the walk is abandoned after its flood depth plus the slack"
    );
    let second = last_walk(&ledger);
    assert!(goals_of(&second).fallback().is_empty());
    assert!(
        goals_of(&second)
            .preferred()
            .iter()
            .all(|goal| !goals_of(&first).preferred().contains(goal)),
        "the next request chooses a distinct tier"
    );
    assert!(second.food_guard, "the food guard continues");
}

/// Abort with the engaged Warlord live, then fail the abort walk so the hold
/// starts. Returns the run, its ledger, the abort tile and earlier goal sets.
fn engaged_abort_hold_after_failed_walk(
    snapshot: &mut GameSnapshot,
    after_walk: Vec<api::snapshot::NpcView>,
) -> (
    CombatRun,
    Option<Box<crate::native::ledger::Ledger>>,
    api::WorldTile,
    Vec<Vec<api::WorldTile>>,
) {
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let warlord = data.npc_by_config("khazard_warlord").unwrap();
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let mut run = combat_test_run(
        imp_target(&data),
        None,
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    let mut engaged = aborting_npc(
        7,
        warlord.id,
        api::WorldTile {
            x: here.x + 1,
            ..here
        },
    );
    engaged.animation = live_attack_animation(&run);
    seed_abort_scene(snapshot, here, 1, vec![engaged], None, None);
    let mut aborted = report(CombatEnd::Aborted(AbortReason::PrepFailed(
        crate::combat::PrepItem::Ammo,
    )));
    aborted.engaged = Some(crate::combat::ActorRef {
        kind: api::snapshot::ActorKind::Npc,
        index: 7,
    });
    aborted.engaged_npc_type = warlord.id;
    let mut ledger = None;
    assert!(with_step_context(snapshot, &mut ledger, 12, |cx| {
        run.on_combat_report(aborted, cx)
    })
    .is_pending());
    let earlier_goals = fail_escape_walks_until_hold(&mut run, snapshot, &mut ledger, 13);
    seed_abort_scene(snapshot, here, 1, after_walk, None, None);
    (run, ledger, here, earlier_goals)
}

fn live_attack_animation(run: &CombatRun) -> i32 {
    run.tables
        .selected()
        .style_seqs()
        .first()
        .expect("selected combat data includes attack animations")
        .seq_id
}

#[test]
fn exhausted_escape_runs_from_a_new_attacker_when_the_engaged_actor_is_gone() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let warlord = data.npc_by_config("khazard_warlord").unwrap();
    let warlord_row = data
        .npc_name(warlord.id)
        .expect("selected content includes the engaged Warlord");
    let chase_envelope = warlord_row
        .maxrange
        .saturating_mul(2)
        .saturating_add(warlord_row.attackrange)
        .max(0)
        .saturating_add(1);
    // Fifteen tiles west of the player. The rings the planner builds around the
    // vanished Warlord at (3001,3000) cross this tile's chase envelope, so a
    // plan centered on the gone actor names goals inside it.
    let mut snapshot = GameSnapshot::new();
    let new_attacker_tile = api::WorldTile {
        x: 2985,
        z: 3000,
        level: 0,
    };
    let mut newcomer = aborting_npc(9, warlord.id, new_attacker_tile);
    // A new actor index attacks after the reported Warlord disappears.
    let probe_run = combat_test_run(imp_target(&data), None, None, Vec::new());
    newcomer.animation = live_attack_animation(&probe_run);
    let (mut run, mut ledger, here, earlier_goals) =
        engaged_abort_hold_after_failed_walk(&mut snapshot, vec![newcomer]);
    assert!(
        !earlier_goals.is_empty(),
        "the vanished Warlord's failed walks must name goal tiles"
    );
    for tick in 14..=16 {
        let polled = with_step_context(&snapshot, &mut ledger, tick, |cx| run.poll(cx));
        assert!(
            polled.is_pending(),
            "tick {tick}: the exhausted hold must escape, not park"
        );
    }
    let walks = ledger
        .as_ref()
        .unwrap()
        .outbox
        .iter()
        .filter_map(|action| match &action.effect {
            crate::native::HostEffect::Walk(request) => Some(request.target),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(walks.len(), 1, "exactly one exhausted escape walk");
    let new_walk = last_walk(&ledger);
    let new_goals = goals_of(&new_walk).as_slice();
    assert!(
        earlier_goals
            .iter()
            .all(|previous| { new_goals.iter().all(|goal| !previous.contains(goal)) }),
        "the new attacker plan does not repeat the vanished Warlord's failed tiles"
    );
    for goal in new_goals {
        assert!(
            tile_distance(*goal, new_attacker_tile) > chase_envelope,
            "goal {goal:?} lies inside the new attacker's chase envelope of {chase_envelope} tiles"
        );
    }
    let escape_distance = tile_distance(walks[0], new_attacker_tile);
    assert!(
        escape_distance > tile_distance(here, new_attacker_tile),
        "the escape moves farther from the new attacker"
    );
    assert!(
        escape_distance > chase_envelope,
        "the plan leaves the new attacker's chase envelope of {chase_envelope} tiles"
    );
}

#[test]
fn exhausted_hold_without_any_attacker_parks_only_after_the_threat_free_horizon() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = GameSnapshot::new();
    let (mut run, mut ledger, _, _) = engaged_abort_hold_after_failed_walk(&mut snapshot, vec![]);
    let mut ended = None;
    for tick in 14..=20 {
        let polled = with_step_context(&snapshot, &mut ledger, tick, |cx| run.poll(cx));
        if let Poll::Ready(result) = polled {
            ended = Some((tick, result));
            break;
        }
    }
    let Some((tick, Err(ActionError::Blocked(reason)))) = ended else {
        panic!("the hold must park with Blocked once the threat-free horizon passes");
    };
    assert_eq!(&*reason, super::ABORT_HOLD_SAFE_REASON);
    assert!(
        tick >= 16,
        "three threat-free ticks (14-16) precede the park, got {tick}"
    );
    assert!(
        ledger
            .as_ref()
            .unwrap()
            .outbox
            .iter()
            .all(|action| !matches!(action.effect, crate::native::HostEffect::Walk(_))),
        "no escape walk runs without a live attacker"
    );
}

#[test]
fn target_gone_walks_to_stand_and_rebegins_only_after_arrival() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let stand = api::WorldTile {
        x: 2632,
        z: 3222,
        level: 0,
    };
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    let mut ledger = None;
    let mut run = combat_test_run(
        imp_target(&data),
        Some(stand),
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );

    assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
        run.on_combat_report(report(CombatEnd::TargetGone), cx)
    })
    .is_pending());
    assert_eq!(run.target_gone_restarts, 0);
    assert!(matches!(&run.phase, Phase::ReturningToStand));
    assert!(matches!(run.action.as_ref(), Some(Action::Walk(_))));
    assert!(matches!(
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        crate::native::HostEffect::Walk(request)
            if request.target == stand && request.radius == 1
    ));

    let result = with_step_context(&snapshot, &mut ledger, 13, |cx| {
        run.on_return_walk(
            WalkReceipt {
                goal: None,
                request_id: 1,
                evidence: cx.tick.cx.evidence(),
                end: WalkEnd::Arrived,
                blocked: None,
                detail: None,
                refusal: None,
                assessment: None,
                escape: None,
                prereq_allow: None,
            },
            cx,
        )
    });
    assert!(result.is_pending());
    assert_eq!(run.target_gone_restarts, 1);
    assert!(matches!(&run.phase, Phase::Combat));
    assert!(matches!(run.action.as_ref(), Some(Action::Combat(_))));
    let receipt = run
        .last_outcome
        .as_ref()
        .and_then(|outcome| outcome.receipt.as_ref())
        .and_then(|receipt| receipt.as_any().downcast_ref::<CombatReceipt>())
        .expect("restarted combat must retain the TargetGone report");
    assert_eq!(receipt.target_gone_restarts, 1);
}

#[test]
fn return_to_stand_bounds_each_retryable_class_and_retains_last_failure() {
    if !api::test_support::game_data_available() {
        return;
    }
    use crate::native::{WalkStall, WalkStallReason};

    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let stand = api::WorldTile {
        x: 2632,
        z: 3222,
        level: 0,
    };
    let stalled = |why| {
        WalkEnd::Stalled(Arc::new(WalkStall {
            at: api::WorldTile {
                x: stand.x - 4,
                ..stand
            },
            aiming: stand,
            why,
            tries: 1,
        }))
    };
    for end in [
        WalkEnd::NoPath,
        WalkEnd::RouteEnded,
        stalled(WalkStallReason::Expired),
        stalled(WalkStallReason::Dropped),
        stalled(WalkStallReason::EndBlocked),
        WalkEnd::Failed,
    ] {
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        let mut ledger = None;
        let mut run = combat_test_run(
            imp_target(&data),
            Some(stand),
            Some(Arc::new(NeverStop)),
            Vec::new(),
        );
        assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
            run.on_combat_report(report(CombatEnd::TargetGone), cx)
        })
        .is_pending());
        let mut request_id = last_walk(&ledger).request_id;
        for (attempt, tick, detail) in [
            (1, 13, "first return failure"),
            (2, 15, "second return failure"),
            (3, 17, "last return failure"),
        ] {
            let result = with_step_context(&snapshot, &mut ledger, tick, |cx| {
                run.on_return_walk(
                    WalkReceipt {
                        goal: None,
                        request_id,
                        evidence: cx.tick.cx.evidence(),
                        end: end.clone(),
                        blocked: None,
                        detail: Some(Arc::from(detail)),
                        refusal: None,
                        assessment: None,
                        escape: None,
                        prereq_allow: None,
                    },
                    cx,
                )
            });
            assert!(run.action.is_none(), "{end:?}");
            if attempt == 3 {
                assert!(
                    matches!(
                        result,
                        Poll::Ready(Err(ActionError::Blocked(reason)))
                            if reason.as_ref() == "last return failure"
                    ),
                    "{end:?}"
                );
                break;
            }
            assert!(result.is_pending(), "{end:?}");
            assert!(run.return_retry.pending(), "{end:?}");
            assert!(matches!(&run.phase, Phase::ReturningToStand));
            let before = ledger.as_ref().unwrap().outbox.len();
            assert!(
                with_step_context(&snapshot, &mut ledger, tick, |cx| { run.poll(cx) }).is_pending()
            );
            assert_eq!(ledger.as_ref().unwrap().outbox.len(), before);
            assert!(run.action.is_none(), "{end:?}");
            assert!(
                with_step_context(&snapshot, &mut ledger, tick + 1, |cx| { run.poll(cx) })
                    .is_pending()
            );
            let retry = last_walk(&ledger);
            assert_eq!(retry.target, stand);
            assert_ne!(retry.request_id, request_id);
            request_id = retry.request_id;
            assert!(matches!(run.action.as_ref(), Some(Action::Walk(_))));
        }
        assert_eq!(run.target_gone_restarts, 0, "{end:?}");
        assert!(run.action.is_none(), "{end:?}");
    }
}

#[test]
fn return_to_stand_stops_for_each_terminal_class() {
    if !api::test_support::game_data_available() {
        return;
    }
    use crate::native::WalkRefusal;

    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let stand = api::WorldTile {
        x: 2632,
        z: 3222,
        level: 0,
    };
    let gates = Arc::from([api::selected::QuestGate::Complete(FactKey::new(
        "return-walk-gate",
    ))]);
    let mut cases = vec![
        (WalkEnd::Refused, None, None),
        (WalkEnd::Blocked, None, None),
        (WalkEnd::Aborted, None, None),
        (WalkEnd::UserInput, None, None),
        (WalkEnd::NeedsEvidence(gates), None, None),
        (WalkEnd::Cancelled, None, None),
        (
            WalkEnd::RouteEnded,
            None,
            Some(Arc::from([nav_planner::contract::ZoneKey::Zone(0)])),
        ),
    ];
    for refusal in [
        WalkRefusal::NoRouteWithinBounds {
            tried: 3,
            last: None,
        },
        WalkRefusal::RouteTooLarge {
            required_bytes: 2,
            maximum_bytes: 1,
        },
        WalkRefusal::Unsurvivable,
        WalkRefusal::PoisonUnsettled {
            waited: 18,
            cause: api::condition::WindowReset::FrameGap,
        },
        WalkRefusal::Unknown(crate::combat::risk::UnknownWhy::AlreadyEngaged),
        WalkRefusal::EscapeInProgress,
    ] {
        cases.push((WalkEnd::NoPath, Some(refusal), None));
    }
    for (end, refusal, blocked) in cases {
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        let mut ledger = None;
        let mut run = combat_test_run(
            imp_target(&data),
            Some(stand),
            Some(Arc::new(NeverStop)),
            Vec::new(),
        );
        assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
            run.on_combat_report(report(CombatEnd::TargetGone), cx)
        })
        .is_pending());
        let request_id = last_walk(&ledger).request_id;
        with_step_context(&snapshot, &mut ledger, 13, |cx| {
            let receipt = WalkReceipt {
                goal: None,
                request_id,
                evidence: cx.tick.cx.evidence(),
                end,
                blocked,
                detail: Some(Arc::from("terminal return failure")),
                refusal,
                assessment: None,
                escape: None,
                prereq_allow: None,
            };
            let expected = receipt.clone().into_arrival().unwrap_err();
            let Poll::Ready(Err(error)) = run.on_return_walk(receipt, cx) else {
                panic!("{expected:?} must end the first return walk");
            };
            assert_eq!(error, expected);
        });
        assert_eq!(run.target_gone_restarts, 0);
        assert!(run.action.is_none());
        assert!(!run.return_retry.pending());
        assert_eq!(last_walk(&ledger).request_id, request_id);
    }
}

#[test]
fn return_and_abort_walks_use_only_authored_protection() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let stand = api::WorldTile {
        x: 3125,
        z: 3246,
        level: 0,
    };
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_local_player(super::super::tests::local_player(api::WorldTile {
        x: 3112,
        z: 3242,
        level: 0,
    }));
    snapshot.seed_stats(
        (0..25)
            .map(|index| api::snapshot::StatView {
                index,
                name: String::new(),
                effective: if index == 5 { 43 } else { 40 },
                base: if index == 5 { 43 } else { 40 },
                xp: 0,
                used: api::snapshot::stat_used(index as usize),
            })
            .collect(),
    );
    for (cross, protect) in [(false, false), (true, false), (false, true), (true, true)] {
        for end in [
            CombatEnd::TargetGone,
            CombatEnd::Aborted(AbortReason::Unprotected(crate::combat::Unprotected::NoFood)),
        ] {
            let mut ledger = None;
            let mut run = combat_test_run(
                imp_target(&data),
                Some(stand),
                Some(Arc::new(NeverStop)),
                Vec::new(),
            );
            if cross {
                run.cross = Arc::from([Arc::from("draynor-jail-guards")]);
            }
            run.protect = protect;
            let aborting = matches!(&end, CombatEnd::Aborted(_));
            assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
                run.on_combat_report(report(end), cx)
            })
            .is_pending());
            let crate::native::HostEffect::Walk(request) =
                &ledger.as_ref().unwrap().outbox.last().unwrap().effect
            else {
                panic!("the combat-owned transition must submit a native walk");
            };
            assert_eq!(request.target, stand);
            if aborting {
                assert_stand_goals(request, stand);
            } else {
                assert_eq!(request.radius, 1);
            }
            assert_eq!(request.protect, protect);
            assert!(request.food_guard && request.allow.food);
            if aborting {
                assert_eq!(request.allow.prayer, protect);
                assert!(request.allow.food);
            }
            if cross {
                assert_eq!(request.cross.as_ref(), &[Arc::from("draynor-jail-guards")]);
            } else {
                assert!(request.cross.is_empty());
            }
        }
    }
}

/// An abort walk to the authored stand names the stand and its neighbours
/// within one tile as exact Area goals, and the router picks among them.
fn assert_stand_goals(request: &crate::native::WalkRequest, stand: api::WorldTile) {
    assert_eq!(request.arrival, nav_planner::contract::ArrivalKind::Area);
    assert_eq!(request.radius, 0);
    let goals = request
        .candidate_goals
        .as_ref()
        .expect("the abort walk names exact goals");
    assert!(goals.preferred().contains(&stand));
    assert!(goals
        .as_slice()
        .iter()
        .all(|goal| tile_distance(*goal, stand) <= 1));
}

#[test]
fn target_gone_walk_replans_after_route_end_before_reengaging() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let stand = api::WorldTile {
        x: 2632,
        z: 3222,
        level: 0,
    };
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    let mut ledger = None;
    let mut run = combat_test_run(
        imp_target(&data),
        Some(stand),
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
        run.on_combat_report(report(CombatEnd::TargetGone), cx)
    })
    .is_pending());
    let first_request_id = ledger
        .as_ref()
        .unwrap()
        .outbox
        .last()
        .unwrap()
        .request_id
        .get();

    let result = with_step_context(&snapshot, &mut ledger, 13, |cx| {
        run.on_return_walk(
            WalkReceipt {
                goal: None,
                request_id: first_request_id,
                evidence: cx.tick.cx.evidence(),
                end: WalkEnd::RouteEnded,
                blocked: None,
                detail: Some(Arc::from("first route ended short")),
                refusal: None,
                assessment: None,
                escape: None,
                prereq_allow: None,
            },
            cx,
        )
    });
    assert!(result.is_pending());
    assert_eq!(run.target_gone_restarts, 0);
    assert!(matches!(&run.phase, Phase::ReturningToStand));
    assert!(run.action.is_none());
    assert!(with_step_context(&snapshot, &mut ledger, 14, |cx| run.poll(cx)).is_pending());
    let retry = last_walk(&ledger);
    assert_ne!(retry.request_id, first_request_id);
    assert_eq!(retry.target, stand);
    assert_eq!(run.target_gone_restarts, 0);
    assert!(matches!(&run.phase, Phase::ReturningToStand));
    assert!(matches!(run.action.as_ref(), Some(Action::Walk(_))));
}

#[test]
fn unreachable_stand_ends_quester_step_with_the_last_walk_failure() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let stand = api::WorldTile {
        x: 3010,
        z: 3000,
        level: 0,
    };
    let mut snapshot = GameSnapshot::new();
    seed_abort_scene(&mut snapshot, here, 40, Vec::new(), None, None);
    let mut run = combat_test_run(
        imp_target(&data),
        Some(stand),
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    let mut ledger = None;
    with_step_context(&snapshot, &mut ledger, 1, |cx| {
        run.begin_combat(cx).unwrap()
    });

    let mut walks = 0;
    for (tick, detail) in [
        (2, "first route failure"),
        (4, "second route failure"),
        (6, "last route failure"),
    ] {
        assert!(
            with_step_context(&snapshot, &mut ledger, tick, |cx| run.poll(cx)).is_pending(),
            "the walk request must remain pending"
        );
        assert_eq!(last_walk(&ledger).target, stand);
        walks += 1;
        post_walk_end(&mut ledger, tick, WalkEnd::NoPath, Some(detail));
        if tick < 6 {
            assert!(
                with_step_context(&snapshot, &mut ledger, tick + 1, |cx| { run.poll(cx) })
                    .is_pending()
            );
        }
    }

    let result = with_step_context(&snapshot, &mut ledger, 7, |cx| run.poll(cx));
    match result {
        Poll::Ready(Err(ActionError::Blocked(reason))) => {
            assert_eq!(reason.as_ref(), "last route failure");
        }
        Poll::Ready(Err(other)) => panic!("expected the last route failure, got {other:?}"),
        Poll::Ready(Ok(_)) => panic!("the unreachable stand must not complete the step"),
        Poll::Pending => panic!("the spent walk budget must end the step"),
    }
    assert_eq!(walks, 3);
    assert!(
        run.action.is_none(),
        "the Quester must not start another fight"
    );
}

/// A kill-budget end during the stand approach starts a new fight attempt
/// inside the same quest step (`paths/289`'s farm-imps step runs a 50-tick
/// budget with a named fight spot). The step's three-failure bound must span
/// that boundary: the new attempt cannot buy a fresh three walks, and the
/// step still stops with the last route failure.
#[test]
fn stand_walk_bound_spans_the_kill_budget_attempt_boundary() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let stand = api::WorldTile {
        x: 3010,
        z: 3000,
        level: 0,
    };
    let mut snapshot = GameSnapshot::new();
    seed_abort_scene(&mut snapshot, here, 40, Vec::new(), None, None);
    let mut run = combat_test_run(
        imp_target(&data),
        Some(stand),
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    Arc::make_mut(&mut run.request).budget_ticks = 50;
    let mut ledger = None;
    with_step_context(&snapshot, &mut ledger, 1, |cx| {
        run.begin_combat(cx).unwrap()
    });

    // Two failed approaches inside the first attempt's kill budget.
    for (tick, detail) in [(2, "first route failure"), (4, "second route failure")] {
        assert!(
            with_step_context(&snapshot, &mut ledger, tick, |cx| run.poll(cx)).is_pending(),
            "the walk request must remain pending"
        );
        assert_eq!(last_walk(&ledger).target, stand);
        post_walk_end(&mut ledger, tick, WalkEnd::NoPath, Some(detail));
        assert!(
            with_step_context(&snapshot, &mut ledger, tick + 1, |cx| { run.poll(cx) }).is_pending()
        );
    }
    // The third walk is still in flight when the 50-tick budget ends.
    assert!(with_step_context(&snapshot, &mut ledger, 6, |cx| run.poll(cx)).is_pending());
    let in_flight = last_walk(&ledger);
    assert_eq!(in_flight.target, stand);

    // The budget end rebegins the fight, and the new attempt revokes the old
    // outbox, so drive polls until a new walk request appears; the step must
    // still count the two walks the previous attempt spent.
    let mut tick = 6;
    while pending_walk(&ledger).is_none_or(|walk| walk.request_id == in_flight.request_id) {
        tick += 1;
        assert!(
            tick < 60,
            "the kill budget must end the attempt and the new attempt must walk"
        );
        assert!(
            with_step_context(&snapshot, &mut ledger, tick, |cx| run.poll(cx)).is_pending(),
            "the budget end must rebegin the fight, not end the step"
        );
    }
    assert_eq!(last_walk(&ledger).target, stand);
    post_walk_end(
        &mut ledger,
        tick,
        WalkEnd::NoPath,
        Some("third route failure"),
    );

    let result = with_step_context(&snapshot, &mut ledger, tick + 1, |cx| run.poll(cx));
    match result {
        Poll::Ready(Err(ActionError::Blocked(reason))) => {
            assert_eq!(reason.as_ref(), "third route failure");
        }
        Poll::Ready(Err(other)) => panic!("expected the third route failure, got {other:?}"),
        Poll::Ready(Ok(_)) => panic!("the unreachable stand must not complete the step"),
        Poll::Pending => {
            panic!("three stand-walk failures across the kill-budget end must end the step")
        }
    }
    assert!(
        run.action.is_none(),
        "the Quester must not start another fight"
    );
}

#[test]
fn stand_walk_count_survives_a_failure_on_the_budget_tick() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let here = api::WorldTile {
        x: 3000,
        z: 3000,
        level: 0,
    };
    let stand = api::WorldTile {
        x: 3010,
        z: 3000,
        level: 0,
    };
    let mut snapshot = GameSnapshot::new();
    seed_abort_scene(&mut snapshot, here, 40, Vec::new(), None, None);
    let mut run = combat_test_run(
        imp_target(&data),
        Some(stand),
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    Arc::make_mut(&mut run.request).budget_ticks = 50;
    let mut ledger = None;
    with_step_context(&snapshot, &mut ledger, 1, |cx| {
        run.begin_combat(cx).unwrap()
    });

    assert!(with_step_context(&snapshot, &mut ledger, 2, |cx| run.poll(cx)).is_pending());
    post_walk_end(&mut ledger, 2, WalkEnd::NoPath, Some("first route failure"));
    assert!(with_step_context(&snapshot, &mut ledger, 3, |cx| run.poll(cx)).is_pending());
    assert!(with_step_context(&snapshot, &mut ledger, 4, |cx| run.poll(cx)).is_pending());
    let in_flight = last_walk(&ledger);
    assert_eq!(in_flight.target, stand);
    for tick in 5..51 {
        assert!(with_step_context(&snapshot, &mut ledger, tick, |cx| run.poll(cx)).is_pending());
    }
    post_walk_end(
        &mut ledger,
        50,
        WalkEnd::NoPath,
        Some("second route failure"),
    );

    let mut tick = 51;
    while pending_walk(&ledger).is_none_or(|walk| walk.request_id == in_flight.request_id) {
        assert!(tick < 60, "the new attempt must request its own stand walk");
        assert!(
            with_step_context(&snapshot, &mut ledger, tick, |cx| run.poll(cx)).is_pending(),
            "the budget end must rebegin the fight, not end the step"
        );
        tick += 1;
    }
    assert_eq!(
        run.stand_walk_failures, 2,
        "the failure counted on the budget tick must seed the new attempt"
    );
    post_walk_end(
        &mut ledger,
        tick,
        WalkEnd::NoPath,
        Some("third route failure"),
    );
    let result = with_step_context(&snapshot, &mut ledger, tick + 1, |cx| run.poll(cx));
    match result {
        Poll::Ready(Err(ActionError::Blocked(reason))) => {
            assert_eq!(reason.as_ref(), "third route failure");
        }
        Poll::Ready(Err(other)) => panic!("expected the third route failure, got {other:?}"),
        Poll::Ready(Ok(_)) => panic!("the unreachable stand must not complete the step"),
        Poll::Pending => panic!("three stand-walk failures must end the step"),
    }
}

/// 1456 B measured on x86_64 Linux, with 8 B headroom. The additional 8 B is
/// `first_page_allowance_ticks` inside `FinishConfig.options`. The shared
/// `CombatPlan` also grows by 8 B per stored program, not per bot.
#[test]
fn combat_run_layout_stays_compact() {
    println!("CombatRun={}", std::mem::size_of::<CombatRun>());
    println!(
        "Action={} Dialogue={} DialogueHandle={} Combat={} CombatHandle={}",
        std::mem::size_of::<Action>(),
        std::mem::size_of::<Dialogue>(),
        std::mem::size_of::<ActionHandle<Dialogue>>(),
        std::mem::size_of::<Combat>(),
        std::mem::size_of::<ActionHandle<Combat>>(),
    );
    println!(
        "FinishConfig={} AbortEscape={} WalkRetryState={} StepOutcome={} CombatReport={} StepTraceEvent={}",
        std::mem::size_of::<FinishConfig>(),
        std::mem::size_of::<AbortEscape>(),
        std::mem::size_of::<crate::native::WalkRetryState>(),
        std::mem::size_of::<StepOutcome>(),
        std::mem::size_of::<CombatReport>(),
        std::mem::size_of::<StepTraceEvent>(),
    );
    assert!(std::mem::size_of::<CombatRun>() <= 1464);
}

#[test]
fn return_to_stand_route_ended_at_network_tile_is_arrival() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let stand = api::WorldTile {
        x: 2632,
        z: 3222,
        level: 0,
    };
    let here = api::WorldTile {
        x: 2628,
        z: 3222,
        level: 0,
    };
    let adjacent = api::WorldTile {
        x: 2631,
        z: 3222,
        level: 0,
    };
    let mut snapshot = GameSnapshot::new();
    seed_abort_scene(&mut snapshot, here, 40, Vec::new(), None, None);
    let mut ledger = None;
    let mut run = combat_test_run(
        imp_target(&data),
        Some(stand),
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
        run.on_combat_report(report(CombatEnd::TargetGone), cx)
    })
    .is_pending());
    let request_id = last_walk(&ledger).request_id;

    let mut local = snapshot.local_player().unwrap().clone();
    local.player.actor.tile = here;
    local.player.network = adjacent;
    snapshot.seed_local_player(local);
    let result = with_step_context(&snapshot, &mut ledger, 13, |cx| {
        run.on_return_walk(
            WalkReceipt {
                goal: None,
                request_id,
                evidence: cx.tick.cx.evidence(),
                end: WalkEnd::RouteEnded,
                blocked: None,
                detail: Some(Arc::from("first route ended short")),
                refusal: None,
                assessment: None,
                escape: None,
                prereq_allow: None,
            },
            cx,
        )
    });

    assert!(result.is_pending(), "the return walk arrived at the stand");
    assert!(!run.return_retry.pending());
    assert_eq!(run.return_retry.retry_attempt_number(), 2);
    assert_eq!(run.target_gone_restarts, 1);
    assert!(matches!(&run.phase, Phase::Combat));
    assert!(matches!(run.action.as_ref(), Some(Action::Combat(_))));
}

#[test]
fn combat_walk_mappers_preserve_typed_evidence_without_reengaging() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let gates: Arc<[api::selected::QuestGate]> = Arc::from([api::selected::QuestGate::Complete(
        FactKey(Arc::from("combat-walk-gate")),
    )]);
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    let mut ledger = None;
    for abort in [false, true] {
        let mut run = combat_test_run(
            imp_target(&data),
            None,
            Some(Arc::new(NeverStop)),
            Vec::new(),
        );
        let result = with_step_context(&snapshot, &mut ledger, 13, |cx| {
            let receipt = WalkReceipt {
                goal: None,
                request_id: 1,
                evidence: cx.tick.cx.evidence(),
                end: WalkEnd::NeedsEvidence(Arc::clone(&gates)),
                blocked: None,
                detail: None,
                refusal: None,
                assessment: None,
                escape: None,
                prereq_allow: None,
            };
            if abort {
                run.on_abort_walk(receipt, cx)
            } else {
                run.on_return_walk(receipt, cx)
            }
        });
        let Poll::Ready(Err(error)) = result else {
            panic!("unproven walk cannot restart combat");
        };
        assert_eq!(format!("{error:?}"), format!("NeedsEvidence({gates:?})"));
        assert_eq!(run.target_gone_restarts, 0);
        assert!(run.action.is_none());
    }
}

#[test]
fn target_gone_walk_user_input_parks_without_reengaging() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let stand = api::WorldTile {
        x: 2632,
        z: 3222,
        level: 0,
    };
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    let mut ledger = None;
    let mut run = combat_test_run(
        imp_target(&data),
        Some(stand),
        Some(Arc::new(NeverStop)),
        Vec::new(),
    );
    assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
        run.on_combat_report(report(CombatEnd::TargetGone), cx)
    })
    .is_pending());

    let result = with_step_context(&snapshot, &mut ledger, 13, |cx| {
        run.on_return_walk(
            WalkReceipt {
                goal: None,
                request_id: 1,
                evidence: cx.tick.cx.evidence(),
                end: WalkEnd::UserInput,
                blocked: None,
                detail: None,
                refusal: None,
                assessment: None,
                escape: None,
                prereq_allow: None,
            },
            cx,
        )
    });
    assert!(matches!(result, Poll::Ready(Err(ActionError::UserInput))));
    assert_eq!(run.target_gone_restarts, 0);
    assert!(matches!(&run.phase, Phase::ReturningToStand));
    assert!(run.action.is_none());
}

#[test]
fn manual_takeover_watch_covers_return_and_loot_sublegs() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let stand = api::WorldTile {
        x: 2632,
        z: 3222,
        level: 0,
    };
    let mut run = combat_test_run(
        imp_target(&data),
        Some(stand),
        Some(Arc::new(NeverStop)),
        vec![
            LootItem {
                id: 1,
                name: Arc::from("First drop"),
                qty: 1,
            },
            LootItem {
                id: 2,
                name: Arc::from("Second drop"),
                qty: 1,
            },
        ],
    );
    let outcome = publish_walk_outcome(40, WalkCancelReason::None);

    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(Vec::new(), 28);
    snapshot.seed_ground_items(vec![ground_item(1, "First drop", stand, 0)]);
    let reach = seed_loot_route(&mut snapshot, stand, 12);
    let mut ledger = None;
    with_step_context_at_walk_outcome(&snapshot, &mut ledger, 11, outcome, |cx| {
        run.manual_takeover_watch = crate::native::ManualTakeoverWatch::begin(&cx.tick.cx);
    });
    assert!(
        with_step_context_at_walk_outcome(&snapshot, &mut ledger, 12, outcome, |cx| {
            run.on_combat_report(report(CombatEnd::TargetGone), cx)
        })
        .is_pending()
    );

    let outcome = publish_walk_outcome(41, WalkCancelReason::None);
    assert!(
        with_step_context_at_walk_outcome(&snapshot, &mut ledger, 13, outcome, |cx| {
            run.on_return_walk(
                WalkReceipt {
                    goal: None,
                    request_id: 1,
                    evidence: cx.tick.cx.evidence(),
                    end: WalkEnd::Arrived,
                    blocked: None,
                    detail: None,
                    refusal: None,
                    assessment: None,
                    escape: None,
                    prereq_allow: None,
                },
                cx,
            )
        })
        .is_pending()
    );
    assert_eq!(run.target_gone_restarts, 1);

    assert!(
        with_step_context_at_walk_outcome(&snapshot, &mut ledger, 14, outcome, |cx| {
            run.on_combat_report(report(CombatEnd::Killed), cx)
        })
        .is_pending()
    );
    assert!(with_step_context_reach_at_walk_outcome(
        &snapshot,
        &reach,
        &mut ledger,
        15,
        outcome,
        |cx| run.poll(cx),
    )
    .is_pending());
    assert_eq!(run.loot_index, 0);
    assert!(matches!(run.action.as_ref(), Some(Action::Loot(_))));
    let interactions_before_takeover = ledger
        .as_ref()
        .unwrap()
        .outbox
        .iter()
        .filter(|action| matches!(&action.effect, crate::native::HostEffect::Interaction(_)))
        .count();
    assert_eq!(
        interactions_before_takeover, 1,
        "the visible drop should start one take before manual input"
    );

    let outcome = publish_walk_outcome(42, WalkCancelReason::UserInput);
    let result =
        with_step_context_at_walk_outcome(&snapshot, &mut ledger, 16, outcome, |cx| run.poll(cx));
    assert!(matches!(result, Poll::Ready(Err(ActionError::UserInput))));
    assert_eq!(
        run.loot_index, 0,
        "manual movement must not advance the active loot row"
    );
    assert!(run.action.is_none());
    let interactions_after_takeover = ledger
        .as_ref()
        .unwrap()
        .outbox
        .iter()
        .filter(|action| matches!(&action.effect, crate::native::HostEffect::Interaction(_)))
        .count();
    assert_eq!(
        interactions_after_takeover, interactions_before_takeover,
        "manual movement must not emit another interaction"
    );
}

#[test]
fn killed_report_enters_loot_and_takes_the_observed_drop() {
    if !api::test_support::game_data_available() {
        return;
    }
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let item = selected.item_by_alias("white_bead").unwrap();
    let item_id = item.id;
    let item_name: Arc<str> = Arc::from(item.name.as_deref().unwrap_or("White bead"));
    let stand = api::WorldTile {
        x: 3253,
        z: 3401,
        level: 0,
    };
    let mut run = combat_test_run(
        imp_target(&selected),
        Some(stand),
        Some(Arc::new(NeverStop)),
        vec![LootItem {
            id: item_id,
            name: item_name.clone(),
            qty: 1,
        }],
    );
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(Vec::new(), 28);
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    snapshot.seed_ground_items(vec![api::snapshot::GroundItemView {
        def: api::obj_names::ItemDefView {
            id: item_id,
            name: Some(item_name.to_string()),
            stackable: false,
            members: false,
            base_value: 1,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        count: 1,
        actions: vec![Some("Take".into())],
        tile: stand,
        distance: 0,
    }]);
    let reach = seed_loot_route(&mut snapshot, stand, 12);
    let mut ledger = None;
    assert!(
        with_step_context_reach(&snapshot, &reach, &mut ledger, 12, |cx| {
            run.on_combat_report(report(CombatEnd::Killed), cx)
        })
        .is_pending()
    );
    assert!(matches!(&run.phase, Phase::Loot));
    assert!(
        with_step_context_reach(&snapshot, &reach, &mut ledger, 13, |cx| run.poll(cx)).is_pending()
    );
    assert!(matches!(run.action.as_ref(), Some(Action::Loot(_))));
    assert!(matches!(
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        crate::native::HostEffect::Interaction(crate::interact::InteractReq::Obj {
            x,
            z,
            id: Some(id),
            action,
            ..
        }) if *x == stand.x && *z == stand.z && *id == item_id && action == "Take"
    ));
}

#[test]
fn killed_report_waits_for_a_late_drop_before_reengaging() {
    if !api::test_support::game_data_available() {
        return;
    }
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let item = selected.item_by_alias("elemental_workshop_ore").unwrap();
    let item_id = item.id;
    let item_name = item.name.as_deref().unwrap();
    let stand = api::WorldTile {
        x: 2693,
        z: 9906,
        level: 0,
    };
    let mut absent = GameSnapshot::new();
    absent.seed_ingame(2);
    absent.seed_inventory(Vec::new(), 28);
    super::super::tests::seed_dialogue_combat(&mut absent, false);
    absent.seed_ground_items(Vec::new());
    let mut appeared = GameSnapshot::new();
    appeared.seed_ingame(2);
    appeared.seed_inventory(Vec::new(), 28);
    super::super::tests::seed_dialogue_combat(&mut appeared, false);
    appeared.seed_ground_items(vec![ground_item(item_id, item_name, stand, 0)]);
    let reach = seed_loot_route(&mut appeared, stand, 12);
    let mut run = combat_test_run(
        imp_target(&selected),
        Some(stand),
        Some(Arc::new(NeverStop)),
        vec![LootItem {
            id: item_id,
            name: Arc::from(item_name),
            qty: 1,
        }],
    );
    let mut ledger = None;
    assert!(with_step_context(&absent, &mut ledger, 12, |cx| {
        run.on_combat_report(report(CombatEnd::Killed), cx)
    })
    .is_pending());
    let deadline = 12 + LOOT_ITEM_WAIT_TICKS;
    assert!(with_step_context(&absent, &mut ledger, 13, |cx| run.poll(cx)).is_pending());
    assert!(run.action.is_none());
    assert_eq!(run.loot_wait_deadline, Some(deadline));
    assert!(with_step_context(&absent, &mut ledger, 14, |cx| run.poll(cx)).is_pending());
    assert!(run.action.is_none());
    assert!(
        with_step_context_reach(&appeared, &reach, &mut ledger, 15, |cx| run.poll(cx)).is_pending()
    );
    assert!(matches!(run.action.as_ref(), Some(Action::Loot(_))));
    assert!(
        ledger.as_ref().unwrap().outbox.iter().any(|entry| matches!(
            &entry.effect,
            crate::native::HostEffect::Interaction(crate::interact::InteractReq::Obj {
                id: Some(id),
                action,
                ..
            }) if *id == item_id && action == "Take"
        )),
        "the delayed ore should be taken before the combat step re-engages"
    );
}

#[test]
fn combat_loot_take_settles_after_the_appearance_deadline() {
    if !api::test_support::game_data_available() {
        return;
    }
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let item = selected.item_by_alias("elemental_workshop_ore").unwrap();
    let stand = api::WorldTile {
        x: 2693,
        z: 9906,
        level: 0,
    };
    let mut absent = GameSnapshot::new();
    absent.seed_ingame(2);
    absent.seed_inventory(Vec::new(), 28);
    super::super::tests::seed_dialogue_combat(&mut absent, false);
    absent.seed_ground_items(Vec::new());
    let mut appeared = GameSnapshot::new();
    appeared.seed_ingame(2);
    appeared.seed_inventory(Vec::new(), 28);
    super::super::tests::seed_dialogue_combat(&mut appeared, false);
    appeared.seed_ground_items(vec![ground_item(
        item.id,
        item.name.as_deref().unwrap(),
        stand,
        0,
    )]);
    let reach = seed_loot_route(&mut appeared, stand, 12);
    let mut collected = GameSnapshot::new();
    collected.seed_ingame(2);
    collected.seed_inventory(
        vec![inventory_item(item.id, item.name.as_deref().unwrap(), 1)],
        28,
    );
    super::super::tests::seed_dialogue_combat(&mut collected, false);
    collected.seed_ground_items(Vec::new());
    seed_loot_world(&mut collected, stand);
    let mut run = combat_test_run(
        imp_target(&selected),
        Some(stand),
        Some(Arc::new(HasItem(item.id))),
        vec![LootItem {
            id: item.id,
            name: Arc::from(item.name.as_deref().unwrap()),
            qty: 1,
        }],
    );
    let mut ledger = None;
    assert!(with_step_context(&absent, &mut ledger, 12, |cx| {
        run.on_combat_report(report(CombatEnd::Killed), cx)
    })
    .is_pending());
    let deadline = 12 + LOOT_ITEM_WAIT_TICKS;
    for tick in 13..deadline {
        assert!(with_step_context(&absent, &mut ledger, tick, |cx| { run.poll(cx) }).is_pending());
        assert!(run.action.is_none());
    }
    assert!(
        with_step_context_reach(&appeared, &reach, &mut ledger, deadline, |cx| run.poll(cx))
            .is_pending()
    );
    assert!(matches!(run.action.as_ref(), Some(Action::Loot(_))));
    assert!(
        with_step_context_reach(&appeared, &reach, &mut ledger, deadline + 1, |cx| run
            .poll(cx))
        .is_pending(),
        "an in-flight Take must remain pending after the appearance deadline"
    );
    assert!(matches!(run.action.as_ref(), Some(Action::Loot(_))));
    assert_eq!(run.loot_index, 0, "do not advance before the Take settles");
    let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
    ledger.as_mut().unwrap().complete_interaction(
        &authority,
        crate::native::InteractionReceipt {
            request_id: authority.request_id().get(),
            evidence: EvidenceStamp {
                run: authority.run(),
                tick: deadline,
                sequence: deadline,
            },
            accepted: true,
            chat_since: 0,
        },
    );
    assert!(matches!(
        with_step_context_reach(&collected, &reach, &mut ledger, deadline + 2, |cx| run
            .poll(cx)),
        Poll::Ready(Ok(_))
    ));
    assert_eq!(run.loot_index, 1);
}

#[test]
fn combat_loot_take_without_held_count_re_engages_after_settlement_bound() {
    if !api::test_support::game_data_available() {
        return;
    }
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let item = selected.item_by_alias("elemental_workshop_ore").unwrap();
    let item_name = item.name.as_deref().unwrap();
    let stand = api::WorldTile {
        x: 3253,
        z: 3401,
        level: 0,
    };
    let mut absent = GameSnapshot::new();
    absent.seed_ingame(2);
    absent.seed_inventory(Vec::new(), 28);
    super::super::tests::seed_dialogue_combat(&mut absent, false);
    absent.seed_world(api::snapshot::WorldStateView {
        map_base_x: 3200,
        map_base_z: 3352,
        ..Default::default()
    });
    absent.seed_ground_items(Vec::new());
    let mut appeared = GameSnapshot::new();
    appeared.seed_ingame(2);
    appeared.seed_inventory(Vec::new(), 28);
    super::super::tests::seed_dialogue_combat(&mut appeared, false);
    appeared.seed_world(api::snapshot::WorldStateView {
        map_base_x: 3200,
        map_base_z: 3352,
        ..Default::default()
    });
    appeared.seed_ground_items(vec![ground_item(item.id, item_name, stand, 0)]);
    let reach = open_flood(stand, 12);
    let mut run = combat_test_run(
        imp_target(&selected),
        Some(stand),
        Some(Arc::new(HasItem(item.id))),
        vec![LootItem {
            id: item.id,
            name: Arc::from(item_name),
            qty: 1,
        }],
    );
    let mut ledger = None;

    assert!(
        with_step_context_reach(&absent, &reach, &mut ledger, 12, |cx| {
            run.on_combat_report(report(CombatEnd::Killed), cx)
        })
        .is_pending()
    );
    let deadline = 12 + LOOT_ITEM_WAIT_TICKS;
    for tick in 13..deadline {
        assert!(
            with_step_context_reach(&absent, &reach, &mut ledger, tick, |cx| run.poll(cx))
                .is_pending()
        );
        assert!(run.action.is_none());
    }
    assert!(
        with_step_context_reach(&appeared, &reach, &mut ledger, deadline, |cx| run.poll(cx))
            .is_pending()
    );
    assert!(matches!(run.action.as_ref(), Some(Action::Loot(_))));

    let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
    ledger.as_mut().unwrap().complete_interaction(
        &authority,
        crate::native::InteractionReceipt {
            request_id: authority.request_id().get(),
            evidence: EvidenceStamp {
                run: authority.run(),
                tick: deadline,
                sequence: deadline,
            },
            accepted: true,
            chat_since: 0,
        },
    );
    for tick in deadline + 1..deadline + api::ground_take::SETTLEMENT_TICKS {
        assert!(
            with_step_context_reach(&appeared, &reach, &mut ledger, tick, |cx| run.poll(cx))
                .is_pending()
        );
    }
    let settled = with_step_context_reach(
        &appeared,
        &reach,
        &mut ledger,
        deadline + api::ground_take::SETTLEMENT_TICKS,
        |cx| run.poll(cx),
    );
    assert!(
        settled.is_pending() && matches!(run.action.as_ref(), Some(Action::Combat(_))),
        "a settled Take without the held count re-engages: {}",
        describe_poll(&settled)
    );
    assert_eq!(run.loot_index, 1);
    assert_eq!(run.kills, 1);
}

#[test]
fn missing_combat_loot_wait_is_one_window_for_all_configured_items() {
    if !api::test_support::game_data_available() {
        return;
    }
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let loot: Vec<_> = ["red_bead", "yellow_bead", "black_bead", "white_bead"]
        .into_iter()
        .map(|alias| {
            let item = selected.item_by_alias(alias).unwrap();
            LootItem {
                id: item.id,
                name: Arc::from(item.name.as_deref().unwrap()),
                qty: 1,
            }
        })
        .collect();
    let stand = api::WorldTile {
        x: 3253,
        z: 3401,
        level: 0,
    };
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(Vec::new(), 28);
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    snapshot.seed_ground_items(Vec::new());
    let mut run = combat_test_run(imp_target(&selected), Some(stand), None, loot);
    let mut ledger = None;

    assert_eq!(LOOT_ITEM_WAIT_TICKS, 5 + 1);
    assert!(with_step_context(&snapshot, &mut ledger, 1, |cx| {
        run.on_combat_report(report(CombatEnd::Killed), cx)
    })
    .is_pending());

    let deadline = 1 + LOOT_ITEM_WAIT_TICKS;
    for tick in 2..=deadline {
        assert!(with_step_context(&snapshot, &mut ledger, tick, |cx| run.poll(cx)).is_pending());
        assert!(matches!(&run.phase, Phase::Loot));
        assert!(run.action.is_none(), "no item means no per-item Reach wait");
        assert_eq!(run.loot_wait_deadline, Some(deadline));
    }
    assert!(matches!(
        with_step_context(&snapshot, &mut ledger, deadline + 1, |cx| run.poll(cx)),
        Poll::Ready(Ok(_))
    ));
    assert_eq!(run.loot_index, 4);
}

#[test]
fn combat_loot_uses_the_steps_lost_radius() {
    if !api::test_support::game_data_available() {
        return;
    }
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let item = selected.item_by_alias("goblin_armour").unwrap();
    let stand = api::WorldTile {
        x: 3253,
        z: 3401,
        level: 0,
    };
    let drop = api::WorldTile {
        x: stand.x + 18,
        z: stand.z,
        level: stand.level,
    };
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(Vec::new(), 28);
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    snapshot.seed_ground_items(vec![ground_item(
        item.id,
        item.name.as_deref().unwrap(),
        drop,
        18,
    )]);
    let reach = seed_loot_route(&mut snapshot, drop, 1);
    let mut run = combat_test_run_with_radius(
        imp_target(&selected),
        Some(stand),
        None,
        vec![LootItem {
            id: item.id,
            name: Arc::from(item.name.as_deref().unwrap()),
            qty: 1,
        }],
        18,
    );
    let mut ledger = None;

    assert!(
        with_step_context_reach(&snapshot, &reach, &mut ledger, 1, |cx| {
            run.on_combat_report(report(CombatEnd::Killed), cx)
        })
        .is_pending()
    );
    assert!(
        with_step_context_reach(&snapshot, &reach, &mut ledger, 2, |cx| run.poll(cx)).is_pending()
    );
    assert!(
        ledger.as_ref().unwrap().outbox.iter().any(|entry| matches!(
            &entry.effect,
            crate::native::HostEffect::Interaction(crate::interact::InteractReq::Obj {
                x,
                z,
                id: Some(id),
                action,
                ..
            }) if *x == drop.x && *z == drop.z && *id == item.id && action == "Take"
        )),
        "a drop at the step's radius must be selected"
    );
}

#[test]
fn missing_required_combat_loot_re_engages_and_a_later_drop_settles() {
    if !api::test_support::game_data_available() {
        return;
    }
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let item = selected.item_by_alias("elemental_workshop_ore").unwrap();
    let stand = api::WorldTile {
        x: 3253,
        z: 3401,
        level: 0,
    };
    let loot = vec![LootItem {
        id: item.id,
        name: Arc::from(item.name.as_deref().unwrap()),
        qty: 1,
    }];
    let mut absent = GameSnapshot::new();
    absent.seed_ingame(2);
    absent.seed_inventory(Vec::new(), 28);
    super::super::tests::seed_dialogue_combat(&mut absent, false);
    absent.seed_ground_items(Vec::new());
    let mut missing_run = combat_test_run(
        imp_target(&selected),
        Some(stand),
        Some(Arc::new(HasItem(item.id))),
        loot.clone(),
    );
    let mut ledger = None;

    assert!(with_step_context(&absent, &mut ledger, 1, |cx| {
        missing_run.on_combat_report(report(CombatEnd::Killed), cx)
    })
    .is_pending());
    let deadline = 1 + LOOT_ITEM_WAIT_TICKS;
    for tick in 2..=deadline {
        assert!(
            with_step_context(&absent, &mut ledger, tick, |cx| missing_run.poll(cx)).is_pending()
        );
    }
    let retry = with_step_context(&absent, &mut ledger, deadline + 1, |cx| {
        missing_run.poll(cx)
    });
    assert!(
        retry.is_pending() && matches!(missing_run.action.as_ref(), Some(Action::Combat(_))),
        "a settled loot miss re-engages instead of ending the step: {}",
        describe_poll(&retry)
    );
    assert_eq!(missing_run.kills, 1);
    assert!(!missing_run.loot_missing_this_kill);

    let mut appeared = GameSnapshot::new();
    appeared.seed_ingame(2);
    appeared.seed_inventory(Vec::new(), 28);
    super::super::tests::seed_dialogue_combat(&mut appeared, false);
    appeared.seed_ground_items(vec![ground_item(
        item.id,
        item.name.as_deref().unwrap(),
        stand,
        0,
    )]);
    let reach = seed_loot_route(&mut appeared, stand, 12);
    // The first run's re-engaged fight owns its own ledger.
    let mut ledger = None;
    let mut successful_run = combat_test_run(
        imp_target(&selected),
        Some(stand),
        Some(Arc::new(HasItem(item.id))),
        loot,
    );
    assert!(
        with_step_context_reach(&appeared, &reach, &mut ledger, 20, |cx| {
            successful_run.on_combat_report(report(CombatEnd::Killed), cx)
        })
        .is_pending()
    );
    assert!(
        with_step_context_reach(&appeared, &reach, &mut ledger, 21, |cx| successful_run
            .poll(cx))
        .is_pending()
    );
    let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
    ledger.as_mut().unwrap().complete_interaction(
        &authority,
        crate::native::InteractionReceipt {
            request_id: authority.request_id().get(),
            evidence: EvidenceStamp {
                run: authority.run(),
                tick: 21,
                sequence: 21,
            },
            accepted: true,
            chat_since: 0,
        },
    );

    let mut collected = GameSnapshot::new();
    collected.seed_ingame(2);
    collected.seed_inventory(
        vec![inventory_item(item.id, item.name.as_deref().unwrap(), 1)],
        28,
    );
    super::super::tests::seed_dialogue_combat(&mut collected, false);
    collected.seed_ground_items(Vec::new());
    seed_loot_world(&mut collected, stand);
    assert!(matches!(
        with_step_context_reach(&collected, &reach, &mut ledger, 22, |cx| successful_run
            .poll(cx)),
        Poll::Ready(Ok(_))
    ));
}

/// The held target of Doric's Path: at least `qty` of one item, counting every
/// stack, like `item_count_at_least`.
struct HeldAtLeast {
    id: i32,
    qty: i64,
}

impl PredicatePlan for HeldAtLeast {
    fn evaluate(&self, context: &PredicateContext<'_, '_>) -> Truth {
        let Some(rows) = context.cx.snapshot().inventory() else {
            return Truth::Unknown;
        };
        let held: i64 = rows
            .value
            .iter()
            .filter(|row| row.def.id == self.id)
            .map(|row| i64::from(row.count))
            .sum();
        if held >= self.qty {
            Truth::True
        } else {
            Truth::False
        }
    }
}

/// A Doric-shaped drop loop: loot and `until` both name two iron ores.
fn doric_drop_loop_run() -> (CombatRun, i32, String) {
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let ore = selected.item_by_alias("iron_ore").unwrap();
    let name = ore.name.as_deref().unwrap().to_owned();
    let run = combat_test_run(
        imp_target(&selected),
        None,
        Some(Arc::new(HeldAtLeast { id: ore.id, qty: 2 })),
        vec![LootItem {
            id: ore.id,
            name: Arc::from(name.as_str()),
            qty: 2,
        }],
    );
    (run, ore.id, name)
}

/// A snapshot holding `held` iron ore with nothing on the ground.
fn ore_held_snapshot(id: i32, name: &str, held: i32) -> GameSnapshot {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(
        if held == 0 {
            Vec::new()
        } else {
            vec![inventory_item(id, name, held)]
        },
        28,
    );
    snapshot.seed_ground_items(Vec::new());
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    snapshot
}

/// Reports a confirmed kill at `tick`, then polls until the loot pass settles:
/// the first ready result, or the poll that re-engages the fight.
fn settle_kill(
    run: &mut CombatRun,
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<crate::native::ledger::Ledger>>,
    tick: u64,
) -> Poll<Result<StepOutcome, ActionError>> {
    assert!(with_step_context(snapshot, ledger, tick, |cx| {
        run.on_combat_report(report(CombatEnd::Killed), cx)
    })
    .is_pending());
    for poll_tick in tick + 1..=tick + LOOT_ITEM_WAIT_TICKS + 1 {
        let polled = with_step_context(snapshot, ledger, poll_tick, |cx| run.poll(cx));
        if polled.is_ready() || matches!(run.action.as_ref(), Some(Action::Combat(_))) {
            return polled;
        }
    }
    panic!("the loot pass must settle within its bounded wait");
}

#[test]
fn a_missed_chance_drop_keeps_fighting_until_the_held_target_is_met() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut run, id, name) = doric_drop_loop_run();
    let mut ledger = None;

    // Kill 1 drops nothing: the step re-engages instead of ending.
    let none = ore_held_snapshot(id, &name, 0);
    let first = settle_kill(&mut run, &none, &mut ledger, 10);
    assert!(first.is_pending(), "{}", describe_poll(&first));
    assert!(matches!(run.action.as_ref(), Some(Action::Combat(_))));
    assert_eq!(run.kills, 1);

    // Kill 2 leaves one ore held, below the target of two (Doric's case).
    let one = ore_held_snapshot(id, &name, 1);
    let second = settle_kill(&mut run, &one, &mut ledger, 40);
    assert!(second.is_pending(), "{}", describe_poll(&second));
    assert!(matches!(run.action.as_ref(), Some(Action::Combat(_))));
    assert_eq!(run.kills, 2);

    // Kill 3 reaches two ores: the step completes with its combat receipt.
    let two = ore_held_snapshot(id, &name, 2);
    let third = settle_kill(&mut run, &two, &mut ledger, 70);
    assert!(
        matches!(&third, Poll::Ready(Ok(_))),
        "{}",
        describe_poll(&third)
    );
    assert_eq!(run.kills, 3);
    assert_eq!(last_test_combat_receipt(&run).kills, 3);
}

#[test]
fn the_drop_loop_kill_budget_ends_the_step_with_the_last_detail() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut run, id, name) = doric_drop_loop_run();
    let mut ledger = None;
    let none = ore_held_snapshot(id, &name, 0);

    // The kill before the budget is spent still re-engages.
    run.kills = DROP_LOOP_KILL_BUDGET - 2;
    let before = settle_kill(&mut run, &none, &mut ledger, 10);
    assert!(before.is_pending(), "{}", describe_poll(&before));
    assert_eq!(run.kills, DROP_LOOP_KILL_BUDGET - 1);
    assert!(matches!(run.action.as_ref(), Some(Action::Combat(_))));

    // The kill that spends the budget without the target ends the step and
    // keeps the last report.
    let spent = settle_kill(&mut run, &none, &mut ledger, 40);
    assert_eq!(run.kills, DROP_LOOP_KILL_BUDGET);
    match spent {
        Poll::Ready(Err(ActionError::Failed(detail))) => {
            assert!(
                detail.contains("required combat loot was not acquired within 281 kills"),
                "{detail}"
            );
            assert!(detail.contains("last report:"), "{detail}");
            assert!(detail.contains("Killed"), "{detail}");
        }
        other => panic!(
            "the spent budget must fail the step: {}",
            describe_poll(&other)
        ),
    }
}

/// A held target reached on the budget's last kill is not a failure.
#[test]
fn a_drop_on_the_last_budgeted_kill_completes_the_step() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut run, id, name) = doric_drop_loop_run();
    let mut ledger = None;
    run.kills = DROP_LOOP_KILL_BUDGET - 1;
    let two = ore_held_snapshot(id, &name, 2);
    let done = settle_kill(&mut run, &two, &mut ledger, 10);
    assert!(
        matches!(&done, Poll::Ready(Ok(_))),
        "{}",
        describe_poll(&done)
    );
    assert_eq!(run.kills, DROP_LOOP_KILL_BUDGET);
}

/// A missing inventory observation is not a chance miss: it stays terminal.
#[test]
fn a_missing_inventory_observation_still_fails_the_loot_pass() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut run, _, _) = doric_drop_loop_run();
    let mut ledger = None;
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_ground_items(Vec::new());
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    let failed = settle_kill(&mut run, &snapshot, &mut ledger, 10);
    assert!(
        matches!(&failed, Poll::Ready(Err(ActionError::NeedsEvidence(_)))),
        "{}",
        describe_poll(&failed)
    );
}

/// `until_drop` keeps its own authored kill budget: the drop-loop budget does
/// not shorten it, and its stop name still ends the step.
#[test]
fn until_drop_is_not_bounded_by_the_drop_loop_kill_budget() {
    if !api::test_support::game_data_available() {
        return;
    }
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let item = selected.item_by_alias("bones").unwrap();
    let item_name: Arc<str> = Arc::from(item.name.as_deref().unwrap_or("Bones"));
    let max_kills = DROP_LOOP_KILL_BUDGET + 90;
    let mut run = until_drop_test_run(imp_target(&selected), None, item.id, item_name, max_kills);
    let mut ledger = None;
    let none = ore_held_snapshot(item.id, "Bones", 0);

    run.kills = DROP_LOOP_KILL_BUDGET + 4;
    let past = settle_kill(&mut run, &none, &mut ledger, 10);
    assert!(past.is_pending(), "{}", describe_poll(&past));
    assert_eq!(run.kills, DROP_LOOP_KILL_BUDGET + 5);
    assert!(matches!(run.action.as_ref(), Some(Action::Combat(_))));

    run.kills = max_kills - 1;
    let spent = settle_kill(&mut run, &none, &mut ledger, 40);
    assert!(
        matches!(
            &spent,
            Poll::Ready(Err(ActionError::Blocked(reason))) if reason.as_ref() == "bones_not_found"
        ),
        "{}",
        describe_poll(&spent)
    );
}

fn until_drop_test_run(
    target: Target,
    stand: Option<api::WorldTile>,
    item_id: i32,
    item_name: Arc<str>,
    max_kills: u32,
) -> CombatRun {
    let mut run = combat_test_run(
        target,
        stand,
        None,
        vec![LootItem {
            id: item_id,
            name: Arc::clone(&item_name),
            qty: 1,
        }],
    );
    run.until_drop = Some(UntilDropConfig {
        item_id,
        max_kills,
        stop: Arc::from("bones_not_found"),
    });
    run.reengage_budget = max_kills;
    run
}

fn last_test_combat_receipt(run: &CombatRun) -> &CombatReceipt {
    run.last_outcome
        .as_ref()
        .and_then(|outcome| outcome.receipt.as_ref())
        .and_then(|receipt| receipt.as_any().downcast_ref::<CombatReceipt>())
        .expect("the combat run has a receipt")
}

#[test]
fn until_drop_stops_after_held_item_on_last_permitted_kill() {
    if !api::test_support::game_data_available() {
        return;
    }
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let item = selected.item_by_alias("bones").unwrap();
    let item_name: Arc<str> = Arc::from(item.name.as_deref().unwrap_or("Bones"));
    let mut run = until_drop_test_run(imp_target(&selected), None, item.id, item_name.clone(), 1);
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(vec![inventory_item(item.id, &item_name, 1)], 28);
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    let mut ledger = None;

    assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
        run.on_combat_report(report(CombatEnd::Killed), cx)
    })
    .is_pending());
    assert_eq!(run.kills, 1);
    let outcome = match with_step_context(&snapshot, &mut ledger, 13, |cx| run.poll(cx)) {
        Poll::Ready(Ok(outcome)) => outcome,
        _ => panic!("expected the held drop to complete the combat run"),
    };
    let receipt = outcome
        .receipt
        .as_ref()
        .and_then(|receipt| receipt.as_any().downcast_ref::<CombatReceipt>())
        .expect("completed run preserves its combat receipt");
    assert_eq!(receipt.kills, 1);
    assert!(matches!(receipt.report.end, CombatEnd::Killed));
}

#[test]
fn until_drop_missing_loot_waits_without_failing_or_resetting_total_kills() {
    if !api::test_support::game_data_available() {
        return;
    }
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let item = selected.item_by_alias("bones").unwrap();
    let item_name: Arc<str> = Arc::from(item.name.as_deref().unwrap_or("Bones"));
    let mut run = until_drop_test_run(imp_target(&selected), None, item.id, item_name, 2);
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(Vec::new(), 28);
    snapshot.seed_ground_items(Vec::new());
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    let mut ledger = None;
    let mut kill_tick = 12;

    for kills in 1..=2 {
        let mut killed = report(CombatEnd::Killed);
        killed.evidence.tick = kill_tick;
        assert!(with_step_context(&snapshot, &mut ledger, kill_tick, |cx| {
            run.on_combat_report(killed, cx)
        })
        .is_pending());
        for _ in 0..100 {
            assert!(
                with_step_context(&snapshot, &mut ledger, kill_tick, |cx| run.poll(cx))
                    .is_pending()
            );
            assert!(matches!(run.phase, Phase::Loot));
            assert_eq!(run.kills, kills);
        }

        let mut finished_tick = None;
        for tick in kill_tick + 1..=kill_tick + 20 {
            match with_step_context(&snapshot, &mut ledger, tick, |cx| run.poll(cx)) {
                Poll::Pending if matches!(run.action.as_ref(), Some(Action::Combat(_))) => {
                    assert_eq!(kills, 1, "the final kill must not re-engage");
                    finished_tick = Some(tick);
                    break;
                }
                Poll::Pending => {
                    assert!(matches!(run.phase, Phase::Loot));
                }
                Poll::Ready(Err(ActionError::Blocked(reason))) => {
                    assert_eq!(kills, 2, "missing loot must not fail the first kill");
                    assert_eq!(reason.as_ref(), "bones_not_found");
                    assert!(run.action.is_none());
                    finished_tick = Some(tick);
                    break;
                }
                _ => panic!("missing loot must be owned only by the total-kill budget"),
            }
            assert_eq!(run.kills, kills);
        }
        let finished_tick = finished_tick.expect("the absent-drop wait must be bounded");
        assert!(
            finished_tick >= kill_tick + 5,
            "the full five-tick drop-appearance window precedes re-engagement or stop"
        );
        assert_eq!(run.kills, kills);
        assert_eq!(last_test_combat_receipt(&run).kills, kills);
        kill_tick = finished_tick + 1;
    }
}

#[test]
fn until_drop_takes_a_late_drop_on_the_final_permitted_kill() {
    if !api::test_support::game_data_available() {
        return;
    }
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let item = selected.item_by_alias("bones").unwrap();
    let item_name: Arc<str> = Arc::from(item.name.as_deref().unwrap_or("Bones"));
    let stand = api::WorldTile {
        x: 3253,
        z: 3401,
        level: 0,
    };
    let mut run = until_drop_test_run(
        imp_target(&selected),
        Some(stand),
        item.id,
        Arc::clone(&item_name),
        1,
    );
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(Vec::new(), 28);
    snapshot.seed_ground_items(Vec::new());
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    let reach = seed_loot_route(&mut snapshot, stand, 12);
    let mut ledger = None;
    assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| {
        run.on_combat_report(report(CombatEnd::Killed), cx)
    })
    .is_pending());
    let deadline = 12 + LOOT_ITEM_WAIT_TICKS;
    for tick in 13..deadline {
        assert!(with_step_context(&snapshot, &mut ledger, tick, |cx| run.poll(cx)).is_pending());
        assert!(matches!(run.phase, Phase::Loot));
        assert_eq!(run.kills, 1);
    }
    snapshot.seed_ground_items(vec![GroundItemView {
        def: inventory_item(item.id, &item_name, 1).def,
        count: 1,
        actions: vec![Some("Take".into())],
        tile: stand,
        distance: 0,
    }]);
    for _ in 0..2 {
        assert!(
            with_step_context_reach(&snapshot, &reach, &mut ledger, deadline, |cx| run.poll(cx))
                .is_pending()
        );
    }
    assert!(ledger.as_ref().unwrap().outbox.iter().any(|action| {
        matches!(
            &action.effect,
            crate::native::HostEffect::Interaction(crate::interact::InteractReq::Obj {
                id: Some(id),
                action,
                ..
            }) if *id == item.id && action == "Take"
        )
    }));
    let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
    ledger.as_mut().unwrap().complete_interaction(
        &authority,
        crate::native::InteractionReceipt {
            request_id: authority.request_id().get(),
            evidence: EvidenceStamp {
                run: authority.run(),
                tick: deadline,
                sequence: deadline,
            },
            accepted: true,
            chat_since: 0,
        },
    );
    assert!(
        with_step_context_reach(&snapshot, &reach, &mut ledger, deadline + 1, |cx| run
            .poll(cx))
        .is_pending()
    );
    assert!(matches!(run.action.as_ref(), Some(Action::Loot(_))));
    assert_eq!(
        run.loot_index, 0,
        "the final permitted kill must wait for its Take"
    );
    assert_eq!(run.kills, 1);
    snapshot.seed_inventory(vec![inventory_item(item.id, &item_name, 1)], 28);
    snapshot.seed_ground_items(Vec::new());
    let mut completed = None;
    for tick in deadline + 2..=deadline + 5 {
        match with_step_context_reach(&snapshot, &reach, &mut ledger, tick, |cx| run.poll(cx)) {
            Poll::Pending => {}
            Poll::Ready(Ok(outcome)) => {
                completed = Some(outcome);
                break;
            }
            Poll::Ready(Err(_)) => panic!("the final late drop must beat the named stop"),
        }
    }
    let completed = completed.expect("the observed inventory pickup completes the step");
    let receipt = completed
        .receipt
        .as_ref()
        .and_then(|receipt| receipt.as_any().downcast_ref::<CombatReceipt>())
        .expect("the final permitted kill remains in the receipt");
    assert_eq!(receipt.kills, 1);
    assert!(matches!(receipt.report.end, CombatEnd::Killed));
    assert!(run.action.is_none());
}

#[test]
fn until_drop_no_kill_outcomes_do_not_spend_the_kill_budget() {
    if !api::test_support::game_data_available() {
        return;
    }
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let item = selected.item_by_alias("bones").unwrap();
    let item_name: Arc<str> = Arc::from(item.name.as_deref().unwrap_or("Bones"));
    let mut run = until_drop_test_run(imp_target(&selected), None, item.id, item_name, 3);
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(Vec::new(), 28);
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    let mut ledger = None;

    for (offset, end) in [
        CombatEnd::NoTarget,
        CombatEnd::Budget,
        CombatEnd::TargetGone,
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            with_step_context(&snapshot, &mut ledger, 12 + offset as u64, |cx| {
                run.on_combat_report(report(end), cx)
            })
            .is_pending()
        );
        assert_eq!(run.kills, 0);
        assert_eq!(last_test_combat_receipt(&run).kills, 0);
    }

    assert!(with_step_context(&snapshot, &mut ledger, 15, |cx| {
        run.on_combat_report(report(CombatEnd::Killed), cx)
    })
    .is_pending());
    assert_eq!(run.kills, 1);
    run.loot_index = run.loot.len();
    assert!(with_step_context(&snapshot, &mut ledger, 16, |cx| {
        run.next_loot_or_reengage(cx)
    })
    .is_pending());
    assert!(matches!(run.action.as_ref(), Some(Action::Combat(_))));
}

#[test]
fn nonkill_combat_outcomes_reengage_with_a_bounded_content_budget() {
    if !api::test_support::game_data_available() {
        return;
    }
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let item = selected.item_by_alias("bones").unwrap();
    let item_name: Arc<str> = Arc::from(item.name.as_deref().unwrap_or("Bones"));
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(Vec::new(), 28);
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    let mut ledger = None;
    let reengagement_budget = super::content_reengagement_budget(0);
    assert_eq!(reengagement_budget, 233);
    assert_eq!(super::content_reengagement_budget(1), 699);

    let mut until_drop = until_drop_test_run(
        imp_target(&selected),
        None,
        item.id,
        Arc::clone(&item_name),
        1,
    );
    assert!(with_step_context(&snapshot, &mut ledger, 20, |cx| {
        until_drop.on_combat_report(report(CombatEnd::NoTarget), cx)
    })
    .is_pending());
    let exhausted = with_step_context(&snapshot, &mut ledger, 21, |cx| {
        until_drop.on_combat_report(report(CombatEnd::Budget), cx)
    });
    assert!(matches!(
        exhausted,
        Poll::Ready(Err(ActionError::Failed(detail))) if detail.contains("Budget")
    ));
    assert_eq!(until_drop.kills, 0);
    assert_eq!(
        last_test_combat_receipt(&until_drop).report.end,
        CombatEnd::Budget
    );

    let target = Target::Npc {
        types: Arc::from([
            selected.npc_by_config("imp").unwrap().id,
            selected.npc_by_config("delrith").unwrap().id,
        ]),
        pick: crate::combat::request::Pick::Nearest,
        not_targeting_others: false,
    };
    let mut until = combat_test_run(target.clone(), None, Some(Arc::new(NeverStop)), vec![]);
    for reengagement in 0..reengagement_budget {
        let end = match reengagement % 3 {
            0 => CombatEnd::NoTarget,
            1 => CombatEnd::Budget,
            _ => CombatEnd::TargetGone,
        };
        let tick = 30 + u64::from(reengagement);
        assert!(with_step_context(&snapshot, &mut ledger, tick, |cx| {
            until.on_combat_report(report(end), cx)
        })
        .is_pending());
        assert_eq!(until.nonkill_reengagements, reengagement + 1);
    }
    let exhausted_tick = 30 + u64::from(reengagement_budget);
    let exhausted = with_step_context(&snapshot, &mut ledger, exhausted_tick, |cx| {
        until.on_combat_report(report(CombatEnd::TargetGone), cx)
    });
    assert!(matches!(
        exhausted,
        Poll::Ready(Err(ActionError::Failed(detail))) if detail.contains("TargetGone")
    ));
    assert_eq!(
        last_test_combat_receipt(&until).report.end,
        CombatEnd::TargetGone
    );

    let mut cumulative = combat_test_run(target.clone(), None, Some(Arc::new(NeverStop)), vec![]);
    assert!(with_step_context(&snapshot, &mut ledger, 33, |cx| {
        cumulative.on_combat_report(report(CombatEnd::NoTarget), cx)
    })
    .is_pending());
    assert_eq!(cumulative.nonkill_reengagements, 1);
    assert!(with_step_context(&snapshot, &mut ledger, 34, |cx| {
        cumulative.on_combat_report(report(CombatEnd::Killed), cx)
    })
    .is_pending());
    assert_eq!(cumulative.nonkill_reengagements, 1);
    for reengagement in 1..reengagement_budget {
        let end = if reengagement % 2 == 0 {
            CombatEnd::Budget
        } else {
            CombatEnd::TargetGone
        };
        let tick = 35 + u64::from(reengagement - 1);
        assert!(with_step_context(&snapshot, &mut ledger, tick, |cx| {
            cumulative.on_combat_report(report(end), cx)
        })
        .is_pending());
        assert_eq!(cumulative.nonkill_reengagements, reengagement + 1);
    }
    let exhausted_tick = 35 + u64::from(reengagement_budget - 1);
    let exhausted = with_step_context(&snapshot, &mut ledger, exhausted_tick, |cx| {
        cumulative.on_combat_report(report(CombatEnd::TargetGone), cx)
    });
    assert!(matches!(
        exhausted,
        Poll::Ready(Err(ActionError::Failed(detail))) if detail.contains("TargetGone")
    ));
    assert_eq!(
        last_test_combat_receipt(&cumulative).report.end,
        CombatEnd::TargetGone
    );

    let mut win = combat_test_run(target, None, None, vec![]);
    win.win = Some(Arc::new(NeverStop));
    for reengagement in 0..reengagement_budget {
        let end = match reengagement % 3 {
            0 => CombatEnd::Budget,
            1 => CombatEnd::TargetGone,
            _ => CombatEnd::NoTarget,
        };
        let tick = 40 + u64::from(reengagement);
        assert!(with_step_context(&snapshot, &mut ledger, tick, |cx| {
            win.on_combat_report(report(end), cx)
        })
        .is_pending());
        assert_eq!(win.nonkill_reengagements, reengagement + 1);
    }
    let exhausted_tick = 40 + u64::from(reengagement_budget);
    let exhausted = with_step_context(&snapshot, &mut ledger, exhausted_tick, |cx| {
        win.on_combat_report(report(CombatEnd::NoTarget), cx)
    });
    assert!(matches!(
        exhausted,
        Poll::Ready(Err(ActionError::Failed(detail))) if detail.contains("NoTarget")
    ));
    assert_eq!(
        last_test_combat_receipt(&win).report.end,
        CombatEnd::NoTarget
    );
}

#[test]
fn combat_state_size_tripwire_reports_config_run_and_receipt_sizes() {
    println!(
        "CombatPlan={} CombatRun={} CombatReceipt={}",
        std::mem::size_of::<CombatPlan>(),
        std::mem::size_of::<CombatRun>(),
        std::mem::size_of::<CombatReceipt>(),
    );
    assert!(std::mem::size_of::<Option<UntilDropConfig>>() <= 32);
    assert!(std::mem::size_of::<CombatReceipt>() <= 256);
}

#[test]
fn same_tick_loot_settle_defers_next_item_without_skipping_it() {
    if !api::test_support::game_data_available() {
        return;
    }
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let first = selected.item_by_alias("white_bead").unwrap();
    let second = selected.item_by_alias("bones").unwrap();
    let stand = api::WorldTile {
        x: 3253,
        z: 3401,
        level: 0,
    };
    let loot: Vec<_> = [first, second]
        .into_iter()
        .map(|item| LootItem {
            id: item.id,
            name: Arc::from(item.name.as_deref().unwrap()),
            qty: 1,
        })
        .collect();
    let mut run = combat_test_run(imp_target(&selected), Some(stand), None, loot);
    run.phase = Phase::Loot;
    let reach = open_flood(stand, 12);
    let snapshot = || {
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_inventory(Vec::new(), 28);
        snapshot.seed_ground_items(
            [first, second]
                .into_iter()
                .map(|item| api::snapshot::GroundItemView {
                    def: super::super::tests::def(item.id, item.name.as_deref().unwrap()),
                    count: 1,
                    actions: vec![Some("Take".into())],
                    tile: stand,
                    distance: 0,
                })
                .collect(),
        );
        seed_loot_world(&mut snapshot, stand);
        snapshot
    };
    let initial = snapshot();
    let mut later = snapshot();
    later.seed_inventory(
        vec![inventory_item(first.id, first.name.as_deref().unwrap(), 1)],
        28,
    );
    let mut ledger = None;
    super::super::tests::with_tick_reach_snapshots(
        &initial,
        &later,
        &reach,
        &mut ledger,
        1,
        |native, later| {
            let quests = QuestCatalog::empty();
            let banks = Arc::new(api::named_banks::NamedBankFacts::empty());
            let choices = crate::quester::choices::QuestChoices::default();
            let required_after = native.cx.evidence();
            let mut cx = StepContext {
                tick: native,
                quests: &quests,
                progress: &[],
                required_after,
                banks: &banks,
                choices: &choices,
            };
            assert!(run.poll(&mut cx).is_pending());
            assert_eq!(
                run.loot_index, 0,
                "the active Take keeps its row until settlement"
            );
            assert_eq!(cx.tick.cx.ledger.as_ref().unwrap().outbox.len(), 1);
            let authority = cx
                .tick
                .cx
                .ledger
                .as_ref()
                .unwrap()
                .outbox
                .last()
                .unwrap()
                .authority();
            cx.tick.cx.ledger.as_mut().unwrap().complete_interaction(
                &authority,
                crate::native::InteractionReceipt {
                    request_id: authority.request_id().get(),
                    evidence: EvidenceStamp {
                        run: authority.run(),
                        tick: 1,
                        sequence: 1,
                    },
                    accepted: true,
                    chat_since: 0,
                },
            );
            cx.tick.cx.snapshot = later;
            for _ in 0..3 {
                assert!(run.poll(&mut cx).is_pending());
                assert_eq!(
                    run.loot_index, 1,
                    "denied loot admission must retain the second item"
                );
            }
            assert!(cx.tick.cx.ledger.as_ref().unwrap().outbox.is_empty());
        },
    );
    assert!(
        with_step_context_reach(&later, &reach, &mut ledger, 2, |cx| run.poll(cx)).is_pending()
    );
    assert_eq!(run.loot_index, 1);
    assert!(matches!(
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        crate::native::HostEffect::Interaction(crate::interact::InteractReq::Obj {
            id: Some(id),
            name: Some(name),
            ..
        }) if *id == second.id && name == second.name.as_deref().unwrap()
    ));
}

/// The loot scene the host observes: the player, the ground rows, the bound
/// world map base an exact ground Take records (`GroundAttempt.map_base`), and
/// the pack.
fn loot_scene(
    here: api::WorldTile,
    rows: Vec<GroundItemView>,
    map_base: (i32, i32),
    inventory: Vec<api::snapshot::ItemView>,
) -> GameSnapshot {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_world(api::snapshot::WorldStateView {
        map_base_x: map_base.0,
        map_base_z: map_base.1,
        ..Default::default()
    });
    snapshot.seed_local_player(super::super::tests::local_player(here));
    snapshot.seed_inventory(inventory, 28);
    snapshot.seed_ground_items(rows);
    snapshot
}

/// The loot Take that records the map base it was queued from, as the live
/// run's loot Take did: a rebuilt scene then cancels it in
/// `reach::Reach::poll_ground` instead of the item op running.
fn exact_loot_take_args(
    id: i32,
    name: &Arc<str>,
    anchor: api::WorldTile,
    tile: api::WorldTile,
) -> ReachArgs {
    ReachArgs {
        kind: ReachKind::Ground {
            id,
            obj: Arc::clone(name),
        },
        op: Arc::from("Take"),
        anchor: Some(anchor),
        radius: 12,
        wait_if_missing: false,
        target_tile: Some(tile),
        reachable_only: false,
        approach: Default::default(),
    }
}

fn begin_exact_loot_take(
    scene: &GameSnapshot,
    reach: &api::query::ReachQueryView,
    ledger: &mut TestLedger,
    tick: u64,
    args: ReachArgs,
) -> ActionHandle<Reach> {
    with_step_context_reach(scene, reach, ledger, tick, |cx| {
        cx.tick
            .actions
            .begin::<Reach>(args, &mut cx.tick.cx)
            .expect("the loot Take is admitted")
    })
}

fn loot_takes(ledger: &TestLedger, id: i32) -> usize {
    ledger.as_ref().map_or(0, |ledger| {
        ledger
            .outbox
            .iter()
            .filter(|action| {
                matches!(
                    &action.effect,
                    crate::native::HostEffect::Interaction(crate::interact::InteractReq::Obj {
                        id: Some(taken),
                        action,
                        ..
                    }) if *taken == id && action == "Take"
                )
            })
            .count()
    })
}

/// Post the host's dispatch receipt for the latest loot Take.
fn complete_last_loot_dispatch(ledger: &mut TestLedger, tick: u64, sequence: u64, accepted: bool) {
    let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
    ledger.as_mut().unwrap().complete_interaction(
        &authority,
        crate::native::InteractionReceipt {
            request_id: authority.request_id().get(),
            evidence: EvidenceStamp {
                run: authority.run(),
                tick,
                sequence,
            },
            accepted,
            chat_since: 0,
        },
    );
}

/// A rebuilt scene cancels the queued loot Take, but the drop stays on the
/// floor: a rebuild only rewrites the build area and the player's origin
/// (`BuildArea.ts:57-91`), the object leaves when the item op runs
/// (`ObjOps.ts:137-164`, `pickup.rs2:15`), and a click inside origin ± 52 is
/// still accepted (`OpObjHandler.ts:19-28`). The step retakes the same item
/// once, on the next observed tick, instead of failing.
#[test]
fn a_rebuilt_scene_retakes_the_same_loot_item_on_the_next_observed_tick() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let bead = data.item_by_alias("white_bead").unwrap();
    let bones = data.item_by_alias("bones").unwrap();
    let bead_name: Arc<str> = Arc::from(bead.name.as_deref().unwrap());
    let here = api::WorldTile {
        x: 3216,
        z: 3216,
        level: 0,
    };
    for first_index in [0, 1] {
        let mut loot = vec![LootItem {
            id: bead.id,
            name: Arc::clone(&bead_name),
            qty: 1,
        }];
        let mut inventory = Vec::new();
        if first_index == 1 {
            loot.insert(
                0,
                LootItem {
                    id: bones.id,
                    name: Arc::from(bones.name.as_deref().unwrap()),
                    qty: 1,
                },
            );
            inventory.push(inventory_item(bones.id, bones.name.as_deref().unwrap(), 1));
        }
        let mut run = combat_test_run(imp_target(&data), Some(here), None, loot);
        run.phase = Phase::Loot;
        run.loot_index = first_index;
        let row = ground_item(bead.id, bead.name.as_deref().unwrap(), here, 0);
        let scene = loot_scene(here, vec![row.clone()], (3168, 3168), inventory.clone());
        let rebuilt = loot_scene(here, vec![row], (3176, 3168), inventory.clone());
        let reach = open_flood(here, 8);
        let poll_at = |run: &mut CombatRun,
                       snapshot: &GameSnapshot,
                       ledger: &mut TestLedger,
                       tick: u64,
                       sequence: u64| {
            with_step_context_reach(snapshot, &reach, ledger, tick, |cx| {
                let observed_reach = cx.tick.cx.snapshot().reach().map(|reach| reach.value);
                let mut evidence = cx.tick.cx.evidence();
                evidence.sequence = sequence;
                cx.tick.cx.evidence = evidence;
                cx.tick.cx.snapshot =
                    SnapshotView::new(cx.tick.frame.snapshot, evidence).with_reach(observed_reach);
                cx.required_after = evidence;
                run.poll(cx)
            })
        };
        let mut ledger = None;
        run.action = Some(Action::Loot(begin_exact_loot_take(
            &scene,
            &reach,
            &mut ledger,
            30,
            exact_loot_take_args(bead.id, &bead_name, here, here),
        )));
        assert_eq!(loot_takes(&ledger, bead.id), 1, "the queued Take");

        let stale = poll_at(&mut run, &rebuilt, &mut ledger, 31, 31);
        assert!(stale.is_pending(), "{}", describe_poll(&stale));
        assert!(run.action.is_none(), "the cancelled Take is cleared");
        assert_eq!(
            run.loot_index, first_index,
            "the same row is addressed again"
        );
        assert_eq!(run.loot_retake_tick, Some(31));
        assert_eq!(
            loot_takes(&ledger, bead.id),
            1,
            "no Take on the cancelled tick"
        );

        ledger.as_mut().unwrap().outbox.clear();
        // Fresh evidence sequences wake the script without a PLAYER_INFO tick.
        // Neither wake may submit a retake on the cancellation tick.
        for sequence in [32, 33] {
            let wake = poll_at(&mut run, &rebuilt, &mut ledger, 31, sequence);
            assert!(wake.is_pending(), "{}", describe_poll(&wake));
            assert!(run.action.is_none());
            assert_eq!(
                loot_takes(&ledger, bead.id),
                0,
                "same-tick wakes do not retake"
            );
            assert_eq!(run.loot_retake_tick, Some(31));
        }
        let retake = poll_at(&mut run, &rebuilt, &mut ledger, 32, 34);
        assert!(retake.is_pending(), "{}", describe_poll(&retake));
        assert_eq!(
            run.loot_index, first_index,
            "submission does not advance the row"
        );
        assert_eq!(
            loot_takes(&ledger, bead.id),
            1,
            "one retake for the same item"
        );
        assert_eq!(
            loot_takes(&ledger, bones.id),
            0,
            "an earlier row is not retaken"
        );
        complete_last_loot_dispatch(&mut ledger, 32, 34, true);

        inventory.push(inventory_item(bead.id, bead.name.as_deref().unwrap(), 1));
        let gained = loot_scene(here, Vec::new(), (3176, 3168), inventory);
        let done = poll_at(&mut run, &gained, &mut ledger, 33, 35);
        assert!(
            matches!(&done, Poll::Ready(Ok(_))),
            "{}",
            describe_poll(&done)
        );
        assert_eq!(
            run.loot_index,
            first_index + 1,
            "only settlement advances the row"
        );
        assert!(run.loot_retake_tick.is_none());
    }
}

/// The one retake can be cancelled too. That is missed loot like an
/// unreachable drop: the next item starts, no third Take is sent for the
/// cancelled one, and the step continues.
#[test]
fn a_second_rebuilt_scene_cancel_on_the_retaken_item_is_missed_loot() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let bead = data.item_by_alias("white_bead").unwrap();
    let bones = data.item_by_alias("bones").unwrap();
    let bead_name: Arc<str> = Arc::from(bead.name.as_deref().unwrap());
    let here = api::WorldTile {
        x: 3216,
        z: 3216,
        level: 0,
    };
    for required in [false, true] {
        let mut run = combat_test_run(
            imp_target(&data),
            Some(here),
            if required {
                Some(Arc::new(NeverStop))
            } else {
                None
            },
            vec![
                LootItem {
                    id: bead.id,
                    name: Arc::clone(&bead_name),
                    qty: 1,
                },
                LootItem {
                    id: bones.id,
                    name: Arc::from(bones.name.as_deref().unwrap()),
                    qty: 1,
                },
            ],
        );
        run.phase = Phase::Loot;
        // A Take still owns its row until settlement, including its one retake.
        run.loot_index = 0;
        run.loot_retake_tick = Some(29);
        let bead_row = ground_item(bead.id, bead.name.as_deref().unwrap(), here, 0);
        let bones_row = ground_item(bones.id, bones.name.as_deref().unwrap(), here, 0);
        let scene = loot_scene(
            here,
            vec![bead_row.clone(), bones_row.clone()],
            (3168, 3168),
            Vec::new(),
        );
        let rebuilt = loot_scene(here, vec![bead_row, bones_row], (3176, 3168), Vec::new());
        let reach = open_flood(here, 8);
        let mut ledger = None;
        run.action = Some(Action::Loot(begin_exact_loot_take(
            &scene,
            &reach,
            &mut ledger,
            30,
            exact_loot_take_args(bead.id, &bead_name, here, here),
        )));
        assert_eq!(loot_takes(&ledger, bead.id), 1);

        ledger.as_mut().unwrap().outbox.clear();
        let stale = with_step_context_reach(&rebuilt, &reach, &mut ledger, 31, |cx| run.poll(cx));
        assert!(stale.is_pending(), "{}", describe_poll(&stale));
        assert!(run.loot_retake_tick.is_none());
        assert_eq!(run.loot_index, 1, "the next item owns the unsettled Take");
        assert!(run.loot_missing_this_kill);
        assert_eq!(loot_takes(&ledger, bead.id), 0, "no third Take");
        assert_eq!(
            loot_takes(&ledger, bones.id),
            1,
            "the next loot item starts"
        );
        assert!(matches!(run.action.as_ref(), Some(Action::Loot(_))));
        complete_last_loot_dispatch(&mut ledger, 31, 31, true);

        let gained = loot_scene(
            here,
            Vec::new(),
            (3176, 3168),
            vec![inventory_item(bones.id, bones.name.as_deref().unwrap(), 1)],
        );
        let done = with_step_context_reach(&gained, &reach, &mut ledger, 32, |cx| run.poll(cx));
        if required {
            assert!(
                done.is_pending() && matches!(run.action.as_ref(), Some(Action::Combat(_))),
                "a missed required drop re-engages the fight: {}",
                describe_poll(&done)
            );
        } else {
            assert!(
                matches!(&done, Poll::Ready(Ok(_))),
                "{}",
                describe_poll(&done)
            );
        }
    }
}

/// Only a rebuilt-scene cancel is retried in the loot phase. Every other
/// loot error still ends the step.
#[test]
fn other_loot_phase_errors_still_fail_the_combat_step() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let bones = data.item_by_alias("bones").unwrap();
    let bones_name: Arc<str> = Arc::from(bones.name.as_deref().unwrap());
    let mut run = combat_test_run(
        imp_target(&data),
        None,
        None,
        vec![LootItem {
            id: bones.id,
            name: Arc::clone(&bones_name),
            qty: 1,
        }],
    );
    run.phase = Phase::Loot;
    let mut item = inventory_item(bones.id, bones.name.as_deref().unwrap(), 1);
    item.actions = vec![Some("Take".into())];
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(vec![item], 28);
    let mut ledger = None;
    // A held operation whose dispatch the host rejects is a plain
    // `ActionError::Failed` from Reach (`reach.rs:239`), not a scene cancel.
    run.action = Some(Action::Loot(with_step_context(
        &snapshot,
        &mut ledger,
        30,
        |cx| {
            cx.tick
                .actions
                .begin::<Reach>(
                    ReachArgs {
                        kind: ReachKind::Held {
                            id: bones.id,
                            obj: Arc::clone(&bones_name),
                        },
                        op: Arc::from("Take"),
                        anchor: None,
                        radius: 0,
                        wait_if_missing: false,
                        target_tile: None,
                        reachable_only: false,
                        approach: Default::default(),
                    },
                    &mut cx.tick.cx,
                )
                .expect("the held Take is admitted")
        },
    )));
    complete_last_loot_dispatch(&mut ledger, 30, 30, false);
    let failed = with_step_context(&snapshot, &mut ledger, 31, |cx| run.poll(cx));
    assert!(
        matches!(&failed, Poll::Ready(Err(ActionError::Failed(_)))),
        "a non-cancel loot error still ends the step: {}",
        describe_poll(&failed)
    );
    assert!(run.action.is_none());
    assert_eq!(loot_takes(&ledger, bones.id), 0);
}

#[test]
fn combat_loot_reaches_below_quantity_and_skips_at_the_requested_count() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let bones = data.item_by_alias("bones").unwrap();
    let bead = data.item_by_alias("white_bead").unwrap();
    let bones_name = bones.name.as_deref().unwrap();
    let bead_name = bead.name.as_deref().unwrap();
    let bones_tile = api::WorldTile {
        x: 3253,
        z: 3401,
        level: 0,
    };
    let bead_tile = api::WorldTile {
        x: 3254,
        z: 3401,
        level: 0,
    };

    for (held_bones, expected_index, expected_tile, expected_id) in
        [(1, 0, bones_tile, bones.id), (25, 1, bead_tile, bead.id)]
    {
        let mut run = combat_test_run(
            imp_target(&data),
            None,
            Some(Arc::new(NeverStop)),
            vec![
                LootItem {
                    id: bones.id,
                    name: Arc::from(bones_name),
                    qty: 25,
                },
                LootItem {
                    id: bead.id,
                    name: Arc::from(bead_name),
                    qty: 1,
                },
            ],
        );
        run.phase = Phase::Loot;
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_inventory(vec![inventory_item(bones.id, bones_name, held_bones)], 28);
        super::super::tests::seed_dialogue_combat(&mut snapshot, false);
        snapshot.seed_ground_items(vec![
            ground_item(bones.id, bones_name, bones_tile, 0),
            ground_item(bead.id, bead_name, bead_tile, 1),
        ]);
        let reach = seed_loot_route(&mut snapshot, bones_tile, 12);
        let mut ledger = None;

        assert!(
            with_step_context_reach(&snapshot, &reach, &mut ledger, 1, |cx| run.poll(cx))
                .is_pending()
        );
        assert_eq!(run.loot_index, expected_index);
        assert!(matches!(run.action.as_ref(), Some(Action::Loot(_))));
        assert!(matches!(
            &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
            crate::native::HostEffect::Interaction(crate::interact::InteractReq::Obj {
                x, z, id: Some(id), action, ..
            }) if *x == expected_tile.x && *z == expected_tile.z && *id == expected_id && action == "Take"
        ));
    }
}

#[test]
fn lifecycle_followups_unreachable_loot_walk_retries_before_skipping_to_the_next_item() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let here = api::WorldTile {
        x: 3200,
        z: 3200,
        level: 0,
    };
    let first_tile = api::WorldTile {
        x: here.x + 15,
        z: here.z,
        level: here.level,
    };
    let second_tile = api::WorldTile {
        x: here.x + 1,
        z: here.z,
        level: 0,
    };
    let mut run = combat_test_run_with_radius(
        imp_target(&data),
        Some(here),
        Some(Arc::new(NeverStop)),
        vec![
            LootItem {
                id: 1,
                name: Arc::from("First drop"),
                qty: 1,
            },
            LootItem {
                id: 2,
                name: Arc::from("Second drop"),
                qty: 1,
            },
        ],
        20,
    );
    let ground = |id, name: &str, tile, distance| GroundItemView {
        def: api::obj_names::ItemDefView {
            id,
            name: Some(name.to_owned()),
            stackable: false,
            members: false,
            base_value: 1,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        count: 1,
        actions: vec![Some("Take".into())],
        tile,
        distance,
    };
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(Vec::new(), 28);
    snapshot.seed_ground_items(vec![
        ground(1, "First drop", first_tile, 15),
        ground(2, "Second drop", second_tile, 1),
    ]);
    // The open test flood defaults every adjacency rank to zero. Give the
    // distant item's stand its real rank so Reach plans an approach walk.
    let mut reach = seed_loot_route(&mut snapshot, here, 20);
    let first_index = (first_tile.x - reach.base_x) as usize * reach.height as usize
        + (first_tile.z - reach.base_z) as usize;
    reach.adjacent_rank[first_index] = 14;
    let mut ledger = None;
    assert!(
        with_step_context_reach(&snapshot, &reach, &mut ledger, 12, |cx| {
            run.on_combat_report(report(CombatEnd::Killed), cx)
        })
        .is_pending()
    );
    assert!(
        with_step_context_reach(&snapshot, &reach, &mut ledger, 13, |cx| run.poll(cx)).is_pending()
    );
    let last_effect = &ledger.as_ref().unwrap().outbox.last().unwrap().effect;
    let effect_kind = match last_effect {
        crate::native::HostEffect::Interaction(_) => "interaction",
        crate::native::HostEffect::Walk(_) => "walk",
        crate::native::HostEffect::BankPick(_) => "bank pick",
        crate::native::HostEffect::ServicePick(_) => "service pick",
        crate::native::HostEffect::AssessWalk(_) => "walk assessment",
        crate::native::HostEffect::ServerOrdered(_) => "server ordered",
    };
    assert!(
        matches!(last_effect, crate::native::HostEffect::Walk(_)),
        "expected an approach walk, got {effect_kind}"
    );
    assert_eq!(run.loot_index, 0);
    assert!(matches!(run.action.as_ref(), Some(Action::Loot(_))));

    post_walk_end(
        &mut ledger,
        14,
        WalkEnd::Failed,
        Some("first route failure"),
    );
    assert!(
        with_step_context_reach(&snapshot, &reach, &mut ledger, 14, |cx| run.poll(cx)).is_pending()
    );
    assert_eq!(
        run.loot_index, 0,
        "the first route failure keeps the item active"
    );

    assert!(
        with_step_context_reach(&snapshot, &reach, &mut ledger, 15, |cx| run.poll(cx)).is_pending()
    );
    assert!(matches!(
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        crate::native::HostEffect::Walk(_)
    ));
    post_walk_end(
        &mut ledger,
        16,
        WalkEnd::Failed,
        Some("second route failure"),
    );
    assert!(
        with_step_context_reach(&snapshot, &reach, &mut ledger, 16, |cx| run.poll(cx)).is_pending()
    );
    assert_eq!(run.loot_index, 0, "the second route failure still retries");

    assert!(
        with_step_context_reach(&snapshot, &reach, &mut ledger, 17, |cx| run.poll(cx)).is_pending()
    );
    assert!(matches!(
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        crate::native::HostEffect::Walk(_)
    ));
    post_walk_end(&mut ledger, 18, WalkEnd::Failed, Some("last route failure"));
    assert!(
        with_step_context_reach(&snapshot, &reach, &mut ledger, 18, |cx| run.poll(cx)).is_pending()
    );
    assert_eq!(
        run.loot_index, 1,
        "the item is skipped only after the three route attempts"
    );
    assert!(matches!(run.action.as_ref(), Some(Action::Loot(_))));
    assert!(matches!(
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        crate::native::HostEffect::Interaction(crate::interact::InteractReq::Obj {
            x,
            z,
            id: Some(id),
            action,
            ..
        }) if *x == second_tile.x && *z == second_tile.z && *id == 2 && action == "Take"
    ));
}

#[test]
fn combat_finish_requires_the_same_local_npc_slot_to_transform() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let original = data.npc_by_config("delrith").unwrap().id;
    let weakened = data.npc_by_config("delrith_weakened").unwrap().id;
    let mut run = finish_test_run(&data, 100);
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(Vec::new(), 28);
    seed_finish_target(&mut snapshot, Some(42), true);
    snapshot.seed_npcs(vec![finish_npc(42, original), finish_npc(99, weakened)]);
    let mut ledger = None;

    with_step_context(&snapshot, &mut ledger, 1, |cx| {
        run.begin_combat(cx).unwrap()
    });
    assert!(with_step_context(&snapshot, &mut ledger, 2, |cx| run.poll(cx)).is_pending());
    assert_eq!(run.finish_target_index, Some(42));

    snapshot.seed_npcs(vec![finish_npc(42, original), finish_npc(99, weakened)]);
    assert!(with_step_context(&snapshot, &mut ledger, 3, |cx| run.poll(cx)).is_pending());
    assert!(matches!(&run.phase, Phase::Combat));

    seed_finish_target(&mut snapshot, None, true);
    snapshot.seed_npcs(vec![finish_npc(42, weakened), finish_npc(99, weakened)]);
    ledger.as_mut().unwrap().outbox.clear();
    assert!(with_step_context(&snapshot, &mut ledger, 4, |cx| run.poll(cx)).is_pending());
    assert!(matches!(&run.phase, Phase::FinishWait));
    assert!(run.action.is_none());
    assert!(ledger.as_ref().unwrap().outbox.is_empty());
}

#[test]
fn combat_finish_rebinds_before_accepting_an_old_slot_transform() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let original = data.npc_by_config("delrith").unwrap().id;
    let weakened = data.npc_by_config("delrith_weakened").unwrap().id;
    let mut run = finish_test_run(&data, 100);
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_npcs(vec![finish_npc(42, original), finish_npc(53, original)]);
    seed_finish_target(&mut snapshot, Some(42), true);
    let mut ledger = None;
    assert!(!with_step_context(&snapshot, &mut ledger, 1, |cx| run
        .observe_finish_transform(cx)));
    assert_eq!(run.finish_target_index, Some(42));

    snapshot.seed_npcs(vec![finish_npc(42, weakened), finish_npc(53, original)]);
    seed_finish_target(&mut snapshot, Some(53), true);
    assert!(!with_step_context(&snapshot, &mut ledger, 2, |cx| run
        .observe_finish_transform(cx)));
    assert_eq!(
        run.finish_target_index,
        Some(53),
        "the old slot is a finish decoy"
    );

    snapshot.seed_npcs(vec![finish_npc(42, weakened), finish_npc(53, weakened)]);
    seed_finish_target(&mut snapshot, None, false);
    assert!(with_step_context(&snapshot, &mut ledger, 3, |cx| run
        .observe_finish_transform(cx)));
    assert_eq!(
        run.finish_target_index,
        Some(53),
        "same-child target loss preserves its transform proof"
    );
}

#[test]
fn combat_finish_restart_discards_the_previous_child_pin() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let original = data.npc_by_config("delrith").unwrap().id;
    let weakened = data.npc_by_config("delrith_weakened").unwrap().id;
    let mut run = finish_test_run(&data, 100);
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(Vec::new(), 28);
    snapshot.seed_npcs(vec![finish_npc(42, original), finish_npc(53, original)]);
    seed_finish_target(&mut snapshot, Some(42), true);
    let mut ledger = None;
    with_step_context(&snapshot, &mut ledger, 1, |cx| {
        run.begin_combat(cx).unwrap()
    });
    assert!(!with_step_context(&snapshot, &mut ledger, 2, |cx| run
        .observe_finish_transform(cx)));
    assert_eq!(run.finish_target_index, Some(42));

    drop(run.action.take());
    snapshot.seed_npcs(vec![finish_npc(42, weakened), finish_npc(53, original)]);
    seed_finish_target(&mut snapshot, None, false);
    assert!(
        with_step_context(&snapshot, &mut ledger, 3, |cx| run.rebegin_combat(cx, true))
            .is_pending()
    );
    assert_eq!(run.finish_target_index, None);
    assert!(!with_step_context(&snapshot, &mut ledger, 4, |cx| run
        .observe_finish_transform(cx)));
    seed_finish_target(&mut snapshot, Some(53), true);
    assert!(!with_step_context(&snapshot, &mut ledger, 5, |cx| run
        .observe_finish_transform(cx)));
    assert_eq!(run.finish_target_index, Some(53));
}

#[test]
fn combat_finish_waits_for_quiet_ready_chat_then_drives_continuation() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let mut run = finish_test_run(&data, 100);
    start_finish_wait(&mut run, 0);
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_chat_modal(-1, vec![]);
    snapshot.seed_chat_options(vec![], -1);
    super::super::tests::seed_dialogue_combat(&mut snapshot, true);
    let mut ledger = None;

    assert!(with_step_context(&snapshot, &mut ledger, 1, |cx| run.poll(cx)).is_pending());
    assert!(
        run.action.is_none(),
        "combat must be observed quiet before driving"
    );
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    assert!(with_step_context(&snapshot, &mut ledger, 2, |cx| run.poll(cx)).is_pending());
    assert!(run.action.is_none(), "a closed chat is not ready");

    snapshot.seed_chat_modal(4882, vec!["Choose the incantation".into()]);
    snapshot.seed_chat_options(
        vec![
            api::snapshot::ChatOptionView {
                component_id: 11,
                text: "Option one".into(),
            },
            api::snapshot::ChatOptionView {
                component_id: 12,
                text: "Option two".into(),
            },
            api::snapshot::ChatOptionView {
                component_id: 13,
                text: "Option three".into(),
            },
            api::snapshot::ChatOptionView {
                component_id: 14,
                text: "Carlem Aber Camerinthum Purchai Gabindo".into(),
            },
        ],
        -1,
    );
    // The finish Dialogue begun on a ready page answers on its begin tick
    // (TICK-FIX #14, C-DIALOGUE-ADOPT).
    assert!(with_step_context(&snapshot, &mut ledger, 3, |cx| run.poll(cx)).is_pending());
    assert!(matches!(run.action.as_ref(), Some(Action::Dialogue(_))));
    assert!(matches!(
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        crate::native::HostEffect::Interaction(crate::interact::InteractReq::Answer { option: 4 })
    ));

    assert!(with_step_context(&snapshot, &mut ledger, 4, |cx| run.poll(cx)).is_pending());
    snapshot.seed_chat_modal(4883, vec!["The demon is weakened.".into()]);
    snapshot.seed_chat_options(vec![], 4899);
    // A new chat root acknowledges the answer with its page complete: the
    // Continue goes out on the ack tick (TICK-FIX #14, engine resume).
    assert!(with_step_context(&snapshot, &mut ledger, 5, |cx| run.poll(cx)).is_pending());
    assert!(matches!(
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        crate::native::HostEffect::Interaction(crate::interact::InteractReq::ContinueDialog {
            component_id: None
        })
    ));
    assert!(with_step_context(&snapshot, &mut ledger, 6, |cx| run.poll(cx)).is_pending());
    assert!(with_step_context(&snapshot, &mut ledger, 7, |cx| run.poll(cx)).is_pending());
    assert!(matches!(
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        crate::native::HostEffect::Interaction(crate::interact::InteractReq::ContinueDialog {
            component_id: None
        })
    ));

    snapshot.seed_chat_modal(-1, vec![]);
    snapshot.seed_chat_options(vec![], -1);
    assert!(
        with_step_context(&snapshot, &mut ledger, 8, |cx| run.poll(cx)).is_pending(),
        "finish observes the closed chat and starts the end gap on that tick"
    );
    let completed = with_step_context(&snapshot, &mut ledger, 9, |cx| run.poll(cx));
    let Poll::Ready(Ok(outcome)) = completed else {
        panic!("only a completed shared continuation may settle finish");
    };
    let receipt = outcome.receipt.as_ref().unwrap();
    let finish = receipt.as_any().downcast_ref::<FinishReceipt>().unwrap();
    assert_eq!(finish.npc_index, 42);
    assert!(receipt.as_any().downcast_ref::<CombatReceipt>().is_none());
    assert!(!ledger.as_ref().unwrap().outbox.iter().any(|row| {
        matches!(
            &row.effect,
            crate::native::HostEffect::Interaction(crate::interact::InteractReq::Npc {
                action, ..
            }) if action.eq_ignore_ascii_case("Talk-to")
        )
    }));
}

#[test]
fn killed_report_keeps_demon_incantation_under_finish_dialogue() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let original = data.npc_by_config("delrith").unwrap().id;
    let weakened = data.npc_by_config("delrith_weakened").unwrap().id;
    let mut run = finish_test_run(&data, 100);
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_inventory(Vec::new(), 28);
    seed_finish_target(&mut snapshot, Some(42), true);
    snapshot.seed_npcs(vec![finish_npc(42, original)]);
    let mut ledger = None;

    with_step_context(&snapshot, &mut ledger, 1, |cx| {
        run.begin_combat(cx).unwrap()
    });
    assert!(with_step_context(&snapshot, &mut ledger, 2, |cx| run.poll(cx)).is_pending());
    assert_eq!(run.finish_target_index, Some(42));

    seed_finish_target(&mut snapshot, None, false);
    snapshot.seed_npcs(vec![finish_npc(42, weakened)]);
    assert!(with_step_context(&snapshot, &mut ledger, 3, |cx| {
        run.on_combat_report(report(CombatEnd::Killed), cx)
    })
    .is_pending());
    assert!(matches!(&run.phase, Phase::FinishWait));
    assert!(run.action.is_none());
    assert_eq!(run.finish_target_index, Some(42));

    assert!(with_step_context(&snapshot, &mut ledger, 4, |cx| run.poll(cx)).is_pending());
    assert!(matches!(&run.phase, Phase::FinishWait));
    assert!(!ledger.as_ref().unwrap().outbox.iter().any(|row| {
        matches!(
            &row.effect,
            crate::native::HostEffect::Interaction(crate::interact::InteractReq::Answer { .. })
        )
    }));
    snapshot.seed_chat_modal(2480, vec!["Select an Option".into()]);
    snapshot.seed_chat_options(
        vec![
            api::snapshot::ChatOptionView {
                component_id: 11,
                text: "Carlem Gabindo Purchai Zaree Camerinthum".into(),
            },
            api::snapshot::ChatOptionView {
                component_id: 12,
                text: "Purchai Zaree Gabindo Carlem Camerinthum".into(),
            },
            api::snapshot::ChatOptionView {
                component_id: 13,
                text: "Purchai Camerinthum Aber Gabindo Carlem".into(),
            },
            api::snapshot::ChatOptionView {
                component_id: 14,
                text: "Carlem Aber Camerinthum Purchai Gabindo".into(),
            },
        ],
        -1,
    );
    assert!(with_step_context(&snapshot, &mut ledger, 5, |cx| run.poll(cx)).is_pending());
    assert!(matches!(&run.phase, Phase::FinishDialogue));
    assert_eq!(run.finish_ticks_elapsed, 2);
    assert!(run.finish_ticks_elapsed <= u64::from(run.finish.as_ref().unwrap().max_ticks));
    let answers: Vec<_> = ledger
        .as_ref()
        .unwrap()
        .outbox
        .iter()
        .filter_map(|row| match &row.effect {
            crate::native::HostEffect::Interaction(crate::interact::InteractReq::Answer {
                option,
            }) => Some(*option),
            _ => None,
        })
        .collect();
    assert_eq!(answers, vec![4]);
}

#[test]
fn combat_finish_tick_budget_covers_the_dialogue_and_interruption_blocks() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let mut run = finish_test_run(&data, 2);
    start_finish_wait(&mut run, 0);
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_chat_modal(4882, vec!["Open continuation".into()]);
    snapshot.seed_chat_options(vec![], -1);
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    let mut ledger = None;

    assert!(with_step_context(&snapshot, &mut ledger, 1, |cx| run.poll(cx)).is_pending());
    assert!(matches!(run.action.as_ref(), Some(Action::Dialogue(_))));
    assert!(with_step_context(&snapshot, &mut ledger, 2, |cx| run.poll(cx)).is_pending());
    let timeout = with_step_context(&snapshot, &mut ledger, 3, |cx| run.poll(cx));
    assert!(matches!(
        timeout,
        Poll::Ready(Err(ActionError::Blocked(reason))) if reason.contains("tick budget")
    ));

    let mut interrupted = finish_test_run(&data, 100);
    start_finish_wait(&mut interrupted, 0);
    snapshot.seed_chat_modal(4882, vec!["Open continuation".into()]);
    snapshot.seed_chat_options(vec![], -1);
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    let mut interrupted_ledger = None;
    assert!(
        with_step_context(&snapshot, &mut interrupted_ledger, 1, |cx| {
            interrupted.poll(cx)
        })
        .is_pending()
    );
    snapshot.seed_chat_modal(-1, vec![]);
    snapshot.seed_chat_options(vec![], -1);
    super::super::tests::seed_dialogue_combat(&mut snapshot, true);
    super::super::tests::seed_dialogue_attacker(&mut snapshot, api::snapshot::ActorKind::Npc);
    let result = with_step_context(&snapshot, &mut interrupted_ledger, 2, |cx| {
        interrupted.poll(cx)
    });
    assert!(matches!(
        result,
        Poll::Ready(Err(ActionError::CombatInterrupted))
    ));
}

#[test]
fn combat_finish_uses_strict_current_page_line_rules() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let make_options = || {
        super::super::compile_dialogue_options(super::super::DialogueOptionsDocument {
            prefer: Vec::new(),
            choose: None,
            line_rules: vec![super::super::LineRuleDocument {
                when_line: "Choose the incantation".into(),
                choose: "Rule answer".into(),
            }],
            strict: true,
            answer_once: false,
            gap_ticks: None,
        })
        .unwrap()
    };

    let mut run = finish_test_run(&data, 100);
    run.finish.as_mut().unwrap().options = make_options();
    start_finish_wait(&mut run, 0);
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_chat_modal(4882, vec!["Choose the incantation".into()]);
    snapshot.seed_chat_options(
        vec![
            api::snapshot::ChatOptionView {
                component_id: 11,
                text: "Fallback answer".into(),
            },
            api::snapshot::ChatOptionView {
                component_id: 12,
                text: "Rule answer".into(),
            },
        ],
        -1,
    );
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    let mut ledger = None;
    // The ready finish page is answered on the tick its Dialogue begins
    // (TICK-FIX #14).
    assert!(with_step_context(&snapshot, &mut ledger, 1, |cx| run.poll(cx)).is_pending());
    assert!(matches!(
        &ledger.as_ref().unwrap().outbox.last().unwrap().effect,
        crate::native::HostEffect::Interaction(crate::interact::InteractReq::Answer { option: 2 })
    ));
    assert!(with_step_context(&snapshot, &mut ledger, 2, |cx| run.poll(cx)).is_pending());

    let mut unmatched = finish_test_run(&data, 100);
    unmatched.finish.as_mut().unwrap().options = make_options();
    start_finish_wait(&mut unmatched, 0);
    let mut unmatched_snapshot = GameSnapshot::new();
    unmatched_snapshot.seed_ingame(2);
    unmatched_snapshot.seed_chat_modal(4882, vec!["A different current page".into()]);
    unmatched_snapshot.seed_chat_options(
        vec![
            api::snapshot::ChatOptionView {
                component_id: 11,
                text: "Fallback answer".into(),
            },
            api::snapshot::ChatOptionView {
                component_id: 12,
                text: "Rule answer".into(),
            },
        ],
        -1,
    );
    super::super::tests::seed_dialogue_combat(&mut unmatched_snapshot, false);
    let mut unmatched_ledger = None;
    let failed = with_step_context(&unmatched_snapshot, &mut unmatched_ledger, 1, |cx| {
        unmatched.poll(cx)
    });
    assert!(matches!(
        failed,
        Poll::Ready(Err(ActionError::Blocked(reason))) if reason.contains("combat finish dialogue failed")
    ));
    assert!(
        !unmatched_ledger.as_ref().unwrap().outbox.iter().any(|row| {
            matches!(
                &row.effect,
                crate::native::HostEffect::Interaction(crate::interact::InteractReq::Answer { .. })
            )
        })
    );
}

#[test]
fn combat_finish_budget_counts_evidence_tick_deltas_across_wait_and_dialogue() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let mut run = finish_test_run(&data, 2);
    run.finish.as_mut().unwrap().options = DialogueOptions::default();
    start_finish_wait(&mut run, 10);
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_chat_modal(4882, vec!["A continuation page".into()]);
    snapshot.seed_chat_options(
        vec![api::snapshot::ChatOptionView {
            component_id: 11,
            text: "Continue with this".into(),
        }],
        -1,
    );
    super::super::tests::seed_dialogue_combat(&mut snapshot, false);
    let mut ledger = None;

    assert!(with_step_context(&snapshot, &mut ledger, 11, |cx| run.poll(cx)).is_pending());
    assert!(matches!(&run.phase, Phase::FinishDialogue));
    assert_eq!(run.finish_ticks_elapsed, 1);
    assert!(with_step_context(&snapshot, &mut ledger, 11, |cx| run.poll(cx)).is_pending());
    assert_eq!(
        run.finish_ticks_elapsed, 1,
        "a repeated poll in the same game tick spends no budget"
    );
    assert!(with_step_context(&snapshot, &mut ledger, 12, |cx| run.poll(cx)).is_pending());
    assert_eq!(run.finish_ticks_elapsed, 2);

    let timeout = with_step_context(&snapshot, &mut ledger, 15, |cx| run.poll(cx));
    assert!(matches!(
        timeout,
        Poll::Ready(Err(ActionError::Blocked(reason))) if reason.contains("tick budget")
    ));
    assert_eq!(
        run.finish_ticks_elapsed, 5,
        "a three-tick evidence jump spends all three ticks"
    );
}

#[test]
fn combat_finish_budget_ignores_duplicate_polls_and_counts_tick_jumps() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let mut run = finish_test_run(&data, 2);
    run.phase = Phase::FinishWait;
    run.finish_target_index = Some(42);
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    let mut ledger = None;
    for _ in 0..4 {
        assert!(
            with_step_context(&snapshot, &mut ledger, 1, |cx| run.poll(cx)).is_pending(),
            "duplicate polls must not spend a game-tick budget"
        );
    }
    assert!(
        matches!(
            with_step_context(&snapshot, &mut ledger, 4, |cx| run.poll(cx)),
            Poll::Ready(Err(ActionError::Blocked(reason))) if reason.contains("tick budget")
        ),
        "the jump from game tick 1 to 4 must spend three ticks"
    );
}

#[test]
fn combat_finish_strict_menu_refusals_block_consistently() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    for prefer in [Arc::from([]), Arc::from([Arc::from("Unmatched answer")])] {
        let mut run = finish_test_run(&data, 100);
        run.finish.as_mut().unwrap().options = DialogueOptions {
            prefer,
            strict: true,
            ..Default::default()
        };
        start_finish_wait(&mut run, 0);
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_chat_modal(4882, vec!["Choose an answer.".into()]);
        snapshot.seed_chat_options(
            vec![api::snapshot::ChatOptionView {
                component_id: 11,
                text: "Not the authored answer".into(),
            }],
            -1,
        );
        super::super::tests::seed_dialogue_combat(&mut snapshot, false);
        let mut ledger = None;
        assert!(
            matches!(
                with_step_context(&snapshot, &mut ledger, 1, |cx| run.poll(cx)),
                Poll::Ready(Err(ActionError::Blocked(reason)))
                    if reason.contains("combat finish dialogue failed")
            ),
            "strict refusal must park rather than replay combat"
        );
        assert!(ledger
            .as_ref()
            .is_none_or(|ledger| ledger.outbox.is_empty()));
    }
}

#[test]
fn combat_kit_carry_keeps_compiled_alias_ids() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let coins = data.item_by_alias("coins").unwrap();
    let bones = data.item_by_alias("bones").unwrap();
    assert_eq!(
        coins.id, 995,
        "authored `coins` is the stackable coin object"
    );
    // The shared display names collide: resolving them by name picks another object.
    assert_eq!(
        data.resolve_item_name("Coins").unwrap().id,
        617,
        "display `Coins` collides with the unstackable object"
    );
    assert_ne!(
        data.resolve_item_name("Bones").unwrap().id,
        bones.id,
        "display `Bones` collides with another bone object"
    );
    // The overlay row holds display names, as the compiled Path rows do; the
    // carry map holds the alias-resolved identities native consumers use.
    let row = api::loadout::Loadout::new("kitpath/cash")
        .with_carry("Coins", 1000)
        .with_carry("Bones", 5);
    let loadouts = LoadoutOverlay::new(Arc::from([]), Arc::from([row]));
    let carry: Arc<[crate::quester::compile::CompiledCarry]> = Arc::from(vec![
        crate::quester::compile::CompiledCarry {
            item: crate::native_bank::BankItem {
                id: coins.id,
                name: Arc::from(coins.name.as_deref().unwrap()),
            },
            qty: 1000,
            stackable: coins.stackable,
            latch_index: 0,
        },
        crate::quester::compile::CompiledCarry {
            item: crate::native_bank::BankItem {
                id: bones.id,
                name: Arc::from(bones.name.as_deref().unwrap()),
            },
            qty: 5,
            stackable: bones.stackable,
            latch_index: 1,
        },
    ]);
    let mut loadout_carry = HashMap::new();
    loadout_carry.insert(Arc::from("kitpath/cash"), Arc::clone(&carry));
    let progress = CompiledProgress {
        binding: FactKey::new("journal:kitpath"),
        role: None,
        colour_not_started: FactKey::new("kitpath:0"),
        colour_in_progress: FactKey::new("kitpath:1"),
        colour_complete: FactKey::new("kitpath:2"),
        stage_keys: Arc::from([]),
        rules: Arc::from([]),
        flags: Arc::from([]),
        monotonic: false,
    };
    let areas = HashMap::new();
    let recipes = HashMap::new();
    let path = FactKey::new("kitpath");
    let cx = CompileContext {
        path: &path,
        kind: crate::quester::path::PathKind::Quest,
        pair: None,
        progress: &progress,
        selected: &data,
        quests: &quests,
        gathering: None,
        bank: None,
        bank_required: false,
        keep_ids: &[],
        areas: &areas,
        loadouts: &loadouts,
        loadout_carry: &loadout_carry,
        recipes: &recipes,
    };
    let args = serde_json::json!({
        "target": {"npc": "jailguard", "pick": "nearest", "not_targeting_others": true},
        "tactic": {"kind": "open", "style": "melee", "engage_radius": 12},
        "lost_radius": 16,
        "kill_budget_ticks": 400,
        "loadout": "cash",
        "until": {"Any": []}
    });
    let plan = compile_plan(serde_json::from_value(args).unwrap(), &cx).unwrap();
    let kit = plan
        .request
        .kits
        .get(plan.request.style)
        .expect("kit compiles");
    assert_eq!(
        kit.carry.as_ref(),
        &[(coins.id, 1000), (bones.id, 5)],
        "kit carry keeps the compiled alias identities, not the display-name picks"
    );
}

/// PVP-DESIGN-1026 §4.4, §10.1 case 7e: a kit that lists a two-hander and a
/// shield is refused at compile (`try_equip` vacates one for the other,
/// `player/scripts/equip.rs2:355-358,371`); each alone compiles.
#[test]
fn a_kit_with_a_two_hander_and_a_shield_is_refused_at_compile() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let name = |alias: &str| data.item_by_alias(alias).unwrap().name.clone().unwrap();
    let rows = [
        api::loadout::Loadout::new("kitpath/both")
            .with_slot("righthand", name("rune_2h_sword"))
            .with_slot("lefthand", name("wooden_shield")),
        api::loadout::Loadout::new("kitpath/two_hander")
            .with_slot("righthand", name("rune_2h_sword")),
        api::loadout::Loadout::new("kitpath/one_hander")
            .with_slot("righthand", name("rune_scimitar"))
            .with_slot("lefthand", name("wooden_shield")),
    ];
    let loadouts = LoadoutOverlay::new(Arc::from([]), Arc::from(rows));
    let progress = CompiledProgress {
        binding: FactKey::new("journal:kitpath"),
        role: None,
        colour_not_started: FactKey::new("kitpath:0"),
        colour_in_progress: FactKey::new("kitpath:1"),
        colour_complete: FactKey::new("kitpath:2"),
        stage_keys: Arc::from([]),
        rules: Arc::from([]),
        flags: Arc::from([]),
        monotonic: false,
    };
    let areas = HashMap::new();
    let recipes = HashMap::new();
    let loadout_carry = HashMap::new();
    let path = FactKey::new("kitpath");
    let cx = CompileContext {
        path: &path,
        kind: crate::quester::path::PathKind::Quest,
        pair: None,
        progress: &progress,
        selected: &data,
        quests: &quests,
        gathering: None,
        bank: None,
        bank_required: false,
        keep_ids: &[],
        areas: &areas,
        loadouts: &loadouts,
        loadout_carry: &loadout_carry,
        recipes: &recipes,
    };
    let compile = |loadout: &str| {
        let args = serde_json::json!({
            "target": {"npc": "jailguard", "pick": "nearest", "not_targeting_others": true},
            "tactic": {"kind": "open", "style": "melee", "engage_radius": 12},
            "lost_radius": 16,
            "kill_budget_ticks": 400,
            "loadout": loadout,
            "until": {"Any": []}
        });
        compile_plan(serde_json::from_value(args).unwrap(), &cx)
    };
    assert_eq!(
        compile("both").err().map(|error| error.code.to_string()),
        Some("two-handed-kit-with-shield".to_owned())
    );
    assert!(compile("two_hander").is_ok());
    assert!(compile("one_hander").is_ok());
}

/// PVP-DESIGN-1026 §4.1 (review F4): a Path names one loadout per combat style
/// (`loadouts: { melee, ranged, mage }`); each resolves through the kit
/// compiler, and the singular `loadout` stays the kit of the opening style.
#[test]
fn a_path_names_one_loadout_per_style() {
    if !api::test_support::game_data_available() {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let quests = QuestCatalog::from_identity(data.quest_identity()).unwrap();
    let name = |alias: &str| data.item_by_alias(alias).unwrap().name.clone().unwrap();
    let id = |alias: &str| data.item_by_alias(alias).unwrap().id;
    let rows = [
        api::loadout::Loadout::new("kitpath/sword").with_slot("righthand", name("rune_scimitar")),
        api::loadout::Loadout::new("kitpath/bow")
            .with_slot("righthand", name("crossbow"))
            .with_slot("quiver", name("iron_arrow"))
            .with_slot("legs", name("rune_platelegs")),
        api::loadout::Loadout::new("kitpath/staff").with_slot("righthand", name("air_battlestaff")),
    ];
    let loadouts = LoadoutOverlay::new(Arc::from([]), Arc::from(rows));
    let progress = CompiledProgress {
        binding: FactKey::new("journal:kitpath"),
        role: None,
        colour_not_started: FactKey::new("kitpath:0"),
        colour_in_progress: FactKey::new("kitpath:1"),
        colour_complete: FactKey::new("kitpath:2"),
        stage_keys: Arc::from([]),
        rules: Arc::from([]),
        flags: Arc::from([]),
        monotonic: false,
    };
    let areas = HashMap::new();
    let recipes = HashMap::new();
    let loadout_carry = HashMap::new();
    let path = FactKey::new("kitpath");
    let cx = CompileContext {
        path: &path,
        kind: crate::quester::path::PathKind::Quest,
        pair: None,
        progress: &progress,
        selected: &data,
        quests: &quests,
        gathering: None,
        bank: None,
        bank_required: false,
        keep_ids: &[],
        areas: &areas,
        loadouts: &loadouts,
        loadout_carry: &loadout_carry,
        recipes: &recipes,
    };
    let compile = |extra: serde_json::Value| {
        let mut args = serde_json::json!({
            "target": {"npc": "jailguard", "pick": "nearest", "not_targeting_others": true},
            "tactic": {"kind": "open", "style": "melee", "engage_radius": 12},
            "lost_radius": 16,
            "kill_budget_ticks": 400,
            "until": {"Any": []}
        });
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(args).map(|args| compile_plan(args, &cx))
    };
    let code = |result: Result<Result<CombatPlan, CompileError>, serde_json::Error>| {
        result.unwrap().err().map(|error| error.code.to_string())
    };
    // One loadout per style.
    let plan = compile(serde_json::json!({
        "loadouts": {"melee": "sword", "ranged": "bow", "mage": "staff"}
    }))
    .unwrap()
    .unwrap();
    let kits = &plan.request.kits;
    assert_eq!(
        kits.melee.as_ref().unwrap().worn.as_ref(),
        &[(3, id("rune_scimitar"))]
    );
    assert_eq!(
        kits.mage.as_ref().unwrap().worn.as_ref(),
        &[(3, id("air_battlestaff"))]
    );
    // The quiver and the legs compile to the wear positions the server uses.
    let mut ranged = kits.ranged.as_ref().unwrap().worn.to_vec();
    ranged.sort_unstable();
    assert_eq!(
        ranged,
        [
            (3, id("crossbow")),
            (7, id("rune_platelegs")),
            (13, id("iron_arrow"))
        ]
    );
    assert_eq!(plan.request.style, Style::Melee);
    // The singular `loadout` is the kit of the opening style, beside the others.
    let plan = compile(serde_json::json!({
        "loadout": "sword",
        "loadouts": {"ranged": "bow"}
    }))
    .unwrap()
    .unwrap();
    assert!(plan.request.kits.melee.is_some() && plan.request.kits.ranged.is_some());
    assert!(plan.request.kits.mage.is_none());
    // Only the singular `loadout`: as before, one kit under the opening style.
    let plan = compile(serde_json::json!({"loadout": "sword"}))
        .unwrap()
        .unwrap();
    assert!(plan.request.kits.melee.is_some());
    assert!(plan.request.kits.ranged.is_none() && plan.request.kits.mage.is_none());
    // Naming the opening style twice is refused; so is an unknown loadout or style.
    assert_eq!(
        code(compile(serde_json::json!({
            "loadout": "sword",
            "loadouts": {"melee": "sword"}
        }))),
        Some("conflicting-combat-loadouts".to_owned())
    );
    assert_eq!(
        code(compile(serde_json::json!({"loadouts": {"ranged": "nope"}}))),
        Some("unknown-loadout".to_owned())
    );
    assert!(compile(serde_json::json!({"loadouts": {"archery": "bow"}})).is_err());
}
#[cfg(test)]
mod abort_hold_cure_policy_tests {
    use super::*;
    use crate::native::HostEffect;
    use crate::quester::families::tests::{def, local_player, with_tick};
    use api::selected::ClientRevision;
    use api::snapshot::{
        GameSnapshot, HitmarkView, HitmarksView, ItemActionFamily, ItemContainer, ItemView,
        StatView, VarpView, WorldStateView,
    };
    use std::sync::Arc;
    use std::task::Poll;

    fn held_item(id: i32, name: &str, action: &str, slot: i32) -> ItemView {
        ItemView {
            def: def(id, name),
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot,
            count: 1,
            actions: vec![Some(action.into())],
            component_id: 3214,
        }
    }

    fn snapshot_with_bite_and_cure(tables: &CombatTables) -> GameSnapshot {
        let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let lobster = data.item_by_alias("lobster").unwrap();
        let antipoison = tables
            .potion(crate::combat::tables::PotionKind::Antipoison)
            .unwrap();
        let antipoison_id = antipoison.doses[0].unwrap().id;
        let at = api::WorldTile {
            x: 2600,
            z: 3200,
            level: 0,
        };
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_world(WorldStateView {
            map_base_x: 2560,
            map_base_z: 3160,
            members: true,
            ..WorldStateView::default()
        });
        snapshot.seed_local_player(local_player(at));
        snapshot.seed_stats(
            (0..25)
                .map(|index| StatView {
                    index,
                    name: String::new(),
                    effective: if index == 3 {
                        5
                    } else if index == 5 {
                        43
                    } else {
                        40
                    },
                    base: if index == 5 { 43 } else { 40 },
                    xp: 0,
                    used: api::snapshot::stat_used(index as usize),
                })
                .collect(),
        );
        snapshot.seed_varps(
            data.prayers()
                .iter()
                .map(|row| VarpView {
                    index: row.varp,
                    value: 0,
                })
                .collect(),
        );
        snapshot.seed_inventory(
            vec![
                held_item(lobster.id, lobster.name.as_deref().unwrap(), "Eat", 0),
                held_item(antipoison_id, "Antipoison", "Drink", 1),
            ],
            28,
        );
        snapshot.seed_equipment(Vec::new());
        snapshot.seed_npcs(Vec::new());
        snapshot.seed_players(Vec::new());
        snapshot.seed_projectiles(Vec::new());
        snapshot.seed_side_tabs(Vec::new(), 0);
        snapshot.seed_hitmarks(HitmarksView {
            marks: [HitmarkView {
                value: 0,
                kind: 0,
                cycle: 0,
            }; 4],
            loop_cycle: 0,
        });
        snapshot
    }

    #[test]
    fn abort_hold_respects_never_policy_when_antipoison_and_bite_are_due() {
        if !api::test_support::game_data_available() {
            return;
        }
        let data = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let tables = Arc::new(CombatTables::build(Arc::clone(&data)).unwrap());
        let snapshot = snapshot_with_bite_and_cure(&tables);
        let mut ledger_state = None;
        let handle = with_tick(&snapshot, &mut ledger_state, 0, |native| {
            native
                .actions
                .begin::<AbortHold>(
                    AbortHoldArgs {
                        tables: Arc::clone(&tables),
                        allow_prayer: false,
                    },
                    &mut native.cx,
                )
                .unwrap()
        });

        let outcome = with_tick(&snapshot, &mut ledger_state, 1, |native| {
            native.cx.condition = Some(api::condition::BotCondition {
                tick: 1,
                session: api::condition::SessionMark::Live,
                hp: 5,
                hp_max: 40,
                hp_known: true,
                poison: api::condition::PoisonState::Onset {
                    since: 1,
                    q: Some(11),
                    hit_since_line: false,
                },
                cures: api::condition::CureDoses {
                    antipoison: 1,
                    ..Default::default()
                },
                ..Default::default()
            });
            native.cx.cure_poison = crate::survival::CurePoison::Never;
            native.actions.poll(&handle, &mut native.cx)
        });
        assert!(matches!(outcome, Poll::Pending));
        let outbox = &ledger_state.as_ref().unwrap().outbox;
        assert_eq!(outbox.len(), 1);
        assert!(matches!(
            &outbox[0].effect,
            HostEffect::Interaction(InteractReq::Held { name, action, .. })
                if name == "Lobster" && action == "Eat"
        ));
        assert!(outbox.iter().all(|entry| !matches!(
            &entry.effect,
            HostEffect::Interaction(InteractReq::Held { action, .. }) if action == "Drink"
        )));
    }
}
