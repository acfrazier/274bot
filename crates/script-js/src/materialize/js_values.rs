//! JS value readers, writers and materializers shared by the materialize modules.

use super::{callback_v8 as cb, value_v8};
use crate::js_engine::{Obj, Scope, Val};
use serde::Serialize;

pub(crate) fn materialize<'js, T: Serialize + ?Sized>(
    scope: &Scope<'js>,
    value: &T,
) -> cb::JsResult<'js, Val<'js>> {
    value_v8::to_v8(scope, value).map_err(|err| cb::type_error(scope, &err.to_string()))
}

pub(crate) fn set_key<'js>(scope: &Scope<'js>, obj: &Obj<'js>, key: &str, value: Val<'js>) {
    let _ = obj.set(scope, key, value);
}

pub(crate) fn js_string_arg<'js>(scope: &Scope<'js>, value: &Val<'js>) -> String {
    if value.is_null_or_undefined() {
        return String::new();
    }
    scope.to_js_string(value).unwrap_or_default()
}

pub(crate) fn js_string<'js>(scope: &Scope<'js>, s: &str) -> Result<Val<'js>, String> {
    scope
        .string(s)
        .map_err(|_| "js string alloc failed".to_owned())
}

pub(crate) fn js_string_array<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
) -> Result<Vec<String>, String> {
    if value.is_null_or_undefined() {
        return Ok(Vec::new());
    }
    let arr = value
        .as_arr()
        .ok_or_else(|| "expected string array".to_owned())?;
    let len = arr.len();
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let item = arr
            .get(scope, i)
            .map_err(|_| "array get failed".to_owned())?;
        out.push(js_string_arg(scope, &item));
    }
    Ok(out)
}
