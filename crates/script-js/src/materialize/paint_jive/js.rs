//! JS object and array readers, and the property setter, for the paint jive
//! module. Missing or `null` values read as the caller's default.

use crate::js_engine::{Obj, Scope, Val};
use crate::materialize::js_values::{js_string, js_string_arg, js_string_array};

/// A formatter argument: JS `Number(v)` — `null` reads 0, `undefined` reads
/// `NaN`, and a non-finite number is preserved so the frozen formats' NaN and
/// Infinity branches are reached instead of being rounded to the default.
pub(super) fn js_f64<'js>(scope: &Scope<'js>, value: Val<'js>, default: f64) -> f64 {
    if value.is_null() {
        return default;
    }
    if value.is_undefined() {
        return f64::NAN;
    }
    scope.to_js_number(&value).unwrap_or(default)
}

pub(super) fn js_opt_i32<'js>(scope: &Scope<'js>, value: Val<'js>, default: i32) -> i32 {
    if value.is_null_or_undefined() {
        return default;
    }
    let Ok(number) = scope.to_js_number(&value) else {
        return default;
    };
    if !number.is_finite()
        || number.fract() != 0.0
        || number < i32::MIN as f64
        || number > i32::MAX as f64
    {
        default
    } else {
        number as i32
    }
}

pub(super) fn js_i32_array<'js>(scope: &Scope<'js>, value: &Val<'js>) -> Result<Vec<i32>, String> {
    if value.is_null_or_undefined() {
        return Ok(Vec::new());
    }
    let arr = value
        .as_arr()
        .ok_or_else(|| "expected i32 array".to_string())?;
    let len = arr.len();
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let item = arr
            .get(scope, i)
            .map_err(|_| "array get failed".to_string())?;
        out.push(js_opt_i32(scope, item, 0));
    }
    Ok(out)
}

pub(super) fn js_obj_opt_string<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    key: &str,
) -> Option<String> {
    let obj = scope.to_object(value).ok()?;
    let got = obj.get(scope, key).ok()?;
    if got.is_null_or_undefined() {
        return None;
    }
    Some(js_string_arg(scope, &got))
}

pub(super) fn js_obj_string<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    key: &str,
    default: &str,
) -> String {
    js_obj_opt_string(scope, value, key)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_string())
}

pub(super) fn js_obj_i32<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    key: &str,
    default: i32,
) -> i32 {
    let Ok(obj) = scope.to_object(value) else {
        return default;
    };
    let Ok(got) = obj.get(scope, key) else {
        return default;
    };
    js_opt_i32(scope, got, default)
}

pub(super) fn js_obj_string_array<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    key: &str,
) -> Result<Vec<String>, String> {
    let Ok(obj) = scope.to_object(value) else {
        return Ok(Vec::new());
    };
    let Ok(got) = obj.get(scope, key) else {
        return Ok(Vec::new());
    };
    js_string_array(scope, &got)
}

pub(super) fn js_string_array_value<'js, S: AsRef<str>>(
    scope: &Scope<'js>,
    lines: &[S],
) -> Result<Val<'js>, String> {
    let arr = scope
        .new_array()
        .map_err(|_| "js array alloc failed".to_string())?;
    for (i, line) in lines.iter().enumerate() {
        let value = js_string(scope, line.as_ref())?;
        arr.set(scope, i, value)
            .map_err(|_| "js array set failed".to_string())?;
    }
    Ok(arr.into_val())
}

pub(super) fn set<'js>(
    scope: &Scope<'js>,
    obj: &Obj<'js>,
    key: &str,
    value: Val<'js>,
) -> Result<(), String> {
    obj.set(scope, key, value)
        .map_err(|_| "js set failed".to_string())
}
