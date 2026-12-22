//! The stable-closed poll behind `stableClosedPoll`: a JS predicate bound to
//! its state object, read from the observed trade screen each call.

use super::*;

pub(super) fn observed_trade_screen_and_tick() -> (ScreenKind, u64) {
    crate::scene::observed::with(|scene| {
        let session = scene.since_login();
        (
            ScreenKind::observed(crate::trade_screen::ScreenSignals {
                offer: session.trade_offer_open().unwrap_or(false),
                confirm: session.trade_confirm_open().unwrap_or(false),
            }),
            scene.tick().unwrap_or(0),
        )
    })
}

fn set_baselines<'js>(
    scope: &Scope<'js>,
    state: &Obj<'js>,
    inactive_since_ms: f64,
    inactive_since_tick: f64,
) -> JsResult<'js, ()> {
    state.set(scope, "inactiveSinceMs", scope.num(inactive_since_ms))?;
    state.set(scope, "inactiveSinceTick", scope.num(inactive_since_tick))
}

fn poll_state<'js>(
    scope: &Scope<'js>,
    min_ms: Val<'js>,
    now_fn: Val<'js>,
) -> JsResult<'js, Obj<'js>> {
    let state = scope.new_object()?;
    state.set(scope, "minMs", min_ms)?;
    state.set(scope, "nowFn", now_fn)?;
    set_baselines(scope, &state, -1.0, -1.0)?;
    Ok(state)
}

pub(super) fn stable_closed_poll<'js>(
    scope: &Scope<'js>,
    min_ms: Val<'js>,
    now_fn: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let state = poll_state(scope, min_ms, now_fn)?;
    let predicate = scope.new_fn(stable_closed_poll_callback)?.into_val();
    let bound = cb::call_method(scope, &predicate, "bind", &[state.into_val()], "bind")?;
    if bound.is_function() {
        Ok(bound)
    } else {
        Err(scope.error_val("could not bind stableClosedPoll state"))
    }
}

fn explicit_now<'js>(scope: &Scope<'js>, now_fn: &Val<'js>) -> JsResult<'js, f64> {
    let now = cb::call(scope, now_fn, scope.undefined(), &[], "nowFn")?;
    number(scope, &now)
}

fn stable_closed_poll_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let state_value = args.this();
    let state = scope.to_object(&state_value)?;
    let min_ms = field(scope, &state_value, "minMs")?;
    let now_fn = field(scope, &state_value, "nowFn")?;
    let inactive_since_ms = field(scope, &state_value, "inactiveSinceMs")?;
    let inactive_since_ms = number(scope, &inactive_since_ms)?;
    let inactive_since_tick = field(scope, &state_value, "inactiveSinceTick")?;
    let inactive_since_tick = number(scope, &inactive_since_tick)?;
    let (screen, tick) = observed_trade_screen_and_tick();
    let explicit_clock = !now_fn.is_null_or_undefined();
    let now = if screen.active() {
        0.0
    } else if explicit_clock {
        explicit_now(scope, &now_fn)?
    } else {
        tick as f64
    };
    let mut poll = StableClosedPoll::from_baselines(inactive_since_ms, inactive_since_tick);
    let closed = if screen.active() {
        poll.reset();
        false
    } else if explicit_clock {
        poll.poll_at(screen, now, number(scope, &min_ms)?)
    } else {
        poll.poll_tick(screen, now, number(scope, &min_ms)?)
    };
    let (inactive_since_ms, inactive_since_tick) = poll.baselines();
    set_baselines(scope, &state, inactive_since_ms, inactive_since_tick)?;
    Ok(scope.bool(closed))
}
