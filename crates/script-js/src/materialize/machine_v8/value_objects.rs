//! Machine results use ordinary objects, including for maps with a `__proto__` key.

use crate::js_engine::{to_js, JsResult, Scope, Val};
use serde_json::Value;

/// Beyond this depth use the general serializer, as for hook arguments.
const MAX_VALUE_DEPTH: usize = 8;

pub(super) fn machine_value<'js>(
    scope: &Scope<'js>,
    value: &Value,
    depth: usize,
) -> JsResult<'js, Val<'js>> {
    match value {
        Value::Object(map) if depth < MAX_VALUE_DEPTH => {
            let object = scope.new_object()?;
            for (key, item) in map {
                object.create_data_property(scope, key, machine_value(scope, item, depth + 1)?)?;
            }
            Ok(object.into_val())
        }
        Value::Array(items) if depth < MAX_VALUE_DEPTH => {
            let array = scope.new_array()?.into_val();
            let object = scope.to_object(&array)?;
            for (index, item) in items.iter().enumerate() {
                let item = machine_value(scope, item, depth + 1)?;
                object.create_data_property(scope, &index.to_string(), item)?;
            }
            Ok(array)
        }
        _ => to_js(scope, value).map_err(|error| error.into_throw(scope)),
    }
}
