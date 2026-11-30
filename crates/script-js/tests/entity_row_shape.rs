//! Cold native entity rows must be born with fast properties.
//!
//! This is a `harness = false` executable so `--allow-natives-syntax` can be
//! set before any V8 platform exists. It posts rows through the public
//! snapshot encoder and reads them back without running a JavaScript entity
//! query, i.e. without the old spread's accidental transition warming.

use script_js::{LoadIsolate, LoadShape};
use {
    script::native::snapshot_source::{
        GroundItemInput, SceneEntityInput, SnapshotInput, TileInput,
    },
    script_js::wire::{encode_snapshot, encode_snapshot_delta},
};

pub mod common;

const COMMON_FIELDS: [&str; 23] = [
    "index",
    "id",
    "name",
    "x",
    "z",
    "level",
    "tile",
    "distance",
    "health",
    "max_health",
    "totalHealth",
    "in_combat",
    "animating",
    "actions",
    "reachable",
    "reachable_adj",
    "combat_level",
    "target_kind",
    "target_index",
    "faceEntity",
    "size",
    "nx",
    "nz",
];

const NPC_FIELDS: [&str; 25] = [
    "index",
    "id",
    "name",
    "x",
    "z",
    "level",
    "tile",
    "distance",
    "health",
    "max_health",
    "totalHealth",
    "in_combat",
    "animating",
    "actions",
    "reachable",
    "reachable_adj",
    "combat_level",
    "target_kind",
    "target_index",
    "faceEntity",
    "size",
    "nx",
    "nz",
    "network_x",
    "network_z",
];

const BOT_SOURCE: &str = r#"
export default class RowShapeProbe extends LoopingBot {
    loop() {}
}
"#;
const CONTENT_SHAPE_SOURCE: &str = r#"
export default class ContentShapeProbe extends LoopingBot {
    loop() {}
}
"#;

const POSTED_SHOP_KEYS: [&str; 26] = [
    "adventurershop",
    "magearena_runeshop",
    "magicshop",
    "runeshop",
    "archeryshop",
    "archeryshop2",
    "fishingshop",
    "fishingshop2",
    "shilofishingshop",
    "axeshop",
    "pickaxeshop",
    "magicguildshop",
    "death_pub",
    "generalshop1",
    "generalshop2",
    "generalshop6",
    "shantayshop",
    "khazardshop",
    "gnomeshop_heck",
    "wydinstore",
    "clotheshop",
    "boozeshop",
    "gnomeshop_hudo",
    "bedabincampshop",
    "generalshopogre",
    "junglestore",
];

const NEW_SHOP_KEYS: [&str; 10] = [
    "death_pub",
    "generalshop1",
    "generalshop2",
    "generalshop6",
    "shantayshop",
    "khazardshop",
    "gnomeshop_heck",
    "wydinstore",
    "clotheshop",
    "boozeshop",
];

const SHOP_RECORD_FIELDS: [&str; 9] = [
    "inv", "title", "keepers", "sell", "buy", "delta", "scope", "allstock", "items",
];

const SHOP_ITEM_FIELDS: [&str; 7] = [
    "obj",
    "name",
    "baseline",
    "restockTicks",
    "cost",
    "stackable",
    "members",
];

const READ_SHOP_FACTS: &str = r#"(() => {
    const fast = new Function('o', 'return %HasFastProperties(o)');
    const plainDataObject = (object) =>
        Object.getPrototypeOf(object) === Object.prototype &&
        Object.keys(object).every((key) => {
            const descriptor = Object.getOwnPropertyDescriptor(object, key);
            return descriptor !== undefined && descriptor.writable &&
                descriptor.enumerable && descriptor.configurable;
        });
    const shops = globalThis.__rs2b0t_host.content.shops;
    const records = Object.entries(shops);
    return {
        selectedFacts: globalThis.__rs2b0t_host.content.selected_facts,
        shopFast: fast(shops),
        shopPlainDataObject: plainDataObject(shops),
        shopKeys: Object.keys(shops).sort(),
        recordCount: records.length,
        records: records.map(([key, record]) => ({
            key,
            inv: record.inv,
            fast: fast(record),
            plainDataObject: plainDataObject(record),
            keys: Object.keys(record),
            keeperCount: Array.isArray(record.keepers) ? record.keepers.length : -1,
            keepersAreStrings: Array.isArray(record.keepers) &&
                record.keepers.every((keeper) => typeof keeper === 'string'),
            keeperObjectCount: Array.isArray(record.keepers) ?
                record.keepers.filter((keeper) =>
                    keeper !== null && typeof keeper === 'object').length : -1,
            items: Array.isArray(record.items) ? record.items.map((item) => ({
                fast: fast(item),
                plainDataObject: plainDataObject(item),
                keys: Object.keys(item),
            })) : null,
        })),
    };
})()"#;

fn assert_fast_shop_content(facts: &serde_json::Value, label: &str) {
    assert_eq!(
        facts["selectedFacts"],
        serde_json::Value::Bool(true),
        "{label}: selected revision content was not posted"
    );
    assert!(
        facts["shopFast"].as_bool().unwrap_or(false),
        "{label}: shop dictionary must have fast properties"
    );
    assert!(
        facts["shopPlainDataObject"].as_bool().unwrap_or(false),
        "{label}: shop dictionary must keep the ordinary writable/enumerable/configurable object contract"
    );

    let shop_keys: Vec<&str> = facts["shopKeys"]
        .as_array()
        .expect("shop keys array")
        .iter()
        .map(|key| key.as_str().expect("shop key string"))
        .collect();
    let mut expected_shop_keys = POSTED_SHOP_KEYS.to_vec();
    expected_shop_keys.sort_unstable();
    assert_eq!(
        shop_keys, expected_shop_keys,
        "{label}: exact posted shop inventory keys"
    );
    for key in NEW_SHOP_KEYS {
        assert!(shop_keys.contains(&key), "{label}: missing new shop {key}");
    }

    let records = facts["records"].as_array().expect("shop records array");
    assert_eq!(
        facts["recordCount"].as_u64(),
        Some(POSTED_SHOP_KEYS.len() as u64),
        "{label}: every inventory must have one posted record"
    );
    assert_eq!(
        records.len(),
        POSTED_SHOP_KEYS.len(),
        "{label}: record coverage"
    );
    let mut item_count = 0usize;
    let mut keeper_count = 0usize;
    for record in records {
        let key = record["key"].as_str().expect("inventory key");
        assert_eq!(record["inv"], key, "{label}: {key} record identity");
        assert!(
            record["fast"].as_bool().unwrap_or(false),
            "{label}: record {key} must have fast properties"
        );
        assert!(
            record["plainDataObject"].as_bool().unwrap_or(false),
            "{label}: record {key} must keep Object.prototype and ordinary data properties"
        );
        let record_keys: Vec<&str> = record["keys"]
            .as_array()
            .expect("record keys array")
            .iter()
            .map(|field| field.as_str().expect("record field string"))
            .collect();
        assert_eq!(
            record_keys.as_slice(),
            SHOP_RECORD_FIELDS.as_slice(),
            "{label}: record {key} field order"
        );
        assert!(
            record["keepersAreStrings"].as_bool().unwrap_or(false),
            "{label}: {key} keeper entries must retain their posted string shape"
        );
        assert_eq!(
            record["keeperObjectCount"].as_i64(),
            Some(0),
            "{label}: {key} keepers are strings, not objects"
        );
        let keepers = record["keeperCount"].as_u64().expect("keeper count") as usize;
        assert!(keepers > 0, "{label}: {key} has no keeper coverage");
        keeper_count += keepers;

        let items = record["items"]
            .as_array()
            .unwrap_or_else(|| panic!("{label}: {key} has no items array"));
        assert!(!items.is_empty(), "{label}: {key} has no stocked items");
        for (index, item) in items.iter().enumerate() {
            assert!(
                item["fast"].as_bool().unwrap_or(false),
                "{label}: {key}.items[{index}] must have fast properties"
            );
            assert!(
                item["plainDataObject"].as_bool().unwrap_or(false),
                "{label}: {key}.items[{index}] must keep Object.prototype and ordinary data properties"
            );
            let item_keys: Vec<&str> = item["keys"]
                .as_array()
                .expect("item keys array")
                .iter()
                .map(|field| field.as_str().expect("item field string"))
                .collect();
            assert_eq!(
                item_keys.as_slice(),
                SHOP_ITEM_FIELDS.as_slice(),
                "{label}: {key}.items[{index}] field order"
            );
            item_count += 1;
        }
    }
    assert!(keeper_count > 0, "{label}: no keeper names were posted");
    assert!(
        item_count > 0,
        "{label}: no inventory item objects were posted"
    );
}

/// Rows posted cold, before any query: one 25-field NPC (size 2, network
/// coordinates) and one 23-field NPC (size 0), plus null names in every
/// category.
fn entity<'a>(
    index: i32,
    name: Option<&'a str>,
    x: i32,
    size: i32,
    actions: &'a [String],
) -> SceneEntityInput<'a> {
    SceneEntityInput {
        index,
        id: 100 + index,
        name,
        x,
        z: 3200 + index,
        level: 1,
        distance: 2,
        health: 7,
        max_health: 11,
        in_combat: false,
        animating: true,
        animation: -1,
        actions,
        reachable: true,
        reachable_adj: false,
        combat_level: 3,
        target_kind: 0,
        target_index: -1,
        size,
        nx: x,
        nz: 3200 + index,
        shape: 0,
        angle: 0,
    }
}

fn snapshot<'a>(
    tick: u64,
    npcs: &'a [SceneEntityInput<'a>],
    locs: &'a [SceneEntityInput<'a>],
    players: &'a [SceneEntityInput<'a>],
    ground: &'a [GroundItemInput<'a>],
) -> SnapshotInput<'a> {
    let mut input: SnapshotInput<'a> = common::ingame_snapshot();
    input.tick = tick;
    input.here = Some(TileInput {
        x: 3201,
        z: 3201,
        level: 1,
    });
    input.npcs = npcs;
    input.locs = locs;
    input.players = players;
    input.ground = ground;
    input.self_slot = 1;
    input
}

fn probe(iso: &LoadIsolate, expr: &str) -> serde_json::Value {
    iso.probe(expr)
        .unwrap_or_else(|error| panic!("probe failed: {error}"))
}

const READ_FACTS: &str = r#"(() => {
    const fast = new Function('o', 'return %HasFastProperties(o)');
    const snapshot = globalThis.__rs2b0t_host.snapshot;
    const facts = (row) => {
        const name = Object.getOwnPropertyDescriptor(row, 'name');
        return {
            fast: fast(row),
            keys: Object.keys(row),
            prototype: Object.getPrototypeOf(row) === Object.prototype,
            name: row.name,
            x: row.x,
            tile: row.tile && [row.tile.x, row.tile.z, row.tile.level],
            actions: row.actions,
            network: Object.prototype.hasOwnProperty.call(row, 'network_x'),
            networkX: row.network_x,
            networkZ: row.network_z,
            nameWritable: name.writable,
            nameEnumerable: name.enumerable,
            nameConfigurable: name.configurable,
        };
    };
    return {
        npcs: snapshot.npcs.map(facts),
        locs: snapshot.locs.map(facts),
        players: snapshot.players.map(facts),
        ground: snapshot.ground.map(facts),
        identities: [snapshot.npcs[0] === globalThis.__saved.npc,
            snapshot.locs[0] === globalThis.__saved.loc,
            snapshot.players[0] === globalThis.__saved.player,
            snapshot.ground[0] === globalThis.__saved.ground],
    };
})()"#;

const SAVE_IDENTITIES: &str = r#"(() => {
    const snapshot = globalThis.__rs2b0t_host.snapshot;
    globalThis.__saved = {
        npc: snapshot.npcs[0],
        loc: snapshot.locs[0],
        player: snapshot.players[0],
        ground: snapshot.ground[0],
    };
    return true;
})()"#;

fn expected_keys(row: &serde_json::Value) -> &'static [&'static str] {
    if row["network"]
        .as_bool()
        .expect("entity row includes its network-shape flag")
    {
        &NPC_FIELDS
    } else {
        &COMMON_FIELDS
    }
}

fn assert_fast_rows(facts: &serde_json::Value, label: &str) {
    for category in ["npcs", "locs", "players", "ground"] {
        let rows = facts[category]
            .as_array()
            .unwrap_or_else(|| panic!("{label}: missing {category} rows"));
        assert!(!rows.is_empty(), "{label}: {category} has no rows");
        for (index, row) in rows.iter().enumerate() {
            assert!(
                row["fast"].as_bool().unwrap_or(false),
                "{label}: {category}[{index}] must be fast: {row}"
            );
            assert!(
                row["prototype"].as_bool().unwrap_or(false),
                "{label}: {category}[{index}] must keep Object.prototype"
            );
            assert!(
                row["nameWritable"].as_bool().unwrap_or(false),
                "{label}: {category}[{index}] name must stay writable"
            );
            assert!(
                row["nameEnumerable"].as_bool().unwrap_or(false),
                "{label}: {category}[{index}] name must stay enumerable"
            );
            assert!(
                row["nameConfigurable"].as_bool().unwrap_or(false),
                "{label}: {category}[{index}] name must stay configurable"
            );
            let mut keys: Vec<&str> = row["keys"]
                .as_array()
                .expect("keys array")
                .iter()
                .map(|key| key.as_str().expect("string key"))
                .collect();
            if category == "ground" {
                assert_eq!(keys.pop(), Some("count"), "{label}: ground count field");
            }
            assert_eq!(
                keys,
                expected_keys(row),
                "{label}: {category}[{index}] field order"
            );
        }
    }
}

fn main() {
    // Must run before V8 exists in this process: the isolated executable
    // exists precisely to keep this flag off every other test binary.
    v8::V8::set_flags_from_string("--allow-natives-syntax");
    script_js::bootstrap_v8_platform().expect("process-main V8 bootstrap");
    let iso = LoadIsolate::spawn(BOT_SOURCE.into(), LoadShape::CompatClass, vec![])
        .expect("spawn row-shape isolate");
    probe(&iso, "true");

    let actions = ["Attack".to_string()];
    let cold_npcs = [
        entity(0, Some("Goblin"), 3200, 2, &actions),
        entity(1, None, 3210, 0, &actions),
    ];
    let cold_locs = [
        entity(2, Some("Tree"), 3220, 0, &actions),
        entity(3, None, 3230, 0, &actions),
    ];
    let cold_players = [entity(4, None, 3240, 0, &actions)];
    let cold_ground = [GroundItemInput::new(
        entity(5, Some("Coins"), 3250, 0, &actions),
        450,
    )];
    let cold = snapshot(1, &cold_npcs, &cold_locs, &cold_players, &cold_ground);

    let (bytes, mut fingerprint) = encode_snapshot_delta(None, &cold, false);
    assert!(iso.post_snapshot(bytes), "cold keyframe refused");
    probe(&iso, SAVE_IDENTITIES);
    let facts = probe(&iso, READ_FACTS);
    assert_fast_rows(&facts, "cold keyframe");
    assert_eq!(facts["npcs"][0]["name"], "Goblin");
    assert_eq!(facts["npcs"][0]["networkX"], 3201);
    assert_eq!(facts["npcs"][0]["networkZ"], 3201);
    assert_eq!(facts["npcs"][0]["tile"], serde_json::json!([3200, 3200, 1]));
    assert_eq!(facts["npcs"][0]["actions"], serde_json::json!(["Attack"]));
    assert!(!facts["npcs"][1]["network"]
        .as_bool()
        .expect("second NPC network-shape flag is boolean"));
    assert!(facts["npcs"][1]["name"].is_null());
    assert!(facts["locs"][1]["name"].is_null());
    assert!(facts["players"][0]["name"].is_null());

    // Replacement through a delta: the same categories arrive with new
    // values, and every new row must still be born fast without a query.
    let replaced_npcs = [
        entity(10, None, 3300, 1, &actions),
        entity(11, Some("Rat"), 3310, 0, &actions),
    ];
    let replaced_locs = [entity(12, Some("Rock"), 3320, 0, &actions)];
    let replaced_players = [entity(13, Some("Player"), 3330, 0, &actions)];
    let replaced_ground = [GroundItemInput::new(entity(14, None, 3340, 0, &actions), 1)];
    let replaced = snapshot(
        2,
        &replaced_npcs,
        &replaced_locs,
        &replaced_players,
        &replaced_ground,
    );
    let (bytes, next) = encode_snapshot_delta(Some(&fingerprint), &replaced, false);
    fingerprint = next;
    assert!(iso.post_snapshot(bytes), "replacement delta refused");
    let facts = probe(&iso, READ_FACTS);
    assert_fast_rows(&facts, "replacement");
    assert_eq!(
        facts["identities"],
        serde_json::json!([false, false, false, false])
    );
    assert_eq!(facts["npcs"][0]["networkX"], 3300);
    assert_eq!(facts["npcs"][1]["name"], "Rat");
    assert!(facts["npcs"][0]["name"].is_null());
    assert!(facts["ground"][0]["name"].is_null());
    probe(&iso, SAVE_IDENTITIES);

    // Omission: only `tick` changes, so the category vectors stay absent
    // from the delta and the previously posted rows remain the published
    // snapshot values.
    let omitted = snapshot(
        3,
        &replaced_npcs,
        &replaced_locs,
        &replaced_players,
        &replaced_ground,
    );
    let (bytes, _) = encode_snapshot_delta(Some(&fingerprint), &omitted, false);
    assert!(iso.post_snapshot(bytes), "omission delta refused");
    let facts = probe(&iso, READ_FACTS);
    assert_fast_rows(&facts, "omission");
    assert_eq!(
        facts["identities"],
        serde_json::json!([true, true, true, true])
    );

    // Session reset releases the templates with the row roots; the next
    // keyframe must recreate both on this isolate and stay fast.
    iso.reset_session_work(None);
    let recreated_npcs = [
        entity(20, Some("Guard"), 3400, 2, &actions),
        entity(21, None, 3410, 0, &actions),
    ];
    let recreated_locs = [entity(22, None, 3420, 0, &actions)];
    let recreated_players = [entity(23, Some("Player"), 3430, 0, &actions)];
    let recreated_ground = [GroundItemInput::new(
        entity(24, Some("Bones"), 3440, 0, &actions),
        1,
    )];
    let recreated = snapshot(
        4,
        &recreated_npcs,
        &recreated_locs,
        &recreated_players,
        &recreated_ground,
    );
    assert!(
        iso.post_snapshot(encode_snapshot(&recreated)),
        "recreation keyframe refused"
    );
    let facts = probe(&iso, READ_FACTS);
    assert_fast_rows(&facts, "reset and recreation");
    assert_eq!(
        facts["identities"],
        serde_json::json!([false, false, false, false])
    );
    assert_eq!(facts["npcs"][0]["name"], "Guard");
    assert_eq!(facts["npcs"][0]["networkX"], 3401);

    let _ = iso.join();
    for revision in [
        client::io::ClientRevision::R274,
        client::io::ClientRevision::R289,
    ] {
        // Hosted builds embed no selected game data; local runs fail loudly here.
        if !api::test_support::game_data_available() {
            break;
        }
        let label = match revision {
            client::io::ClientRevision::R274 => "R274",
            client::io::ClientRevision::R289 => "R289",
            client::io::ClientRevision::R377 => "R377",
        };
        let data = api::game_data::for_revision(revision).expect("selected revision game data");
        let content_iso = LoadIsolate::spawn_with_game_data(
            CONTENT_SHAPE_SOURCE.into(),
            LoadShape::CompatClass,
            vec![],
            data,
        )
        .unwrap_or_else(|error| panic!("{label}: spawn content-shape isolate: {error}"));
        let facts = probe(&content_iso, READ_SHOP_FACTS);
        assert_fast_shop_content(&facts, label);
        let _ = content_iso.join();
    }
}
