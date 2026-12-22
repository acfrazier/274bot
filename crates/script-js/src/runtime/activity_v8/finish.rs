use super::*;

pub(super) fn activity_run_fulfilled<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    complete_run(scope, args.get(scope, 0), Ok(args.get(scope, 1)))
}

pub(super) fn activity_run_rejected<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    complete_run(scope, args.get(scope, 0), Err(args.get(scope, 1)))
}

/// A stale reaction has no outer promise to settle. Once taken, the resolver
/// belongs to this reaction even if a hook starts another run synchronously.
fn complete_run<'js>(
    scope: &mut Scope<'js>,
    data: Val<'js>,
    outcome: Result<Val<'js>, Val<'js>>,
) -> JsResult<'js, Val<'js>> {
    let Some(state) = state_for_scope(scope) else {
        return Ok(scope.undefined());
    };
    let Some(child_id) = generation_arg(&cb::get(scope, &data, "childId")?) else {
        return Ok(scope.undefined());
    };
    let Some(resolver) = take_pending_resolver(scope, &state, child_id) else {
        return Ok(scope.undefined());
    };
    let error = match finish_run(scope, &state, &data, outcome, child_id) {
        Ok(pending) => pending,
        Err(Throw::Value(error)) => Some(error),
        Err(Throw::Terminated) => return Err(Throw::Terminated),
    };
    resolver.settle(scope, error)?;
    Ok(scope.undefined())
}

/// Update loop timing, classify failures and stop the owner before resolving.
fn finish_run<'js>(
    scope: &mut Scope<'js>,
    state: &ActivityState,
    data: &Val<'js>,
    outcome: Result<Val<'js>, Val<'js>>,
    child_id: u64,
) -> JsResult<'js, Option<Val<'js>>> {
    let owner = owner_arg(scope, cb::get(scope, data, "owner")?)?;
    let generation = generation_arg(&cb::get(scope, data, "generation")?);
    let Some((generation, context)) = live_context(state, generation, child_id) else {
        return Ok(Some(error_value(scope, "Script run has ended")?));
    };
    let pending = match outcome {
        Err(error) => Some(error),
        Ok(value) => loop_result_error(scope, data, value, child_id)?,
    };
    let pending = classified_error(scope, data, pending, child_id)?;
    context.settle_activity_start(child_id);
    let pending = stop_after_outcome(scope, &context, &owner, pending)?;
    if pending.is_none() {
        adopt_started_run(scope, state, data, &owner, generation)?;
    }
    Ok(pending)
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
fn loop_result_error<'js>(
    scope: &mut Scope<'js>,
    data: &Val<'js>,
    loop_result: Val<'js>,
    child_id: u64,
) -> JsResult<'js, Option<Val<'js>>> {
    let mode = cb::get(scope, data, "mode")?;
    if !mode.strict_equals(&cb::string(scope, "loop")) {
        return Ok(None);
    }
    match settle_loop_result(scope, data, loop_result, child_id) {
        Ok(()) => Ok(None),
        Err(Throw::Value(error)) => Ok(Some(error)),
        Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}

/// The pending error once it is classified: a stop the run expected clears it.
fn classified_error<'js>(
    scope: &mut Scope<'js>,
    data: &Val<'js>,
    pending: Option<Val<'js>>,
    child_id: u64,
) -> JsResult<'js, Option<Val<'js>>> {
    let Some(error) = pending else {
        return Ok(None);
    };
    match classify_run_error(scope, data, &error, child_id) {
        Ok(true) => Ok(Some(error)),
        Ok(false) => Ok(None),
        Err(Throw::Value(error)) => Ok(Some(error)),
        Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}

/// Once the run has an outcome, its owner's `stop` runs; a failure there becomes the pending
/// error.
fn stop_after_outcome<'js>(
    scope: &mut Scope<'js>,
    context: &ScriptRuntimeContext,
    owner: &Obj<'js>,
    pending: Option<Val<'js>>,
) -> JsResult<'js, Option<Val<'js>>> {
    if context.snapshot().activity.outcome.is_none() {
        return Ok(pending);
    }
    match cb::call_method(scope, &owner.as_val(), "stop", &[], "this.stop") {
        Ok(_) => Ok(pending),
        Err(Throw::Value(error)) => Ok(Some(error)),
        Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}

/// A `start` run whose child is still its owner's active one takes over the random events.
fn adopt_started_run<'js>(
    scope: &mut Scope<'js>,
    state: &ActivityState,
    data: &Val<'js>,
    owner: &Obj<'js>,
    generation: u64,
) -> JsResult<'js, ()> {
    let mode = cb::get(scope, data, "mode")?;
    if mode.strict_equals(&cb::string(scope, "start"))
        && active_child_id(scope, state, generation, owner).is_some()
    {
        state.randoms_override.set(true);
    }
    Ok(())
}

pub(super) fn classify_run_error<'js>(
    scope: &mut Scope<'js>,
    data: &Val<'js>,
    error: &Val<'js>,
    child_id: u64,
) -> JsResult<'js, bool> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    let generation = generation_arg(&cb::get(scope, data, "generation")?);
    let context = generation.and_then(|generation| context_for_generation(&state, generation));
    let owner_value = cb::get(scope, data, "owner")?;
    let owner = owner_arg(scope, owner_value)?;
    if aborted_stop(scope, data, error, context.as_ref())? {
        return Ok(true);
    }
    if is_interrupted(context.as_ref()) {
        return Ok(false);
    }
    record_failure(scope, data, error, &owner, context, child_id)?;
    Ok(false)
}

/// Whether a script abort ends the run without a failure: an abort outside an interrupt does, and
/// so does one whose scheduler reports it aborted.
fn aborted_stop<'js>(
    scope: &mut Scope<'js>,
    data: &Val<'js>,
    error: &Val<'js>,
    context: Option<&Arc<ScriptRuntimeContext>>,
) -> JsResult<'js, bool> {
    let script_aborted = cb::get(scope, data, "ScriptAborted")?;
    if !instance_of(scope, error, script_aborted)? {
        return Ok(false);
    }
    if !is_interrupted(context) {
        return Ok(true);
    }
    let scheduler = cb::get(scope, data, "Scheduler")?;
    let active = cb::get(scope, &scheduler, "active")?;
    if active.is_null_or_undefined() {
        return Ok(false);
    }
    let aborted = cb::get(scope, &active, "aborted")?;
    Ok(cb::truthy(&aborted))
}

fn is_interrupted(context: Option<&Arc<ScriptRuntimeContext>>) -> bool {
    context.is_some_and(|context| context.snapshot().activity.interrupted)
}

/// Records a failed run's outcome on its context and reports it through the run's `log`.
fn record_failure<'js>(
    scope: &mut Scope<'js>,
    data: &Val<'js>,
    error: &Val<'js>,
    owner: &Obj<'js>,
    context: Option<Arc<ScriptRuntimeContext>>,
    child_id: u64,
) -> JsResult<'js, ()> {
    let activity_finished = cb::get(scope, data, "ActivityFinished")?;
    let finished = instance_of(scope, error, activity_finished)?;
    let kind = if finished { "finished" } else { "failed" };
    let reason_text = failure_reason(scope, error)?;
    let message = cb::string(scope, &format!("{kind}: {reason_text}"));
    let context = context.ok_or_else(|| cb::type_error(scope, "Script run has ended"))?;
    context.set_activity_outcome(child_id, kind.to_string(), reason_text, finished);
    let log = cb::get(scope, data, "log")?;
    cb::call(scope, &log, owner.as_val(), &[message], "this.log")?;
    Ok(())
}

/// A failed run's reason as text: an `Error`'s message, else `String(error)`.
fn failure_reason<'js>(scope: &mut Scope<'js>, error: &Val<'js>) -> JsResult<'js, String> {
    let global = scope.global();
    let error_ctor = global.get(scope, "Error")?;
    let reason = if instance_of(scope, error, error_ctor)? {
        cb::get(scope, error, "message")?
    } else {
        let string_ctor = global.get(scope, "String")?;
        let undefined = scope.undefined();
        cb::call(
            scope,
            &string_ctor,
            undefined,
            std::slice::from_ref(error),
            "String",
        )?
    };
    cb::to_string(scope, &reason)
}

pub(super) fn settle_loop_result<'js>(
    scope: &mut Scope<'js>,
    data: &Val<'js>,
    loop_result: Val<'js>,
    child_id: u64,
) -> JsResult<'js, ()> {
    let child = cb::get(scope, data, "child")?;
    let bot_host = cb::get(scope, data, "BotHost")?;
    let delay = if loop_result.is_number() {
        loop_result
    } else {
        cb::get(scope, &child, "loopDelay")?
    };
    let override_value = cb::get(scope, &child, "loopCadence")?;
    let cadence = resolve_cadence(scope, delay, override_value)?;
    let kind = cb::get(scope, &cadence, "kind")?;
    let next_at = next_time_at(scope, &cadence, &kind)?;
    let next_tick = next_tick_at(scope, bot_host, &cadence, &kind)?;
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    let generation = generation_arg(&cb::get(scope, data, "generation")?);
    if let Some(context) =
        generation.and_then(|generation| context_for_generation(&state, generation))
    {
        context.settle_activity_loop(
            child_id,
            cb::number(scope, &next_at)?,
            cb::number(scope, &next_tick)?,
        );
    }
    Ok(())
}

/// The absolute time a `time` cadence next runs at, or zero for any other cadence.
fn next_time_at<'js>(
    scope: &mut Scope<'js>,
    cadence: &Val<'js>,
    kind: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if !kind.strict_equals(&cb::string(scope, "time")) {
        return Ok(cb::num(scope, 0.0));
    }
    let now = performance_now(scope)?;
    let ms = cb::get(scope, cadence, "ms")?;
    let zero = cb::num(scope, 0.0);
    let max = math_max(scope, zero, ms)?;
    cb::add(scope, now, max)
}

/// The host tick a `server-tick` cadence next runs at, or zero for any other cadence.
fn next_tick_at<'js>(
    scope: &mut Scope<'js>,
    bot_host: Val<'js>,
    cadence: &Val<'js>,
    kind: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if !kind.strict_equals(&cb::string(scope, "server-tick")) {
        return Ok(cb::num(scope, 0.0));
    }
    let tick = cb::get(scope, &bot_host, "tickCount")?;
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

pub(super) fn resolve_cadence<'js>(
    scope: &mut Scope<'js>,
    delay: Val<'js>,
    override_value: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if cb::truthy(&override_value) {
        return Ok(override_value);
    }
    let zero = cb::num(scope, 0.0);
    if cb::le(scope, delay.clone(), zero)? {
        let kind = cb::string(scope, "frame");
        return cb::object(scope, &[("kind", kind)]);
    }
    let six_hundred = cb::num(scope, 600.0);
    if delay.strict_equals(&six_hundred) {
        let kind = cb::string(scope, "server-tick");
        let ticks = cb::num(scope, 1.0);
        return cb::object(scope, &[("kind", kind), ("ticks", ticks)]);
    }
    let kind = cb::string(scope, "time");
    cb::object(scope, &[("kind", kind), ("ms", delay)])
}

pub(super) fn math_max<'js>(
    scope: &mut Scope<'js>,
    left: Val<'js>,
    right: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let global = scope.global();
    let math = global.get(scope, "Math")?;
    cb::call_method(scope, &math, "max", &[left, right], "Math.max")
}

pub(super) fn performance_now<'js>(scope: &mut Scope<'js>) -> JsResult<'js, Val<'js>> {
    let global = scope.global();
    let performance = global.get(scope, "performance")?;
    cb::call_method(scope, &performance, "now", &[], "performance.now")
}
