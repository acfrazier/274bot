//! Bank argument object field readers.

use serde_json::Value;

pub(super) fn bank_object<'a>(
    value: &'a Value,
    description: &str,
) -> Result<&'a serde_json::Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{description} must be an object"))
}

pub(super) fn bank_field<'a>(
    object: &'a serde_json::Map<String, Value>,
    name: &str,
    alias: Option<&str>,
) -> Option<&'a Value> {
    match object.get(name) {
        Some(value) => Some(value),
        None => alias.and_then(|alias| object.get(alias)),
    }
}

pub(super) fn bank_string(
    object: &serde_json::Map<String, Value>,
    name: &str,
    alias: Option<&str>,
) -> Result<Option<String>, String> {
    match bank_field(object, name, alias) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(format!("{name} must be a string")),
    }
}

pub(super) fn bank_required_string(
    object: &serde_json::Map<String, Value>,
    name: &str,
    alias: Option<&str>,
) -> Result<String, String> {
    bank_string(object, name, alias)?.ok_or_else(|| format!("{name} is required"))
}

pub(super) fn bank_boolean(
    object: &serde_json::Map<String, Value>,
    name: &str,
    default: bool,
) -> Result<bool, String> {
    match object.get(name) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("{name} must be a boolean")),
    }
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
