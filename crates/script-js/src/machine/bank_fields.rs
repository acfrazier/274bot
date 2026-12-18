//! Bank argument object field readers.

use serde_json::Value;

/// A boolean the object may omit or null; any other type is refused by name.
pub(super) fn optional_bool(
    object: &serde_json::Map<String, Value>,
    name: &str,
) -> Result<Option<bool>, String> {
    match object.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(format!("{name} must be a boolean")),
    }
}

pub(super) fn bank_boolean(
    object: &serde_json::Map<String, Value>,
    name: &str,
    default: bool,
) -> Result<bool, String> {
    Ok(optional_bool(object, name)?.unwrap_or(default))
}

pub(super) fn bank_number(
    object: &serde_json::Map<String, Value>,
    name: &str,
) -> Result<Option<f64>, String> {
    match object.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(value)) => value
            .as_f64()
            .map(Some)
            .ok_or_else(|| format!("{name} is not representable")),
        Some(_) => Err(format!("{name} must be a number")),
    }
}

pub(super) fn bank_string_list(value: Option<&Value>, name: &str) -> Result<Vec<String>, String> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(Vec::new());
    };
    let values = value
        .as_array()
        .ok_or_else(|| format!("{name} must be an array"))?;
    values
        .iter()
        .map(|value| bank_string_entry(value, name))
        .collect()
}

fn bank_string_entry(value: &Value, name: &str) -> Result<String, String> {
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("{name} entries must be strings"))
}
