//! Shared synthetic 289 smithy and fletching fixtures for acquisition tests.
//!
//! Runs identically with or without embedded local game data (`BOT_NO_LOCAL_GAME_DATA=1`).

use std::path::Path;
use std::sync::Arc;

use api::game_data::{decode_game_data, SelectedGameData, NPC_COMBAT_FACTS_VERSION};
use api::gather_methods::GatherCatalog;
use api::named_banks::{NamedBank, NamedBankFacts};
use api::recipes::RecipeCatalog;
use api::selected::ClientRevision;
use api::snapshot::{StatView, WorldTile};
use serde_json::{json, Value};

pub(crate) const COINS: i32 = 995;
pub(crate) const BRONZE_PICKAXE: i32 = 1265;
pub(crate) const HAMMER: i32 = 2347;
pub(crate) const KNIFE: i32 = 946;
pub(crate) const IRON_ORE: i32 = 440;
pub(crate) const COAL: i32 = 453;
pub(crate) const IRON_BAR: i32 = 2351;
pub(crate) const STEEL_BAR: i32 = 2353;
pub(crate) const NAILS: i32 = 4819;
pub(crate) const YEW_LOGS: i32 = 1515;
pub(crate) const UNSTRUNG_YEW_SHORTBOW: i32 = 68;
pub(crate) const YEW_SHORTBOW: i32 = 857;
pub(crate) const BOW_STRING: i32 = 1777;
pub(crate) const FLAX: i32 = 1779;
pub(crate) const BREAD: i32 = 2309;
pub(crate) const ANTIPOISON4: i32 = 2446;
pub(crate) const RAW_LOBSTER: i32 = 377;
pub(crate) const LOBSTER: i32 = 379;
pub(crate) const SHEARS: i32 = 1735;

pub(crate) const SHOPKEEPER_NPC: i32 = 520;
pub(crate) const IRON_ROCK_LOC: i32 = 2092;
pub(crate) const COAL_ROCK_LOC: i32 = 2096;
pub(crate) const FURNACE_LOC: i32 = 2781;
pub(crate) const ANVIL_LOC: i32 = 2783;
pub(crate) const BANK_BOOTH_LOC: i32 = 2213;

pub(crate) struct FixtureWorld {
    pub data: Arc<SelectedGameData>,
    pub recipes: Arc<RecipeCatalog>,
    pub gather: Arc<GatherCatalog>,
    pub banks: Arc<NamedBankFacts>,
}

pub(crate) fn fixture_world() -> FixtureWorld {
    let mut data = build_game_data();
    let recipes = Arc::new(build_recipes());
    let gather = Arc::new(build_gather());
    Arc::get_mut(&mut data)
        .expect("fresh synthetic SelectedGameData")
        .bind_test_catalogs(Arc::clone(&recipes), Some(Arc::clone(&gather)));
    let banks = Arc::new(NamedBankFacts::from_banks(vec![NamedBank::new(
        "Varrock West",
        WorldTile::new(3186, 3436, 0),
    )]));
    FixtureWorld {
        data,
        recipes,
        gather,
        banks,
    }
}

pub(crate) fn stats_with(entries: &[(&str, i32)]) -> Vec<StatView> {
    (0..21_i32)
        .map(|index| {
            let name = api::snapshot::stat_name(index as usize);
            let level = entries
                .iter()
                .find(|(skill, _)| skill.eq_ignore_ascii_case(name))
                .map_or(1, |(_, lvl)| *lvl);
            StatView {
                index,
                name: name.to_owned(),
                base: level,
                effective: level,
                xp: 100,
                used: true,
            }
        })
        .collect()
}

#[derive(Clone, Copy)]
enum ItemKind {
    Plain,
    Stack,
    Members,
}

fn item_json(id: i32, alias: &str, name: &str, cost: i32, kind: ItemKind) -> Value {
    let stackable = matches!(kind, ItemKind::Stack);
    let members = matches!(kind, ItemKind::Members);
    json!({
        "alias": alias, "id": id, "name": name, "cost": cost,
        "stackable": stackable, "members": members,
        "certificate_link": -1, "certificate_template": -1,
        "wear_position": -1, "wear_position_2": -1, "wear_position_3": -1,
        "worn_model": false, "tradeable": true, "stack_variant": false,
    })
}

fn build_game_data() -> Arc<SelectedGameData> {
    let items = vec![
        item_json(
            UNSTRUNG_YEW_SHORTBOW,
            "unstrung_yew_shortbow",
            "Yew shortbow (u)",
            160,
            ItemKind::Members,
        ),
        item_json(IRON_ORE, "iron_ore", "Iron ore", 17, ItemKind::Plain),
        item_json(COAL, "coal", "Coal", 45, ItemKind::Plain),
        item_json(
            YEW_SHORTBOW,
            "yew_shortbow",
            "Yew shortbow",
            320,
            ItemKind::Members,
        ),
        item_json(KNIFE, "knife", "Knife", 6, ItemKind::Plain),
        item_json(COINS, "coins", "Coins", 1, ItemKind::Stack),
        item_json(
            BRONZE_PICKAXE,
            "bronze_pickaxe",
            "Bronze pickaxe",
            1,
            ItemKind::Plain,
        ),
        item_json(YEW_LOGS, "yew_logs", "Yew logs", 160, ItemKind::Members),
        item_json(
            BOW_STRING,
            "bow_string",
            "Bow string",
            15,
            ItemKind::Members,
        ),
        item_json(FLAX, "flax", "Flax", 5, ItemKind::Members),
        item_json(HAMMER, "hammer", "Hammer", 1, ItemKind::Plain),
        item_json(IRON_BAR, "iron_bar", "Iron bar", 28, ItemKind::Plain),
        item_json(STEEL_BAR, "steel_bar", "Steel bar", 200, ItemKind::Plain),
        item_json(NAILS, "nails", "Steel nails", 2, ItemKind::Stack),
        item_json(BREAD, "bread", "Bread", 12, ItemKind::Plain),
        item_json(
            ANTIPOISON4,
            "4dose_antipoison",
            "Antipoison(4)",
            130,
            ItemKind::Plain,
        ),
        item_json(
            RAW_LOBSTER,
            "raw_lobster",
            "Raw lobster",
            150,
            ItemKind::Plain,
        ),
        item_json(LOBSTER, "lobster", "Lobster", 120, ItemKind::Plain),
        item_json(SHEARS, "shears", "Shears", 1, ItemKind::Plain),
    ];
    let payload = json!({
        "schema_version": 5,
        "revision": 289,
        "items": items,
        "consumption": [],
        "pickpocket": [],
        "npc_names": {
            "combat_facts_version": NPC_COMBAT_FACTS_VERSION,
            "rows": [shopkeeper_npc_row()],
        },
        "npc_placements": {
            "rows": [{"npc_id": SHOPKEEPER_NPC, "x": 3212, "z": 3415, "plane": 0, "mapsquare": "m50_53"}],
        },
        "loc_names": {
            "rows": [
                {"id": IRON_ROCK_LOC, "config": "ironrock1", "display": "Rocks", "ops": ["Mine", "Prospect"]},
                {"id": COAL_ROCK_LOC, "config": "coalrock1", "display": "Rocks", "ops": ["Mine", "Prospect"]},
                {"id": BANK_BOOTH_LOC, "config": "bankbooth", "display": "Bank booth", "ops": ["Use", "Use-quickly"]},
                {"id": FURNACE_LOC, "config": "furnace", "display": "Furnace", "ops": ["Use", "Smelt"]},
                {"id": ANVIL_LOC, "config": "anvil", "display": "Anvil", "ops": ["Smith"]},
            ],
        },
        "bank_placements": {
            "rows": [{"name": "Varrock West", "kind": "object", "id": BANK_BOOTH_LOC, "x": 3186, "z": 3436, "level": 0, "width": 1, "length": 1}],
            "missing": [],
        },
        "obj_spawns": {
            "rows": [
                {"obj_id": SHEARS, "x": 3188, "z": 3436, "plane": 0, "count": 1, "free": true},
                {"obj_id": SHEARS, "x": 3194, "z": 3436, "plane": 0, "count": 1, "free": true},
            ],
        },
        "shop_stock": {
            "rows": [{
                "inv": "generalstore",
                "restock": true,
                "keepers": ["shopkeeper"],
                "items": [
                    {"obj": "hammer", "baseline": 5, "restockTicks": 100},
                    {"obj": "bronze_pickaxe", "baseline": 5, "restockTicks": 100},
                    {"obj": "knife", "baseline": 5, "restockTicks": 100},
                    {"obj": "bread", "baseline": 10, "restockTicks": 100},
                    {"obj": "4dose_antipoison", "baseline": 5, "restockTicks": 100},
                    {"obj": "raw_lobster", "baseline": 10, "restockTicks": 100},
                ],
            }],
        },
    });
    decode_game_data(
        payload.to_string().as_bytes(),
        ClientRevision::R289,
        Path::new("fixture"),
    )
    .expect("fixture game data")
}

fn shopkeeper_npc_row() -> Value {
    json!({
        "id": SHOPKEEPER_NPC, "config": "shopkeeper", "display": "Shop keeper",
        "ops": ["Talk-to", "Trade"], "size": 1, "wanderrange": 2, "maxrange": 4,
        "attackrange": 0, "huntrange": 0, "vislevel": 0, "hitpoints": 1,
        "attack": 1, "defence": 1, "magic": 1, "attackbonus": 0, "rangeattack": 0,
        "magicattack": 0, "stabdefence": 0, "slashdefence": 0, "crushdefence": 0,
        "magicdefence": 0, "rangedefence": 0, "max_dealt": 1000,
    })
}

fn free_zones() -> Vec<u32> {
    let mut keys = Vec::new();
    for x in (3150..=3300).step_by(8) {
        for z in (3150..=3460).step_by(8) {
            let key = ((x >> 3) & 0x7ff) | (((z >> 3) & 0x7ff) << 11);
            keys.push(key as u32);
        }
    }
    keys.sort_unstable();
    keys.dedup();
    keys
}

fn build_recipes() -> RecipeCatalog {
    let mut recipes = vec![
        json!({
            "id": "smelt:iron_bar", "kind": "smelt", "skill": "smithing", "level": 15,
            "members": false, "station": "furnace", "station_op": "Smelt",
            "ui": "make_x", "menu_item": IRON_BAR,
            "inputs": [[IRON_ORE, 1]], "tools": [],
            "outputs": [[IRON_BAR, 1]], "returns": [], "chance": [1, 2], "stat_roll": false,
            "quest": null, "source": "fixture",
        }),
        json!({
            "id": "smelt:steel_bar", "kind": "smelt", "skill": "smithing", "level": 30,
            "members": false, "station": "furnace", "station_op": "Smelt",
            "ui": "make_x", "menu_item": STEEL_BAR,
            "inputs": [[IRON_ORE, 1], [COAL, 2]], "tools": [],
            "outputs": [[STEEL_BAR, 1]], "returns": [], "chance": null, "stat_roll": false,
            "quest": null, "source": "fixture",
        }),
        json!({
            "id": "smith:nails", "kind": "smith", "skill": "smithing", "level": 34,
            "members": false, "station": "anvil", "station_op": null,
            "ui": "main_make", "menu_item": NAILS,
            "inputs": [[STEEL_BAR, 1]], "tools": [HAMMER],
            "outputs": [[NAILS, 2]], "returns": [], "chance": null, "stat_roll": false,
            "quest": null, "source": "fixture",
        }),
        json!({
            "id": "fletch:unstrung_yew_shortbow", "kind": "fletch", "skill": "fletching", "level": 65,
            "members": true, "station": null, "station_op": null,
            "ui": "make_x", "menu_item": YEW_SHORTBOW,
            "inputs": [[YEW_LOGS, 1]], "tools": [KNIFE],
            "outputs": [[UNSTRUNG_YEW_SHORTBOW, 1]], "returns": [], "chance": null, "stat_roll": false,
            "quest": null, "source": "fixture",
        }),
        json!({
            "id": "fletch:yew_shortbow", "kind": "fletch", "skill": "fletching", "level": 65,
            "members": true, "station": null, "station_op": null, "ui": "direct",
            "inputs": [[UNSTRUNG_YEW_SHORTBOW, 1], [BOW_STRING, 1]], "tools": [],
            "outputs": [[YEW_SHORTBOW, 1]], "returns": [], "chance": null, "stat_roll": false,
            "quest": null, "source": "fixture",
        }),
        json!({
            "id": "cook:lobster", "kind": "cook", "skill": "cooking", "level": 40,
            "members": false, "station": "cooking_range", "station_op": "Cook",
            "ui": "make_x", "menu_item": LOBSTER,
            "inputs": [[RAW_LOBSTER, 1]], "tools": [],
            "outputs": [[LOBSTER, 1]], "returns": [], "chance": null, "stat_roll": false,
            "quest": null, "source": "fixture",
        }),
        json!({
            "id": "spin:bow_string", "kind": "spin", "skill": "crafting", "level": 10,
            "members": true, "station": "spinning_wheel", "station_op": "Spin",
            "ui": "make_x", "menu_item": FLAX,
            "inputs": [[FLAX, 1]], "tools": [],
            "outputs": [[BOW_STRING, 1]], "returns": [], "chance": null, "stat_roll": false,
            "quest": null, "source": "fixture",
        }),
    ];
    recipes.sort_by_key(|row| row["id"].as_str().unwrap_or_default().to_owned());
    let family = json!({
        "schema": 1,
        "facts": {
            "recipes": recipes,
            "harvests": [{
                "id": "pick:flax", "kind": "loc_pick", "locs": [2646], "npcs": [],
                "op": "Pick", "sites": [[2741, 3444, 0]], "held": null,
                "consumes_held": false, "outputs": [[FLAX, 1]], "members": true, "free": false,
                "chance": null, "source": "fixture",
            }],
            "stations": [
                {"station": "anvil", "locs": [ANVIL_LOC], "sites": [[3187, 3425, 0]]},
                {"station": "cooking_range", "locs": [2728], "sites": [[3212, 3217, 0]]},
                {"station": "furnace", "locs": [FURNACE_LOC], "sites": [[3226, 3255, 0]]},
                {"station": "spinning_wheel", "locs": [2644], "sites": [[3209, 3213, 1]]},
            ],
            "shops": [{
                "inv": "generalstore", "keepers": ["shopkeeper"], "sell": 1300, "buy": 400,
                "delta": 30, "scope": "shared", "allstock": true, "source": "fixture", "free": true,
            }],
            "free_zones": free_zones(),
        },
    });
    api::recipes::decode_fixture(family.to_string().as_bytes()).expect("fixture recipes")
}

fn mining_method(id: &str, resource: &str, loc_id: i32, ore_id: i32, level: u8) -> Value {
    json!({
        "id": id,
        "skill": "mining",
        "resources": [resource],
        "op": {"slot": 1, "label": "Mine"},
        "targets": {
            "state": "known",
            "value": [{
                "kind": "loc",
                "id": loc_id,
                "op": 1,
                "class": "resource",
                "respawn": {
                    "state": "known",
                    "value": {
                        "raw": 20,
                        "scale": {
                            "state": "known",
                            "value": {"rule": "fixed", "min_ticks": 10, "max_ticks": 20, "sources": ["scripts/mining.rs2:1-1"]}
                        },
                        "source": "scripts/mine.dbrow:1-1"
                    }
                }
            }]
        },
        "products": {"state": "known", "value": [{"item": ore_id, "level": level}]},
        "tools": {
            "state": "known",
            "value": [{
                "item": BRONZE_PICKAXE,
                "use_gate": {"skill": 14, "level": 0},
                "wield_gate": {"skill": 0, "level": 1}
            }]
        },
        "tick_arm": {
            "kind": "continuing", "roll_signal": "always", "delay_drop": false, "depletes": true,
            "native_arm": null, "act_min_d": 0, "act_silent": false, "no_gain": null,
            "skill_anim": null, "roll_anim": null, "cast_anim": null, "fletch_anim": 1248,
            "tool_facts": [{"item": BRONZE_PICKAXE, "native_arm": 7, "no_gain": false, "skill_anim": 625}]
        },
        "consumes": {"state": "known", "value": []},
        "requirements": {
            "state": "known",
            "value": [{"id": format!("{id}.lvl"), "source": "scripts/mine.dbrow:1-1", "kind": "skill", "skill": 14, "level": level}]
        },
        "spots": {"state": "known", "value": null},
        "forbidden_states": [],
        "sources": ["scripts/mine.dbrow:1-1"]
    })
}

fn build_gather() -> GatherCatalog {
    let family = json!({
        "schema": 4,
        "facts": {
            "entities": [
                "loc 2092 ironrock1 1 1",
                "loc 2096 coalrock1 1 1",
                "obj 440 iron_ore",
                "obj 453 coal",
                "obj 1265 bronze_pickaxe"
            ],
            "hazard_npcs": [],
            "incidental_gem_ids": [],
            "methods": [
                mining_method("mining.coal", "coal", COAL_ROCK_LOC, COAL, 30),
                mining_method("mining.iron", "iron", IRON_ROCK_LOC, IRON_ORE, 15)
            ],
            "loose": [],
            "zones": [],
            "movements": [],
            "placements": [{
                "file": "maps/m51_52.jm2",
                "rows": [
                    "1 0 20 40 l2092 0",
                    "2 0 22 40 l2096 0"
                ]
            }]
        }
    });
    api::gather_methods::decode_fixture(family.to_string().as_bytes()).expect("fixture gather")
}
