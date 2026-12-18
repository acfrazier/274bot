//! The frozen dragon sites table and its two read-only catalog calls.

use serde_json::{json, Value};

/// The frozen `DRAGON_SITES`, in its key order.
pub fn dragon_sites() -> Value {
    serde_json::from_str(include_str!("sites.json")).unwrap_or(Value::Array(Vec::new()))
}

pub(super) fn call(name: &str, _args: &[Value]) -> Result<Value, String> {
    match name {
        "sites" => Ok(dragon_sites()),
        "enclaveTargetOptions" => Ok(json!(["both", "dragons", "demons"])),
        _ => Err(format!("not impl: hunting {name}")),
    }
}
