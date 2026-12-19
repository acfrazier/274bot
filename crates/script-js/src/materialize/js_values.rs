//! JS value readers, writers and materializers shared by the materialize modules.

use super::{callback_v8 as cb, value_v8};
use serde::Serialize;

pub(crate) fn materialize<'s, T: Serialize + ?Sized>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &T,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    value_v8::to_v8(scope, value).map_err(|err| cb::type_error(scope, &err.to_string()))
}

pub(crate) fn set_key(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
    value: v8::Local<v8::Value>,
) {
    if let Some(key) =
        v8::String::new_from_utf8(scope, key.as_bytes(), v8::NewStringType::Internalized)
    {
        let _ = obj.set(scope, key.into(), value);
    }
}

pub(crate) fn js_string_arg(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> String {
    if value.is_null_or_undefined() {
        return String::new();
    }
    value
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default()
}

pub(crate) fn js_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    s: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    v8::String::new(scope, s)
        .map(|v| v.into())
        .ok_or_else(|| "v8 string alloc failed".to_string())
}

pub(crate) fn js_string_array(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<Vec<String>, String> {
    if value.is_null_or_undefined() {
        return Ok(Vec::new());
    }
    let arr = value
        .to_object(scope)
        .and_then(|o| v8::Local::<v8::Array>::try_from(o).ok())
        .ok_or_else(|| "expected string array".to_string())?;
    let len = arr.length();
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        let item = arr
            .get_index(scope, i)
            .ok_or_else(|| "array get failed".to_string())?;
        out.push(js_string_arg(scope, item));
    }
    Ok(out)
}
