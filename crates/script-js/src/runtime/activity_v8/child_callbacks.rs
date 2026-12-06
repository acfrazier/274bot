use super::*;
pub(super) fn activity_log_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let data = args.data();
    let id = generation_arg(
        cb::get(scope, data, "childId").unwrap_or_else(|_| v8::undefined(scope).into()),
    );
    let result = if let Some(id) = id {
        match lineage_v8::enter_activity(scope, ActivityId(id), |scope| {
            log_child(scope, data, args.get(0), id)
        }) {
            Ok(result) => result,
            Err(error) => Err(error),
        }
    } else {
        Err(cb::type_error(
            scope,
            "ScriptActivity child id is unavailable",
        ))
    };
    cb::finish(scope, rv, result);
}

pub(super) fn log_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
    message: v8::Local<'s, v8::Value>,
    child_id: u64,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    let generation = generation_arg(cb::get(scope, data, "generation")?);
    let Some(context) =
        generation.and_then(|generation| context_for_generation(&state, generation))
    else {
        return Ok(v8::undefined(scope).into());
    };
    if !context.owns_activity(child_id) {
        return Ok(v8::undefined(scope).into());
    }
    let owner = cb::get(scope, data, "owner")?;
    let log = cb::get(scope, data, "log")?;
    let meta = cb::get(scope, data, "meta")?;
    let name_value = cb::get(scope, meta, "name")?;
    let name = cb::to_string(scope, name_value)?;
    let message = cb::to_string(scope, message)?;
    let text = cb::string(scope, &format!("[{name}] {message}"));
    cb::call(scope, log, owner, &[text], "this.log")
}

pub(super) fn activity_finish_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let data = args.data();
    let id = generation_arg(
        cb::get(scope, data, "childId").unwrap_or_else(|_| v8::undefined(scope).into()),
    );
    let result = if let Some(id) = id {
        match lineage_v8::enter_activity(scope, ActivityId(id), |scope| {
            finish_child(scope, data, args.get(0), id)
        }) {
            Ok(result) => result,
            Err(error) => Err(error),
        }
    } else {
        Err(cb::type_error(
            scope,
            "ScriptActivity child id is unavailable",
        ))
    };
    cb::finish(scope, rv, result);
}

pub(super) fn finish_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
    reason: v8::Local<'s, v8::Value>,
    child_id: u64,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    let generation = generation_arg(cb::get(scope, data, "generation")?);
    let owner_value = cb::get(scope, data, "owner")?;
    let owner = owner_arg(scope, owner_value)?;
    let Some(context) =
        generation.and_then(|generation| context_for_generation(&state, generation))
    else {
        return Ok(v8::undefined(scope).into());
    };
    if !context.owns_activity(child_id)
        || !is_active_owner(scope, &state, generation.unwrap_or_default(), owner)
    {
        return Ok(v8::undefined(scope).into());
    }
    let reason_text = cb::to_string(scope, reason)?;
    context.set_activity_outcome(child_id, "finished".into(), reason_text, true);
    let constructor = cb::get(scope, data, "ActivityFinished")?;
    let error = cb::construct(scope, constructor, &[reason], "ActivityFinished")?;
    Err(Throw::Value(error))
}

/// The values a run's cleanup receives: its `Sustain`, `EventSignal` and `RunManager`.
pub(super) struct CleanupArgs<'s> {
    pub(super) sustain: v8::Local<'s, v8::Value>,
    pub(super) event_signal: v8::Local<'s, v8::Value>,
    pub(super) run_manager: v8::Local<'s, v8::Value>,
}

pub(super) fn stop_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    owner: v8::Local<'s, v8::Object>,
    generation: u64,
    cleanup: CleanupArgs<'s>,
) -> JsResult<'s, ()> {
    let Some(context) = context_for_generation(state, generation) else {
        return Ok(());
    };
    let Some((child_id, _, _, _)) = active_for_owner(scope, state, generation, owner) else {
        return Ok(());
    };
    let active = state.active.borrow_mut().take();
    let Some(active) = active else {
        return Ok(());
    };
    let child = v8::Local::new(scope, &active.child);
    let on_stop = lineage_v8::enter_activity(scope, ActivityId(child_id), |scope| {
        run_hook(scope, child, "onStop", "child.onStop")
    })
    .and_then(|result| result);
    let cleanup_result = cleanup_after_stop(scope, state, child_id, child, cleanup, on_stop);
    context.clear_activity(child_id);
    state.active.borrow_mut().take();
    cleanup_result
}

/// Runs the child's cleanup after its `onStop`, then reports the stop's own result. A terminated
/// stop skips the cleanup.
fn cleanup_after_stop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    child_id: u64,
    child: v8::Local<'s, v8::Value>,
    cleanup: CleanupArgs<'s>,
    on_stop: JsResult<'s, v8::Local<'s, v8::Value>>,
) -> JsResult<'s, ()> {
    if matches!(on_stop, Err(Throw::Terminated)) {
        return Err(Throw::Terminated);
    }
    lineage_v8::enter_activity(scope, ActivityId(child_id), |scope| {
        cleanup_child(
            scope,
            cleanup.sustain,
            cleanup.event_signal,
            cleanup.run_manager,
            child,
        )
    })
    .and_then(|result| result)?;
    state.randoms_override.set(true);
    on_stop.map(|_| ())
}

pub(super) fn cleanup_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    sustain: v8::Local<'s, v8::Value>,
    event_signal: v8::Local<'s, v8::Value>,
    run_manager: v8::Local<'s, v8::Value>,
    child: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    cb::call_method(
        scope,
        child,
        "disposeSubscriptions",
        &[],
        "child.disposeSubscriptions",
    )?;
    let null = v8::null(scope).into();
    cb::call_method(scope, sustain, "set", &[null], "Sustain.set")?;
    cb::call_method(
        scope,
        event_signal,
        "setInterrupt",
        &[null],
        "EventSignal.setInterrupt",
    )?;
    cb::call_method(
        scope,
        run_manager,
        "override",
        &[null],
        "RunManager.override",
    )?;
    Ok(())
}
