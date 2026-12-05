//! V8 native-object-builder memory gate (`engineering.md` §3): every hot
//! builder creates its rows in V8 fast-properties mode with a shared cached
//! shape and no JavaScript warm-up, and a stated row count stays under a
//! measured post-GC V8 used-heap bound.
//!
//! Own binary (`harness = false`): `--allow-natives-syntax` must be set before
//! the production `bootstrap_v8_platform` so the probes can ask V8 itself
//! (`%HasFastProperties`, `%HaveSameMap`). Entity pages, inventory rows,
//! ClientAdapter rows and bank results use hand-built fixtures, so the gate
//! runs on hosted CI without the gitignored game data. The gather catalog
//! tables exist only in a build with local game data and are checked there.
//!
//! Each heap bound is the growth of the collected V8 used heap between a warm
//! isolate (one row, so every template, function and feedback vector already
//! exists) and the same isolate holding the stated rows. The ceiling is the
//! measurement plus 5 %, rounded up to 8 B (`engineering.md` §3).

use api::named_banks::{BankDefinition, BankOperation, NamedBank, NamedBankFacts};
use api::snapshot::WorldTile;
use script::native::snapshot_source::{GroundItemInput, ItemRowInput, SceneEntityInput};
use script_js::{LoadIsolate, LoadShape};
use serde_json::{json, Value};
use std::sync::Arc;

pub mod common;

/// Measured growth plus 5 %, rounded up to 8 B.
const fn heap_ceiling(measured: usize) -> usize {
    (measured * 105).div_ceil(100).next_multiple_of(8)
}

// Every measurement below: macOS aarch64, debug test profile, `v8` 152.2.0,
// the flags set in `main`, eight identical runs, 2026-12-05.

/// NPC, loc and ground rows on the large entity page (each category).
const ENTITY_ROWS: usize = 256;
/// Collected V8 heap growth of `ENTITY_ROWS` rows per category and their
/// wrapper arrays over the one-row page they replace.
const ENTITY_HEAP_MEASURED: usize = 475_912;

/// Inventory reads retained; each read keeps 28 `InvItem`s, 28 backpack
/// snapshots and 28 ClientAdapter item rows.
const INVENTORY_READS: usize = 64;
const INVENTORY_SLOTS: usize = 28;
/// Collected V8 heap growth of `INVENTORY_READS` retained reads.
const INVENTORY_HEAP_MEASURED: usize = 1_022_376;

/// Fixture banks (four access shapes) and retained catalog reads.
const BANK_ROWS: usize = 64;
const BANK_READS: usize = 32;
/// Collected V8 heap growth of `BANK_READS` retained catalogs of `BANK_ROWS`
/// banks.
const BANK_HEAP_MEASURED: usize = 756_056;

/// Collected V8 heap growth of the woodcutting, mining, fishing and method
/// tables of the selected revision-289 content (14 + 24 + 9 + 9 rows).
const GATHER_HEAP_MEASURED: usize = 47_472;

/// Every non-array object reachable from `roots` (own enumerable values),
/// with the paths of those V8 reports in dictionary mode.
const FAST_WALK: &str = r#"(roots) => {
    const seen = new Set();
    const slow = [];
    let objects = 0;
    const visit = (value, path) => {
        if (value === null || typeof value !== 'object' || seen.has(value)) return;
        seen.add(value);
        if (!Array.isArray(value)) {
            objects++;
            if (!%HasFastProperties(value)) slow.push(path);
        }
        for (const [key, child] of Object.entries(value)) visit(child, path + '.' + key);
    };
    for (const [key, value] of Object.entries(roots)) visit(value, key);
    return { objects, slow: slow.slice(0, 8) };
}"#;

/// Whether every row of each named list shares the map of `reference[name]`.
const SAME_MAP: &str = r#"(lists, reference) => {
    const out = {};
    for (const [name, rows] of Object.entries(lists)) {
        const first = reference[name];
        out[name] = rows.length > 0 && rows.every(row => %HaveSameMap(row, first));
    }
    return out;
}"#;

fn probe(iso: &LoadIsolate, expression: &str) -> Value {
    iso.probe(expression)
        .unwrap_or_else(|error| panic!("probe `{expression}`: {error}"))
}

/// Run one script tick; the script stores its rows in `__kept` or the error.
fn tick(iso: &LoadIsolate, tick: u64) {
    iso.on_game_tick(tick);
    let error = probe(iso, "globalThis.__kept?.error ?? null");
    assert_eq!(error, Value::Null, "tick {tick} script error");
}

/// Collect twice so the second full collection sees the first one's frees.
fn collected(iso: &LoadIsolate) -> usize {
    iso.collected_heap_bytes_for_test()
        .expect("collect the isolate heap");
    iso.collected_heap_bytes_for_test()
        .expect("collect the isolate heap again")
}

/// Assert every object reachable from `roots_expression` has fast properties.
fn assert_fast(iso: &LoadIsolate, label: &str, roots_expression: &str, min_objects: u64) {
    let walk = probe(iso, &format!("({FAST_WALK})({roots_expression})"));
    let objects = walk["objects"].as_u64().unwrap_or(0);
    println!(
        "{label}: {objects} objects walked, dictionary-mode paths {}",
        walk["slow"]
    );
    assert!(
        objects >= min_objects,
        "{label}: walked {objects} objects, expected at least {min_objects}"
    );
    assert_eq!(
        walk["slow"],
        json!([]),
        "{label}: native rows left fast-properties mode"
    );
}

fn assert_shared_maps(iso: &LoadIsolate, label: &str, lists: &str, reference: &str) {
    let maps = probe(iso, &format!("({SAME_MAP})({lists}, {reference})"));
    let Value::Object(maps) = &maps else {
        panic!("{label}: map probe returned {maps}");
    };
    for (name, shared) in maps {
        assert_eq!(
            shared,
            &json!(true),
            "{label}: {name} rows do not share the cached template's map"
        );
    }
}

fn assert_heap(label: &str, rows: usize, baseline: usize, after: usize, measured: usize) {
    let growth = after.saturating_sub(baseline);
    let ceiling = heap_ceiling(measured);
    println!(
        "{label}: rows={rows} baseline={baseline} after={after} growth={growth} \
         measured={measured} ceiling={ceiling}"
    );
    assert!(
        growth <= ceiling,
        "{label}: {rows} rows grew the collected V8 used heap by {growth} B; ceiling {ceiling} B \
         (measured {measured} B + 5 %)"
    );
}

fn entity<'a>(
    index: usize,
    id: i32,
    name: &'static str,
    actions: &'a [String],
) -> SceneEntityInput<'a> {
    let offset = i32::try_from(index).expect("fixture row index fits i32");
    SceneEntityInput {
        index: offset,
        id,
        name: Some(name),
        x: 3200 + offset % 40,
        z: 3200 + offset / 40,
        level: 0,
        distance: 1 + offset % 15,
        health: 8,
        max_health: 8,
        in_combat: false,
        animating: false,
        animation: -1,
        actions,
        reachable: true,
        reachable_adj: true,
        combat_level: 2,
        target_kind: 0,
        target_index: -1,
        size: 1,
        nx: 3200 + offset % 40,
        nz: 3200 + offset / 40,
        shape: 10,
        angle: 0,
    }
}

const ENTITY_SRC: &str = r#"
import { Npcs } from '../../api/npcs/Npcs.js';
import { Locs } from '../../api/locs/Locs.js';
import { GroundItems } from '../../api/grounditems/GroundItems.js';
export default class T extends LoopingBot {
    loop() {
        try {
            globalThis.__kept = {
                npcs: Npcs.all().map(row => row.snap),
                locs: Locs.query().results().map(row => row.snap),
                ground: GroundItems.query().results().map(row => row.snap),
            };
        } catch (error) {
            globalThis.__kept = { error: String(error) };
        }
    }
}
"#;

/// Entity pages: rows instantiated from the per-isolate templates.
fn entity_pages() {
    let iso = LoadIsolate::spawn(ENTITY_SRC.into(), LoadShape::CompatClass, vec![])
        .expect("spawn the entity isolate");
    let npc_actions = vec!["Attack".to_string(), "Examine".to_string()];
    let loc_actions = vec!["Chop down".to_string(), "Examine".to_string()];
    let ground_actions = vec!["Take".to_string(), "Examine".to_string()];
    let page = |rows: usize| {
        let npcs: Vec<_> = (0..rows)
            .map(|index| entity(index, 81, "Cow", &npc_actions))
            .collect();
        let locs: Vec<_> = (0..rows)
            .map(|index| entity(index, 1276, "Tree", &loc_actions))
            .collect();
        let ground: Vec<_> = (0..rows)
            .map(|index| GroundItemInput::new(entity(index, 526, "Bones", &ground_actions), 1))
            .collect();
        (npcs, locs, ground)
    };
    let counts =
        "({ npcs: __kept.npcs.length, locs: __kept.locs.length, ground: __kept.ground.length })";

    // Cold: the first page this isolate ever materializes, read without warm-up.
    let (npcs, locs, ground) = page(1);
    let snapshot = script::native::snapshot_source::SnapshotInput {
        npcs: &npcs,
        locs: &locs,
        ground: &ground,
        ..common::ingame_snapshot()
    };
    common::post_snapshot_input(&iso, &snapshot);
    tick(&iso, 1);
    assert_eq!(
        probe(&iso, counts),
        json!({ "npcs": 1, "locs": 1, "ground": 1 }),
        "{}",
        probe(&iso, "__kept")
    );
    assert_fast(&iso, "cold entity rows", "__kept", 3);
    probe(&iso, "(globalThis.__cold = { npcs: __kept.npcs[0], locs: __kept.locs[0], ground: __kept.ground[0] }, globalThis.__kept = null, true)");
    let baseline = collected(&iso);

    let (npcs, locs, ground) = page(ENTITY_ROWS);
    let snapshot = script::native::snapshot_source::SnapshotInput {
        tick: 2,
        npcs: &npcs,
        locs: &locs,
        ground: &ground,
        ..common::ingame_snapshot()
    };
    common::post_snapshot_input(&iso, &snapshot);
    tick(&iso, 2);
    assert_eq!(
        probe(&iso, counts),
        json!({ "npcs": ENTITY_ROWS, "locs": ENTITY_ROWS, "ground": ENTITY_ROWS })
    );
    assert_fast(&iso, "entity rows", "__kept", 3 * ENTITY_ROWS as u64);
    assert_shared_maps(&iso, "entity rows", "__kept", "__cold");
    let after = collected(&iso);
    assert_heap(
        "entity pages",
        3 * ENTITY_ROWS,
        baseline,
        after,
        ENTITY_HEAP_MEASURED,
    );
    iso.join();
}

const INVENTORY_SRC: &str = r#"
import { Inventory, backpackSnapshots } from '../../api/inventory/Inventory.js';
import { reader } from '../../adapter/ClientAdapter.js';
export default class T extends LoopingBot {
    loop() {
        try {
            const kept = { items: [], snapshots: [], adapter: [] };
            for (let read = 0; read < (globalThis.__reads ?? 1); read++) {
                kept.items.push(...Inventory.items());
                kept.snapshots.push(...backpackSnapshots());
                kept.adapter.push(...reader.inventory());
            }
            globalThis.__kept = kept;
        } catch (error) {
            globalThis.__kept = { error: String(error) };
        }
    }
}
"#;

/// Inventory `InvItem`s, backpack snapshots and ClientAdapter item rows.
fn inventory_rows() {
    let iso = LoadIsolate::spawn(INVENTORY_SRC.into(), LoadShape::CompatClass, vec![])
        .expect("spawn the inventory isolate");
    let ops = vec!["Eat".to_string(), "Drop".to_string()];
    let inv: Vec<_> = (0..INVENTORY_SLOTS)
        .map(|slot| {
            let slot = i32::try_from(slot).expect("slot fits i32");
            ItemRowInput {
                name: Some("Trout"),
                count: 1,
                id: 333,
                ops: &ops,
                noted: false,
                cert: -1,
                component_id: 3214,
                slot,
            }
        })
        .collect();
    let rows = INVENTORY_READS * INVENTORY_SLOTS;
    let counts = "({ items: __kept.items.length, snapshots: __kept.snapshots.length, adapter: __kept.adapter.length })";
    let expected = json!({ "items": rows, "snapshots": rows, "adapter": rows });
    let reference =
        "({ items: __cold.items[0], snapshots: __cold.snapshots[0], adapter: __cold.adapter[0] })";
    // Cold: the first reads this isolate ever makes, read without warm-up. The
    // same full workload also settles the reading functions' JIT tiers before
    // the baseline, so the heap growth below is the retained rows alone.
    probe(&iso, &format!("globalThis.__reads = {INVENTORY_READS}"));
    let snapshot = script::native::snapshot_source::SnapshotInput {
        inv: &inv,
        ..common::ingame_snapshot()
    };
    common::post_snapshot_input(&iso, &snapshot);
    tick(&iso, 1);
    assert_eq!(probe(&iso, counts), expected, "{}", probe(&iso, "__kept"));
    assert_fast(&iso, "cold inventory rows", "__kept", 3 * rows as u64);
    probe(&iso, "(globalThis.__cold = __kept, true)");
    assert_shared_maps(&iso, "cold inventory rows", "__kept", reference);
    probe(&iso, "(globalThis.__cold = { items: [__kept.items[0]], snapshots: [__kept.snapshots[0]], adapter: [__kept.adapter[0]] }, globalThis.__kept = null, true)");
    let baseline = collected(&iso);

    let snapshot = script::native::snapshot_source::SnapshotInput {
        tick: 2,
        inv: &inv,
        ..common::ingame_snapshot()
    };
    common::post_snapshot_input(&iso, &snapshot);
    tick(&iso, 2);
    assert_eq!(probe(&iso, counts), expected);
    assert_fast(&iso, "inventory rows", "__kept", 3 * rows as u64);
    assert_shared_maps(&iso, "inventory rows", "__kept", reference);
    let after = collected(&iso);
    assert_heap(
        "inventory rows",
        3 * rows,
        baseline,
        after,
        INVENTORY_HEAP_MEASURED,
    );
    iso.join();
}

const fn op(name: &'static str, op: &'static str) -> Option<BankOperation> {
    Some(BankOperation { name, op })
}

/// One definition per access shape the bank result templates distinguish.
static BANK_DEFINITIONS: [BankDefinition; 4] = [
    BankDefinition {
        name: "Booth",
        tile: WorldTile {
            x: 3253,
            z: 3420,
            level: 0,
        },
        approach: None,
        skill: None,
        quest: None,
        setting: None,
        object: op("Bank booth", "Use-quickly"),
        open_first: None,
        npc: None,
        choose: None,
    },
    BankDefinition {
        name: "Banker",
        tile: WorldTile {
            x: 3208,
            z: 3220,
            level: 2,
        },
        approach: Some(WorldTile {
            x: 3208,
            z: 3221,
            level: 2,
        }),
        skill: None,
        quest: None,
        setting: None,
        object: None,
        open_first: None,
        npc: op("Banker", "Bank"),
        choose: Some("I'd like to access my bank account, please."),
    },
    BankDefinition {
        name: "Fishing",
        tile: WorldTile {
            x: 2586,
            z: 3420,
            level: 0,
        },
        approach: None,
        skill: Some((10, 68)),
        quest: None,
        setting: None,
        object: op("Bank booth", "Use-quickly"),
        open_first: op("Door", "Open"),
        npc: None,
        choose: None,
    },
    BankDefinition {
        name: "Zanaris",
        tile: WorldTile {
            x: 2383,
            z: 4458,
            level: 0,
        },
        approach: None,
        skill: None,
        quest: Some("Lost City"),
        setting: Some("useZanarisBank"),
        object: op("Bank chest", "Use"),
        open_first: None,
        npc: None,
        choose: None,
    },
];

fn bank_facts() -> NamedBankFacts {
    NamedBankFacts::from_banks(
        (0..BANK_ROWS)
            .map(|index| {
                let definition = &BANK_DEFINITIONS[index % BANK_DEFINITIONS.len()];
                let offset = i32::try_from(index).expect("bank index fits i32");
                NamedBank {
                    name: definition.name,
                    tile: WorldTile {
                        x: definition.tile.x + offset,
                        ..definition.tile
                    },
                    definition: Some(definition),
                    routable: true,
                }
            })
            .collect(),
    )
}

// `BANK_LOCATIONS` is the cold catalog: the module materializes it during
// evaluation, before any script code runs. Each read calls the same native
// builder the module export calls, so every fixture access shape is built.
const BANK_SRC: &str = r#"
import Tile from '../../geometry/Tile.js';
import { BANK_LOCATIONS } from '../../api/bank/BankLocations.js';
export default class T extends LoopingBot {
    loop() {
        try {
            globalThis.__cold = BANK_LOCATIONS;
            const kept = [];
            for (let read = 0; read < (globalThis.__reads ?? 1); read++) {
                kept.push(globalThis.__rs2b0t_bank_locations(Tile));
            }
            globalThis.__kept = kept;
        } catch (error) {
            globalThis.__kept = { error: String(error) };
        }
    }
}
"#;

/// Bank catalog rows built from the cached bank result templates.
fn bank_results() {
    let iso = LoadIsolate::spawn_with_content(
        BANK_SRC.into(),
        LoadShape::CompatClass,
        vec![],
        None,
        Arc::new(bank_facts()),
    )
    .expect("spawn the bank isolate");
    let counts =
        "({ reads: __kept.length, rows: __kept.reduce((sum, read) => sum + read.length, 0) })";
    let shared =
        "__kept.every(read => read.every((row, index) => %HaveSameMap(row, __cold[index])))";
    common::post_snapshot_input(&iso, &common::ingame_snapshot());
    tick(&iso, 1);
    assert_eq!(
        probe(&iso, "__cold.length"),
        json!(BANK_ROWS),
        "every fixture bank is in the catalog"
    );
    assert_fast(&iso, "cold bank catalog", "__cold", BANK_ROWS as u64);
    assert_eq!(
        probe(&iso, counts),
        json!({ "reads": 1, "rows": BANK_ROWS })
    );
    assert_eq!(
        probe(&iso, shared),
        json!(true),
        "a second catalog read reuses the templates"
    );
    probe(&iso, "(globalThis.__kept = null, true)");
    let baseline = collected(&iso);

    probe(&iso, &format!("globalThis.__reads = {BANK_READS}"));
    tick(&iso, 2);
    let rows = BANK_READS * BANK_ROWS;
    assert_eq!(
        probe(&iso, counts),
        json!({ "reads": BANK_READS, "rows": rows })
    );
    assert_fast(&iso, "bank rows", "__kept", rows as u64);
    assert_eq!(
        probe(&iso, shared),
        json!(true),
        "bank rows do not share the cached result templates' maps"
    );
    let after = collected(&iso);
    assert_heap("bank catalog", rows, baseline, after, BANK_HEAP_MEASURED);
    iso.join();
}

const GATHER_SRC: &str = r#"
import Tile from '../../geometry/Tile.js';
export default class T extends LoopingBot {
    loop() {
        try {
            const catalog = globalThis.__rs2b0t_gather_catalog;
            globalThis.__kept = globalThis.__tables
                ? { woodcutting: catalog(0, Tile), mining: catalog(1, Tile), fishing: catalog(2, Tile), methods: catalog(4, Tile) }
                : { shilo: catalog(3, Tile) };
            globalThis.__again = globalThis.__tables ? catalog(0, Tile) : null;
        } catch (error) {
            globalThis.__kept = { error: String(error) };
        }
    }
}
"#;

/// The gather catalog tables of the selected revision-289 content.
fn gather_catalog() {
    let iso = LoadIsolate::spawn(GATHER_SRC.into(), LoadShape::CompatClass, vec![])
        .expect("spawn the gather catalog isolate");
    tick(&iso, 1);
    assert_fast(&iso, "cold gather vendor", "__kept", 1);
    probe(&iso, "(globalThis.__kept = null, true)");
    let baseline = collected(&iso);

    probe(&iso, "globalThis.__tables = true");
    tick(&iso, 2);
    let counts = probe(
        &iso,
        "({ woodcutting: __kept.woodcutting.length, mining: __kept.mining.length, fishing: __kept.fishing.length, methods: __kept.methods.length, reused: __again === __kept.woodcutting })",
    );
    println!("gather catalog tables: {counts}");
    assert_eq!(
        counts["reused"],
        json!(true),
        "a second read returns the materialized table"
    );
    let rows: usize = ["woodcutting", "mining", "fishing", "methods"]
        .iter()
        .map(|table| counts[table].as_u64().unwrap_or(0) as usize)
        .sum();
    assert!(rows > 0, "the selected content has gather tables: {counts}");
    assert_fast(&iso, "gather catalog tables", "__kept", rows as u64);
    let after = collected(&iso);
    assert_heap(
        "gather catalog",
        rows,
        baseline,
        after,
        GATHER_HEAP_MEASURED,
    );
    iso.join();
}

fn main() {
    // Native syntax must be enabled before the platform initializes V8. The
    // optimizing tiers and the concurrent collector stay off: concurrently
    // compiled code and unfinished sweeping reach the used heap at
    // timing-dependent points, and the bound measures retained rows only.
    v8::V8::set_flags_from_string(
        "--allow-natives-syntax --no-sparkplug --no-maglev --no-turbofan --single-threaded-gc",
    );
    script_js::bootstrap_v8_platform().expect("process-main V8 bootstrap");

    entity_pages();
    println!("PASS entity page rows: fast properties, shared template maps, heap bound");
    inventory_rows();
    println!("PASS inventory and ClientAdapter rows: fast properties, shared maps, heap bound");
    bank_results();
    println!("PASS bank results: fast properties, shared template maps, heap bound");
    if api::gather_camps::woodcutting_camps().is_ok() {
        gather_catalog();
        println!("PASS gather catalog tables: fast properties, identity reuse, heap bound");
    } else {
        println!("SKIP gather catalog tables: this build has no local game data");
    }
}
