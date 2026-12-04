//! `api/bank/BankTeleport.ts` through a real compat isolate on the revision 289 content: the spec
//! and supply rows against upstream's `SPELL_TELEPORTS`, `Off` doing nothing, `unlocked` from the
//! posted Magic stat and quest tab, the cast machine's press, logs and settle, and `depart`
//! refusing the route the host router cannot take.
//!
//! The adopted live case runs with `bankTeleport: 'Off'` and never reaches a spell.

use api::game_data::SelectedGameData;
use client::io::ClientRevision;
use script::interact::InteractReq;
use script::native::snapshot_source::{
    ItemRowInput, NativeFactsInput, QuestStatusInput, SnapshotInput, StatInput, TileInput,
};
use script_js::{LoadIsolate, LoadShape};
use serde_json::{json, Value};
use std::sync::Arc;

pub mod common;
use common::{ingame_snapshot, FRESH_STATS};

const LUMBRIDGE: TileInput = TileInput {
    x: 3222,
    z: 3218,
    level: 0,
};
const VARROCK: TileInput = TileInput {
    x: 3213,
    z: 3424,
    level: 0,
};

fn data() -> Arc<SelectedGameData> {
    api::game_data::for_revision(ClientRevision::R289).expect("selected game data")
}

/// A card whose `loop()` runs `body` once, with the module's exports and a `__logs` list.
fn card(body: &str) -> String {
    format!(
        r#"
import {{ BankTeleport, BANK_TELEPORT_OPTIONS, bankTeleportSpec, bankTeleportSupplies }} from '../../api/bank/BankTeleport.js';
export default class T extends LoopingBot {{
    async loop() {{
        if (globalThis.__started) return;
        globalThis.__started = true;
        globalThis.__logs = [];
        {body}
    }}
}}
"#
    )
}

fn spawn(body: &str) -> LoadIsolate {
    LoadIsolate::spawn_with_game_data(card(body), LoadShape::CompatClass, vec![], data())
        .expect("the card links against BankTeleport.js")
}

/// The stat rows of a fresh account with Magic at `level` and `xp`.
fn stats(level: i32, xp: i32) -> Vec<StatInput<'static>> {
    FRESH_STATS
        .iter()
        .map(|stat| {
            if stat.name == "magic" {
                StatInput {
                    xp,
                    base: level,
                    effective: level,
                    ..*stat
                }
            } else {
                *stat
            }
        })
        .collect()
}

/// A rune's item id on the selected content; the cast machine's requirement check reads the pack
/// by id.
fn rune_id(name: &str) -> i32 {
    data()
        .teleports()
        .iter()
        .flat_map(|spell| &spell.runes)
        .find(|rune| rune.name == name)
        .map_or(1, |rune| rune.id)
}

fn rows(held: &[(&'static str, i32)]) -> Vec<ItemRowInput<'static>> {
    held.iter()
        .zip(0..)
        .map(|(&(name, count), slot)| ItemRowInput {
            name: Some(name),
            count,
            id: rune_id(name),
            ops: &[],
            noted: false,
            cert: 0,
            component_id: 3214,
            slot,
        })
        .collect()
}

const VARROCK_RUNES: [(&str, i32); 3] = [("Fire rune", 1), ("Air rune", 3), ("Law rune", 1)];

/// Post one snapshot of the account at `here`.
fn post(
    iso: &LoadIsolate,
    tick: u64,
    here: TileInput,
    magic: (i32, i32),
    inv: &[(&'static str, i32)],
    bank: &[(&'static str, i32)],
    quests: &[QuestStatusInput<'_>],
) {
    let stats = stats(magic.0, magic.1);
    let (inv, bank) = (rows(inv), rows(bank));
    let snap = SnapshotInput {
        tick,
        here: Some(here),
        stats: &stats,
        inv: &inv,
        bank: &bank,
        ..ingame_snapshot()
    };
    let native = NativeFactsInput {
        quest_statuses: Some(quests),
        ..NativeFactsInput::default()
    };
    iso.post_snapshot(script_js::wire::encode_snapshot_with_native(&snap, native));
}

fn probe(iso: &LoadIsolate, expression: &str) -> Value {
    iso.probe(expression).expect("probe")
}

/// `SPELL_TELEPORTS` of `teleportCatalog.ts:50-137`, as `JSON.stringify` shows each row, minus
/// the free-text `notes` three of them carry.
fn upstream_specs() -> Value {
    let item = |name: &str, count: i32| json!({ "name": name, "count": count, "consumed": true });
    let spell = |id: &str, to: Value, requires: Value| {
        let mut label = id.to_owned();
        label[..1].make_ascii_uppercase();
        json!({
            "teleportId": id,
            "family": "spell",
            "label": format!("{label} teleport"),
            "to": to,
            "requires": requires,
            "origin": { "maxWildernessLevel": 20 },
            "source": format!("magic_spell_teleport_{id}"),
        })
    };
    let magic = |level: i32| json!([{ "name": "magic", "level": level }]);
    json!([
        spell(
            "varrock",
            json!({ "x": 3213, "z": 3424, "level": 0 }),
            json!({ "skills": magic(25), "items": [item("Fire rune", 1), item("Air rune", 3), item("Law rune", 1)] }),
        ),
        spell(
            "lumbridge",
            json!({ "x": 3221, "z": 3218, "level": 0 }),
            json!({ "skills": magic(31), "items": [item("Earth rune", 1), item("Air rune", 3), item("Law rune", 1)] }),
        ),
        spell(
            "falador",
            json!({ "x": 2965, "z": 3378, "level": 0 }),
            json!({ "skills": magic(37), "items": [item("Water rune", 1), item("Air rune", 3), item("Law rune", 1)] }),
        ),
        spell(
            "camelot",
            json!({ "x": 2757, "z": 3478, "level": 0 }),
            json!({ "members": true, "skills": magic(45), "items": [item("Air rune", 5), item("Law rune", 1)] }),
        ),
        spell(
            "ardougne",
            json!({ "x": 2661, "z": 3301, "level": 0 }),
            json!({
                "members": true,
                "skills": magic(51),
                "items": [item("Water rune", 2), item("Law rune", 2)],
                "quests": [{ "quest": "Plague City", "minStatus": "complete" }],
            }),
        ),
        spell(
            "watchtower",
            json!({ "x": 2933, "z": 4713, "level": 2 }),
            json!({
                "members": true,
                "skills": magic(58),
                "items": [item("Earth rune", 2), item("Law rune", 2)],
                "quests": [{ "quest": "Watch Tower", "minStatus": "complete" }],
            }),
        ),
        spell(
            "trollheim",
            json!({ "x": 2890, "z": 3679, "level": 0 }),
            json!({
                "members": true,
                "skills": magic(61),
                "items": [item("Fire rune", 2), item("Law rune", 2)],
                "quests": [{ "quest": "Eadgar's Ruse", "minStatus": "complete" }],
            }),
        ),
    ])
}

#[test]
fn the_spec_and_supply_rows_equal_upstreams_spellbook_teleports() {
    if !api::test_support::game_data_available() {
        return;
    }
    let iso = spawn(
        r#"
        const names = ['Varrock', 'lumbridge', 'FALADOR', 'Camelot', 'Ardougne', 'Watchtower', 'Trollheim'];
        globalThis.__out = JSON.stringify({
            options: BANK_TELEPORT_OPTIONS,
            specs: names.map((name) => bankTeleportSpec(name)),
            supplies: names.map((name) => bankTeleportSupplies(name)),
            off: [bankTeleportSpec('Off') === undefined, bankTeleportSupplies('Off'), bankTeleportSupplies('nowhere')],
        });
        "#,
    );
    iso.on_game_tick(1);
    let out: Value = serde_json::from_str(probe(&iso, "globalThis.__out").as_str().expect("text"))
        .expect("json");
    iso.join();

    assert_eq!(
        out["options"],
        json!(["Off", "Varrock", "Falador", "Camelot", "Ardougne"])
    );
    assert_eq!(out["specs"], upstream_specs());
    let supplies: Vec<Value> = upstream_specs()
        .as_array()
        .expect("rows")
        .iter()
        .map(|spec| {
            let items = spec["requires"]["items"].as_array().expect("items");
            Value::Array(
                items
                    .iter()
                    .map(|item| json!({ "item": item["name"], "count": item["count"] }))
                    .collect(),
            )
        })
        .collect();
    assert_eq!(out["supplies"], Value::Array(supplies));
    assert_eq!(out["off"], json!([true, [], []]));
}

#[test]
fn a_bad_name_throws_as_the_frozen_module_does_and_unknown_members_are_not_implemented() {
    if !api::test_support::game_data_available() {
        return;
    }
    let iso = spawn(
        r#"
        const caught = (f) => { try { f(); return 'returned'; } catch (e) { return String(e.message); } };
        globalThis.__out = JSON.stringify([
            caught(() => bankTeleportSpec(undefined)),
            caught(() => bankTeleportSupplies(null)),
            caught(() => BankTeleport.unlocked(7)),
            caught(() => BankTeleport.nothing),
        ]);
        "#,
    );
    iso.on_game_tick(1);
    let out: Value = serde_json::from_str(probe(&iso, "globalThis.__out").as_str().expect("text"))
        .expect("json");
    iso.join();
    let [spec, supplies, unlocked, member] = out.as_array().expect("four").as_slice() else {
        panic!("four results, got {out}");
    };
    assert_eq!(
        spec,
        "Cannot read properties of undefined (reading 'toLowerCase')"
    );
    assert_eq!(
        supplies,
        "Cannot read properties of null (reading 'toLowerCase')"
    );
    assert!(unlocked.as_str().expect("text").contains("toLowerCase"));
    assert!(member
        .as_str()
        .expect("text")
        .contains("BankTeleport.nothing"));
}

#[test]
fn off_stocks_and_casts_nothing() {
    if !api::test_support::game_data_available() {
        return;
    }
    let iso = spawn(
        r#"
        globalThis.__out = JSON.stringify([
            await BankTeleport.cast('Off', (message) => __logs.push(message)),
            await BankTeleport.stock('Off'),
            BankTeleport.unlocked('Off'),
            __logs,
        ]);
        "#,
    );
    post(&iso, 1, LUMBRIDGE, (99, 0), &VARROCK_RUNES, &[], &[]);
    iso.on_game_tick(1);
    assert_eq!(
        probe(&iso, "globalThis.__out"),
        json!("[false,null,false,[]]")
    );
    assert!(iso.drain_interacts().is_empty());
    iso.join();
}

#[test]
fn unlocked_reads_the_posted_magic_stat_and_quest_tab() {
    if !api::test_support::game_data_available() {
        return;
    }
    let iso = spawn(
        r#"
        globalThis.__out = JSON.stringify(['Varrock', 'Falador', 'Camelot', 'Ardougne', 'Watchtower'].map((name) => BankTeleport.unlocked(name)));
        "#,
    );
    let quests = [
        QuestStatusInput {
            name: "Plague City",
            status: "complete",
            component_id: None,
        },
        QuestStatusInput {
            name: "Watch Tower",
            status: "started",
            component_id: None,
        },
    ];
    // Magic 55: Varrock, Falador, Camelot and Ardougne (quest done) open; Watchtower needs 58.
    post(&iso, 1, LUMBRIDGE, (55, 0), &[], &[], &quests);
    iso.on_game_tick(1);
    assert_eq!(
        probe(&iso, "globalThis.__out"),
        json!("[true,true,true,true,false]")
    );
    iso.join();
}

#[test]
fn a_cast_presses_the_button_logs_and_settles_two_ticks_after_the_landing() {
    if !api::test_support::game_data_available() {
        return;
    }
    let iso = spawn(
        r#"
        globalThis.__result = await BankTeleport.cast('Varrock', (message) => __logs.push(message));
        "#,
    );
    post(&iso, 1, LUMBRIDGE, (50, 100), &VARROCK_RUNES, &[], &[]);
    iso.on_game_tick(1);
    assert_eq!(
        probe(&iso, "globalThis.__logs"),
        json!(["casting Varrock teleport…"])
    );
    let sent = iso.drain_interacts();
    assert!(
        matches!(
            sent.as_slice(),
            [InteractReq::IfButton { component_id: 1164 }]
        ),
        "the Varrock teleport button is pressed once: {sent:?}"
    );

    // Tick 2 lands with Magic XP; tick 3 sees the landing; the settle is two ticks after it.
    for tick in 2..=4 {
        post(&iso, tick, VARROCK, (50, 450), &VARROCK_RUNES, &[], &[]);
        iso.on_game_tick(tick);
        assert_eq!(
            probe(&iso, "globalThis.__logs.length"),
            1,
            "still settling at tick {tick}"
        );
        assert_eq!(probe(&iso, "globalThis.__result"), Value::Null);
    }
    post(&iso, 5, VARROCK, (50, 450), &VARROCK_RUNES, &[], &[]);
    iso.on_game_tick(5);
    assert_eq!(
        probe(&iso, "globalThis.__logs"),
        json!(["casting Varrock teleport…", "Varrock teleport ok"])
    );
    assert_eq!(probe(&iso, "globalThis.__result"), json!(true));
    iso.join();
}

#[test]
fn a_cast_that_never_lands_logs_the_failure_and_falls_back_to_walking() {
    if !api::test_support::game_data_available() {
        return;
    }
    let iso = spawn(
        r#"
        globalThis.__result = await BankTeleport.cast('Varrock', (message) => __logs.push(message));
        "#,
    );
    for tick in 1..=20 {
        post(&iso, tick, LUMBRIDGE, (50, 100), &VARROCK_RUNES, &[], &[]);
        iso.on_game_tick(tick);
        if probe(&iso, "globalThis.__result") != Value::Null {
            break;
        }
    }
    assert_eq!(probe(&iso, "globalThis.__result"), json!(false));
    assert_eq!(
        probe(&iso, "globalThis.__logs"),
        json!([
            "casting Varrock teleport…",
            "Varrock teleport cast failed",
            "Varrock teleport unavailable; walking to the bank"
        ])
    );
    iso.join();
}

#[test]
fn a_cast_short_of_runes_does_not_press_anything() {
    if !api::test_support::game_data_available() {
        return;
    }
    let iso = spawn(
        r#"
        globalThis.__result = await BankTeleport.cast('Varrock', (message) => __logs.push(message));
        "#,
    );
    post(
        &iso,
        1,
        LUMBRIDGE,
        (50, 100),
        &[("Fire rune", 1), ("Air rune", 2), ("Law rune", 1)],
        &VARROCK_RUNES,
        &[],
    );
    iso.on_game_tick(1);
    assert_eq!(probe(&iso, "globalThis.__result"), json!(false));
    assert_eq!(probe(&iso, "globalThis.__logs"), json!([]));
    assert!(iso.drain_interacts().is_empty());
    iso.join();
}

#[test]
fn depart_refuses_the_route_it_cannot_take_instead_of_walking() {
    if !api::test_support::game_data_available() {
        return;
    }
    let iso = spawn(
        r#"
        try {
            globalThis.__out = ['returned', await BankTeleport.depart({ x: 2965, z: 3378, level: 0 }, [{ item: 'Law rune', count: 5 }], [], (message) => __logs.push(message))];
        } catch (e) {
            globalThis.__out = ['threw', String(e.message)];
        }
        "#,
    );
    // The bank holds the runes of a Varrock cast; Falador is far from Lumbridge.
    let bank = [
        ("Law rune", 10),
        ("Air rune", 100),
        ("Fire rune", 10),
        ("Water rune", 10),
        ("Earth rune", 10),
    ];
    post(&iso, 1, LUMBRIDGE, (99, 0), &[], &bank, &[]);
    iso.on_game_tick(1);
    assert_eq!(
        probe(&iso, "globalThis.__out"),
        json!([
            "threw",
            "not impl: BankTeleport.depart: policy.allowTeleportIds: the host router has no teleport id filter"
        ])
    );
    assert!(iso.drain_interacts().is_empty());
    iso.join();
}
