//! The `{ ok, value | error }` envelope and the JS value readers shared by the
//! reachability and line-of-sight helpers.

use crate::js_engine::{JsResult, Scope, Throw, Val};

/// Why a helper stopped: a message for the `{ ok: false, error }` envelope, or
/// a JS throw that propagates to the caller.
pub(crate) enum EnvelopeError<'js> {
    Message(String),
    Throw(Throw<'js>),
}

impl<'js> EnvelopeError<'js> {
    pub(crate) fn message(message: &str) -> Self {
        Self::Message(message.to_owned())
    }

    pub(crate) fn invalid_args() -> Self {
        Self::message("invalid-args")
    }
}

impl<'js> From<Throw<'js>> for EnvelopeError<'js> {
    fn from(throw: Throw<'js>) -> Self {
        Self::Throw(throw)
    }
}

pub(crate) type EnvelopeResult<'js, T> = Result<T, EnvelopeError<'js>>;

pub(crate) fn js_to_string<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
) -> EnvelopeResult<'js, String> {
    Ok(scope.to_js_string(value)?)
}

/// Property `name` of `value`; a nullish `value` is `invalid-args`.
pub(crate) fn field<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    name: &str,
) -> EnvelopeResult<'js, Val<'js>> {
    if value.is_null_or_undefined() {
        return Err(EnvelopeError::invalid_args());
    }
    Ok(scope.to_object(value)?.get(scope, name)?)
}

pub(crate) fn required_i32_field<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    name: &str,
) -> EnvelopeResult<'js, i32> {
    let v = field(scope, value, name)?;
    required_i32(scope, &v)
}

pub(crate) fn required_i32<'js>(scope: &Scope<'js>, value: &Val<'js>) -> EnvelopeResult<'js, i32> {
    if !value.is_number() {
        return Err(EnvelopeError::invalid_args());
    }
    let n = scope.to_js_number(value)?;
    if !n.is_finite() || n.fract() != 0.0 {
        return Err(EnvelopeError::invalid_args());
    }
    if n < (i32::MIN as f64) || n > (i32::MAX as f64) {
        return Err(EnvelopeError::invalid_args());
    }
    Ok(n as i32)
}

pub(crate) fn helper_ok_bool<'js>(
    scope: &Scope<'js>,
    value: bool,
) -> EnvelopeResult<'js, Val<'js>> {
    let obj = scope.new_object()?;
    obj.set(scope, "ok", scope.bool(true))?;
    obj.set(scope, "value", scope.bool(value))?;
    Ok(obj.into_val())
}

pub(crate) fn helper_err<'js>(scope: &Scope<'js>, error: &str) -> EnvelopeResult<'js, Val<'js>> {
    let obj = scope.new_object()?;
    obj.set(scope, "ok", scope.bool(false))?;
    obj.set(scope, "error", scope.string(error)?)?;
    Ok(obj.into_val())
}

pub(crate) fn bool_val<'js>(scope: &Scope<'js>, value: bool) -> EnvelopeResult<'js, Val<'js>> {
    Ok(scope.bool(value))
}

/// The native call's result: a message becomes the `{ ok: false, error }`
/// envelope, a throw propagates.
pub(crate) fn into_js<'js>(
    scope: &Scope<'js>,
    result: EnvelopeResult<'js, Val<'js>>,
) -> JsResult<'js, Val<'js>> {
    let outcome = match result {
        Err(EnvelopeError::Message(message)) => helper_err(scope, &message),
        other => other,
    };
    match outcome {
        Ok(value) => Ok(value),
        Err(EnvelopeError::Throw(throw)) => Err(throw),
        Err(EnvelopeError::Message(message)) => Err(scope.error_val(&message)),
    }
}
