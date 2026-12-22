//! JS value readers and writers shared by the selected-facts exports, and the
//! tile, number and string-array conversions.

use super::*;

/// A Rust-raised failure as the JS error it throws; a `not impl:` message
/// carries the shared not-implemented kind.
pub(super) fn fail<'js>(scope: &Scope<'js>, message: &str) -> Throw<'js> {
    if message.starts_with("not impl: ") {
        Throw::Value(cb::not_implemented_error(scope, message))
    } else {
        scope.error_val(message)
    }
}

pub(super) fn finite_number(value: &Val<'_>) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite())
}

pub(super) fn world_number<'js>(
    scope: &Scope<'js>,
    hostname: &Val<'js>,
    value_count: &Val<'js>,
    value: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let hostname = js_to_string(scope, hostname)?;
    let world_error = || fail(scope, "world must be 1, 2 or 3");
    let value_count = js_i32(value_count).ok_or_else(world_error)?;
    let value_count = usize::try_from(value_count).map_err(|_| world_error())?;
    let value = if value_count == 1 {
        Some(js_to_string(scope, value)?)
    } else {
        None
    };
    let selected = script::registry::resolve_world_number(&hostname, value_count, value.as_deref())
        .map_err(|message| fail(scope, message))?;
    Ok(scope.int(selected))
}

pub(super) fn int_array<'js>(scope: &Scope<'js>, values: &[i32]) -> JsResult<'js, Val<'js>> {
    let array = scope.new_array()?;
    for (index, value) in values.iter().enumerate() {
        array.set(scope, index, scope.int(*value))?;
    }
    Ok(array.into_val())
}

pub(super) fn string_array<'js>(scope: &Scope<'js>, values: &[String]) -> JsResult<'js, Val<'js>> {
    let array = scope.new_array()?;
    for (index, value) in values.iter().enumerate() {
        array.set(scope, index, scope.string(value)?)?;
    }
    Ok(array.into_val())
}

pub(super) fn static_string_array<'js>(
    scope: &Scope<'js>,
    values: impl Iterator<Item = &'static str>,
) -> JsResult<'js, Val<'js>> {
    let array = scope.new_array()?;
    for (index, value) in values.enumerate() {
        array.set(scope, index, scope.string(value)?)?;
    }
    Ok(array.into_val())
}

pub(super) fn int_pairs<'js>(
    scope: &Scope<'js>,
    pairs: impl Iterator<Item = (i32, i32)>,
) -> JsResult<'js, Val<'js>> {
    let array = scope.new_array()?;
    for (index, (left, right)) in pairs.enumerate() {
        let pair = scope.new_array_from(&[scope.int(left), scope.int(right)])?;
        array.set(scope, index, pair.into_val())?;
    }
    Ok(array.into_val())
}

/// A JS `Set` of the integers, built through the realm's `Set` constructor.
pub(super) fn int_set<'js>(
    scope: &Scope<'js>,
    ids: impl Iterator<Item = i32>,
) -> JsResult<'js, Val<'js>> {
    let ids: Vec<Val<'js>> = ids.map(|id| scope.int(id)).collect();
    let items = scope.new_array_from(&ids)?.into_val();
    let ctor = scope.global().get(scope, "Set")?;
    cb::construct(scope, &ctor, &[items], "Set")
}

pub(super) fn set_key<'js>(
    scope: &Scope<'js>,
    row: &Obj<'js>,
    key: &str,
    value: Val<'js>,
) -> JsResult<'js, ()> {
    row.set(scope, key, value)
}

pub(super) fn set_i32<'js>(
    scope: &Scope<'js>,
    row: &Obj<'js>,
    key: &str,
    value: i32,
) -> JsResult<'js, ()> {
    set_key(scope, row, key, scope.int(value))
}

pub(super) fn set_bool<'js>(
    scope: &Scope<'js>,
    row: &Obj<'js>,
    key: &str,
    value: bool,
) -> JsResult<'js, ()> {
    set_key(scope, row, key, scope.bool(value))
}

pub(super) fn js_to_string<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, String> {
    cb::to_string(scope, value)
}

/// `value` as an `i32` when it is a finite whole number in range.
pub(super) fn js_i32(value: &Val<'_>) -> Option<i32> {
    let n = value.as_f64()?;
    if !n.is_finite() || n.fract() != 0.0 {
        return None;
    }
    if n < (f64::from(i32::MIN)) || n > (f64::from(i32::MAX)) {
        return None;
    }
    Some(n as i32)
}

pub(super) fn js_tile<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
) -> JsResult<'js, Option<WorldTile>> {
    if !value.is_object() {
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

pub(super) fn object_i32<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    key: &str,
) -> JsResult<'js, Option<i32>> {
    let field = scope.to_object(value)?.get(scope, key)?;
    Ok(js_i32(&field))
}
