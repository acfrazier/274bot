//! The settings bags: the per-card and profile-global settings as JS values, built from the
//! typed JSON map.

use super::fields::*;
use crate::js_engine::{Obj, Scope, Val};
use crate::materialize::js_values::js_string;
use crate::runtime::v8_runtime::Runtime;

/// Install the per-card and profile-global settings as distinct bags, built
/// as JS values from the typed map (never JSON text evaluated as source).
pub(in crate::runtime) fn materialize_settings_bag(
    runtime: &mut Runtime,
    bag: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), String> {
    crate::scene::bank_select::settings(bag);
    crate::economy::duel::settings(bag);
    runtime.with_scope(|scope| {
        let global = scope.global();
        let host = global
            .get(scope, "__rs2b0t_host")
            .and_then(|host| {
                host.as_obj()
                    .ok_or_else(|| scope.type_error("settings bag: no __rs2b0t_host object"))
            })
            .map_err(|_| "settings bag: no __rs2b0t_host object".to_string())?;
        let card = json_object_without(scope, bag, script::CLUE_DUEL_PARTNER)
            .map_err(|e| format!("settings bag: {e}"))?;
        set(scope, &host, "settingsBag", card.into_val())?;
        let globals = scope
            .new_object()
            .map_err(|_| "global settings bag: object allocation failed".to_string())?;
        if let Some(partner) = bag.get(script::CLUE_DUEL_PARTNER) {
            let partner =
                json_value(scope, partner).map_err(|e| format!("global settings bag: {e}"))?;
            set(scope, &globals, script::CLUE_DUEL_PARTNER, partner)?;
        }
        for key in ["useMageBank", "useZanarisBank"] {
            if let Some(enabled) = bag.get(key).and_then(serde_json::Value::as_bool) {
                set_bool(scope, &globals, key, enabled)?;
            }
        }
        set(scope, &host, "globalSettingsBag", globals.into_val())
    })
}

/// A JSON value as the value `JSON.parse` would give for its text: plain
/// objects inheriting `Object.prototype` whose keys are own data properties
/// (a `__proto__` key included), real arrays, and every number a JS Number
/// (integers past 2^53 round, never a BigInt).
fn json_value<'js>(scope: &Scope<'js>, value: &serde_json::Value) -> Result<Val<'js>, String> {
    Ok(match value {
        serde_json::Value::Null => scope.null(),
        serde_json::Value::Bool(b) => scope.bool(*b),
        serde_json::Value::Number(n) => num(scope, n.as_f64().unwrap_or(f64::NAN)),
        serde_json::Value::String(s) => js_string(scope, s)?,
        serde_json::Value::Array(items) => {
            let arr = scope
                .new_array()
                .map_err(|_| "array allocation failed".to_string())?;
            for (i, item) in items.iter().enumerate() {
                let item = json_value(scope, item)?;
                push_index(scope, &arr, i, item)?;
            }
            arr.into_val()
        }
        serde_json::Value::Object(map) => json_object(scope, map)?.into_val(),
    })
}

fn json_object<'js>(
    scope: &Scope<'js>,
    map: &serde_json::Map<String, serde_json::Value>,
) -> Result<Obj<'js>, String> {
    let obj = scope
        .new_object()
        .map_err(|_| "object allocation failed".to_string())?;
    for (key, value) in map {
        let value = json_value(scope, value)?;
        obj.create_data_property(scope, key, value)
            .map_err(|_| format!("js object set failed for {key:?}"))?;
    }
    Ok(obj)
}

fn json_object_without<'js>(
    scope: &Scope<'js>,
    map: &serde_json::Map<String, serde_json::Value>,
    omitted: &str,
) -> Result<Obj<'js>, String> {
    let obj = scope
        .new_object()
        .map_err(|_| "object allocation failed".to_string())?;
    for (key, value) in map {
        if key == omitted {
            continue;
        }
        let value = json_value(scope, value)?;
        obj.create_data_property(scope, key, value)
            .map_err(|_| format!("js object set failed for {key:?}"))?;
    }
    Ok(obj)
}
