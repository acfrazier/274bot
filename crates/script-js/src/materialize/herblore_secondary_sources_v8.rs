//! Herblore secondary sources: the card's collection policy joined to the
//! selected cache's item display names.
//!
//! Policy (modes, anchors, radii, banks, shop stands, shield and food flags)
//! is rs2b0t `src/bot/data/herbloreSecondarySources.ts:49-146`; every item
//! name is the selected object table's display name for the row's alias
//! (289 `pack/obj.pack:223,231,221,1975,239,2152,243,235,1540,1590,233,1973,237,
//! 2150`). Shop NPC names are the 289 `.npc` display names (Betty, Wydin,
//! Jatix), each placed on the upstream stand tile in `npc_placements`.

use super::{callback_v8 as cb, value_v8};
use crate::runtime::v8_runtime::Runtime;
use crate::scene::selected_data::{self, GAME_DATA_UNAVAILABLE};
use api::game_data::SelectedGameData;
use serde::Serialize;

type Value<'s> = v8::Local<'s, v8::Value>;
type Args<'s> = v8::FunctionCallbackArguments<'s>;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_herblore_secondary_sources", sources)
}

#[derive(Clone, Copy, Serialize)]
struct Tile {
    x: i32,
    z: i32,
    level: i32,
}

const fn tile(x: i32, z: i32, level: i32) -> Option<Tile> {
    Some(Tile { x, z, level })
}

/// One upstream row with item names still as selected-object aliases.
#[derive(Clone, Copy)]
struct Policy {
    id: &'static str,
    item: &'static str,
    mode: &'static str,
    anchor: Option<Tile>,
    search_radius: i32,
    bank: Option<Tile>,
    bank_name: Option<&'static str>,
    take_food: bool,
    need_shield: bool,
    key: Option<&'static str>,
    source: Option<&'static str>,
    shop_npc: Option<&'static str>,
    shop_stand: Option<Tile>,
    tool_shop_npc: Option<&'static str>,
    tool_shop_stand: Option<Tile>,
    tool: Option<&'static str>,
    grind_from: Option<&'static str>,
}

const BASE: Policy = Policy {
    id: "",
    item: "",
    mode: "",
    anchor: None,
    search_radius: 0,
    bank: None,
    bank_name: None,
    take_food: false,
    need_shield: false,
    key: None,
    source: None,
    shop_npc: None,
    shop_stand: None,
    tool_shop_npc: None,
    tool_shop_stand: None,
    tool: None,
    grind_from: None,
};

const SHIELD: &str = "antidragonbreathshield";

// herbloreSecondarySources.ts:49-146, in upstream order.
const POLICIES: [Policy; 8] = [
    Policy {
        id: "red_spiders_eggs",
        item: "red_spiders_eggs",
        mode: "loot",
        anchor: tile(3120, 9952, 0),
        search_radius: 14,
        bank: tile(3094, 3493, 0),
        bank_name: Some("Edgeville"),
        take_food: true,
        ..BASE
    },
    Policy {
        id: "snape_grass",
        item: "snape_grass",
        mode: "loot",
        anchor: tile(2908, 3294, 0),
        search_radius: 16,
        bank: tile(3013, 3355, 0),
        bank_name: Some("Falador East"),
        take_food: true,
        ..BASE
    },
    Policy {
        id: "eye_of_newt",
        item: "eye_of_newt",
        mode: "buy",
        anchor: tile(3012, 3259, 0),
        search_radius: 6,
        bank: tile(3093, 3243, 0),
        bank_name: Some("Draynor"),
        shop_npc: Some("Betty"),
        shop_stand: tile(3012, 3259, 0),
        ..BASE
    },
    Policy {
        id: "chocolate_dust",
        item: "chocolate_dust",
        mode: "buy_grind",
        anchor: tile(3014, 3204, 0),
        search_radius: 6,
        bank: tile(3093, 3243, 0),
        bank_name: Some("Draynor"),
        shop_npc: Some("Wydin"),
        shop_stand: tile(3014, 3204, 0),
        tool_shop_npc: Some("Jatix"),
        tool_shop_stand: tile(2899, 3427, 0),
        tool: Some("pestle_and_mortar"),
        grind_from: Some("chocolate_bar"),
        ..BASE
    },
    Policy {
        id: "white_berries",
        item: "white_berries",
        mode: "loot",
        anchor: tile(3216, 3812, 0),
        search_radius: 12,
        bank: tile(2616, 3332, 0),
        bank_name: Some("Ardougne West"),
        take_food: true,
        need_shield: true,
        ..BASE
    },
    Policy {
        id: "toads_legs",
        item: "toads_legs",
        mode: "loot_process",
        anchor: tile(2415, 3514, 0),
        search_radius: 18,
        bank: tile(2449, 3482, 1),
        bank_name: Some("Grand Tree"),
        source: Some("swamp_toad"),
        ..BASE
    },
    Policy {
        id: "blue_dragon_scale",
        item: "blue_dragon_scale",
        mode: "loot",
        anchor: tile(2906, 9804, 0),
        search_radius: 9,
        bank: tile(2946, 3369, 0),
        bank_name: Some("Falador West"),
        take_food: true,
        need_shield: true,
        key: Some("dusty_key"),
        ..BASE
    },
    Policy {
        id: "unicorn_horn_dust",
        item: "unicorn_horn_dust",
        mode: "bank_grind",
        search_radius: 6,
        tool: Some("pestle_and_mortar"),
        grind_from: Some("unicorn_horn"),
        ..BASE
    },
];

/// The upstream `SecondarySource`; an absent optional is an absent property.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Source<'a> {
    id: &'static str,
    name: &'a str,
    mode: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    anchor: Option<Tile>,
    search_radius: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    bank: Option<Tile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bank_name: Option<&'static str>,
    take_food: bool,
    need_shield: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    key_name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shop_npc: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shop_stand: Option<Tile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_shop_npc: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_shop_stand: Option<Tile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    grind_from: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Catalog<'a> {
    dragonfire_shield: &'a str,
    secondary_sources: Vec<Source<'a>>,
}

fn name<'a>(data: &'a SelectedGameData, alias: &str) -> Result<&'a str, String> {
    data.item_by_alias(alias)
        .and_then(|item| item.name.as_deref())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| format!("selected item {alias:?} has no display name"))
}

fn optional<'a>(
    data: &'a SelectedGameData,
    alias: Option<&str>,
) -> Result<Option<&'a str>, String> {
    alias.map(|alias| name(data, alias)).transpose()
}

impl<'a> Source<'a> {
    fn selected(data: &'a SelectedGameData, p: &Policy) -> Result<Self, String> {
        Ok(Self {
            id: p.id,
            name: name(data, p.item)?,
            mode: p.mode,
            anchor: p.anchor,
            search_radius: p.search_radius,
            bank: p.bank,
            bank_name: p.bank_name,
            take_food: p.take_food,
            need_shield: p.need_shield,
            key_name: optional(data, p.key)?,
            source_name: optional(data, p.source)?,
            shop_npc: p.shop_npc,
            shop_stand: p.shop_stand,
            tool_shop_npc: p.tool_shop_npc,
            tool_shop_stand: p.tool_shop_stand,
            tool_name: optional(data, p.tool)?,
            grind_from: optional(data, p.grind_from)?,
        })
    }
}

fn materialize<'s, T: Serialize + ?Sized>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &T,
) -> cb::JsResult<'s, Value<'s>> {
    value_v8::to_v8(scope, value).map_err(|err| cb::type_error(scope, &err.to_string()))
}

fn plain_error<'s>(scope: &mut v8::PinScope<'s, '_>, message: &str) -> cb::Throw<'s> {
    let message = v8::String::new(scope, message).unwrap_or_else(|| v8::String::empty(scope));
    cb::Throw::Value(v8::Exception::error(scope, message))
}

/// `catalog`, `byName(name)` and `byId(id)` over the selected object table.
fn sources<'s>(scope: &mut v8::PinScope<'s, '_>, args: Args<'s>, rv: v8::ReturnValue) {
    let result = sources_result(scope, &args);
    cb::finish(scope, rv, result);
}

fn sources_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &Args<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let operation = cb::to_string(scope, args.get(0))?;
    let Some(data) = selected_data::selected_data() else {
        return unselected_sources(scope, &operation);
    };
    match operation.as_str() {
        "catalog" => catalog_value(scope, &data),
        "byName" => by_name(scope, &data, args.get(1)),
        "byId" => by_id(scope, &data, args.get(1)),
        _ => Err(cb::not_impl(scope, "herblore secondary-source operation")),
    }
}

/// The module still loads without selected facts, as `item-db` does: `catalog`
/// answers an empty shape and every lookup fails closed.
fn unselected_sources<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    operation: &str,
) -> cb::JsResult<'s, Value<'s>> {
    if operation == "catalog" {
        return materialize(
            scope,
            &serde_json::json!({ "dragonfireShield": null, "secondarySources": [] }),
        );
    }
    Err(cb::not_impl(scope, GAME_DATA_UNAVAILABLE))
}

fn catalog_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: &SelectedGameData,
) -> cb::JsResult<'s, Value<'s>> {
    let mut rows = Vec::with_capacity(POLICIES.len());
    for policy in &POLICIES {
        rows.push(Source::selected(data, policy).map_err(|message| cb::not_impl(scope, &message))?);
    }
    let shield = name(data, SHIELD).map_err(|message| cb::not_impl(scope, &message))?;
    materialize(
        scope,
        &Catalog {
            dragonfire_shield: shield,
            secondary_sources: rows,
        },
    )
}

/// `name.trim().toLowerCase()` matched against each policy's display name or id.
fn by_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: &SelectedGameData,
    given: Value<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    // `name.trim().toLowerCase()`; `s.name.toLowerCase() === want || s.id === want`.
    if given.is_null_or_undefined() {
        let which = if given.is_null() { "null" } else { "undefined" };
        return Err(cb::type_error(
            scope,
            &format!("Cannot read properties of {which} (reading 'trim')"),
        ));
    }
    if !given.is_string() {
        return Err(cb::type_error(scope, "name.trim is not a function"));
    }
    let want = cb::to_string(scope, given)?.trim().to_lowercase();
    for policy in &POLICIES {
        let display = name(data, policy.item).map_err(|message| cb::not_impl(scope, &message))?;
        if display.to_lowercase() == want || policy.id == want {
            let row =
                Source::selected(data, policy).map_err(|message| cb::not_impl(scope, &message))?;
            return materialize(scope, &row);
        }
    }
    Ok(v8::null(scope).into())
}

fn by_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: &SelectedGameData,
    given: Value<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let found = if given.is_string() {
        let id = cb::to_string(scope, given)?;
        POLICIES.iter().find(|policy| policy.id == id)
    } else {
        None
    };
    let Some(policy) = found else {
        let id = cb::to_string(scope, given)?;
        return Err(plain_error(scope, &format!("unknown secondary {id}")));
    };
    let row = Source::selected(data, policy).map_err(|message| cb::not_impl(scope, &message))?;
    materialize(scope, &row)
}
