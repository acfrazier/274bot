//! Local compatibility calculations and argument materialization.
//!
//! This module owns no action, continuation, timer, callback handle, or wire.
use api::snapshot::WorldTile;
use script::bank::request::{BankSeatDestination, BankSeatNpcAccess, BankSeatObjectAccess};
use serde_json::Value;

pub use script::bank::ops::{truthy, withdraw_op, WithdrawAmount};

pub(crate) fn bank_object<'a>(
    value: &'a Value,
    description: &str,
) -> Result<&'a serde_json::Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{description} must be an object"))
}

pub(crate) fn bank_field<'a>(
    object: &'a serde_json::Map<String, Value>,
    name: &str,
    alias: Option<&str>,
) -> Option<&'a Value> {
    match object.get(name) {
        Some(value) => Some(value),
        None => alias.and_then(|alias| object.get(alias)),
    }
}

pub(crate) fn bank_string(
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

pub(crate) fn bank_required_string(
    object: &serde_json::Map<String, Value>,
    name: &str,
    alias: Option<&str>,
) -> Result<String, String> {
    bank_string(object, name, alias)?.ok_or_else(|| format!("{name} is required"))
}

/// Read a posted tile, including the supported nested `tile` form.
pub fn read_tile(value: &Value) -> Option<WorldTile> {
    let value = value.get("tile").unwrap_or(value);
    Some(WorldTile {
        x: i32::try_from(value.get("x")?.as_i64()?).ok()?,
        z: i32::try_from(value.get("z")?.as_i64()?).ok()?,
        level: value
            .get("level")
            .and_then(Value::as_i64)
            .and_then(|value| i32::try_from(value).ok())
            .unwrap_or(0),
    })
}

/// Read a bank destination and its optional object or NPC access declaration.
pub fn read_destination(value: &Value) -> Option<BankSeatDestination> {
    let tile = read_tile(value)?;
    let mut npc_access = None;
    let mut object_access = None;
    if let Some(access) = value.get("npcAccess").filter(|value| !value.is_null()) {
        if access.get("choose").is_some_and(Value::is_null) {
            return None;
        }
        npc_access = Some(bank_npc_access(access, "npcAccess").ok()?);
    } else if let Some(access) = value.get("access").filter(|value| !value.is_null()) {
        let object = access.as_object()?;
        object_access = Some(
            self::object_access(object, bank_field(object, "openFirst", Some("open_first")))
                .ok()?,
        );
    }
    Some(BankSeatDestination::new(tile, object_access, npc_access))
}

pub(crate) fn bank_npc_access(
    value: &Value,
    description: &str,
) -> Result<BankSeatNpcAccess, String> {
    let object = bank_object(value, description)?;
    Ok(BankSeatNpcAccess::new(
        bank_required_string(object, "name", None)?,
        bank_required_string(object, "op", None)?,
        bank_string(object, "choose", None)?,
    ))
}

pub(crate) fn object_access(
    object: &serde_json::Map<String, Value>,
    open_first: Option<&Value>,
) -> Result<BankSeatObjectAccess, String> {
    let (open_first_name, open_first_op) = match open_first {
        None | Some(Value::Null) => (None, None),
        Some(value) => {
            let opener = bank_object(value, "open_first")?;
            (
                Some(bank_required_string(opener, "name", None)?),
                Some(bank_required_string(opener, "op", None)?),
            )
        }
    };
    Ok(BankSeatObjectAccess::new(
        bank_required_string(object, "name", None)?,
        bank_required_string(object, "op", None)?,
        open_first_name,
        open_first_op,
    ))
}

/// JS `Number(value)` for the values a caller passes (an absent argument
/// arrives as `null` and reads as `undefined`: NaN).
pub fn js_number(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::String(s) => {
            let s = s.trim();
            if s.is_empty() {
                0.0
            } else {
                s.parse().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    }
}
