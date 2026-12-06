//! JS value readers and writers shared by the partner-trade exports.

use super::*;

pub(super) fn array_len(value: v8::Local<v8::Value>) -> usize {
    v8::Local::<v8::Array>::try_from(value).map_or(0, |array| array.length() as usize)
}

pub(super) fn number(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> f64 {
    value.number_value(scope).unwrap_or(f64::NAN)
}

pub(super) fn js_string(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<String, String> {
    let text = value.to_string(scope).ok_or_else(|| PENDING.to_string())?;
    Ok(text.to_rust_string_lossy(scope))
}

pub(super) fn optional_string(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<Option<String>, String> {
    if value.is_null_or_undefined() {
        return Ok(None);
    }
    js_string(scope, value).map(Some)
}

pub(super) fn string_array(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<Vec<String>, String> {
    let Ok(array) = v8::Local::<v8::Array>::try_from(value) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(array.length() as usize);
    for i in 0..array.length() {
        let item = array
            .get_index(scope, i)
            .ok_or_else(|| PENDING.to_string())?;
        out.push(js_string(scope, item)?);
    }
    Ok(out)
}

pub(super) fn string_array_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[String],
) -> Result<v8::Local<'s, v8::Value>, String> {
    let array = v8::Array::new(scope, values.len() as i32);
    for (i, value) in values.iter().enumerate() {
        let value = v8_str(scope, value)?;
        array
            .set_index(scope, i as u32, value)
            .ok_or_else(|| "array".to_string())?;
    }
    Ok(array.into())
}

pub(super) fn field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<v8::Value>,
    name: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(obj) = value.to_object(scope) else {
        return Ok(v8::undefined(scope).into());
    };
    let key = v8::String::new(scope, name).ok_or_else(|| "string".to_string())?;
    obj.get(scope, key.into())
        .ok_or_else(|| PENDING.to_string())
}

pub(super) fn v8_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    s: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    v8::String::new(scope, s)
        .map(Into::into)
        .ok_or_else(|| "string".to_string())
}

pub(super) fn set_key(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
    value: v8::Local<v8::Value>,
) {
    if let Some(k) = v8::String::new(scope, key) {
        let _ = obj.set(scope, k.into(), value);
    }
}

pub(super) fn throw_error(scope: &mut v8::PinScope, message: &str) {
    if message.starts_with("not impl: PartnerTrade.") {
        let error = crate::materialize::callback_v8::not_implemented_error(scope, message);
        scope.throw_exception(error);
    } else if let Some(s) = v8::String::new(scope, message) {
        let exc = v8::Exception::error(scope, s);
        scope.throw_exception(exc);
    }
}
