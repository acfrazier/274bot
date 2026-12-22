use super::*;

pub(super) fn activity_log_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    child_callback(scope, args, log_child)
}

pub(super) fn activity_finish_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    child_callback(scope, args, finish_child)
}

fn child_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
    call: impl FnOnce(&mut Scope<'js>, Val<'js>, Val<'js>, u64) -> JsResult<'js, Val<'js>>,
) -> JsResult<'js, Val<'js>> {
    let data = args.get(scope, 0);
    let id = generation_arg(&cb::get(scope, &data, "childId")?)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity child id is unavailable"))?;
    lineage_v8::enter_activity(scope, ActivityId(id), |scope| {
        call(scope, data, args.get(scope, 1), id)
    })?
}

pub(super) fn log_child<'js>(
    scope: &mut Scope<'js>,
    data: Val<'js>,
    message: Val<'js>,
    child_id: u64,
) -> JsResult<'js, Val<'js>> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    let generation = generation_arg(&cb::get(scope, &data, "generation")?);
    let Some(context) =
        generation.and_then(|generation| context_for_generation(&state, generation))
    else {
        return Ok(scope.undefined());
    };
    if !context.owns_activity(child_id) {
        return Ok(scope.undefined());
    }
    let owner = cb::get(scope, &data, "owner")?;
    let log = cb::get(scope, &data, "log")?;
    let meta = cb::get(scope, &data, "meta")?;
    let name_value = cb::get(scope, &meta, "name")?;
    let name = cb::to_string(scope, &name_value)?;
    let message = cb::to_string(scope, &message)?;
    let text = cb::string(scope, &format!("[{name}] {message}"));
    cb::call(scope, &log, owner, &[text], "this.log")
}

pub(super) fn finish_child<'js>(
    scope: &mut Scope<'js>,
    data: Val<'js>,
    reason: Val<'js>,
    child_id: u64,
) -> JsResult<'js, Val<'js>> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    let generation = generation_arg(&cb::get(scope, &data, "generation")?);
    let owner = owner_arg(scope, cb::get(scope, &data, "owner")?)?;
    let Some(generation) = generation else {
        return Ok(scope.undefined());
    };
    let Some(context) = context_for_generation(&state, generation) else {
        return Ok(scope.undefined());
    };
    if active_child_id(scope, &state, generation, &owner) != Some(child_id) {
        return Ok(scope.undefined());
    }
    let reason_text = cb::to_string(scope, &reason)?;
    context.set_activity_outcome(child_id, "finished".into(), reason_text, true);
    let constructor = cb::get(scope, &data, "ActivityFinished")?;
    let error = cb::construct(scope, &constructor, &[reason], "ActivityFinished")?;
    Err(Throw::Value(error))
}

/// The values a run's cleanup receives: its `Sustain`, `EventSignal` and `RunManager`.
pub(super) struct CleanupArgs<'js> {
    pub(super) sustain: Val<'js>,
    pub(super) event_signal: Val<'js>,
    pub(super) run_manager: Val<'js>,
}

pub(super) fn stop_child<'js>(
    scope: &mut Scope<'js>,
    state: &ActivityState,
    owner: Obj<'js>,
    generation: u64,
    cleanup: CleanupArgs<'js>,
) -> JsResult<'js, ()> {
    let Some(context) = context_for_generation(state, generation) else {
        return Ok(());
    };
    let Some(child_id) = active_child_id(scope, state, generation, &owner) else {
        return Ok(());
    };
    let active = state.active.borrow_mut().take();
    let Some(active) = active else {
        return Ok(());
    };
    let child = active.child.open(scope);
    let on_stop = lineage_v8::enter_activity(scope, ActivityId(child_id), |scope| {
        run_hook(scope, &child, "onStop", "child.onStop")
    })
    .and_then(|result| result);
    let cleanup_result = cleanup_after_stop(scope, state, child_id, child, cleanup, on_stop);
    context.clear_activity(child_id);
    state.active.borrow_mut().take();
    cleanup_result
}

/// Runs the child's cleanup after its `onStop`, then reports the stop's own result. A terminated
/// stop skips the cleanup.
fn cleanup_after_stop<'js>(
    scope: &mut Scope<'js>,
    state: &ActivityState,
    child_id: u64,
    child: Val<'js>,
    cleanup: CleanupArgs<'js>,
    on_stop: JsResult<'js, Val<'js>>,
) -> JsResult<'js, ()> {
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

pub(super) fn cleanup_child<'js>(
    scope: &mut Scope<'js>,
    sustain: Val<'js>,
    event_signal: Val<'js>,
    run_manager: Val<'js>,
    child: Val<'js>,
) -> JsResult<'js, ()> {
    cb::call_method(
        scope,
        &child,
        "disposeSubscriptions",
        &[],
        "child.disposeSubscriptions",
    )?;
    cb::call_method(scope, &sustain, "set", &[scope.null()], "Sustain.set")?;
    cb::call_method(
        scope,
        &event_signal,
        "setInterrupt",
        &[scope.null()],
        "EventSignal.setInterrupt",
    )?;
    cb::call_method(
        scope,
        &run_manager,
        "override",
        &[scope.null()],
        "RunManager.override",
    )?;
    Ok(())
}
