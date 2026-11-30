use api::selected::Truth;
use script::interact::InteractReq;
use script::native::snapshot_source::{
    ItemRowInput, ReachViewInput, SnapshotInput, StatInput, TileInput,
};
use script_js::{LoadIsolate, LoadShape};

#[path = "common/local_api_asset.rs"]
mod local_api_asset;
#[path = "common/local_game_data.rs"]
mod local_game_data;

fn post_snapshot_input(iso: &LoadIsolate, input: &SnapshotInput<'_>) {
    iso.post_snapshot(script_js::wire::encode_snapshot(input));
}

fn base_snapshot<'a>() -> SnapshotInput<'a> {
    SnapshotInput {
        tick: 1,
        here: Some(TileInput {
            x: 3222,
            z: 3222,
            level: 0,
        }),
        ingame: true,
        inv: &[],
        inv_size: 28,
        stats: &[],
        booths: &[],
        banks: &[],
        bank: &[],
        bank_side: &[],
        bank_open: false,
        bank_loaded: false,
        bank_generation: 0,
        count_dialog_open: false,
        withdraw_x_result_seq: 0,
        withdraw_x_result: false,
        bank_op_result_seq: 0,
        bank_op_result: false,
        hold: false,
        ours: false,
        npcs: &[],
        locs: &[],
        players: &[],
        ground: &[],
        equipment: &[],
        chat_open: false,
        chat_continue: false,
        chat_text: None,
        chat_options: &[],
        side_tab: 0,
        varps: &[],
        combat_styles: &[],
        run_energy: 0,
        run_enabled: false,
        retaliate_enabled: false,
        my_name: Some("bot"),
        in_combat: false,
        animating: false,
        main_modal_id: -1,
        chat_modal_id: -1,
        make_products: &[],
        side_tab_ifaces: &[],
        spell_buttons: &[],
        chat_lines: &[],
        nearest_booth: None,
        bank_note_on: -1,
        bank_note_off: -1,
        scene_state: 2,
        weight: 0,
        combat_level: 0,
        camera_yaw: 0,
        camera_pitch: 0,
        teleports_enabled: false,
        self_slot: 0,
        trade_offer_open: false,
        trade_confirm_open: false,
        trade_partner: None,
        trade_mine: &[],
        trade_theirs: &[],
        trade_side: &[],
        trade_accept_id: -1,
        trade_decline_id: -1,
        shop_open: false,
        shop_stock: &[],
        reach: ReachViewInput::UNAVAILABLE,
        attacked_by_player: false,
        self_target_kind: 0,
        self_target_index: -1,
        widgets: &[],
        user_move_intent_seq: 0,
        walk_outcome_cancel_reason: Default::default(),
    }
}

fn tick(iso: &LoadIsolate, n: u64) {
    iso.on_game_tick(n);
    let _ = iso.probe("true");
}

fn data() -> std::sync::Arc<api::game_data::SelectedGameData> {
    api::game_data::for_revision(client::io::ClientRevision::R274)
        .expect("load revision 274 teleport data")
}

fn data_289() -> std::sync::Arc<api::game_data::SelectedGameData> {
    api::game_data::for_revision(client::io::ClientRevision::R289)
        .expect("load revision 289 teleport data")
}

fn spawn(src: &str) -> LoadIsolate {
    LoadIsolate::spawn_with_game_data(src.to_string(), LoadShape::CompatClass, vec![], data())
        .expect("spawn teleport test isolate")
}

fn if_button(id: i32) -> InteractReq {
    InteractReq::IfButton { component_id: id }
}

fn rune(name: &'static str, count: i32, id: i32) -> ItemRowInput<'static> {
    ItemRowInput {
        name: Some(name),
        count,
        id,
        ops: &[],
        noted: false,
        cert: -1,
        component_id: -1,
        slot: 0,
    }
}

fn magic(xp: i32, level: i32) -> StatInput<'static> {
    StatInput {
        index: 6,
        name: "magic",
        xp,
        base: level,
        effective: level,
    }
}

const TELEPORT: &str = r#"
import { Game } from '../../api/game/Game.js';
import { Inventory } from '../../api/inventory/Inventory.js';
import { Skills } from '../../api/skills/Skills.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__ok = null;
        try {
            globalThis.__ok = await Game.teleport(globalThis.__name || 'Varrock');
        } catch (e) {
            globalThis.__ok = String(e.message || e);
        }
        globalThis.__xp = Skills.xp('magic');
        globalThis.__tile = Game.tile();
        globalThis.__law = Inventory.count('Law rune');
        globalThis.__air = Inventory.count('Air rune');
        globalThis.__fire = Inventory.count('Fire rune');
    }
}
"#;

#[test]
fn missing_controls_throw_and_do_not_send() {
    let iso = LoadIsolate::spawn(TELEPORT.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut snap = base_snapshot();
    let stats = [magic(100, 50)];
    snap.stats = &stats;
    post_snapshot_input(&iso, &snap);
    tick(&iso, 1);
    let probe = iso.probe("__ok").unwrap();
    assert!(
        probe.as_str().unwrap_or("").contains("not impl"),
        "missing teleport facts must throw, got {probe:?}"
    );
    assert!(iso.drain_interacts().is_empty());
    iso.join();
}

#[test]
fn unknown_and_target_names_return_false_without_a_click() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let iso = spawn(TELEPORT);
    let mut snap = base_snapshot();
    let stats = [magic(1000, 50)];
    snap.stats = &stats;
    post_snapshot_input(&iso, &snap);
    let _ = iso.probe("globalThis.__name = 'Wind Strike'");
    tick(&iso, 1);
    assert_eq!(iso.probe("__ok").unwrap(), false);
    assert!(iso.drain_interacts().is_empty());

    let _ = iso.probe("globalThis.__name = 'Nowhere'");
    snap.tick = 2;
    post_snapshot_input(&iso, &snap);
    tick(&iso, 2);
    assert_eq!(iso.probe("__ok").unwrap(), false);
    assert!(iso.drain_interacts().is_empty());
    iso.join();
}

#[test]
fn low_magic_level_refuses_without_pressing() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let iso = spawn(TELEPORT);
    let mut snap = base_snapshot();
    let stats = [magic(100, 10)];
    snap.stats = &stats;
    post_snapshot_input(&iso, &snap);
    tick(&iso, 1);
    assert_eq!(iso.probe("__ok").unwrap(), false);
    assert!(iso.drain_interacts().is_empty());
    iso.join();
}

#[test]
fn missing_runes_refuse_without_pressing() {
    // Main's ruling: a requirement the shared spell core proves unmet answers
    // false at once, with no click for the server to refuse. The pack is posted
    // (it holds fire and air runes) and holds no law rune.
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let iso = spawn(TELEPORT);
    let inv = [rune("Air rune", 30, 556), rune("Fire rune", 10, 554)];
    let stats = [magic(1000, 50)];
    let mut snap = base_snapshot();
    snap.inv = &inv;
    snap.stats = &stats;
    post_snapshot_input(&iso, &snap);
    tick(&iso, 1);
    assert_eq!(iso.probe("__ok").unwrap(), false);
    assert!(iso.drain_interacts().is_empty());
    iso.join();
}

#[test]
fn a_wielded_staff_pays_its_rune_so_the_button_is_pressed() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let data = data();
    let air = data
        .teleport("Varrock")
        .unwrap()
        .runes
        .iter()
        .find(|rune| rune.alias == "airrune")
        .unwrap()
        .id;
    // A free staff that supplies air runes, wielded in the right-hand slot.
    let staff = data
        .staves()
        .iter()
        .find(|staff| {
            staff.runes.iter().any(|rune| rune.id == air)
                && data.item_by_id(staff.id).is_some_and(|item| !item.members)
        })
        .unwrap();
    let iso = spawn(TELEPORT);
    // No air runes in the pack: only the staff can pay them.
    let inv = [rune("Law rune", 10, 563), rune("Fire rune", 10, 554)];
    let worn = [ItemRowInput {
        name: Some(&staff.name),
        count: 1,
        id: staff.id,
        ops: &[],
        noted: false,
        cert: -1,
        component_id: -1,
        slot: 3,
    }];
    let stats = [magic(1000, 50)];
    let mut snap = base_snapshot();
    snap.inv = &inv;
    snap.equipment = &worn;
    snap.stats = &stats;
    post_snapshot_input(&iso, &snap);
    tick(&iso, 1);
    assert_eq!(iso.drain_interacts(), vec![if_button(1164)]);
    iso.join();
}

const CAST_ON_ITEM: &str = r#"
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__ok = await Game.castOnItem('Superheat Item', { name: 'Copper ore' });
    }
}
"#;

const CAST_ON_MEMBERS_SPELL: &str = r#"
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__ok = await Game.castOnItem('Enchant Lvl-5 Jewelry', { name: 'Copper ore' });
    }
}
"#;

/// Post the pack and the magic tab's row for `label` on `iso`.
fn post_spell_row(
    iso: &LoadIsolate,
    label: &str,
    runes: &[ItemRowInput<'_>],
    magic_level: i32,
    component: i32,
) {
    post_spell_row_wielding(iso, label, runes, magic_level, component, &[]);
}

/// [`post_spell_row`] with `worn` posted as the worn items.
fn post_spell_row_wielding(
    iso: &LoadIsolate,
    label: &str,
    runes: &[ItemRowInput<'_>],
    magic_level: i32,
    component: i32,
    worn: &[ItemRowInput<'_>],
) {
    let mut inv = vec![ItemRowInput::nc(Some("Copper ore"), 1)];
    inv.extend_from_slice(runes);
    let spells = [script::native::snapshot_source::CombatStyleInput {
        mode: 0,
        label,
        component_id: component,
    }];
    let stats = [magic(1000, magic_level)];
    let mut snap = base_snapshot();
    snap.inv = &inv;
    snap.spell_buttons = &spells;
    snap.stats = &stats;
    snap.equipment = worn;
    post_snapshot_input(iso, &snap);
    tick(iso, 1);
}

#[test]
fn cast_on_item_answers_false_at_once_when_the_core_proves_a_requirement_unmet() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let data = data();
    let spell = data.cast_spell("Superheat Item").unwrap();
    let paid: Vec<ItemRowInput<'_>> = spell
        .runes
        .iter()
        .map(|row| rune_row(&row.name, row.count, row.id))
        .collect();
    // Runes and level met: the cast is queued, as before.
    let iso = spawn(CAST_ON_ITEM);
    post_spell_row(
        &iso,
        "Superheat Item",
        &paid,
        spell.level,
        spell.component_id,
    );
    assert_eq!(iso.probe("__ok").unwrap(), true);
    assert!(
        matches!(
            iso.drain_interacts().as_slice(),
            [InteractReq::UseWidgetOn { component_id, kind, target_item_id: None, .. }]
                if *component_id == spell.component_id && kind == "held"
        ),
        "the posted-name cast keeps its name match"
    );
    iso.join();
    // One rune short: false, nothing queued.
    let short: Vec<ItemRowInput<'_>> = spell
        .runes
        .iter()
        .map(|row| rune_row(&row.name, row.count - 1, row.id))
        .collect();
    let iso = spawn(CAST_ON_ITEM);
    post_spell_row(
        &iso,
        "Superheat Item",
        &short,
        spell.level,
        spell.component_id,
    );
    assert_eq!(iso.probe("__ok").unwrap(), false);
    assert!(iso.drain_interacts().is_empty());
    iso.join();
    // One level short: false, nothing queued.
    let iso = spawn(CAST_ON_ITEM);
    post_spell_row(
        &iso,
        "Superheat Item",
        &paid,
        spell.level - 1,
        spell.component_id,
    );
    assert_eq!(iso.probe("__ok").unwrap(), false);
    assert!(iso.drain_interacts().is_empty());
    iso.join();
}

/// The members spell `Enchant Lvl-5 Jewelry` on a world of each type: the world type
/// is the slot's bound profile fact (`IsolateCmd::WorldMembers`), the one the
/// native cast step reads.
#[test]
fn a_members_spell_follows_the_worlds_membership_in_compat() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let data = data();
    let spell = data.cast_spell("Enchant Lvl-5 Jewelry").unwrap();
    assert!(spell.members, "the fixture needs a members spell");
    let paid: Vec<ItemRowInput<'_>> = spell
        .runes
        .iter()
        .map(|row| rune_row(&row.name, row.count, row.id))
        .collect();
    let short: Vec<ItemRowInput<'_>> = spell
        .runes
        .iter()
        .map(|row| rune_row(&row.name, row.count - 1, row.id))
        .collect();
    let cast = |world: Truth, runes: &[ItemRowInput<'_>], level: i32| {
        let iso = spawn(CAST_ON_MEMBERS_SPELL);
        iso.post_world_members(world);
        post_spell_row(
            &iso,
            "Enchant Lvl-5 Jewelry",
            runes,
            level,
            spell.component_id,
        );
        let ok = iso.probe("__ok").unwrap();
        let queued = iso.drain_interacts().len();
        iso.join();
        (ok, queued)
    };
    let yes = serde_json::Value::Bool(true);
    let no = serde_json::Value::Bool(false);
    // A known free world refuses a members spell with nothing else wrong.
    assert_eq!(cast(Truth::False, &paid, spell.level), (no.clone(), 0));
    // A known members world applies the full check.
    assert_eq!(cast(Truth::True, &paid, spell.level), (yes.clone(), 1));
    assert_eq!(cast(Truth::True, &short, spell.level), (no.clone(), 0));
    // An unknown world refuses on a proved unmet requirement (a short rune, a
    // low level) and not on its own.
    assert_eq!(cast(Truth::Unknown, &short, spell.level), (no.clone(), 0));
    assert_eq!(cast(Truth::Unknown, &paid, spell.level - 1), (no, 0));
    assert_eq!(cast(Truth::Unknown, &paid, spell.level), (yes, 1));
}

/// A members staff in the right hand on a world of unknown type may pay a rune,
/// so a missing rune it could pay is not proof: compat dispatches. A rune the
/// staff cannot pay is proof: compat refuses.
#[test]
fn a_members_staff_on_an_unknown_world_does_not_refuse_a_cast_in_compat() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let data = data();
    let spell = data.cast_spell("Enchant Lvl-5 Jewelry").unwrap();
    let supplied_by = |staff: &api::game_data::StaffFact, rune: i32| {
        staff.runes.iter().any(|provided| provided.id == rune)
    };
    // A members staff that pays some, and not all, of the spell's runes.
    let staff = data
        .staves()
        .iter()
        .find(|staff| {
            data.item_by_id(staff.id).is_some_and(|item| item.members)
                && spell.runes.iter().any(|row| supplied_by(staff, row.id))
                && spell.runes.iter().any(|row| !supplied_by(staff, row.id))
        })
        .expect("the fixture needs a members staff that pays part of the spell");
    let worn = [ItemRowInput {
        name: Some(&staff.name),
        count: 1,
        id: staff.id,
        ops: &[],
        noted: false,
        cert: -1,
        component_id: -1,
        slot: 3,
    }];
    let unpaid_id = spell
        .runes
        .iter()
        .find(|row| !supplied_by(staff, row.id))
        .map(|row| row.id)
        .unwrap();
    // The pack holds every rune the staff cannot pay and none it can, except
    // for the rune `without` names.
    let pack = |without: Option<i32>| -> Vec<ItemRowInput<'_>> {
        spell
            .runes
            .iter()
            .filter(|row| !supplied_by(staff, row.id) && Some(row.id) != without)
            .map(|row| rune_row(&row.name, row.count, row.id))
            .collect()
    };
    let cast = |world: Truth, runes: &[ItemRowInput<'_>]| {
        let iso = spawn(CAST_ON_MEMBERS_SPELL);
        iso.post_world_members(world);
        post_spell_row_wielding(
            &iso,
            "Enchant Lvl-5 Jewelry",
            runes,
            spell.level,
            spell.component_id,
            &worn,
        );
        let ok = iso.probe("__ok").unwrap();
        let queued = iso.drain_interacts().len();
        iso.join();
        (ok, queued)
    };
    let yes = serde_json::Value::Bool(true);
    let no = serde_json::Value::Bool(false);
    // The runes are met only when the staff counts: an unknown world dispatches,
    // as a known members world does. A known free world refuses the members spell.
    assert_eq!(cast(Truth::Unknown, &pack(None)), (yes.clone(), 1));
    assert_eq!(cast(Truth::True, &pack(None)), (yes, 1));
    assert_eq!(cast(Truth::False, &pack(None)), (no.clone(), 0));
    // A rune the staff cannot pay is short: refused even when the staff counts.
    assert_eq!(cast(Truth::Unknown, &pack(Some(unpaid_id))), (no, 0));
}

fn rune_row<'a>(name: &'a str, count: i32, id: i32) -> ItemRowInput<'a> {
    ItemRowInput {
        name: Some(name),
        count,
        id,
        ops: &[],
        noted: false,
        cert: -1,
        component_id: -1,
        slot: 0,
    }
}

#[test]
fn queued_button_is_not_arrival_until_xp_and_tile() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let iso = spawn(TELEPORT);
    let start_inv = [
        rune("Law rune", 10, 563),
        rune("Air rune", 30, 556),
        rune("Fire rune", 10, 554),
    ];
    let start_stats = [magic(1000, 50)];
    let mut snap = base_snapshot();
    snap.inv = &start_inv;
    snap.stats = &start_stats;
    post_snapshot_input(&iso, &snap);
    tick(&iso, 1);
    assert_eq!(
        iso.drain_interacts(),
        vec![if_button(1164)],
        "queued Varrock button is not arrival"
    );
    assert_eq!(iso.probe("__ok").unwrap(), serde_json::Value::Null);

    let landed_inv = [
        rune("Law rune", 9, 563),
        rune("Air rune", 27, 556),
        rune("Fire rune", 9, 554),
    ];
    let landed_stats = [magic(1350, 50)];
    snap.tick = 2;
    snap.here = Some(TileInput {
        x: 3213,
        z: 3424,
        level: 0,
    });
    snap.inv = &landed_inv;
    snap.stats = &landed_stats;
    post_snapshot_input(&iso, &snap);
    tick(&iso, 2);
    assert_eq!(iso.probe("__ok").unwrap(), true);
    assert_eq!(iso.probe("__xp").unwrap(), 1350);
    assert_eq!(iso.probe("__law").unwrap(), 9);
    assert_eq!(iso.probe("__air").unwrap(), 27);
    assert_eq!(iso.probe("__fire").unwrap(), 9);
    let tile = iso.probe("__tile").unwrap();
    assert_eq!(tile["x"], 3213);
    assert_eq!(tile["z"], 3424);
    assert!(iso.drain_interacts().is_empty());
    iso.join();
}

#[test]
fn falador_uses_selected_cache_button_on_both_revisions() {
    let src = r#"
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    async loop() {
        globalThis.__ok = await Game.teleport('Falador');
    }
}
"#;
    if !crate::local_game_data::local_game_data_available(274)
        || !crate::local_game_data::local_game_data_available(289)
    {
        return;
    }
    for selected in [data(), data_289()] {
        let iso = LoadIsolate::spawn_with_game_data(
            src.to_string(),
            LoadShape::CompatClass,
            vec![],
            selected.clone(),
        )
        .unwrap();
        let stats = [magic(2000, 50)];
        // The pack pays Falador's runes: a cast the shared core proves unmet answers
        // false before any click.
        let falador = selected.teleport("Falador").unwrap();
        let packed: Vec<ItemRowInput<'_>> = falador
            .runes
            .iter()
            .map(|row| rune_row(&row.name, row.count, row.id))
            .collect();
        let mut snap = base_snapshot();
        snap.inv = &packed;
        snap.stats = &stats;
        post_snapshot_input(&iso, &snap);
        tick(&iso, 1);
        assert_eq!(iso.drain_interacts(), vec![if_button(1170)]);
        let landed = [magic(2480, 50)];
        snap.tick = 2;
        snap.here = Some(TileInput {
            x: 2965,
            z: 3379,
            level: 0,
        });
        snap.stats = &landed;
        post_snapshot_input(&iso, &snap);
        tick(&iso, 2);
        assert_eq!(iso.probe("__ok").unwrap(), true);
        iso.join();
    }
}

#[test]
fn timeout_without_xp_and_tile_returns_false() {
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let iso = spawn(TELEPORT);
    let stats = [magic(1000, 50)];
    let inv = [
        rune("Law rune", 10, 563),
        rune("Air rune", 30, 556),
        rune("Fire rune", 10, 554),
    ];
    let mut snap = base_snapshot();
    snap.inv = &inv;
    snap.stats = &stats;
    post_snapshot_input(&iso, &snap);
    tick(&iso, 1);
    assert_eq!(iso.drain_interacts(), vec![if_button(1164)]);
    for n in 2..=16 {
        snap.tick = n;
        post_snapshot_input(&iso, &snap);
        tick(&iso, n);
    }
    assert_eq!(iso.probe("__ok").unwrap(), false);
    assert!(iso.drain_interacts().is_empty());
    iso.join();
}

#[test]
fn pause_and_hold_freeze_mid_teleport_without_late_click() {
    let src = r#"
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    async loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        globalThis.__ok = null;
        try {
            globalThis.__ok = await Game.teleport('Varrock');
        } catch (e) {
            globalThis.__ok = String(e.message || e);
        }
    }
}
"#;
    if !crate::local_game_data::local_game_data_available(274) {
        return;
    }
    let iso = spawn(src);
    let stats = [magic(1000, 50)];
    let inv = [
        rune("Law rune", 10, 563),
        rune("Air rune", 30, 556),
        rune("Fire rune", 10, 554),
    ];
    let mut snap = base_snapshot();
    snap.inv = &inv;
    snap.stats = &stats;
    post_snapshot_input(&iso, &snap);
    tick(&iso, 1);
    assert_eq!(iso.drain_interacts(), vec![if_button(1164)]);

    iso.pause();
    let landed = [magic(1350, 50)];
    snap.tick = 2;
    snap.here = Some(TileInput {
        x: 3213,
        z: 3424,
        level: 0,
    });
    snap.stats = &landed;
    post_snapshot_input(&iso, &snap);
    tick(&iso, 2);
    tick(&iso, 3);
    assert_eq!(
        iso.probe("__ok").unwrap(),
        serde_json::Value::Null,
        "Pause must not complete the parked teleport"
    );
    iso.resume();

    snap.hold = true;
    snap.tick = 4;
    post_snapshot_input(&iso, &snap);
    tick(&iso, 4);
    tick(&iso, 5);
    assert_eq!(
        iso.probe("__ok").unwrap(),
        serde_json::Value::Null,
        "Guardian hold must freeze the parked teleport wait"
    );
    iso.reset_session_work(None);
    snap.hold = false;
    snap.tick = 6;
    snap.here = Some(TileInput {
        x: 3222,
        z: 3222,
        level: 0,
    });
    snap.stats = &stats;
    post_snapshot_input(&iso, &snap);
    tick(&iso, 6);
    tick(&iso, 7);
    assert_eq!(iso.probe("__ok").unwrap(), false);
    assert!(
        iso.drain_interacts().is_empty(),
        "session abort must not click again"
    );
    iso.join();
}

// The declared `Game.teleport` is `async`: a refused name (with teleport
// facts) and a missing fact (without) both come back as a Promise, never
// a bare boolean or a sync throw.
#[test]
fn every_branch_returns_a_promise() {
    let src = r#"
import { Game } from '../../api/game/Game.js';
export default class T extends LoopingBot {
    loop() {
        if (globalThis.__did) return;
        globalThis.__did = true;
        const shape = (name) => {
            try {
                const r = Game.teleport(name);
                if (r && typeof r.then === 'function') {
                    r.catch(() => {});
                    return 'promise';
                }
                return typeof r;
            } catch (e) {
                return 'threw';
            }
        };
        globalThis.__shapes = [shape('Nowhere'), shape('Varrock')];
    }
}
"#;
    let factless = LoadIsolate::spawn(src.to_string(), LoadShape::CompatClass, vec![]).unwrap();
    let mut isolates = vec![factless];
    if crate::local_game_data::local_game_data_available(274) {
        isolates.push(spawn(src));
    }
    for iso in isolates {
        let mut snap = base_snapshot();
        let stats = [magic(100, 50)];
        snap.stats = &stats;
        post_snapshot_input(&iso, &snap);
        tick(&iso, 1);
        assert_eq!(
            iso.probe("__shapes").unwrap(),
            serde_json::json!(["promise", "promise"]),
            "every branch returns a Promise"
        );
        iso.join();
    }
}
