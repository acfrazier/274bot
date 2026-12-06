use super::*;
pub(super) fn activity_run_fulfilled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let (resolver, result) = complete_run(scope, args.data(), Some(args.get(0)), None);
    completion_callback_result(scope, resolver, result, &mut rv);
}

pub(super) fn activity_run_rejected<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let (resolver, result) = complete_run(scope, args.data(), None, Some(args.get(0)));
    completion_callback_result(scope, resolver, result, &mut rv);
}

pub(super) fn completion_callback_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: Option<v8::Local<'s, v8::PromiseResolver>>,
    result: JsResult<'s, ()>,
    rv: &mut v8::ReturnValue,
) {
    match result {
        Ok(()) | Err(Throw::Terminated) => {}
        Err(Throw::Value(error)) => {
            if let Some(resolver) = resolver {
                let _ = settle_resolver(scope, resolver, error, true);
            }
        }
    }
    rv.set(v8::undefined(scope).into());
}

pub(super) fn complete_run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
    fulfilled: Option<v8::Local<'s, v8::Value>>,
    rejected: Option<v8::Local<'s, v8::Value>>,
) -> (Option<v8::Local<'s, v8::PromiseResolver>>, JsResult<'s, ()>) {
    let state = match state_for_scope(scope) {
        Some(state) => state,
        None => {
            return (
                None,
                Err(cb::type_error(
                    scope,
                    "ScriptActivity state is not installed",
                )),
            );
        }
    };
    let child_id = match cb::get(scope, data, "childId") {
        Ok(value) => match generation_arg(value) {
            Some(child_id) => child_id,
            None => {
                return (
                    None,
                    Err(cb::type_error(
                        scope,
                        "ScriptActivity child id is unavailable",
                    )),
                );
            }
        },
        Err(error) => return (None, Err(error)),
    };
    let resolver = match take_pending_resolver(scope, &state, child_id) {
        Some(resolver) => resolver,
        None => {
            return (
                None,
                Err(cb::type_error(
                    scope,
                    "ScriptActivity resolver is unavailable",
                )),
            );
        }
    };
    let result = finish_run(
        scope,
        &state,
        data,
        (fulfilled, rejected),
        child_id,
        resolver,
    );
    (Some(resolver), result)
}

/// Settles a run once its child has produced its outcome: the loop's next times, a failure's
/// classification, the owner's `stop`, then the outer promise.
fn finish_run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    data: v8::Local<'s, v8::Value>,
    (fulfilled, rejected): (
        Option<v8::Local<'s, v8::Value>>,
        Option<v8::Local<'s, v8::Value>>,
    ),
    child_id: u64,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) -> JsResult<'s, ()> {
    let owner_value = cb::get(scope, data, "owner")?;
    let owner = owner_arg(scope, owner_value)?;
    let generation = generation_arg(cb::get(scope, data, "generation")?);
    let Some((generation, context)) = live_context(state, generation, child_id) else {
        let error = error_value(scope, "Script run has ended")?;
        return reject_run(scope, resolver, error);
    };
    let pending = match rejected {
        Some(error) => Some(error),
        None => loop_result_error(scope, data, fulfilled, child_id)?,
    };
    let pending = classified_error(scope, data, pending, child_id)?;
    context.settle_activity_start(child_id);
    let pending = stop_after_outcome(scope, &context, owner, pending)?;
    if pending.is_none() {
        adopt_started_run(scope, state, data, owner, generation)?;
    }
    settle_outer(scope, resolver, pending)
}

/// The generation and context of a run whose generation is still live and which still owns its
/// child.
fn live_context(
    state: &ActivityState,
    generation: Option<u64>,
    child_id: u64,
) -> Option<(u64, Arc<ScriptRuntimeContext>)> {
    let generation = generation?;
    let context = context_for_generation(state, generation)?;
    context
        .owns_activity(child_id)
        .then_some((generation, context))
}

/// The error a `loop` run's own result settles to, when the run is a loop and that result fails.
fn loop_result_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
    fulfilled: Option<v8::Local<'s, v8::Value>>,
    child_id: u64,
) -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
    let Some(loop_result) = fulfilled else {
        return Ok(None);
    };
    let mode = cb::get(scope, data, "mode")?;
    if !mode.strict_equals(cb::string(scope, "loop")) {
        return Ok(None);
    }
    match settle_loop_result(scope, data, loop_result, child_id) {
        Ok(()) => Ok(None),
        Err(Throw::Value(error)) => Ok(Some(error)),
        Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}

/// The pending error once it is classified: a stop the run expected clears it.
fn classified_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
    pending: Option<v8::Local<'s, v8::Value>>,
    child_id: u64,
) -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
    let Some(error) = pending else {
        return Ok(None);
    };
    match classify_run_error(scope, data, error, child_id) {
        Ok(true) => Ok(Some(error)),
        Ok(false) => Ok(None),
        Err(Throw::Value(error)) => Ok(Some(error)),
        Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}

/// Once the run has an outcome, its owner's `stop` runs; a failure there becomes the pending
/// error.
fn stop_after_outcome<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: &ScriptRuntimeContext,
    owner: v8::Local<'s, v8::Object>,
    pending: Option<v8::Local<'s, v8::Value>>,
) -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
    if context.snapshot().activity.outcome.is_none() {
        return Ok(pending);
    }
    match cb::call_method(scope, owner.into(), "stop", &[], "this.stop") {
        Ok(_) => Ok(pending),
        Err(Throw::Value(error)) => Ok(Some(error)),
        Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}

/// A `start` run whose child is still its owner's active one takes over the random events.
fn adopt_started_run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    data: v8::Local<'s, v8::Value>,
    owner: v8::Local<'s, v8::Object>,
    generation: u64,
) -> JsResult<'s, ()> {
    let mode = cb::get(scope, data, "mode")?;
    if mode.strict_equals(cb::string(scope, "start"))
        && active_for_owner(scope, state, generation, owner).is_some()
    {
        // The host reads the active child's ignore list from this run-fenced handle;
        // the native guardian remains the sole random-event owner.
        state.randoms_override.set(true);
    }
    Ok(())
}

pub(super) fn reject_run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    error: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    settle_outer(scope, resolver, Some(error))
}

pub(super) fn settle_outer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    error: Option<v8::Local<'s, v8::Value>>,
) -> JsResult<'s, ()> {
    match error {
        Some(error) => settle_resolver(scope, resolver, error, true),
        None => {
            let undefined = v8::undefined(scope).into();
            settle_resolver(scope, resolver, undefined, false)
        }
    }
}

pub(super) fn classify_run_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
    error: v8::Local<'s, v8::Value>,
    child_id: u64,
) -> JsResult<'s, bool> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    let generation = generation_arg(cb::get(scope, data, "generation")?);
    let context = generation.and_then(|generation| context_for_generation(&state, generation));
    let owner_value = cb::get(scope, data, "owner")?;
    let owner = owner_arg(scope, owner_value)?;
    if aborted_stop(scope, data, error, context.as_ref())? {
        return Ok(true);
    }
    if is_interrupted(context.as_ref()) {
        return Ok(false);
    }
    record_failure(scope, data, error, owner, context, child_id)?;
    Ok(false)
}

/// Whether a script abort ends the run without a failure: an abort outside an interrupt does, and
/// so does one whose scheduler reports it aborted.
fn aborted_stop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
    error: v8::Local<'s, v8::Value>,
    context: Option<&Arc<ScriptRuntimeContext>>,
) -> JsResult<'s, bool> {
    let script_aborted = cb::get(scope, data, "ScriptAborted")?;
    if !instance_of(scope, error, script_aborted)? {
        return Ok(false);
    }
    if !is_interrupted(context) {
        return Ok(true);
    }
    let scheduler = cb::get(scope, data, "Scheduler")?;
    let active = cb::get(scope, scheduler, "active")?;
    if active.is_null_or_undefined() {
        return Ok(false);
    }
    let aborted = cb::get(scope, active, "aborted")?;
    Ok(cb::truthy(scope, aborted))
}

fn is_interrupted(context: Option<&Arc<ScriptRuntimeContext>>) -> bool {
    context.is_some_and(|context| context.snapshot().activity.interrupted)
}

/// Records a failed run's outcome on its context and reports it through the run's `log`.
fn record_failure<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
    error: v8::Local<'s, v8::Value>,
    owner: v8::Local<'s, v8::Object>,
    context: Option<Arc<ScriptRuntimeContext>>,
    child_id: u64,
) -> JsResult<'s, ()> {
    let activity_finished = cb::get(scope, data, "ActivityFinished")?;
    let finished = instance_of(scope, error, activity_finished)?;
    let kind = if finished { "finished" } else { "failed" };
    let reason_text = failure_reason(scope, error)?;
    let message = cb::string(scope, &format!("{kind}: {reason_text}"));
    let context = context.ok_or_else(|| cb::type_error(scope, "Script run has ended"))?;
    context.set_activity_outcome(child_id, kind.to_string(), reason_text, finished);
    // The native ScriptActivity stores the caller's logger as an opaque
    // callback. Invoke it with the activity object as receiver, like `this.log`.
    let log = cb::get(scope, data, "log")?;
    cb::call(scope, log, owner.into(), &[message], "this.log")?;
    Ok(())
}

/// A failed run's reason as text: an `Error`'s message, else `String(error)`.
fn failure_reason<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    error: v8::Local<'s, v8::Value>,
) -> JsResult<'s, String> {
    let global = scope.get_current_context().global(scope);
    let error_ctor = cb::get(scope, global.into(), "Error")?;
    let reason = if instance_of(scope, error, error_ctor)? {
        cb::get(scope, error, "message")?
    } else {
        let string_ctor = cb::get(scope, global.into(), "String")?;
        let undefined = v8::undefined(scope).into();
        cb::call(scope, string_ctor, undefined, &[error], "String")?
    };
    cb::to_string(scope, reason)
}

pub(super) fn settle_loop_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
    loop_result: v8::Local<'s, v8::Value>,
    child_id: u64,
) -> JsResult<'s, ()> {
    let child = cb::get(scope, data, "child")?;
    let bot_host = cb::get(scope, data, "BotHost")?;
    let delay = if loop_result.is_number() {
        loop_result
    } else {
        cb::get(scope, child, "loopDelay")?
    };
    let override_value = cb::get(scope, child, "loopCadence")?;
    let cadence = resolve_cadence(scope, delay, override_value)?;
    let kind = cb::get(scope, cadence, "kind")?;
    let next_at = next_time_at(scope, cadence, kind)?;
    let next_tick = next_tick_at(scope, bot_host, cadence, kind)?;
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    let generation = generation_arg(cb::get(scope, data, "generation")?);
    if let Some(context) =
        generation.and_then(|generation| context_for_generation(&state, generation))
    {
        context.settle_activity_loop(
            child_id,
            cb::number(scope, next_at)?,
            cb::number(scope, next_tick)?,
        );
    }
    Ok(())
}

/// The absolute time a `time` cadence next runs at, or zero for any other cadence.
fn next_time_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    cadence: v8::Local<'s, v8::Value>,
    kind: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if !kind.strict_equals(cb::string(scope, "time")) {
        return Ok(cb::num(scope, 0.0));
    }
    let now = performance_now(scope)?;
    let ms = cb::get(scope, cadence, "ms")?;
    let zero = cb::num(scope, 0.0);
    let max = math_max(scope, zero, ms)?;
    cb::add(scope, now, max)
}

/// The host tick a `server-tick` cadence next runs at, or zero for any other cadence.
fn next_tick_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bot_host: v8::Local<'s, v8::Value>,
    cadence: v8::Local<'s, v8::Value>,
    kind: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if !kind.strict_equals(cb::string(scope, "server-tick")) {
        return Ok(cb::num(scope, 0.0));
    }
    let tick = cb::get(scope, bot_host, "tickCount")?;
    let ticks = cb::get(scope, cadence, "ticks")?;
    let ticks = if ticks.is_null_or_undefined() {
        cb::num(scope, 1.0)
    } else {
        ticks
    };
    let one = cb::num(scope, 1.0);
    let max = math_max(scope, one, ticks)?;
    cb::add(scope, tick, max)
}

pub(super) fn resolve_cadence<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    delay: v8::Local<'s, v8::Value>,
    override_value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if cb::truthy(scope, override_value) {
        return Ok(override_value);
    }
    let zero = cb::num(scope, 0.0);
    if cb::le(scope, delay, zero)? {
        let kind = cb::string(scope, "frame");
        return cb::object(scope, &[("kind", kind)]);
    }
    let six_hundred = cb::num(scope, 600.0);
    if delay.strict_equals(six_hundred) {
        let kind = cb::string(scope, "server-tick");
        let ticks = cb::num(scope, 1.0);
        return cb::object(scope, &[("kind", kind), ("ticks", ticks)]);
    }
    let kind = cb::string(scope, "time");
    cb::object(scope, &[("kind", kind), ("ms", delay)])
}

pub(super) fn math_max<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    left: v8::Local<'s, v8::Value>,
    right: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    let math = cb::get(scope, global.into(), "Math")?;
    cb::call_method(scope, math, "max", &[left, right], "Math.max")
}

pub(super) fn performance_now<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    let performance = cb::get(scope, global.into(), "performance")?;
    cb::call_method(scope, performance, "now", &[], "performance.now")
}
