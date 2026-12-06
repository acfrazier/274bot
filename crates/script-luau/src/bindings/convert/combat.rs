use mlua::{Lua, Table, Value};
use script::api_combat::CombatSessionRequest;
use script::native::SettingsBag;

use super::interact::required_text;
use super::settings::{
    area_array, area_box_json, copy_bool_fields, copy_int_fields, copy_list_fields,
    copy_text_fields, int_array, reject_unknown_keys, text_array, LIST_17, LIST_33, LIST_34,
    STEPS_18, STEPS_26, STEPS_4, STEPS_5, TILE_KEYS,
};
use super::values::{integer, refuse, Args, Refusal};

const COMBAT_TARGET_KEYS: &[&str] = &["npc", "npcId", "attackers", "player"];
const COMBAT_ALLOWED_KEYS: &[&str] = &[
    "target",
    "pick",
    "notTargetingOthers",
    "area",
    "radius",
    "lostRadius",
    "style",
    "meleeMode",
    "rangedMode",
    "spells",
    "fallbackSpells",
    "prayer",
    "food",
    "potions",
    "retaliate",
    "budgetTicks",
    "pvp",
];
const GATHER_ALLOWED_KEYS: &[&str] = &[
    "skill",
    "woodcuttingResources",
    "miningResources",
    "fishingMethod",
    "targetPreference",
    "tickMethod",
    "location",
    "site",
    "customTile",
    "radius",
    "disposition",
    "bank",
    "baitTarget",
    "buyTools",
    "food",
    "foodTarget",
    "eatBelow",
    "coinTarget",
    "reserveTeleport",
    "reserveCasts",
    "allowTeleports",
    "allowWilderness",
    "allowDangerZones",
    "deathPolicy",
    "maxDeaths",
];
const COMBAT_TEXT_KEYS: &[&str] = &["pick", "style", "meleeMode", "rangedMode"];
const COMBAT_INT_KEYS: &[&str] = &["radius", "lostRadius", "budgetTicks"];
const COMBAT_BOOL_KEYS: &[&str] = &[
    "notTargetingOthers",
    "fallbackSpells",
    "prayer",
    "food",
    "potions",
    "retaliate",
    "pvp",
];
const GATHER_TEXT_KEYS: &[&str] = &[
    "skill",
    "fishingMethod",
    "targetPreference",
    "tickMethod",
    "location",
    "site",
    "disposition",
    "bank",
    "food",
    "reserveTeleport",
    "deathPolicy",
];
const GATHER_LIST_KEYS: &[&str] = &["woodcuttingResources", "miningResources"];
const GATHER_INT_KEYS: &[&str] = &[
    "radius",
    "baitTarget",
    "foodTarget",
    "eatBelow",
    "coinTarget",
    "reserveCasts",
    "maxDeaths",
];
const GATHER_BOOL_KEYS: &[&str] = &[
    "buyTools",
    "allowTeleports",
    "allowWilderness",
    "allowDangerZones",
];

fn combat_npc_field(lua: &Lua, table: &Table, target: &mut SettingsBag) -> Result<(), Refusal> {
    match table.raw_get::<Value>("npc")? {
        Value::Nil => {}
        Value::String(_) => {
            let text = required_text(&table.raw_get::<Value>("npc")?, "target.npc")?;
            target.insert(String::from("npc"), serde_json::Value::String(text));
        }
        Value::Table(list) => {
            target.insert(
                String::from("npc"),
                text_array(lua, &list, LIST_33, LIST_34, "target.npc")?,
            );
        }
        _ => return Err(refuse("target.npc", "a string or table of strings")),
    }
    Ok(())
}

fn combat_npc_id_field(lua: &Lua, table: &Table, target: &mut SettingsBag) -> Result<(), Refusal> {
    match table.raw_get::<Value>("npcId")? {
        Value::Nil => {}
        Value::Table(list) => {
            target.insert(
                String::from("npcId"),
                int_array(lua, &list, LIST_33, LIST_34, "target.npcId")?,
            );
        }
        other => {
            let id = integer(&other, "target.npcId")?;
            target.insert(String::from("npcId"), serde_json::Value::from(id));
        }
    }
    Ok(())
}

fn combat_target_json(lua: &Lua, value: &Value) -> Result<serde_json::Value, Refusal> {
    let Value::Table(table) = value else {
        return Err(refuse("target", "a table"));
    };
    reject_unknown_keys(lua, table, COMBAT_TARGET_KEYS, STEPS_5, "target")?;
    let mut target = SettingsBag::new();
    combat_npc_field(lua, table, &mut target)?;
    combat_npc_id_field(lua, table, &mut target)?;
    copy_text_fields(table, &["attackers", "player"], &mut target)?;
    Ok(serde_json::Value::Object(target))
}

fn combat_target_field(lua: &Lua, table: &Table, map: &mut SettingsBag) -> Result<(), Refusal> {
    match table.raw_get::<Value>("target")? {
        Value::Nil => {}
        other => {
            map.insert(String::from("target"), combat_target_json(lua, &other)?);
        }
    }
    Ok(())
}

fn combat_area_field(lua: &Lua, table: &Table, map: &mut SettingsBag) -> Result<(), Refusal> {
    match table.raw_get::<Value>("area")? {
        Value::Nil => {}
        Value::Table(area) => {
            let encoded = if area.is_empty() {
                serde_json::Value::Array(Vec::new())
            } else {
                match area.raw_get::<Value>(1)? {
                    Value::Nil => area_box_json(lua, &Value::Table(area))?,
                    _ => area_array(lua, &area, LIST_17)?,
                }
            };
            map.insert(String::from("area"), encoded);
        }
        _ => return Err(refuse("area", "a region table or list of region tables")),
    }
    Ok(())
}

fn combat_spells_field(lua: &Lua, table: &Table, map: &mut SettingsBag) -> Result<(), Refusal> {
    match table.raw_get::<Value>("spells")? {
        Value::Nil => {}
        Value::Table(list) => {
            map.insert(
                String::from("spells"),
                text_array(lua, &list, LIST_33, LIST_34, "spells")?,
            );
        }
        _ => return Err(refuse("spells", "a table of strings")),
    }
    Ok(())
}

pub(crate) fn combat_request(lua: &Lua, args: &Args) -> Result<CombatSessionRequest, Refusal> {
    let Value::Table(table) = args.first() else {
        return Err(refuse("request", "a table"));
    };
    reject_unknown_keys(lua, table, COMBAT_ALLOWED_KEYS, STEPS_18, "request")?;
    let mut map = SettingsBag::new();
    combat_target_field(lua, table, &mut map)?;
    combat_area_field(lua, table, &mut map)?;
    combat_spells_field(lua, table, &mut map)?;
    copy_text_fields(table, COMBAT_TEXT_KEYS, &mut map)?;
    copy_int_fields(table, COMBAT_INT_KEYS, &mut map)?;
    copy_bool_fields(table, COMBAT_BOOL_KEYS, &mut map)?;
    match CombatSessionRequest::from_value(&serde_json::Value::Object(map)) {
        Ok(request) => Ok(request),
        Err(error) => Err(Refusal::Detail(error.to_string())),
    }
}

pub(crate) fn gather_settings(lua: &Lua, args: &Args) -> Result<SettingsBag, Refusal> {
    let mut bag = SettingsBag::new();
    let table = match args.first() {
        Value::Nil => return Ok(bag),
        Value::Table(table) => table,
        _ => return Err(refuse("settings", "a table or nil")),
    };
    reject_unknown_keys(lua, table, GATHER_ALLOWED_KEYS, STEPS_26, "settings")?;
    copy_text_fields(table, GATHER_TEXT_KEYS, &mut bag)?;
    copy_list_fields(lua, table, GATHER_LIST_KEYS, &mut bag)?;
    copy_int_fields(table, GATHER_INT_KEYS, &mut bag)?;
    copy_bool_fields(table, GATHER_BOOL_KEYS, &mut bag)?;
    match table.raw_get::<Value>("customTile")? {
        Value::Nil => {}
        Value::Table(tile) => {
            reject_unknown_keys(lua, &tile, TILE_KEYS, STEPS_4, "customTile")?;
            let mut tile_map = SettingsBag::new();
            copy_int_fields(&tile, TILE_KEYS, &mut tile_map)?;
            bag.insert(
                String::from("customTile"),
                serde_json::Value::Object(tile_map),
            );
        }
        _ => return Err(refuse("customTile", "a tile table or nil")),
    }
    Ok(bag)
}
