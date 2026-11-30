//! The `cast` step: compile checks against the selected spellbook, and the
//! cast requirements before a spell is sent (level, runes, a staff's supply).

use super::*;
use api::snapshot::{SideTabView, StatView, WidgetKind, WidgetRoot, WidgetView};

/// The magic tab's interface root: the parent of every spell component.
const MAGIC_ROOT: i32 = 1151;

fn held(id: i32, name: &str, slot: i32, count: i32, op: Option<&str>) -> ItemView {
    ItemView {
        def: def(id, name),
        container: ItemContainer::Inventory,
        action_family: ItemActionFamily::Held,
        slot,
        count,
        actions: op.into_iter().map(|op| Some(op.into())).collect(),
        component_id: 3214,
    }
}

fn compile_code(cx: &CompileContext<'_>, args: serde_json::Value) -> String {
    match cast::compile_cast(test_args::<cast::CastArgs>(args), cx) {
        Ok(_) => "ok".to_owned(),
        Err(error) => match error.detail {
            Some(detail) => format!("{}: {detail}", error.code),
            None => error.code.to_string(),
        },
    }
}

fn spell_widget(component_id: i32, parent_id: i32) -> WidgetView {
    WidgetView {
        kind: WidgetKind::Widget,
        component_id,
        layer_id: parent_id,
        parent_id,
        root_component_id: MAGIC_ROOT,
        root: WidgetRoot::Main,
        type_: 5,
        button_type: 1,
        client_code: -1,
        x: 0,
        y: 0,
        width: 1,
        height: 1,
        scroll_height: 0,
        scroll_position: 0,
        hidden: false,
        text: None,
        alternate_text: None,
        button_text: None,
        target_verb: None,
        target_base: None,
        target_mask: 0,
        model_type: 0,
        model_id: -1,
        alternate_model_type: 0,
        alternate_model_id: -1,
        scripts: None,
        script_comparators: None,
        script_operands: None,
        varp_bindings: Vec::new(),
        colour: 0,
        actions: Vec::new(),
        inventory_ready: false,
        items: Vec::new(),
    }
}

/// A logged-in account with `magic` Magic levels, the given pack rows and
/// worn weapon, and the magic tab's `component` shown.
fn account(
    magic: i32,
    pack: Vec<ItemView>,
    weapon: Option<ItemView>,
    component: i32,
) -> GameSnapshot {
    let mut snapshot = ready();
    snapshot.seed_local_player(local_player(tile(3210, 3424)));
    snapshot.seed_stats(vec![StatView {
        index: 6,
        name: "Magic".into(),
        effective: magic,
        base: magic,
        xp: 0,
        used: true,
    }]);
    snapshot.seed_inventory(pack, 28);
    snapshot.seed_equipment(weapon.into_iter().collect());
    snapshot.seed_side_tabs(
        vec![SideTabView {
            index: 6,
            root_component_id: MAGIC_ROOT,
            available: true,
            active: false,
            visible: false,
            widgets: vec![
                spell_widget(MAGIC_ROOT, -1),
                spell_widget(component, MAGIC_ROOT),
            ],
        }],
        0,
    );
    snapshot
}

/// The pack rows that pay a spell's runes, `short` runes fewer of the first.
fn rune_rows(spell: &api::game_data::CastSpell<'_>, short: i32) -> Vec<ItemView> {
    spell
        .runes
        .iter()
        .enumerate()
        .map(|(slot, rune)| {
            held(
                rune.id,
                &rune.name,
                slot as i32,
                rune.count - if slot == 0 { short } else { 0 },
                None,
            )
        })
        .collect()
}

/// Begin the plan on tick 1 and poll it on tick 2 on a world of this type,
/// with the scene's reach flood when the snapshot carries a scene.
fn poll_world(
    plan: &Arc<dyn StepPlan>,
    snapshot: &GameSnapshot,
    world: Truth,
    ledger: &mut Option<Box<ledger::Ledger>>,
) -> Poll<Result<StepOutcome, ActionError>> {
    let reach = snapshot.scene().available.then(|| scene_reach(snapshot));
    let mut run = with_tick_output_reach(
        snapshot,
        reach.as_ref(),
        world,
        ledger,
        1,
        &mut Output,
        None,
        None,
        snapshot,
        None,
        |native, _, _| with_step(native, |cx| plan.begin(cx).unwrap()),
    );
    with_tick_output_reach(
        snapshot,
        reach.as_ref(),
        world,
        ledger,
        2,
        &mut Output,
        None,
        None,
        snapshot,
        None,
        |native, _, _| with_step(native, |cx| run.poll(cx)),
    )
}

/// [`poll_world`] on a world of unknown type (a Direct connection).
fn poll_once(
    plan: &Arc<dyn StepPlan>,
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<ledger::Ledger>>,
) -> Poll<Result<StepOutcome, ActionError>> {
    poll_world(plan, snapshot, Truth::Unknown, ledger)
}

fn sent(ledger: &Option<Box<ledger::Ledger>>) -> Vec<InteractReq> {
    ledger.as_ref().map_or_else(Vec::new, |ledger| {
        ledger
            .outbox
            .iter()
            .filter_map(|action| match &action.effect {
                HostEffect::Interaction(request) => Some(request.clone()),
                _ => None,
            })
            .collect()
    })
}

fn failure(poll: Poll<Result<StepOutcome, ActionError>>) -> String {
    match poll {
        Poll::Ready(Err(ActionError::Failed(reason))) => reason.to_string(),
        other => panic!("expected a failed cast, got {:?}", other.map(|_| ())),
    }
}

#[test]
fn cast_compiles_each_spell_kind_against_the_selected_spellbook() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        for args in [
            // On the player: a teleport by display name, spell constant and dbrow name.
            serde_json::json!({"spell": "Varrock Teleport", "source": "magic.rs2"}),
            serde_json::json!({"spell": "varrock_teleport", "source": "magic.rs2"}),
            serde_json::json!({"spell": "magic_spell_teleport_varrock", "source": "magic.rs2"}),
            // Onto a loc, as the Legends gate takes it.
            serde_json::json!({
                "spell": "Charge water orb",
                "target": {"loc": "lgmagictrialgateclosed"},
                "source": "charge_orb.rs2:17"
            }),
            // The same loc, pinned to one tile.
            serde_json::json!({
                "spell": "water_orb",
                "target": {"loc": "lgmagictrialgateclosed", "tile": [2762, 9313, 0], "source": "quest_legends.loc"},
                "source": "charge_orb.rs2:17"
            }),
            // Onto a pack item, a ground item and an NPC.
            serde_json::json!({
                "spell": "High level alchemy",
                "target": {"item": "steel_platebody"},
                "source": "magic.rs2"
            }),
            serde_json::json!({
                "spell": "Telekinetic Grab",
                "target": {"ground": "wool", "tile": [2, 2, 0], "source": "fixture"},
                "source": "magic.rs2"
            }),
            serde_json::json!({
                "spell": "Wind Strike",
                "target": {"npc": "cook"},
                "source": "magic.rs2"
            }),
        ] {
            assert_eq!(compile_code(cx, args.clone()), "ok", "{args}");
        }
    });
}

#[test]
fn cast_refuses_what_the_spellbook_does_not_allow() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let gate = serde_json::json!({"loc": "lgmagictrialgateclosed"});
        let cases = [
            (
                "an unknown spell",
                serde_json::json!({"spell": "No Such Spell", "source": "s"}),
                "unresolved-spell: No Such Spell",
            ),
            (
                "a spell that needs a target, cast on nothing",
                serde_json::json!({"spell": "Charge water orb", "source": "s"}),
                "cast-target-required: Charge water orb",
            ),
            (
                "a teleport onto a loc",
                serde_json::json!({"spell": "Varrock Teleport", "target": gate, "source": "s"}),
                "cast-target-mismatch: Varrock",
            ),
            (
                "an orb spell onto an NPC",
                serde_json::json!({"spell": "Charge water orb", "target": {"npc": "cook"}, "source": "s"}),
                "cast-target-mismatch: Charge water orb",
            ),
            (
                "an alchemy spell onto a loc",
                serde_json::json!({"spell": "High level alchemy", "target": gate, "source": "s"}),
                "cast-target-mismatch: High level alchemy",
            ),
            (
                "a missing citation",
                serde_json::json!({"spell": "Varrock Teleport", "source": " "}),
                "source-required",
            ),
            (
                "an anchor on a cast with no target",
                serde_json::json!({"spell": "Varrock Teleport", "anchor": {"tile": [1, 1, 0], "source": "s"}, "source": "s"}),
                "invalid-args",
            ),
            (
                "two target selectors",
                serde_json::json!({"spell": "Charge water orb", "target": {"loc": "lgmagictrialgateclosed", "npc": "cook"}, "source": "s"}),
                "invalid-args",
            ),
            (
                "a tile pin on an NPC",
                serde_json::json!({"spell": "Wind Strike", "target": {"npc": "cook", "tile": [1, 1, 0], "source": "s"}, "source": "s"}),
                "invalid-args",
            ),
            (
                "a loc tile pin without its source",
                serde_json::json!({"spell": "Charge water orb", "target": {"loc": "lgmagictrialgateclosed", "tile": [2762, 9313, 0]}, "source": "s"}),
                "tile-source-required",
            ),
        ];
        for (what, args, expected) in cases {
            assert_eq!(compile_code(cx, args), expected, "{what}");
        }
    });
}

#[test]
fn self_cast_sends_the_spell_component_once_level_and_runes_are_met() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let spell = cx.selected.cast_spell("Varrock Teleport").unwrap();
        let plan = cast::compile_cast(
            test_args::<cast::CastArgs>(
                serde_json::json!({"spell": "Varrock Teleport", "source": "magic.rs2"}),
            ),
            cx,
        )
        .unwrap();
        // Met: the cast presses the spell's own magic-tab component.
        let snapshot = account(spell.level, rune_rows(&spell, 0), None, spell.component_id);
        let mut ledger = None;
        assert!(poll_once(&plan, &snapshot, &mut ledger).is_pending());
        assert_eq!(
            sent(&ledger),
            vec![InteractReq::IfButton {
                component_id: spell.component_id
            }]
        );
        // One Magic level short: nothing is sent, and the reason names both levels.
        let snapshot = account(
            spell.level - 1,
            rune_rows(&spell, 0),
            None,
            spell.component_id,
        );
        let mut ledger = None;
        assert_eq!(
            failure(poll_once(&plan, &snapshot, &mut ledger)),
            format!(
                "cast Varrock: needs Magic level {}, the account has {}",
                spell.level,
                spell.level - 1
            )
        );
        assert!(sent(&ledger).is_empty());
        // One rune short: nothing is sent, and the reason names the rune.
        let snapshot = account(spell.level, rune_rows(&spell, 1), None, spell.component_id);
        let mut ledger = None;
        let first = &spell.runes[0];
        assert_eq!(
            failure(poll_once(&plan, &snapshot, &mut ledger)),
            format!(
                "cast Varrock: needs {} {}, the pack holds {}",
                first.count,
                first.name,
                first.count - 1
            )
        );
        assert!(sent(&ledger).is_empty());
        // Nothing observed, or a magic tab that does not show the spell: nothing is sent,
        // and after the bounded wait the step fails with the reason.
        let mut unobserved = account(spell.level, rune_rows(&spell, 0), None, spell.component_id);
        unobserved.seed_stats(Vec::new());
        let mut no_spell = account(spell.level, rune_rows(&spell, 0), None, spell.component_id);
        no_spell.seed_side_tabs(Vec::new(), 0);
        for snapshot in [&unobserved, &no_spell] {
            let mut ledger = None;
            assert_eq!(
                failure(poll_once(&plan, snapshot, &mut ledger)),
                "cast Varrock: the magic tab does not show the spell, or the stats, pack or worn items are not observed"
            );
            assert!(sent(&ledger).is_empty());
        }
    });
}

#[test]
fn a_wielded_staff_stands_in_for_the_runes_it_supplies() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let spell = cx.selected.cast_spell("Varrock Teleport").unwrap();
        let air = spell
            .runes
            .iter()
            .find(|rune| rune.alias == "airrune")
            .expect("Varrock Teleport spends air runes");
        let staff = cx
            .selected
            .staves()
            .iter()
            .find(|staff| {
                staff.runes.iter().any(|rune| rune.id == air.id)
                    && cx
                        .selected
                        .item_by_id(staff.id)
                        .is_some_and(|item| !item.members)
            })
            .expect("a free staff supplies air runes");
        let pack: Vec<ItemView> = spell
            .runes
            .iter()
            .filter(|rune| rune.id != air.id)
            .enumerate()
            .map(|(slot, rune)| held(rune.id, &rune.name, slot as i32, rune.count, None))
            .collect();
        let plan = cast::compile_cast(
            test_args::<cast::CastArgs>(
                serde_json::json!({"spell": "Varrock Teleport", "source": "magic.rs2"}),
            ),
            cx,
        )
        .unwrap();
        // The staff is in the pack, not wielded: the air runes are missing.
        let mut worn = held(staff.id, &staff.name, 3, 1, None);
        let snapshot = account(spell.level, pack.clone(), None, spell.component_id);
        let mut ledger = None;
        assert_eq!(
            failure(poll_once(&plan, &snapshot, &mut ledger)),
            format!(
                "cast Varrock: needs {} {}, the pack holds 0",
                air.count, air.name
            )
        );
        // Wielded in the right hand, it pays them.
        worn.container = ItemContainer::Equipment;
        let snapshot = account(spell.level, pack, Some(worn), spell.component_id);
        let mut ledger = None;
        assert!(poll_once(&plan, &snapshot, &mut ledger).is_pending());
        assert_eq!(
            sent(&ledger),
            vec![InteractReq::IfButton {
                component_id: spell.component_id
            }]
        );
    });
}

#[test]
fn a_targeted_cast_sends_the_spell_onto_the_chosen_loc_and_checks_its_runes_first() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let spell = cx.selected.cast_spell("Charge water orb").unwrap();
        let gate = resolve_loc(cx, "lgmagictrialgateclosed").unwrap();
        let plan = cast::compile_cast(
            test_args::<cast::CastArgs>(serde_json::json!({
                "spell": "Charge water orb",
                "target": {"loc": "lgmagictrialgateclosed"},
                "radius": 8,
                "source": "charge_orb.rs2:17"
            })),
            cx,
        )
        .unwrap();
        let mut pack = rune_rows(&spell, 0);
        pack.push(held(
            resolve_obj(cx, "stafforb").unwrap(),
            "Unpowered orb",
            27,
            1,
            None,
        ));
        let mut snapshot = account(spell.level, pack.clone(), None, spell.component_id);
        snapshot.seed_locs(vec![loc(gate, "Ancient Gate", "Open")]);
        let mut ledger = None;
        assert!(poll_world(&plan, &snapshot, Truth::True, &mut ledger).is_pending());
        assert!(
            matches!(
                sent(&ledger).as_slice(),
                [InteractReq::UseWidgetOn {
                    component_id, kind, target_name: Some(name), x: 3167, z: 3308, level: 0,
                    target_item_id: Some(id), target_item_slot: None, ..
                }] if *component_id == spell.component_id && kind == "loc"
                    && name == "Ancient Gate" && *id == gate
            ),
            "{:?}",
            sent(&ledger)
        );
        // A level short: the step fails before it sends anything.
        let mut low = account(spell.level - 1, pack, None, spell.component_id);
        low.seed_locs(vec![loc(gate, "Ancient Gate", "Open")]);
        let mut ledger = None;
        assert_eq!(
            failure(poll_world(&plan, &low, Truth::True, &mut ledger)),
            format!(
                "cast Charge water orb: needs Magic level {}, the account has {}",
                spell.level,
                spell.level - 1
            )
        );
        assert!(sent(&ledger).is_empty());
        // No water runes: the reason names the first rune short.
        let mut bare = account(
            spell.level,
            vec![held(
                resolve_obj(cx, "stafforb").unwrap(),
                "Unpowered orb",
                27,
                1,
                None,
            )],
            None,
            spell.component_id,
        );
        bare.seed_locs(vec![loc(gate, "Ancient Gate", "Open")]);
        let mut ledger = None;
        assert_eq!(
            failure(poll_world(&plan, &bare, Truth::True, &mut ledger)),
            format!(
                "cast Charge water orb: needs {} {}, the pack holds 0",
                spell.runes[0].count, spell.runes[0].name
            )
        );
        assert!(sent(&ledger).is_empty());
    });
}

#[test]
fn a_cast_onto_a_pack_item_names_the_exact_row_when_names_repeat() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let spell = cx.selected.cast_spell("High level alchemy").unwrap();
        let plan = cast::compile_cast(
            test_args::<cast::CastArgs>(serde_json::json!({
                "spell": "High level alchemy",
                "target": {"item": "steel_platebody"},
                "source": "magic.rs2"
            })),
            cx,
        )
        .unwrap();
        let body = resolve_obj(cx, "steel_platebody").unwrap();
        let mut pack = rune_rows(&spell, 0);
        // A row of another ID that shares the display name sits before the
        // authored one: the host must not take it (several IDs share "Sapphire
        // ring"; the first name match would be the wrong row).
        pack.push(held(body + 1, "Steel platebody", 19, 1, None));
        pack.push(held(body, "Steel platebody", 20, 1, None));
        let snapshot = account(spell.level, pack, None, spell.component_id);
        let mut ledger = None;
        assert!(poll_once(&plan, &snapshot, &mut ledger).is_pending());
        assert!(
            matches!(
                sent(&ledger).as_slice(),
                [InteractReq::UseWidgetOn {
                    component_id, kind, target_name: Some(name),
                    target_item_id: Some(id), target_item_slot: Some(20), ..
                }] if *component_id == spell.component_id && kind == "held"
                    && name == "Steel platebody" && *id == body
            ),
            "{:?}",
            sent(&ledger)
        );
    });
}

/// A cook standing beside the player, as an NPC the cast can pick without a
/// reach flood.
fn cook_beside(cx: &CompileContext<'_>, player: WorldTile) -> api::snapshot::NpcView {
    let at = tile(player.x + 1, player.z);
    api::snapshot::NpcView {
        index: 7,
        r#type: Some(resolve_npc(cx, "cook").unwrap() as usize),
        name: Some("Cook".into()),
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
        health: 8,
        total_health: 8,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
        level: 2,
        size: 1,
        network: at,
        x: 0,
        z: 0,
        yaw: 0,
    }
}

#[test]
fn a_combat_spell_needs_the_staff_the_content_requires_worn() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        // Iban Blast: `wornrequired,ibanstaff` (`magic_combat_spells.dbrow:532-540`),
        // refused by `magic.rs2:46-49` without the staff.
        let spell = cx.selected.cast_spell("iban_blast").unwrap();
        let worn = spell.worn.expect("the spell carries its worn requirement");
        assert_eq!(worn.item_id, resolve_obj(cx, "ibanstaff").unwrap());
        let plan = cast::compile_cast(
            test_args::<cast::CastArgs>(serde_json::json!({
                "spell": "iban_blast",
                "target": {"npc": "cook"},
                "source": "magic.rs2"
            })),
            cx,
        )
        .unwrap();
        let player = tile(3210, 3424);
        let fresh = |weapon: Option<ItemView>| {
            let mut snapshot = account(
                spell.level,
                rune_rows(&spell, 0),
                weapon,
                spell.component_id,
            );
            snapshot.seed_npcs(vec![cook_beside(cx, player)]);
            snapshot
        };
        // Without the staff: refused with the content's own message, nothing sent.
        let mut ledger = None;
        assert_eq!(
            failure(poll_world(&plan, &fresh(None), Truth::True, &mut ledger)),
            format!("cast {}: {}", spell.name, worn.message.unwrap())
        );
        assert!(sent(&ledger).is_empty());
        // Wielding it: the cast goes out onto the NPC.
        let mut staff = held(worn.item_id, "Iban's staff", 3, 1, None);
        staff.container = ItemContainer::Equipment;
        let mut ledger = None;
        assert!(poll_world(&plan, &fresh(Some(staff)), Truth::True, &mut ledger).is_pending());
        assert!(
            matches!(
                sent(&ledger).as_slice(),
                [InteractReq::UseWidgetOn { component_id, kind, index: Some(7), .. }]
                    if *component_id == spell.component_id && kind == "npc"
            ),
            "{:?}",
            sent(&ledger)
        );
    });
}

#[test]
fn a_members_staff_supplies_runes_on_a_members_world_only() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let spell = cx.selected.cast_spell("Varrock Teleport").unwrap();
        let air = spell
            .runes
            .iter()
            .find(|rune| rune.alias == "airrune")
            .expect("Varrock Teleport spends air runes");
        // An air staff that is a members item (the air battlestaff).
        let staff = cx
            .selected
            .staves()
            .iter()
            .find(|staff| {
                staff.runes.iter().any(|rune| rune.id == air.id)
                    && cx
                        .selected
                        .item_by_id(staff.id)
                        .is_some_and(|item| item.members)
            })
            .expect("a members staff supplies air runes");
        let pack: Vec<ItemView> = spell
            .runes
            .iter()
            .filter(|rune| rune.id != air.id)
            .enumerate()
            .map(|(slot, rune)| held(rune.id, &rune.name, slot as i32, rune.count, None))
            .collect();
        let mut worn = held(staff.id, &staff.name, 3, 1, None);
        worn.container = ItemContainer::Equipment;
        let snapshot = account(spell.level, pack, Some(worn), spell.component_id);
        let plan = cast::compile_cast(
            test_args::<cast::CastArgs>(
                serde_json::json!({"spell": "Varrock Teleport", "source": "magic.rs2"}),
            ),
            cx,
        )
        .unwrap();
        // `magic.rs2:63-65`: on a free world the members staff supplies nothing, so the
        // air runes are still owed (the cast does not look ready).
        let mut ledger = None;
        assert_eq!(
            failure(poll_world(&plan, &snapshot, Truth::False, &mut ledger)),
            format!(
                "cast Varrock: needs {} {}, the pack holds 0",
                air.count, air.name
            )
        );
        assert!(sent(&ledger).is_empty());
        // On a members world it pays them.
        let mut ledger = None;
        assert!(poll_world(&plan, &snapshot, Truth::True, &mut ledger).is_pending());
        assert_eq!(sent(&ledger).len(), 1, "{:?}", sent(&ledger));
        // A world of unknown type decides nothing about the staff: the step refuses
        // instead of waiting out its deadline.
        let mut ledger = None;
        assert_eq!(
            failure(poll_world(&plan, &snapshot, Truth::Unknown, &mut ledger)),
            "cast Varrock: the world type is not known, so a members check cannot pass"
        );
        assert!(sent(&ledger).is_empty());
    });
}

#[test]
fn a_members_spell_refuses_on_a_free_world_and_on_a_world_of_unknown_type() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let spell = cx.selected.cast_spell("Charge water orb").unwrap();
        assert!(spell.members, "Charge Water Orb is a members spell");
        let gate = resolve_loc(cx, "lgmagictrialgateclosed").unwrap();
        let plan = cast::compile_cast(
            test_args::<cast::CastArgs>(serde_json::json!({
                "spell": "Charge water orb",
                "target": {"loc": "lgmagictrialgateclosed"},
                "radius": 8,
                "source": "charge_orb.rs2:17"
            })),
            cx,
        )
        .unwrap();
        let mut pack = rune_rows(&spell, 0);
        pack.push(held(
            resolve_obj(cx, "stafforb").unwrap(),
            "Unpowered orb",
            27,
            1,
            None,
        ));
        let mut snapshot = account(spell.level, pack, None, spell.component_id);
        snapshot.seed_locs(vec![loc(gate, "Ancient Gate", "Open")]);
        for (world, reason) in [
            (Truth::False, "a members spell on a free world"),
            (
                Truth::Unknown,
                "the world type is not known, so a members check cannot pass",
            ),
        ] {
            let mut ledger = None;
            assert_eq!(
                failure(poll_world(&plan, &snapshot, world, &mut ledger)),
                format!("cast Charge water orb: {reason}")
            );
            assert!(sent(&ledger).is_empty());
        }
    });
}

/// The Hudon's-island lake of `chooser_tests`: an island, and water that no
/// walking route crosses.
fn lake() -> api::snapshot::SceneView {
    let (base_x, base_z, size) = (2496, 3456, 64);
    let mut flags = vec![client::dash3d::CollisionFlag::WR_GRND; (size * size) as usize];
    for x in 2510..=2514 {
        for z in 3476..=3481 {
            flags[((x - base_x) * size + z - base_z) as usize] = 0;
        }
    }
    api::snapshot::SceneView {
        available: true,
        base_x,
        base_z,
        level: 0,
        width: size,
        height: size,
        collision_flags: flags,
    }
}

fn telegrab_snapshot(
    cx: &CompileContext<'_>,
    spell: &api::game_data::CastSpell<'_>,
    player: WorldTile,
    item_at: WorldTile,
) -> GameSnapshot {
    let mut snapshot = account(spell.level, rune_rows(spell, 0), None, spell.component_id);
    snapshot.seed_local_player(local_player(player));
    snapshot.seed_scene(lake());
    snapshot.seed_ground_items(vec![GroundItemView {
        def: def(resolve_obj(cx, "wool").unwrap(), "Wool"),
        tile: item_at,
        distance: (item_at.x - player.x)
            .abs()
            .max((item_at.z - player.z).abs()),
        ..ground()
    }]);
    snapshot
}

fn walks(ledger: &Option<Box<ledger::Ledger>>) -> Vec<(WorldTile, u16)> {
    ledger.as_ref().map_or_else(Vec::new, |ledger| {
        ledger
            .outbox
            .iter()
            .filter_map(|action| match &action.effect {
                HostEffect::Walk(request) => Some((request.target, request.radius)),
                _ => None,
            })
            .collect()
    })
}

fn telegrab_plan(cx: &CompileContext<'_>) -> Arc<dyn StepPlan> {
    cast::compile_cast(
        test_args::<cast::CastArgs>(serde_json::json!({
            "spell": "Telekinetic Grab",
            "target": {
                "ground": "wool",
                "tile": [2512, 3468, 0],
                "source": "unit fixture: wool across the water"
            },
            "source": "telegrab.rs2:1-2"
        })),
        cx,
    )
    .unwrap()
}

#[test]
fn telekinetic_grab_casts_from_ten_tiles_with_no_walking_route() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        // `telegrab.rs2:1-2` registers `[apobjt]`: the engine runs the cast from inside
        // ten tiles with line of sight (`PathingEntity.ts:422-435`, `Player.ts:1185-1186`).
        let spell = cx.selected.cast_spell("Telekinetic Grab").unwrap();
        assert_eq!(spell.aims, &[api::game_data::CastAim::GroundItem]);
        let plan = telegrab_plan(cx);
        let wool = resolve_obj(cx, "wool").unwrap();
        // The wool lies across water: ten tiles from the island, no route to a stand
        // beside it. The cast goes out at once, with no walk.
        let snapshot = telegrab_snapshot(cx, &spell, tile(2512, 3478), tile(2512, 3468));
        let mut ledger = None;
        assert!(poll_once(&plan, &snapshot, &mut ledger).is_pending());
        assert!(walks(&ledger).is_empty(), "{:?}", walks(&ledger));
        assert!(
            matches!(
                sent(&ledger).as_slice(),
                [InteractReq::UseWidgetOn {
                    component_id, kind, x: 2512, z: 3468, level: 0,
                    target_item_id: Some(id), target_item_slot: None, ..
                }] if *component_id == spell.component_id && kind == "obj" && *id == wool
            ),
            "{:?}",
            sent(&ledger)
        );
    });
}

#[test]
fn telekinetic_grab_out_of_range_walks_into_range_not_to_a_stand() {
    if !api::test_support::game_data_available() {
        return;
    }
    compile_context_test(|cx| {
        let spell = cx.selected.cast_spell("Telekinetic Grab").unwrap();
        let plan = telegrab_plan(cx);
        // Thirteen tiles from the wool: outside the approach range. The step walks to
        // an island tile within ten of it, never to the wool (no route reaches it).
        let snapshot = telegrab_snapshot(cx, &spell, tile(2512, 3481), tile(2512, 3468));
        let mut ledger = None;
        assert!(poll_once(&plan, &snapshot, &mut ledger).is_pending());
        assert!(sent(&ledger).is_empty(), "{:?}", sent(&ledger));
        let walks = walks(&ledger);
        assert!(
            matches!(
                walks.as_slice(),
                [(target, 0)] if *target != tile(2512, 3468)
                    && (target.z - 3468).abs() <= 10
                    && (2510..=2514).contains(&target.x)
                    && (3476..=3481).contains(&target.z)
            ),
            "{walks:?}"
        );
    });
}

/// Per-bot size tripwires for the cast state (operator 2026-10-15: a ceiling is a
/// tripwire, not physics). `UseOnRun` is the run state of every `use_on` and
/// targeted `cast` step; `UseOnPlan` and `CastSource` are compiled once per Path
/// and shared by every bot that runs it.
///
/// Measured on a 64-bit target: `UseOnPlan` 264 and `UseOnRun` 1376. The parent
/// (before the `cast` step) measured 256 and 1368: the spell adds one
/// `Option<Arc<CastSource>>` (8 bytes) to each. `UseOnRun` is per bot, so its
/// ceiling is the measured size plus the default 64 B of headroom (AGENTS.md,
/// "Default headroom"): 1376 + 64 = 1440. `UseOnPlan` and `CastSource` are
/// shared per Path and keep their measured sizes. A larger value is a conscious
/// choice: raise the ceiling in the same diff and say why.
#[test]
fn cast_state_stays_inside_its_size_tripwires() {
    use std::mem::size_of;
    assert!(size_of::<crate::cast::CastSource>() <= 96);
    assert!(size_of::<UseOnPlan>() <= 264);
    assert!(size_of::<UseOnRun>() <= 1440);
}
