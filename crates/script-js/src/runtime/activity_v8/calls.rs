use super::*;

pub(super) fn owner_arg<'js>(scope: &mut Scope<'js>, value: Val<'js>) -> JsResult<'js, Obj<'js>> {
    value
        .as_obj()
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity receiver is not an object"))
}

pub(super) fn instance_of<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    constructor: Val<'js>,
) -> JsResult<'js, bool> {
    if !constructor.is_function() {
        return Err(cb::type_error(
            scope,
            "ScriptActivity error constructor is unavailable",
        ));
    }
    check_instance(scope, value, constructor)
}

pub(super) fn check_instance<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    constructor: Val<'js>,
) -> JsResult<'js, bool> {
    let op = state_for_scope(scope)
        .and_then(|state| state.instance_of.open(scope))
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    Ok(op
        .call(scope, scope.undefined(), &[value.clone(), constructor])?
        .is_true())
}

pub(super) fn activity_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let operation = args
        .get(scope, 0)
        .as_rust_string()
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity operation must be a string"))?;
    match operation.as_str() {
        "start" => return run_promise(scope, args, start_inner),
        "loop" => return run_promise(scope, args, loop_inner),
        _ => {}
    }
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    match operation.as_str() {
        "construct" => construct_generation(scope, &state),
        "child" => child(scope, &state, args),
        "outcome" => outcome(scope, &state, args),
        "currentTask" => current_task(scope, &state, args),
        "stop" => stop(scope, &state, args),
        "interrupt" => interrupt(scope, &state, args),
        "ignoredRandoms" => ignored_randoms(scope, &state),
        _ => Err(cb::type_error(scope, "unknown ScriptActivity operation")),
    }
}

/// The live context's generation as a BigInt, or `null` before the run has a context.
fn construct_generation<'js>(
    scope: &mut Scope<'js>,
    state: &ActivityState,
) -> JsResult<'js, Val<'js>> {
    let context = state.context.borrow().as_ref().map(Arc::clone);
    match context {
        Some(context) => scope.big_int_u64(context.snapshot().generation),
        None => Ok(scope.null()),
    }
}

pub(super) fn new_promise<'js>(scope: &Scope<'js>) -> JsResult<'js, ResolverVal<'js>> {
    scope.new_resolver().map_err(|error| match error {
        Throw::Terminated => Throw::Terminated,
        Throw::Value(_) => cb::type_error(scope, "could not create ScriptActivity promise"),
    })
}

pub(super) fn error_value<'js>(scope: &mut Scope<'js>, message: &str) -> JsResult<'js, Val<'js>> {
    let global = scope.global();
    let constructor = global.get(scope, "Error")?;
    let message = cb::string(scope, message);
    cb::construct(scope, &constructor, &[message], "Error")
}

pub(super) fn child<'js>(
    scope: &mut Scope<'js>,
    state: &ActivityState,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let owner = owner_arg(scope, args.get(scope, 1))?;
    let Some(generation) = generation_arg(&args.get(scope, 2)) else {
        return Ok(scope.null());
    };
    let Some((_, child, _)) = active_for_owner(scope, state, generation, &owner) else {
        return Ok(scope.null());
    };
    Ok(child)
}

pub(super) fn outcome<'js>(
    scope: &mut Scope<'js>,
    state: &ActivityState,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let owner = owner_arg(scope, args.get(scope, 1))?;
    let Some(generation) = generation_arg(&args.get(scope, 2)) else {
        return Ok(scope.null());
    };
    let Some(context) = context_for_generation(state, generation) else {
        return Ok(scope.null());
    };
    if !is_last_owner(scope, state, &owner) {
        return Ok(scope.null());
    }
    let Some(value) = context.snapshot().activity.outcome else {
        return Ok(scope.null());
    };
    let kind = cb::string(scope, &value.kind);
    let reason = cb::string(scope, &value.reason);
    cb::object(scope, &[("kind", kind), ("reason", reason)])
}

pub(super) fn current_task<'js>(
    scope: &mut Scope<'js>,
    state: &ActivityState,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let owner = owner_arg(scope, args.get(scope, 1))?;
    let Some(generation) = generation_arg(&args.get(scope, 2)) else {
        return Ok(scope.null());
    };
    let Some((_, child, _)) = active_for_owner(scope, state, generation, &owner) else {
        return Ok(scope.null());
    };
    let task_bot = args.get(scope, 3);
    if !task_bot.is_object() {
        return Err(cb::type_error(scope, "TaskBot is not a constructor"));
    }
    if check_instance(scope, &child, task_bot)? {
        cb::get(scope, &child, "activeTaskName")
    } else {
        Ok(scope.null())
    }
}

pub(super) fn stop<'js>(
    scope: &mut Scope<'js>,
    state: &ActivityState,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let owner = owner_arg(scope, args.get(scope, 1))?;
    let Some(generation) = generation_arg(&args.get(scope, 2)) else {
        return Ok(scope.undefined());
    };
    let Some(context) = context_for_generation(state, generation) else {
        return Ok(scope.undefined());
    };
    if context.snapshot().activity.in_flight {
        let reason = cb::string(scope, "activity stopped");
        interrupt_impl(scope, state, owner, generation, reason)?;
        return Ok(scope.undefined());
    }
    stop_child(
        scope,
        state,
        owner,
        generation,
        CleanupArgs {
            sustain: args.get(scope, 3),
            event_signal: args.get(scope, 4),
            run_manager: args.get(scope, 5),
        },
    )?;
    Ok(scope.undefined())
}

pub(super) fn interrupt<'js>(
    scope: &mut Scope<'js>,
    state: &ActivityState,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let owner = owner_arg(scope, args.get(scope, 1))?;
    let Some(generation) = generation_arg(&args.get(scope, 2)) else {
        return Ok(scope.undefined());
    };
    let reason = args.get(scope, 3);
    interrupt_impl(scope, state, owner, generation, reason)?;
    Ok(scope.undefined())
}

pub(super) fn interrupt_impl<'js>(
    scope: &mut Scope<'js>,
    state: &ActivityState,
    owner: Obj<'js>,
    generation: u64,
    reason: Val<'js>,
) -> JsResult<'js, ()> {
    let Some(context) = context_for_generation(state, generation) else {
        return Ok(());
    };
    let Some(child_id) = active_child_id(scope, state, generation, &owner) else {
        *state.last_owner.borrow_mut() = Some(RootObj::new(scope, owner));
        let reason = cb::to_string(scope, &reason)?;
        context.interrupt_activity(None, reason);
        return Ok(());
    };
    let in_flight = context.snapshot().activity.in_flight;
    let reason_text = cb::to_string(scope, &reason)?;
    context.interrupt_activity(Some(child_id), reason_text);
    if in_flight {
        crate::runtime::lifecycle_v8::abort_activity_waiters(scope, generation, child_id)?;
    } else {
        cb::call_method(scope, &owner.into_val(), "stop", &[], "this.stop")?;
    }
    Ok(())
}

pub(super) fn ignored_randoms<'js>(
    scope: &mut Scope<'js>,
    state: &ActivityState,
) -> JsResult<'js, Val<'js>> {
    if !state.randoms_override.get() {
        return Ok(scope.undefined());
    }
    let Some(context) = state.context.borrow().as_ref().map(Arc::clone) else {
        return empty_array(scope);
    };
    let (child_id, child) = {
        let active = state.active.borrow();
        let Some(active) = live_run(&context, &active) else {
            return empty_array(scope);
        };
        (active.child_id, active.child.open(scope))
    };
    let result = lineage_v8::enter_activity(scope, ActivityId(child_id), |scope| {
        cb::call_method(scope, &child, "ignoredRandoms", &[], "child.ignoredRandoms")
    });
    match result {
        Ok(Ok(value)) if value.is_array() => Ok(value),
        Ok(Ok(_)) | Ok(Err(Throw::Value(_))) | Err(Throw::Value(_)) => empty_array(scope),
        Ok(Err(Throw::Terminated)) | Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}

/// The active run, when it still belongs to the live context: the context's generation, not
/// aborted, and owning the child.
fn live_run<'a>(
    context: &ScriptRuntimeContext,
    active: &'a Option<ActiveActivity>,
) -> Option<&'a ActiveActivity> {
    let active = active.as_ref()?;
    let live = active.generation == context.snapshot().generation
        && !context.state().aborted()
        && context.owns_activity(active.child_id);
    live.then_some(active)
}

fn empty_array<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    Ok(scope.new_array()?.into_val())
}
