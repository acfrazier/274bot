//! JS value readers and writers shared by the partner-trade exports.

use super::*;

pub(super) fn array_len(value: &Val<'_>) -> usize {
    value.as_arr().map_or(0, |array| array.len())
}

pub(super) fn number<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, f64> {
    cb::number(scope, value)
}

pub(super) fn js_string<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, String> {
    cb::to_string(scope, value)
}

pub(super) fn optional_string<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
) -> JsResult<'js, Option<String>> {
    if value.is_null_or_undefined() {
        return Ok(None);
    }
    js_string(scope, value).map(Some)
}

pub(super) fn string_array<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
) -> JsResult<'js, Vec<String>> {
    let Some(array) = value.as_arr() else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(array.len());
    for i in 0..array.len() {
        let item = array.get(scope, i)?;
        out.push(js_string(scope, &item)?);
    }
    Ok(out)
}

pub(super) fn string_array_value<'js>(
    scope: &Scope<'js>,
    values: &[String],
) -> JsResult<'js, Val<'js>> {
    let array = scope.new_array()?;
    for (i, value) in values.iter().enumerate() {
        array.set(scope, i, scope.string(value)?)?;
    }
    Ok(array.into_val())
}

/// `value[name]`, `undefined` when `value` is nullish.
pub(super) fn field<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    name: &str,
) -> JsResult<'js, Val<'js>> {
    if value.is_null_or_undefined() {
        return Ok(scope.undefined());
    }
    scope.to_object(value)?.get(scope, name)
}
