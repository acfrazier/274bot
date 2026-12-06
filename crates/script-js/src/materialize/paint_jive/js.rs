//! JS object and array readers, and the property setter, for the paint jive
//! module. Missing or `null` values read as the caller's default.

use crate::materialize::js_values::{js_string, js_string_arg, js_string_array};

pub(super) fn js_opt_i32(scope: &mut v8::PinScope, value: v8::Local<v8::Value>, default: i32) -> i32 {
    if value.is_null_or_undefined() {
        return default;
    }
    value
        .number_value(scope)
        .filter(|n| n.is_finite())
        .map(|n| n.trunc() as i32)
        .unwrap_or(default)
}

/// A formatter argument: JS `Number(v)` — `null` reads 0, `undefined` reads
/// `NaN`, and a non-finite number is preserved so the frozen formats' NaN and
/// Infinity branches are reached instead of being rounded to the default.
pub(super) fn js_f64(scope: &mut v8::PinScope, value: v8::Local<v8::Value>, default: f64) -> f64 {
    if value.is_null() {
        return default;
    }
    if value.is_undefined() {
        return f64::NAN;
    }
    value.number_value(scope).unwrap_or(default)
}

pub(super) fn js_i32_array(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<Vec<i32>, String> {
    if value.is_null_or_undefined() {
        return Ok(Vec::new());
    }
    let arr = value
        .to_object(scope)
        .and_then(|o| v8::Local::<v8::Array>::try_from(o).ok())
        .ok_or_else(|| "expected i32 array".to_string())?;
    let len = arr.length();
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        let item = arr
            .get_index(scope, i)
            .ok_or_else(|| "array get failed".to_string())?;
        out.push(js_opt_i32(scope, item, 0));
    }
    Ok(out)
}

pub(super) fn js_obj_opt_string(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
    key: &str,
) -> Option<String> {
    let obj = value.to_object(scope)?;
    let key = v8::String::new(scope, key)?;
    let got = obj.get(scope, key.into())?;
    if got.is_null_or_undefined() {
        return None;
    }
    Some(js_string_arg(scope, got))
}

pub(super) fn js_obj_string(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
    key: &str,
    default: &str,
) -> String {
    js_obj_opt_string(scope, value, key)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_string())
}

pub(super) fn js_obj_i32(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
    key: &str,
    default: i32,
) -> i32 {
    let Some(obj) = value.to_object(scope) else {
        return default;
    };
    let Some(key) = v8::String::new(scope, key) else {
        return default;
    };
    let Some(got) = obj.get(scope, key.into()) else {
        return default;
    };
    js_opt_i32(scope, got, default)
}

pub(super) fn js_obj_string_array(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
    key: &str,
) -> Result<Vec<String>, String> {
    let Some(obj) = value.to_object(scope) else {
        return Ok(Vec::new());
    };
    let Some(key) = v8::String::new(scope, key) else {
        return Ok(Vec::new());
    };
    let Some(got) = obj.get(scope, key.into()) else {
        return Ok(Vec::new());
    };
    js_string_array(scope, got)
}

pub(super) fn js_string_array_value<'s, S: AsRef<str>>(
    scope: &mut v8::PinScope<'s, '_>,
    lines: &[S],
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, lines.len() as i32);
    for (i, line) in lines.iter().enumerate() {
        let value = js_string(scope, line.as_ref())?;
        arr.set_index(scope, i as u32, value)
            .ok_or_else(|| "v8 array set failed".to_string())?;
    }
    Ok(arr.into())
}

pub(super) fn set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: &str,
    value: v8::Local<'s, v8::Value>,
) -> Result<(), String> {
    let key = v8::String::new(scope, key).ok_or_else(|| "v8 key alloc failed".to_string())?;
    obj.set(scope, key.into(), value)
        .ok_or_else(|| "v8 set failed".to_string())?;
    Ok(())
}
