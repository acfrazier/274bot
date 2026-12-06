//! The stable-closed poll behind `stableClosedPoll`: a JS predicate bound to
//! its state object, read from the observed trade screen each call.

use super::*;

pub(super) fn observed_trade_screen_and_tick() -> (ScreenKind, u64) {
    crate::scene::observed::with(|scene| {
        let session = scene.since_login();
        (
            ScreenKind::observed(script::trade_screen::ScreenSignals {
                offer: session.trade_offer_open().unwrap_or(false),
                confirm: session.trade_confirm_open().unwrap_or(false),
            }),
            scene.tick().unwrap_or(0),
        )
    })
}

fn set_baselines(
    scope: &mut v8::PinScope,
    state: v8::Local<v8::Object>,
    inactive_since_ms: f64,
    inactive_since_tick: f64,
) {
    let inactive_since_ms: v8::Local<v8::Value> = v8::Number::new(scope, inactive_since_ms).into();
    set_key(scope, state, "inactiveSinceMs", inactive_since_ms);
    let inactive_since_tick: v8::Local<v8::Value> =
        v8::Number::new(scope, inactive_since_tick).into();
    set_key(scope, state, "inactiveSinceTick", inactive_since_tick);
}

fn poll_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    min_ms: v8::Local<'s, v8::Value>,
    now_fn: v8::Local<'s, v8::Value>,
) -> v8::Local<'s, v8::Object> {
    let state = v8::Object::new(scope);
    set_key(scope, state, "minMs", min_ms);
    set_key(scope, state, "nowFn", now_fn);
    set_baselines(scope, state, -1.0, -1.0);
    state
}

fn callback_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback_data: v8::Local<'s, v8::Value>,
    key: &str,
    message: &str,
) -> Result<v8::Local<'s, v8::Function>, String> {
    field(scope, callback_data, key)
        .ok()
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
        .ok_or_else(|| message.to_string())
}

pub(super) fn stable_closed_poll<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback_data: v8::Local<'s, v8::Value>,
    min_ms: v8::Local<'s, v8::Value>,
    now_fn: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let state = poll_state(scope, min_ms, now_fn);
    let predicate = callback_function(
        scope,
        callback_data,
        "predicate",
        "stableClosedPoll predicate template is unavailable",
    )?;
    let bind = callback_function(
        scope,
        callback_data,
        "bind",
        "stableClosedPoll bind function is unavailable",
    )?;
    bind.call(scope, predicate.into(), &[state.into()])
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
        .map(Into::into)
        .ok_or_else(|| "could not bind stableClosedPoll state".to_string())
}

fn explicit_now<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    now_fn: v8::Local<'s, v8::Value>,
) -> Result<f64, String> {
    let Ok(now_fn) = v8::Local::<v8::Function>::try_from(now_fn) else {
        let message =
            v8::String::new(scope, "nowFn is not a function").ok_or_else(|| PENDING.to_string())?;
        let exception = v8::Exception::type_error(scope, message);
        scope.throw_exception(exception);
        return Err(PENDING.to_string());
    };
    let receiver = v8::undefined(scope).into();
    let Some(now) = now_fn.call(scope, receiver, &[]) else {
        return Err(PENDING.to_string());
    };
    Ok(number(scope, now))
}

fn poll_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let state_value: v8::Local<v8::Value> = args.this().into();
    let state = state_value
        .to_object(scope)
        .ok_or_else(|| PENDING.to_string())?;
    let min_ms = field(scope, state_value, "minMs")?;
    let now_fn = field(scope, state_value, "nowFn")?;
    let inactive_since_ms_value = field(scope, state_value, "inactiveSinceMs")?;
    let inactive_since_ms = number(scope, inactive_since_ms_value);
    let inactive_since_tick_value = field(scope, state_value, "inactiveSinceTick")?;
    let inactive_since_tick = number(scope, inactive_since_tick_value);
    let (screen, tick) = observed_trade_screen_and_tick();
    let explicit_clock = !now_fn.is_null_or_undefined();
    let now = if screen.active() {
        0.0
    } else if explicit_clock {
        explicit_now(scope, now_fn)?
    } else {
        tick as f64
    };
    let mut poll = StableClosedPoll::from_baselines(inactive_since_ms, inactive_since_tick);
    let closed = if screen.active() {
        poll.reset();
        false
    } else if explicit_clock {
        poll.poll_at(screen, now, number(scope, min_ms))
    } else {
        poll.poll_tick(screen, now, number(scope, min_ms))
    };
    let (inactive_since_ms, inactive_since_tick) = poll.baselines();
    set_baselines(scope, state, inactive_since_ms, inactive_since_tick);
    Ok(v8::Boolean::new(scope, closed).into())
}

pub(super) fn stable_closed_poll_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match poll_callback(scope, &args) {
        Ok(value) => rv.set(value),
        Err(error) if error == PENDING => {}
        Err(error) => throw_error(scope, &error),
    }
}
