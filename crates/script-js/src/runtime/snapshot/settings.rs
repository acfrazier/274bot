//! The settings bags: the per-card and profile-global settings as V8 values, built from the
//! typed JSON map.

use super::fields::*;
use crate::materialize::js_values::js_string;
use crate::runtime::v8_runtime::Runtime;

/// Install the per-card and profile-global settings as distinct bags, built
/// as V8 values from the typed map (never JSON text evaluated as source).
pub(in crate::runtime) fn materialize_settings_bag(
    runtime: &mut Runtime,
    bag: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), String> {
    crate::scene::bank_select::settings(bag);
    script::economy::duel::settings(bag);
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let global = scope.get_current_context().global(scope);
    let host_key = js_string(scope, "__rs2b0t_host")?;
    let host = global
        .get(scope, host_key)
        .and_then(|host| host.to_object(scope))
        .ok_or_else(|| "settings bag: no __rs2b0t_host object".to_string())?;
    let card = json_object_without(scope, bag, script::CLUE_DUEL_PARTNER)
        .map_err(|e| format!("settings bag: {e}"))?;
    set(scope, host, "settingsBag", card)?;
    let globals = v8::Object::new(scope);
    if let Some(partner) = bag.get(script::CLUE_DUEL_PARTNER) {
        let partner =
            json_value(scope, partner).map_err(|e| format!("global settings bag: {e}"))?;
        set(scope, globals, script::CLUE_DUEL_PARTNER, partner)?;
    }
    for key in ["useMageBank", "useZanarisBank"] {
        if let Some(enabled) = bag.get(key).and_then(serde_json::Value::as_bool) {
            set_bool(scope, globals, key, enabled)?;
        }
    }
    set(scope, host, "globalSettingsBag", globals.into())
}

/// A JSON value as the value `JSON.parse` would give for its text: plain
/// objects inheriting `Object.prototype` whose keys are own data properties
/// (a `__proto__` key included), real arrays, and every number a JS Number
/// (integers past 2^53 round, never a BigInt).
fn json_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &serde_json::Value,
) -> Result<v8::Local<'s, v8::Value>, String> {
    Ok(match value {
        serde_json::Value::Null => v8::null(scope).into(),
        serde_json::Value::Bool(b) => v8::Boolean::new(scope, *b).into(),
        serde_json::Value::Number(n) => num(scope, n.as_f64().unwrap_or(f64::NAN)),
        serde_json::Value::String(s) => js_string(scope, s)?,
        serde_json::Value::Array(items) => {
            let arr = v8::Array::new(scope, items.len() as i32);
            for (i, item) in items.iter().enumerate() {
                let item = json_value(scope, item)?;
                push_index(scope, arr, i, item)?;
            }
            arr.into()
        }
        serde_json::Value::Object(map) => json_object(scope, map)?,
    })
}

fn json_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: &serde_json::Map<String, serde_json::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let obj = v8::Object::new(scope);
    for (key, value) in map {
        let name =
            v8::String::new(scope, key).ok_or_else(|| "v8 string alloc failed".to_string())?;
        let value = json_value(scope, value)?;
        obj.create_data_property(scope, name.into(), value)
            .ok_or_else(|| format!("v8 object set failed for {key:?}"))?;
    }
    Ok(obj.into())
}

fn json_object_without<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: &serde_json::Map<String, serde_json::Value>,
    omitted: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let obj = v8::Object::new(scope);
    for (key, value) in map {
        if key == omitted {
            continue;
        }
        let name =
            v8::String::new(scope, key).ok_or_else(|| "v8 string alloc failed".to_string())?;
        let value = json_value(scope, value)?;
        obj.create_data_property(scope, name.into(), value)
            .ok_or_else(|| format!("v8 object set failed for {key:?}"))?;
    }
    Ok(obj.into())
}
