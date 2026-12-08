//! Compat v1 contract tests for the gathering rows of the rs2b0t script API (COMPAT-FINISH-029) plus the
//! content-derived fishing facts. The curated rs2b0t tables (mining/woodcutting/fishing locations, cooking
//! ranges, bank quest junk) are no longer compiled into the API; a script that imports them resolves them
//! from the user's `--catalog` source tree instead.
//!
//! Per ADR 0019 this file and its fixture commit NO shop prices, item ids or coordinates. The contract cases
//! below only cover the selectors whose contract is not game data (position modes, radius constants, radius
//! coercion, the bait rule). The game-data-derived members (`FISHING_SHOP_COSTS`, `GERRANT_ONLY_FISHING`,
//! `WHIRLPOOL_IDS`, `GAS_ROCK_IDS`, `fishingShopCost`, the two vendors) are checked against the live locally
//! generated `api::fishing_gear` / `api::gather_methods` statics when they are available, and the pure JS
//! buy-plan family is checked against synthetic inputs; the expected values are never committed.

use client::io::ClientRevision;
use script_js::{LoadIsolate, LoadShape};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::Arc;

const ORACLE: &str = include_str!("fixtures/compat_v1_gather_oracle.json");

type Data = Arc<api::game_data::SelectedGameData>;

fn oracle() -> Value {
    serde_json::from_str(ORACLE).expect("oracle fixture parses")
}

fn data(revision: ClientRevision) -> Data {
    api::game_data::for_revision(revision).expect("selected game data")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    /// `import { ... } from '@rs2b0t/api'`.
    Barrel,
    /// Each name from the module the oracle names for it (`../../data/gatheringLocations.js`).
    Modules,
}

impl Route {
    fn label(self) -> &'static str {
        match self {
            Self::Barrel => "barrel",
            Self::Modules => "modules",
        }
    }
}

/// One isolate: the case bodies are embedded as functions, so nothing needs `eval`.
fn run(route: Route, ids: &[&str], oracle: &Value, game: &Data) -> Value {
    let cases = &oracle["cases"];
    let mut names = BTreeSet::new();
    for id in ids {
        for name in cases[*id]["uses"].as_array().expect("uses") {
            names.insert(name.as_str().expect("name").to_string());
        }
    }
    let imports = match route {
        Route::Barrel => format!(
            "import {{ {} }} from '@rs2b0t/api';",
            names.into_iter().collect::<Vec<_>>().join(", ")
        ),
        Route::Modules => {
            let mut by_module: std::collections::BTreeMap<&str, Vec<String>> = Default::default();
            for name in &names {
                let module = oracle["moduleOf"][name].as_str().expect("module route");
                by_module.entry(module).or_default().push(name.clone());
            }
            by_module
                .into_iter()
                .map(|(module, names)| {
                    format!("import {{ {} }} from '../../{module}';", names.join(", "))
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
    };
    let functions = ids
        .iter()
        .map(|id| {
            let body = cases[*id]["body"].as_str().expect("body");
            format!("{:?}: () => {{ {body} }}", id)
        })
        .collect::<Vec<_>>()
        .join(",\n");
    let encode = oracle["encode"].as_str().expect("encode");
    let source = format!(
        r#"
import Tile from '../../geometry/Tile.js';
{imports}
export default class T extends LoopingBot {{
    loop() {{
        {encode}
        const cases = {{
{functions}
        }};
        const out = {{}};
        for (const [id, fn] of Object.entries(cases)) {{
            try {{ out[id] = fn(); }} catch (e) {{ out[id] = 'THROW ' + e.constructor.name + ': ' + e.message; }}
        }}
        globalThis.__probe = JSON.stringify(out);
    }}
}}
"#
    );
    let iso =
        LoadIsolate::spawn_with_game_data(source, LoadShape::CompatClass, vec![], game.clone())
            .unwrap_or_else(|error| {
                panic!(
                    "the script must link on the {} route: {error:?}",
                    route.label()
                )
            });
    iso.on_game_tick(1);
    let raw = match iso.probe("globalThis.__probe") {
        Ok(raw) => raw,
        Err(error) => {
            let logs = iso.join();
            panic!("the loop must publish its results on the {} route: {error}\nisolate log: {logs:#?}", route.label());
        }
    };
    iso.join();
    serde_json::from_str(raw.as_str().expect("probe text")).expect("probe json")
}

/// The routes a case can take: the barrel when every name it reads is declared, the modules when each name has one.
fn routes_of(case: &Value, oracle: &Value, declared: &BTreeSet<String>) -> Vec<Route> {
    let uses: Vec<&str> = case["uses"]
        .as_array()
        .expect("uses")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut routes = Vec::new();
    if uses.iter().all(|name| declared.contains(*name)) {
        routes.push(Route::Barrel);
    }
    if uses.iter().all(|name| oracle["moduleOf"][name].is_string()) {
        routes.push(Route::Modules);
    }
    routes
}

/// Every case of `selector` on each route it can take; an encoded result differing from upstream fails.
fn contract(selector: &str) {
    let oracle = oracle();
    let declared: BTreeSet<String> = script_js::tooling::declared_abi::load_fixture()
        .expect("declared ABI fixture")
        .into_iter()
        .map(|export| export.name)
        .collect();
    let ids: Vec<&str> = oracle["cases"]
        .as_object()
        .expect("cases")
        .iter()
        .filter(|(_, case)| case["selector"] == selector)
        .map(|(id, _)| id.as_str())
        .collect();
    assert!(!ids.is_empty(), "the oracle has no case for {selector}");
    let game = data(ClientRevision::R289);
    let mut failures = Vec::new();
    let mut ran = BTreeSet::new();
    for route in [Route::Barrel, Route::Modules] {
        let serving: Vec<&str> = ids
            .iter()
            .copied()
            .filter(|id| routes_of(&oracle["cases"][*id], &oracle, &declared).contains(&route))
            .collect();
        if serving.is_empty() {
            continue;
        }
        let got = run(route, &serving, &oracle, &game);
        for id in &serving {
            ran.insert(*id);
            let expected = oracle["cases"][*id]["expected"].as_str().expect("expected");
            let actual = got[*id].as_str().unwrap_or("<missing>");
            if actual != expected {
                failures.push(format!(
                    "{selector} / {id} via {}\n  expected {expected}\n  actual   {actual}",
                    route.label()
                ));
            }
        }
    }
    let unrouted: Vec<&&str> = ids.iter().filter(|id| !ran.contains(**id)).collect();
    assert!(
        unrouted.is_empty(),
        "no supported route serves {unrouted:?}"
    );
    assert!(
        failures.is_empty(),
        "{} case(s) differ from upstream:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

macro_rules! contract_tests {
    ($($name:ident => $selector:literal,)*) => {
        $(
            #[test]
            fn $name() {
                if !api::test_support::game_data_available() {
                    return;
                }
                contract($selector);
            }
        )*
    };
}

contract_tests! {
    compat_v1_gathering_use_custom_position_contract => "USE_CUSTOM_POSITION",
    compat_v1_gathering_default_chase_radius_contract => "DEFAULT_CHASE_RADIUS",
    compat_v1_gathering_none_legacy_contract => "NONE_LEGACY",
    compat_v1_gathering_resolvecampradius_contract => "resolveCampRadius",
    compat_v1_gathering_resolvechaseradius_contract => "resolveChaseRadius",
    compat_v1_gathering_auto_legacy_contract => "AUTO_LEGACY",
    compat_v1_gathering_default_camp_radius_contract => "DEFAULT_CAMP_RADIUS",
    compat_v1_gathering_use_closest_contract => "USE_CLOSEST",
    compat_v1_gathering_use_start_position_contract => "USE_START_POSITION",
    compat_v1_fishing_isfishingbaitpiece_contract => "isFishingBaitPiece",
}

/// Every selector the oracle fixture names has a contract test above.
#[test]
fn every_census_selector_has_an_oracle_case() {
    let oracle = oracle();
    let selectors: BTreeSet<&str> = oracle["cases"]
        .as_object()
        .expect("cases")
        .values()
        .map(|case| case["selector"].as_str().expect("selector"))
        .collect();
    let tested = include_str!("compat_v1_gather.rs");
    for selector in &selectors {
        assert!(
            tested.contains(&format!("=> {selector:?},")),
            "{selector} has cases but no contract test"
        );
    }
    assert_eq!(
        selectors.len(),
        10,
        "the gathering and bait-rule selectors the oracle keeps; the game-data-derived fishing and gas-rock selectors are checked against live statics below, not a committed oracle"
    );
}

/// One isolate with or without selected content; tick once and return the loop's probe text.
fn probe_text(source: &str, game: Option<Data>) -> String {
    let iso = match game {
        Some(game) => {
            LoadIsolate::spawn_with_game_data(source.into(), LoadShape::CompatClass, vec![], game)
                .expect("the script must link")
        }
        None => LoadIsolate::spawn(source.into(), LoadShape::CompatClass, vec![])
            .expect("the script must link"),
    };
    iso.on_game_tick(1);
    let probe = iso
        .probe("globalThis.__probe")
        .expect("the loop must publish its probe");
    iso.join();
    probe.as_str().expect("probe text").to_string()
}

/// The shim's `WHIRLPOOL_IDS` follows the selected content's NPC records on both revisions, and without
/// selected content the export refuses by name instead of publishing an empty set. The ids are never committed
/// here; they are read live from `api::fishing_gear::whirlpool_ids` over each revision's selected content.
#[test]
fn whirlpool_ids_follow_the_selected_content_and_refuse_without_it() {
    if !api::test_support::game_data_available() {
        return;
    }
    let source = r#"
import { WHIRLPOOL_IDS } from '../../shim/fishing_gear.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = JSON.stringify([...WHIRLPOOL_IDS]);
    }
}
"#;
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let game = data(revision);
        let got: Vec<i32> = serde_json::from_str(&probe_text(source, Some(game.clone())))
            .expect("the probe publishes the id array");
        let expected = api::fishing_gear::whirlpool_ids(game.as_ref())
            .expect("the selected content must carry the whirlpool npc records");
        assert_eq!(got, expected, "{revision:?}");
    }
    let without = probe_text(
        r#"
import { WHIRLPOOL_IDS } from '../../shim/fishing_gear.js';
export default class T extends LoopingBot {
    loop() {
        try { globalThis.__probe = String(WHIRLPOOL_IDS.size); } catch (e) { globalThis.__probe = String(e.message); }
    }
}
"#,
        None,
    );
    assert!(
        without.contains("not impl") && without.contains("WHIRLPOOL_IDS"),
        "{without:?}"
    );
}

/// `GAS_ROCK_IDS` is the one `data/miningRocks.js` set on every route: the barrel re-exports the catalog
/// module, so both names resolve to the same object. Without selected content it refuses by name. The set's
/// contents are game data and are never committed here, so only the identity and the refusal are asserted.
#[test]
fn gas_rock_ids_are_one_set_on_every_route_and_refuse_without_content() {
    if !api::test_support::game_data_available() {
        return;
    }
    let identity = probe_text(
        r#"
import { GAS_ROCK_IDS as moduleSet } from '../../data/miningRocks.js';
import { GAS_ROCK_IDS as barrelSet } from '@rs2b0t/api';
export default class T extends LoopingBot {
    loop() {
        try { globalThis.__probe = String(moduleSet === barrelSet); } catch (e) { globalThis.__probe = String(e.message); }
    }
}
"#,
        Some(data(ClientRevision::R289)),
    );
    assert_eq!(
        identity, "true",
        "the barrel must re-export the one catalog set"
    );
    let without = probe_text(
        r#"
import { GAS_ROCK_IDS } from '../../data/miningRocks.js';
export default class T extends LoopingBot {
    loop() {
        try { globalThis.__probe = String(GAS_ROCK_IDS.size); } catch (e) { globalThis.__probe = String(e.message); }
    }
}
"#,
        None,
    );
    assert!(
        without.contains("not impl") && without.contains("GAS_ROCK_IDS"),
        "{without:?}"
    );
}

/// `FISHING_SHOP_COSTS` and `fishingShopCost` over the live locally generated price table: own-key order, the
/// case-insensitive lookup and the object-coercion quirk all follow `api::fishing_gear::fishing_shop_costs` /
/// `shop_cost`. No price is committed here.
#[test]
fn fishing_shop_costs_table_and_lookups_match_the_live_statics() {
    if !api::test_support::game_data_available() {
        return;
    }
    let game = data(ClientRevision::R289);
    let live = api::fishing_gear::fishing_shop_costs().expect("the live price table");
    let (_, first_price) = live[0];
    let text = probe_text(
        r#"
import { FISHING_SHOP_COSTS, fishingShopCost } from '../../shim/fishing_gear.js';
export default class T extends LoopingBot {
    loop() {
        const names = Object.keys(FISHING_SHOP_COSTS);
        globalThis.__probe = JSON.stringify({
            entries: names.map((n) => [n, FISHING_SHOP_COSTS[n]]),
            upper: fishingShopCost(names[0].toUpperCase()),
            lower: fishingShopCost(names[0].toLowerCase()),
            coerced: fishingShopCost({ toLowerCase() { return names[0]; } }),
            unknown: fishingShopCost('zzz synthetic nonexistent zzz'),
        });
    }
}
"#,
        Some(game),
    );
    let got: Value = serde_json::from_str(&text).expect("the probe publishes the table");
    let expected_entries: Vec<Value> = live
        .iter()
        .map(|(name, cost)| serde_json::json!([name, cost]))
        .collect();
    assert_eq!(
        got["entries"],
        serde_json::json!(expected_entries),
        "the table must carry the live names and prices in order"
    );
    assert_eq!(
        got["upper"],
        serde_json::json!(first_price),
        "lookup is case-insensitive"
    );
    assert_eq!(got["lower"], serde_json::json!(first_price));
    assert_eq!(
        got["coerced"],
        serde_json::json!(first_price),
        "a name-like object is coerced through toLowerCase"
    );
    assert_eq!(
        got["unknown"],
        Value::Null,
        "an unstocked name is null, never a price"
    );
}

/// `GERRANT_ONLY_FISHING` follows the live static: the lowercase item names only Gerrant stocks. The list is
/// never committed here.
#[test]
fn gerrant_only_fishing_set_matches_the_live_static() {
    if !api::test_support::game_data_available() {
        return;
    }
    let text = probe_text(
        r#"
import { GERRANT_ONLY_FISHING } from '../../shim/fishing_gear.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = JSON.stringify([...GERRANT_ONLY_FISHING]);
    }
}
"#,
        Some(data(ClientRevision::R289)),
    );
    let got: Vec<String> = serde_json::from_str(&text).expect("the probe publishes the set");
    let expected: Vec<&str> = api::fishing_gear::gerrant_only_fishing()
        .expect("the live Gerrant-only list")
        .to_vec();
    assert_eq!(
        got, expected,
        "the Gerrant-only set must follow the live static"
    );
}

/// `GERRANT_VENDOR` / `HARRY_VENDOR` are `{ keeper, stand, bankStand }` built from the live statics, the two
/// stands as `Tile` instances. No coordinate is committed here; the expected tiles are read live.
#[test]
fn fishing_vendors_match_the_live_statics() {
    if !api::test_support::game_data_available() {
        return;
    }
    let text = probe_text(
        r#"
import { GERRANT_VENDOR, HARRY_VENDOR } from '../../shim/fishing_gear.js';
export default class T extends LoopingBot {
    loop() {
        const v = (x) => ({ keeper: x.keeper, stand: [x.stand.x, x.stand.z, x.stand.level], bankStand: [x.bankStand.x, x.bankStand.z, x.bankStand.level] });
        globalThis.__probe = JSON.stringify({ gerrant: v(GERRANT_VENDOR), harry: v(HARRY_VENDOR) });
    }
}
"#,
        Some(data(ClientRevision::R289)),
    );
    let got: Value = serde_json::from_str(&text).expect("the probe publishes the vendors");
    for (key, vendor) in [
        (
            "gerrant",
            api::fishing_gear::gerrant_vendor().expect("the live Gerrant vendor"),
        ),
        (
            "harry",
            api::fishing_gear::harry_vendor().expect("the live Harry vendor"),
        ),
    ] {
        assert_eq!(
            got[key]["keeper"],
            serde_json::json!(vendor.keeper),
            "{key} keeper"
        );
        assert_eq!(
            got[key]["stand"],
            serde_json::json!([vendor.stand.x, vendor.stand.z, vendor.stand.level]),
            "{key} stand"
        );
        assert_eq!(
            got[key]["bankStand"],
            serde_json::json!([
                vendor.bank_stand.x,
                vendor.bank_stand.z,
                vendor.bank_stand.level
            ]),
            "{key} bank stand"
        );
    }
}

/// `fishingShopCost` refuses a name without `toLowerCase` before it reads any fact, so the `TypeError` cases
/// need no selected content; the unknown-name `null` case does. No price is committed.
#[test]
fn fishing_shop_cost_rejects_non_strings_and_unknown_names() {
    let rejects = probe_text(
        r#"
import { fishingShopCost } from '../../shim/fishing_gear.js';
export default class T extends LoopingBot {
    loop() {
        const errname = (f) => { try { f(); return 'no throw'; } catch (e) { return e.constructor.name; } };
        globalThis.__probe = JSON.stringify([
            errname(() => fishingShopCost(undefined)),
            errname(() => fishingShopCost(5)),
            errname(() => fishingShopCost(null)),
        ]);
    }
}
"#,
        None,
    );
    let got: Vec<String> =
        serde_json::from_str(&rejects).expect("the probe publishes the error names");
    assert_eq!(
        got,
        vec!["TypeError"; 3],
        "a name without toLowerCase earns the engine TypeError"
    );
    if !api::test_support::game_data_available() {
        return;
    }
    let unknown = probe_text(
        r#"
import { fishingShopCost } from '../../shim/fishing_gear.js';
export default class T extends LoopingBot {
    loop() {
        globalThis.__probe = JSON.stringify([
            fishingShopCost('zzz synthetic nonexistent zzz'),
            fishingShopCost(''),
        ]);
    }
}
"#,
        Some(data(ClientRevision::R289)),
    );
    let got: Vec<Value> = serde_json::from_str(&unknown).expect("the probe publishes the nulls");
    assert_eq!(
        got,
        vec![Value::Null, Value::Null],
        "an unknown name is null, never a price"
    );
}

/// The pure JS buy-plan family over synthetic gear and world callbacks. The world is a plain callback object,
/// the gear is synthetic, and the only real names used are read live from the price table at runtime, so no
/// price is committed. These cover the arithmetic the frozen `ToolAcquire.ts` planners define.
#[test]
fn plan_family_runs_the_synthetic_world_arithmetic() {
    let cost = probe_text(
        r#"
import { buyPlansCost, withBaitTarget } from '../../shim/fishing_gear.js';
export default class T extends LoopingBot {
    loop() {
        const method = { gear: [
            { name: 'Fishing rod', min: 1, restock: 1 },
            { name: 'Fishing bait', min: 2, restock: 5 },
        ] };
        const baited = withBaitTarget(method, 1000);
        globalThis.__probe = JSON.stringify({
            empty: buyPlansCost([]),
            sum: buyPlansCost([{ cost: 5 }, { cost: 7 }]),
            baitTarget: baited.gear.map((g) => g.restock),
            toolsUntouched: baited.gear[0] === method.gear[0],
        });
    }
}
"#,
        None,
    );
    let got: Value = serde_json::from_str(&cost).expect("the probe publishes the plan arithmetic");
    assert_eq!(
        got["empty"],
        serde_json::json!(0),
        "an empty cart costs nothing"
    );
    assert_eq!(
        got["sum"],
        serde_json::json!(12),
        "buyPlansCost sums the line prices"
    );
    assert_eq!(
        got["baitTarget"],
        serde_json::json!([1, 1000]),
        "the bait piece is topped up to the target, the tool is untouched"
    );
    assert_eq!(
        got["toolsUntouched"],
        serde_json::json!(true),
        "a non-bait piece keeps its identity"
    );

    if !api::test_support::game_data_available() {
        return;
    }
    let live = api::fishing_gear::fishing_shop_costs().expect("the live price table");
    let (tool_name, tool_price) = live[0];
    let tool = serde_json::to_string(tool_name).expect("a JS string literal");
    let planned = probe_text(
        &format!(
            r#"
import {{ planFishingGearBuys, planFishingGearAcquire, fishingGearShopCart, shopableMissingFishingGear }} from '../../shim/fishing_gear.js';
const w = {{
    invCount: (n) => (n === 'Coins' ? 1000 : 0),
    bankCount: (n) => (n === 'Coins' ? 0 : 0),
    heldCount: (n) => 0,
}};
export default class T extends LoopingBot {{
    loop() {{
        const method = {{ gear: [{{ name: {tool}, min: 1, restock: 1 }}] }};
        const plans = planFishingGearBuys(method, w);
        globalThis.__probe = JSON.stringify({{
            count: plans.length,
            cost: plans[0] ? plans[0].cost : null,
            qty: plans[0] ? plans[0].qty : null,
            equip: plans[0] ? plans[0].equip : null,
            acquire: planFishingGearAcquire(method, w) ? planFishingGearAcquire(method, w).cost : null,
            cart: fishingGearShopCart(method, w).length,
            shopable: shopableMissingFishingGear(method.gear, w.heldCount),
        }});
    }}
}}
"#
        ),
        Some(data(ClientRevision::R289)),
    );
    let got: Value = serde_json::from_str(&planned).expect("the probe publishes the buy plans");
    assert_eq!(
        got["count"],
        serde_json::json!(1),
        "the missing tool yields one buy plan"
    );
    assert_eq!(
        got["cost"],
        serde_json::json!(tool_price),
        "the plan costs the live unit price"
    );
    assert_eq!(
        got["qty"],
        serde_json::json!(1),
        "a tool is bought one at a time"
    );
    assert_eq!(
        got["equip"],
        serde_json::json!(false),
        "a buy plan is not an equip"
    );
    assert_eq!(
        got["acquire"],
        serde_json::json!(tool_price),
        "acquire returns the first plan"
    );
    assert_eq!(
        got["cart"],
        serde_json::json!(1),
        "the cart keeps the same-keeper plans"
    );
    assert_eq!(
        got["shopable"],
        serde_json::json!([tool_name]),
        "shopableMissing lists the missing pieces with a known price"
    );
}

/// `planFishingGearBuys` skips gear with no shop price and stops a bait stack it cannot afford, over a
/// synthetic world. The bait name is read live so no price is committed.
#[test]
fn plan_family_skips_unpriceable_and_unaffordable_gear() {
    if !api::test_support::game_data_available() {
        return;
    }
    let live = api::fishing_gear::fishing_shop_costs().expect("the live price table");
    let bait = serde_json::to_string("Fishing bait").expect("a JS string literal");
    let bait_price = live
        .iter()
        .find(|(name, _)| *name == "Fishing bait")
        .map(|(_, cost)| *cost)
        .expect("the live table must stock bait");
    let text = probe_text(
        &format!(
            r#"
import {{ planFishingGearBuys }} from '../../shim/fishing_gear.js';
const w = {{
    invCount: (n) => (n === 'Coins' ? 4 : 0),
    bankCount: (n) => 0,
    heldCount: (n) => 0,
}};
export default class T extends LoopingBot {{
    loop() {{
        const method = {{ gear: [
            {{ name: 'zzz synthetic nonexistent zzz', min: 1, restock: 1 }},
            {{ name: {bait}, min: 1, restock: 1000 }},
        ] }};
        const plans = planFishingGearBuys(method, w);
        globalThis.__probe = JSON.stringify(plans.map((p) => [p.name, p.qty, p.cost]));
    }}
}}
"#
        ),
        Some(data(ClientRevision::R289)),
    );
    let got: Vec<Vec<Value>> = serde_json::from_str(&text).expect("the probe publishes the plans");
    assert_eq!(
        got,
        vec![vec![
            serde_json::json!("Fishing bait"),
            serde_json::json!(1),
            serde_json::json!(bait_price)
        ]],
        "the unpriceable piece is skipped and the bait stack is cut to what 4 coins afford"
    );
}
