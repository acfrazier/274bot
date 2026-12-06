//! The `{ ok, value | error }` envelope and the JS value readers shared by the
//! reachability and line-of-sight helpers.

const PENDING: &str = "__pending__";

pub(crate) fn js_to_string(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<String, String> {
    match value.to_string(scope) {
        Some(s) => Ok(s.to_rust_string_lossy(scope)),
        None => Err(PENDING.into()),
    }
}

/// Property `name` of `value`; a missing property is the pending token.
pub(crate) fn field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<v8::Value>,
    name: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let obj = value
        .to_object(scope)
        .ok_or_else(|| "invalid-args".to_string())?;
    let key = v8::String::new(scope, name).ok_or_else(|| "string".to_string())?;
    obj.get(scope, key.into())
        .ok_or_else(|| PENDING.to_string())
}

pub(crate) fn required_i32_field(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
    name: &str,
) -> Result<i32, String> {
    let v = field(scope, value, name)?;
    required_i32(scope, v)
}

pub(crate) fn required_i32(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<i32, String> {
    if !value.is_number() {
        return Err("invalid-args".into());
    }
    let n = value
        .number_value(scope)
        .ok_or_else(|| PENDING.to_string())?;
    if !n.is_finite() || n.fract() != 0.0 {
        return Err("invalid-args".into());
    }
    if n < (i32::MIN as f64) || n > (i32::MAX as f64) {
        return Err("invalid-args".into());
    }
    Ok(n as i32)
}

pub(crate) fn helper_ok_bool<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: bool,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let obj = v8::Object::new(scope);
    let ok = v8::Boolean::new(scope, true);
    set_key(scope, obj, "ok", ok.into());
    let value = v8::Boolean::new(scope, value);
    set_key(scope, obj, "value", value.into());
    Ok(obj.into())
}

pub(crate) fn helper_err<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    error: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let obj = v8::Object::new(scope);
    let ok = v8::Boolean::new(scope, false);
    set_key(scope, obj, "ok", ok.into());
    let msg = v8::String::new(scope, error).ok_or_else(|| "string".to_string())?;
    set_key(scope, obj, "error", msg.into());
    Ok(obj.into())
}

pub(crate) fn bool_val<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: bool,
) -> Result<v8::Local<'s, v8::Value>, String> {
    Ok(v8::Boolean::new(scope, value).into())
}

pub(crate) fn set_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: &str,
    value: v8::Local<'s, v8::Value>,
) {
    if let Some(k) = v8::String::new(scope, key) {
        obj.set(scope, k.into(), value);
    }
}
