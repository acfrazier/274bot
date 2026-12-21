use mlua::{Function, Lua, Table, Value};
use script::native::SettingsBag;

use super::interact::required_text;
use super::values::{integer, refuse, Refusal, RAW_NEXT_KEY};

const UNKNOWN_KEY_MAX_BYTES: usize = 64;
pub(crate) const LIST_16: &[i64] = &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
pub(crate) const LIST_17: &[i64] = &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17];
const LIST_18: &[i64] = &[
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
];
pub(crate) const LIST_33: &[i64] = &[
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26,
    27, 28, 29, 30, 31, 32, 33,
];
pub(crate) const LIST_34: &[i64] = &[
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26,
    27, 28, 29, 30, 31, 32, 33, 34,
];
pub(crate) const STEPS_3: &[usize] = &[0, 1, 2];
pub(crate) const STEPS_4: &[usize] = &[0, 1, 2, 3];
pub(crate) const STEPS_5: &[usize] = &[0, 1, 2, 3, 4];
pub(crate) const STEPS_6: &[usize] = &[0, 1, 2, 3, 4, 5];
pub(crate) const STEPS_7: &[usize] = &[0, 1, 2, 3, 4, 5, 6];
pub(crate) const STEPS_9: &[usize] = &[0, 1, 2, 3, 4, 5, 6, 7, 8];
#[cfg(feature = "neural-combat")]
pub(crate) const STEPS_10: &[usize] = &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9];
pub(crate) const STEPS_18: &[usize] =
    &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17];
pub(crate) const STEPS_26: &[usize] = &[
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
];
pub(crate) const TILE_KEYS: &[&str] = &["x", "z", "level"];
const AREA_BOX_KEYS: &[&str] = &["min_x", "min_z", "max_x", "max_z", "level"];
pub(crate) const WITHDRAW_X_KEYS: &[&str] = &[
    "name",
    "count",
    "bank_item_id",
    "lands_as_id",
    "action",
    "bank_generation",
];
pub(crate) const INSPECT_OPTION_KEYS: &[&str] = &[
    "allow_teleports",
    "allow_wilderness",
    "allow_bank_fetch",
    "avoid",
    "max_expansions",
    "request_id",
];
pub(crate) const AVOID_RECT_KEYS: &[&str] = &["minX", "maxX", "minZ", "maxZ", "level"];

pub(crate) fn copy_text_fields(
    table: &Table,
    keys: &[&'static str],
    out: &mut SettingsBag,
) -> Result<(), Refusal> {
    for &field in keys {
        match table.raw_get::<Value>(field)? {
            Value::Nil => {}
            other => {
                let text = required_text(&other, field)?;
                out.insert(String::from(field), serde_json::Value::String(text));
            }
        }
    }
    Ok(())
}

pub(crate) fn copy_int_fields(
    table: &Table,
    keys: &[&'static str],
    out: &mut SettingsBag,
) -> Result<(), Refusal> {
    for &field in keys {
        match table.raw_get::<Value>(field)? {
            Value::Nil => {}
            other => {
                let number = integer(&other, field)?;
                out.insert(String::from(field), serde_json::Value::from(number));
            }
        }
    }
    Ok(())
}

pub(crate) fn copy_bool_fields(
    table: &Table,
    keys: &[&'static str],
    out: &mut SettingsBag,
) -> Result<(), Refusal> {
    for &field in keys {
        match table.raw_get::<Value>(field)? {
            Value::Nil => {}
            Value::Boolean(flag) => {
                out.insert(String::from(field), serde_json::Value::Bool(flag));
            }
            _ => return Err(refuse(field, "a boolean or nil")),
        }
    }
    Ok(())
}

fn known_key(allowed: &[&'static str], bytes: &[u8]) -> bool {
    for &entry in allowed {
        if entry.as_bytes() == bytes {
            return true;
        }
    }
    false
}

fn bounded_key(bytes: &[u8]) -> String {
    let end = bytes.len().min(UNKNOWN_KEY_MAX_BYTES);
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

pub(crate) fn reject_unknown_keys(
    lua: &Lua,
    table: &Table,
    allowed: &[&'static str],
    steps: &[usize],
    context: &'static str,
) -> Result<(), Refusal> {
    let next_fn: Function = lua.named_registry_value(RAW_NEXT_KEY)?;
    let mut cursor = Value::Nil;
    for _ in steps {
        let (key, _): (Value, Value) = next_fn.call((table, cursor))?;
        match &key {
            Value::Nil => return Ok(()),
            Value::String(text) => {
                let bytes = text.as_bytes();
                if !known_key(allowed, &bytes) {
                    return Err(Refusal::UnknownKey {
                        context,
                        key: bounded_key(&bytes),
                    });
                }
            }
            _ => return Err(refuse(context, "a table with only known string keys")),
        }
        cursor = key;
    }
    Err(refuse(context, "a table with only known string keys"))
}

fn sequence_index_in_bounds(value: &Value, count: usize) -> bool {
    match value {
        Value::Integer(number) => *number >= 1 && (*number as usize) <= count,
        Value::Number(number) => {
            number.is_finite()
                && number.fract() == 0.0
                && *number >= 1.0
                && *number <= (count as f64)
        }
        _ => false,
    }
}

pub(crate) fn reject_non_sequence_keys(
    lua: &Lua,
    table: &Table,
    count: usize,
    steps: &[i64],
    field: &'static str,
) -> Result<(), Refusal> {
    let next_fn: Function = lua.named_registry_value(RAW_NEXT_KEY)?;
    let mut cursor = Value::Nil;
    for _ in steps {
        let (key, _): (Value, Value) = next_fn.call((table, cursor))?;
        match key {
            Value::Nil => return Ok(()),
            other => {
                if !sequence_index_in_bounds(&other, count) {
                    return Err(refuse(field, "a contiguous list table"));
                }
                cursor = other;
            }
        }
    }
    Err(refuse(field, "a contiguous list table"))
}

pub(crate) fn text_list(
    lua: &Lua,
    table: &Table,
    slots: &[i64],
    steps: &[i64],
    field: &'static str,
) -> Result<Vec<String>, Refusal> {
    let mut items = Vec::new();
    for &index in slots {
        match table.raw_get::<Value>(index)? {
            Value::Nil => break,
            other => Vec::push(&mut items, required_text(&other, field)?),
        }
    }
    reject_non_sequence_keys(lua, table, items.len(), steps, field)?;
    Ok(items)
}

fn text_values(items: Vec<String>) -> serde_json::Value {
    serde_json::Value::Array(items.into_iter().map(serde_json::Value::String).collect())
}

pub(crate) fn text_array(
    lua: &Lua,
    table: &Table,
    slots: &[i64],
    steps: &[i64],
    field: &'static str,
) -> Result<serde_json::Value, Refusal> {
    Ok(text_values(text_list(lua, table, slots, steps, field)?))
}

pub(crate) fn int_array(
    lua: &Lua,
    table: &Table,
    slots: &[i64],
    steps: &[i64],
    field: &'static str,
) -> Result<serde_json::Value, Refusal> {
    let mut items = Vec::new();
    for &index in slots {
        match table.raw_get::<Value>(index)? {
            Value::Nil => break,
            other => Vec::push(&mut items, serde_json::Value::from(integer(&other, field)?)),
        }
    }
    reject_non_sequence_keys(lua, table, items.len(), steps, field)?;
    Ok(serde_json::Value::Array(items))
}

pub(crate) fn copy_list_fields(
    lua: &Lua,
    table: &Table,
    keys: &[&'static str],
    out: &mut SettingsBag,
) -> Result<(), Refusal> {
    for &field in keys {
        match table.raw_get::<Value>(field)? {
            Value::Nil => {}
            Value::Table(list) => {
                out.insert(
                    String::from(field),
                    text_array(lua, &list, LIST_33, LIST_34, field)?,
                );
            }
            _ => return Err(refuse(field, "a table of strings or nil")),
        }
    }
    Ok(())
}

pub(crate) fn area_box_json(lua: &Lua, value: &Value) -> Result<serde_json::Value, Refusal> {
    let Value::Table(table) = value else {
        return Err(refuse("area", "a region table"));
    };
    reject_unknown_keys(lua, table, AREA_BOX_KEYS, STEPS_6, "area")?;
    let mut box_map = SettingsBag::new();
    copy_int_fields(table, AREA_BOX_KEYS, &mut box_map)?;
    Ok(serde_json::Value::Object(box_map))
}

pub(crate) fn area_array(
    lua: &Lua,
    table: &Table,
    slots: &[i64],
) -> Result<serde_json::Value, Refusal> {
    let mut boxes = Vec::new();
    for &index in slots {
        match table.raw_get::<Value>(index)? {
            Value::Nil => break,
            other => Vec::push(&mut boxes, area_box_json(lua, &other)?),
        }
    }
    reject_non_sequence_keys(lua, table, boxes.len(), LIST_18, "area")?;
    Ok(serde_json::Value::Array(boxes))
}
