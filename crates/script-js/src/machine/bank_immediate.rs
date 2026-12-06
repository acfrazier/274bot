//! Bank starts that settle without a row.

use serde_json::Value;

use super::bank_fields::{bank_object, bank_required_string};
use super::bank_values::{
    bank_id_number, bank_js_number, bank_numeric_i32, bank_safe_integer,
    bank_withdraw_count_number, bank_withdraw_lands_as,
};
use super::family::Outcome;

pub(super) fn bank_op_immediate_outcome(
    family: &str,
    value: &Value,
) -> Result<Option<Outcome>, String> {
    match family {
        "bank_task" => bank_task_immediate(value),
        "bank_op" => bank_op_kind_immediate(value),
        _ => Ok(None),
    }
}

fn bank_task_immediate(value: &Value) -> Result<Option<Outcome>, String> {
    let object = bank_object(value, "bank arguments")?;
    if bank_required_string(object, "kind", None)? == "coins" {
        // A held target that is not a safe integer names no pack count;
        // it settles false before any bank action.
        let need = bank_js_number(object.get("need").unwrap_or(&Value::Null));
        if !bank_safe_integer(need) {
            return Ok(Some(Outcome::Done(Value::Bool(false))));
        }
    }
    Ok(None)
}

fn bank_op_kind_immediate(value: &Value) -> Result<Option<Outcome>, String> {
    let object = bank_object(value, "bank arguments")?;
    let kind = bank_required_string(object, "kind", None)?;
    let outcome = match kind.as_str() {
        "withdraw-id" => withdraw_id_immediate(object)?,
        "withdraw-x" => withdraw_x_immediate(object)?,
        "withdraw-x-id" => withdraw_x_id_immediate(object)?,
        "deposit-x-id" => deposit_x_id_immediate(object)?,
        _ => None,
    };
    Ok(outcome.map(|value| Outcome::Done(Value::Bool(value))))
}

fn withdraw_id_immediate(object: &serde_json::Map<String, Value>) -> Result<Option<bool>, String> {
    let id = object.get("id").ok_or("id is required")?;
    bank_required_string(object, "op", None)?;
    Ok(bank_id_number(id).is_none().then_some(false))
}

fn withdraw_x_immediate(object: &serde_json::Map<String, Value>) -> Result<Option<bool>, String> {
    bank_required_string(object, "name", None)?;
    let count = bank_js_number(object.get("count").unwrap_or(&Value::Null));
    Ok(if bank_safe_integer(count) && count <= 0.0 {
        Some(true)
    } else if bank_withdraw_count_number(count).is_none() {
        Some(false)
    } else {
        None
    })
}

fn withdraw_x_id_immediate(
    object: &serde_json::Map<String, Value>,
) -> Result<Option<bool>, String> {
    let id = object.get("id").ok_or("id is required")?;
    let count = bank_js_number(object.get("count").unwrap_or(&Value::Null));
    if bank_safe_integer(count) && count <= 0.0 {
        return Ok(Some(true));
    }
    let lands_as = object.get("lands_as").unwrap_or(&Value::Null);
    Ok((bank_withdraw_count_number(count).is_none()
        || bank_id_number(id).is_none()
        || bank_withdraw_lands_as(lands_as).is_none())
    .then_some(false))
}

fn deposit_x_id_immediate(object: &serde_json::Map<String, Value>) -> Result<Option<bool>, String> {
    // Upstream `depositXById` returns true for `count <= 0` before it
    // touches the bank (`Bank.ts:332-333`). Anything else needs an
    // exact-id Deposit-X with a count-dialog answer, which no bank
    // seat operation performs.
    let count = bank_js_number(object.get("count").unwrap_or(&Value::Null));
    if count <= 0.0 {
        Ok(Some(true))
    } else {
        Err("the bank seat has no exact-id deposit-X operation".into())
    }
}

/// `Bank.backpackReady(expected)`: a row that is not an i32 or exceeds the backpack becomes the
/// impossible row (upstream `sameBackpack` compares with `===`).
pub(super) fn bank_expected_pack(
    value: Option<&Value>,
) -> Result<Option<Vec<script::bank::request::BankPackRow>>, String> {
    use script::bank::request::{IMPOSSIBLE_PACK_ROW, MAX_EXPECTED_PACK_ROWS};
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let rows = value
        .as_array()
        .ok_or_else(|| "expected must be an array".to_string())?;
    if rows.len() > MAX_EXPECTED_PACK_ROWS {
        return Ok(Some(vec![IMPOSSIBLE_PACK_ROW]));
    }
    Ok(Some(rows.iter().map(expected_pack_row).collect()))
}

fn expected_pack_row(row: &Value) -> script::bank::request::BankPackRow {
    use script::bank::request::{BankPackRow, IMPOSSIBLE_PACK_ROW};
    let Some(row) = row.as_object() else {
        return IMPOSSIBLE_PACK_ROW;
    };
    match (
        pack_field(row, "slot"),
        pack_field(row, "id"),
        pack_field(row, "count"),
    ) {
        (Some(slot), Some(id), Some(count)) => BankPackRow { slot, id, count },
        _ => IMPOSSIBLE_PACK_ROW,
    }
}

fn pack_field(row: &serde_json::Map<String, Value>, name: &str) -> Option<i32> {
    row.get(name)
        .and_then(Value::as_f64)
        .and_then(bank_numeric_i32)
}

/// `sortBank({ categoryOverrides })` entries as `[id, category]` pairs. The
/// category must be one of the native `BankCategory` names.
pub(super) fn bank_category_overrides(
    value: Option<&Value>,
) -> Result<Vec<script::bank::request::BankCategoryOverride>, String> {
    use script::bank::request::MAX_SORT_OVERRIDES;
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(Vec::new());
    };
    let entries = value
        .as_array()
        .ok_or_else(|| "categoryOverrides must be a Map".to_string())?;
    if entries.len() > MAX_SORT_OVERRIDES {
        return Err(format!(
            "categoryOverrides has more than {MAX_SORT_OVERRIDES} entries"
        ));
    }
    entries.iter().map(category_override).collect()
}

fn category_override(entry: &Value) -> Result<script::bank::request::BankCategoryOverride, String> {
    use script::bank::request::BankCategoryOverride;
    let pair = entry
        .as_array()
        .filter(|pair| pair.len() == 2)
        .ok_or_else(|| "categoryOverrides entries must be [id, category]".to_string())?;
    let id = bank_id_number(&pair[0])
        .ok_or_else(|| "categoryOverrides ids must be i32 item ids".to_string())?;
    let name = pair[1]
        .as_str()
        .ok_or_else(|| "categoryOverrides categories must be strings".to_string())?;
    let category = script::bank::sort::CATEGORY_ORDER
        .iter()
        .position(|category| category.as_str() == name)
        .and_then(|index| u8::try_from(index).ok())
        .ok_or_else(|| format!("unknown bank category {name:?}"))?;
    Ok(BankCategoryOverride { id, category })
}
