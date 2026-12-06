//! JS value readers and writers shared by the selected-facts exports, and the
//! tile, number and string-array conversions.

use super::*;

pub(super) fn finite_number(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> Option<f64> {
    value
        .is_number()
        .then(|| value.number_value(scope))
        .flatten()
        .filter(|number| number.is_finite())
}

pub(super) fn world_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    hostname: v8::Local<'s, v8::Value>,
    value_count: v8::Local<'s, v8::Value>,
    value: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let hostname = js_to_string(scope, hostname)?;
    let value_count =
        js_i32(scope, value_count)?.ok_or_else(|| "world must be 1, 2 or 3".to_string())?;
    let value_count =
        usize::try_from(value_count).map_err(|_| "world must be 1, 2 or 3".to_string())?;
    let value = if value_count == 1 {
        Some(js_to_string(scope, value)?)
    } else {
        None
    };
    let selected = script::registry::resolve_world_number(&hostname, value_count, value.as_deref())
        .map_err(str::to_owned)?;
    Ok(v8::Integer::new(scope, selected).into())
}

pub(super) fn int_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[i32],
) -> Result<v8::Local<'s, v8::Value>, String> {
    let array = v8::Array::new(scope, i32::try_from(values.len()).unwrap_or(i32::MAX));
    for (index, value) in values.iter().enumerate() {
        let value = v8::Integer::new(scope, *value);
        array
            .set_index(scope, index as u32, value.into())
            .ok_or_else(|| "selected facts integer array".to_string())?;
    }
    Ok(array.into())
}

pub(super) fn string_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[String],
) -> Result<v8::Local<'s, v8::Value>, String> {
    let array = v8::Array::new(scope, i32::try_from(values.len()).unwrap_or(i32::MAX));
    for (index, value) in values.iter().enumerate() {
        let value = v8_str(scope, value)?;
        array
            .set_index(scope, index as u32, value)
            .ok_or_else(|| "selected facts string array".to_string())?;
    }
    Ok(array.into())
}

pub(super) fn static_string_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: impl ExactSizeIterator<Item = &'static str>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let array = v8::Array::new(scope, i32::try_from(values.len()).unwrap_or(i32::MAX));
    for (index, value) in values.enumerate() {
        let value = v8_str(scope, value)?;
        array
            .set_index(scope, index as u32, value)
            .ok_or_else(|| "selected facts static string array".to_string())?;
    }
    Ok(array.into())
}

pub(super) fn int_pairs<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pairs: impl ExactSizeIterator<Item = (i32, i32)>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let array = v8::Array::new(scope, i32::try_from(pairs.len()).unwrap_or(i32::MAX));
    for (index, (left, right)) in pairs.enumerate() {
        let pair = v8::Array::new(scope, 2);
        let left = v8::Integer::new(scope, left);
        pair.set_index(scope, 0, left.into())
            .ok_or_else(|| "selected facts pair".to_string())?;
        let right = v8::Integer::new(scope, right);
        pair.set_index(scope, 1, right.into())
            .ok_or_else(|| "selected facts pair".to_string())?;
        array
            .set_index(scope, index as u32, pair.into())
            .ok_or_else(|| "selected facts pair array".to_string())?;
    }
    Ok(array.into())
}

pub(super) fn set_i32(scope: &mut v8::PinScope, row: v8::Local<v8::Object>, key: &str, value: i32) {
    let value = v8::Integer::new(scope, value);
    set_key(scope, row, key, value.into());
}

pub(super) fn set_bool(
    scope: &mut v8::PinScope,
    row: v8::Local<v8::Object>,
    key: &str,
    value: bool,
) {
    let value = v8::Boolean::new(scope, value);
    set_key(scope, row, key, value.into());
}

pub(super) fn js_to_string(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<String, String> {
    match value.to_string(scope) {
        Some(text) => Ok(text.to_rust_string_lossy(scope)),
        None => Err(PENDING.into()),
    }
}

pub(super) fn js_i32(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<Option<i32>, String> {
    if value.is_null() || value.is_undefined() || !value.is_number() {
        return Ok(None);
    }
    let n = value
        .number_value(scope)
        .ok_or_else(|| PENDING.to_string())?;
    if !n.is_finite() || n.fract() != 0.0 {
        return Ok(None);
    }
    if n < (f64::from(i32::MIN)) || n > (f64::from(i32::MAX)) {
        return Ok(None);
    }
    Ok(Some(n as i32))
}

pub(super) fn js_tile(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<Option<WorldTile>, String> {
    if value.is_null() || value.is_undefined() || !value.is_object() {
        return Ok(None);
    }
    let Some(x) = object_i32(scope, value, "x")? else {
        return Ok(None);
    };
    let Some(z) = object_i32(scope, value, "z")? else {
        return Ok(None);
    };
    let level = object_i32(scope, value, "level")?.unwrap_or(0);
    Ok(Some(WorldTile { x, z, level }))
}

pub(super) fn object_i32(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
    key: &str,
) -> Result<Option<i32>, String> {
    let obj = value.to_object(scope).ok_or_else(|| PENDING.to_string())?;
    let key = v8::String::new(scope, key).ok_or_else(|| "selected facts string".to_string())?;
    let field = obj
        .get(scope, key.into())
        .ok_or_else(|| PENDING.to_string())?;
    js_i32(scope, field)
}

pub(super) fn v8_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    v8::String::new(scope, value)
        .map(|value| value.into())
        .ok_or_else(|| "selected facts string".to_string())
}

pub(super) fn set_key(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
    value: v8::Local<v8::Value>,
) {
    if let Some(key) = v8::String::new(scope, key) {
        let _ = obj.set(scope, key.into(), value);
    }
}

pub(super) fn throw_error(scope: &mut v8::PinScope, message: &str) {
    let error = if message.starts_with("not impl: ") {
        crate::materialize::callback_v8::not_implemented_error(scope, message)
    } else {
        let Some(message) = v8::String::new(scope, message) else {
            return;
        };
        v8::Exception::error(scope, message)
    };
    scope.throw_exception(error);
}
