//! Bank argument scalar coercions and count checks.

use serde_json::Value;

use super::bank_fields::bank_field;

pub(super) fn bank_integer(value: &Value, name: &str) -> Result<i64, String> {
    let Some(number) = value.as_f64() else {
        return Err(format!("{name} must be an integer"));
    };
    if !number.is_finite()
        || number.fract() != 0.0
        || number < i64::MIN as f64
        || number >= (i64::MAX as f64)
    {
        return Err(format!("{name} must be an integer"));
    }
    Ok(number as i64)
}

pub(super) fn bank_i32(value: &Value, name: &str) -> Result<i32, String> {
    i32::try_from(bank_integer(value, name)?).map_err(|_| format!("{name} is outside i32 range"))
}

pub(super) fn bank_tile(value: &Value, name: &str) -> Result<api::snapshot::WorldTile, String> {
    serde_json::from_value(value.clone()).map_err(|error| format!("{name}: {error}"))
}

pub(super) fn bank_optional_tile(
    object: &serde_json::Map<String, Value>,
    name: &str,
    alias: Option<&str>,
) -> Result<Option<api::snapshot::WorldTile>, String> {
    match bank_field(object, name, alias) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => bank_tile(value, name).map(Some),
    }
}

/// Withdraw tier before the bank's posted stock is known; `quantity` carries the threshold, and All
/// is chosen only when it covers the observed row.
pub(super) fn bank_withdraw_threshold(value: &Value) -> i64 {
    let amount = match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::Bool(value) => f64::from(u8::from(*value)),
        _ => f64::NAN,
    };
    if amount >= 10.0 {
        amount.floor().min(9_007_199_254_740_991.0) as i64
    } else {
        1
    }
}
pub(super) fn bank_js_number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::Bool(value) => f64::from(u8::from(*value)),
        Value::String(value) => {
            let value = value.trim();
            if value.is_empty() {
                0.0
            } else {
                value.parse().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    }
}

pub(super) fn bank_safe_integer(number: f64) -> bool {
    number.is_finite() && number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0
}

pub(super) fn bank_numeric_i32(number: f64) -> Option<i32> {
    (bank_safe_integer(number) && number >= f64::from(i32::MIN) && number <= f64::from(i32::MAX))
        .then_some(number as i32)
}

pub(super) fn bank_id_number(value: &Value) -> Option<i32> {
    let Value::Number(number) = value else {
        return None;
    };
    bank_numeric_i32(number.as_f64()?)
}

pub(super) fn bank_withdraw_count(value: &Value) -> Option<i64> {
    bank_withdraw_count_number(bank_js_number(value))
}

pub(super) fn bank_withdraw_count_number(count: f64) -> Option<i64> {
    (bank_safe_integer(count) && (1.0..=f64::from(i32::MAX)).contains(&count))
        .then_some(count as i64)
}

pub(super) fn bank_withdraw_lands_as(value: &Value) -> Option<i32> {
    bank_numeric_i32(bank_js_number(value))
}

pub(super) fn bank_positive_withdraw_count(value: &Value, name: &str) -> Result<i64, String> {
    bank_withdraw_count(value).ok_or_else(|| format!("{name} must be a positive i32"))
}

pub(super) fn bank_required_id(value: &Value, name: &str) -> Result<i32, String> {
    bank_id_number(value).ok_or_else(|| format!("{name} must be an i32 item id"))
}

pub(super) fn bank_required_lands_as(value: &Value) -> Result<i32, String> {
    bank_withdraw_lands_as(value).ok_or_else(|| "lands_as must be a safe i32".into())
}
