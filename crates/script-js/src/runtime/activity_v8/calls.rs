use super::*;
pub(super) fn owner_arg<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Object>> {
    if value.is_null_or_undefined() {
        return Err(cb::type_error(
            scope,
            "ScriptActivity receiver is not an object",
        ));
    }
    v8::Local::<v8::Object>::try_from(value)
        .map_err(|_| cb::type_error(scope, "ScriptActivity receiver is not an object"))
}

pub(super) fn instance_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    constructor: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    let constructor = v8::Local::<v8::Function>::try_from(constructor)
        .map_err(|_| cb::type_error(scope, "ScriptActivity error constructor is unavailable"))?;
    cb::catching(scope, |scope| value.instance_of(scope, constructor.into()))
}

pub(super) fn activity_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let operation = args.get(0);
    let operation = if operation.is_string() {
        operation.to_rust_string_lossy(scope)
    } else {
        String::new()
    };
    let result = match operation.as_str() {
        "start" => start_promise(scope, args).map(Into::into),
        "loop" => loop_promise(scope, args).map(Into::into),
        _ => dispatch(scope, args),
    };
    cb::finish(scope, rv, result);
}

pub(super) fn dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let operation = args.get(0);
    if !operation.is_string() {
        return Err(cb::type_error(
            scope,
            "ScriptActivity operation must be a string",
        ));
    }
    let operation = operation.to_rust_string_lossy(scope);
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    match operation.as_str() {
        "construct" => Ok(construct_generation(scope, &state)),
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
fn construct_generation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
) -> v8::Local<'s, v8::Value> {
    let context = state.context.borrow().as_ref().map(Arc::clone);
    match context {
        Some(context) => v8::BigInt::new_from_u64(scope, context.snapshot().generation).into(),
        None => v8::null(scope).into(),
    }
}

pub(super) fn new_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> JsResult<
    's,
    (
        v8::Local<'s, v8::PromiseResolver>,
        v8::Local<'s, v8::Promise>,
    ),
> {
    let resolver = v8::PromiseResolver::new(scope)
        .ok_or_else(|| cb::type_error(scope, "could not create ScriptActivity promise"))?;
    let promise = resolver.get_promise(scope);
    Ok((resolver, promise))
}

pub(super) fn settle_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    value: v8::Local<'s, v8::Value>,
    reject: bool,
) -> JsResult<'s, ()> {
    if reject {
        cb::catching(scope, |scope| resolver.reject(scope, value))?;
    } else {
        cb::catching(scope, |scope| resolver.resolve(scope, value))?;
    }
    Ok(())
}

pub(super) fn error_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    message: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    let constructor = cb::get(scope, global.into(), "Error")?;
    let message = cb::string(scope, message);
    cb::construct(scope, constructor, &[message], "Error")
}

pub(super) fn child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let owner = owner_arg(scope, args.get(1))?;
    let Some(generation) = generation_arg(args.get(2)) else {
        return Ok(v8::null(scope).into());
    };
    let Some((_, child, _, _)) = active_for_owner(scope, state, generation, owner) else {
        return Ok(v8::null(scope).into());
    };
    Ok(child)
}

pub(super) fn outcome<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let owner = owner_arg(scope, args.get(1))?;
    let Some(generation) = generation_arg(args.get(2)) else {
        return Ok(v8::null(scope).into());
    };
    let Some(context) = context_for_generation(state, generation) else {
        return Ok(v8::null(scope).into());
    };
    if !is_last_owner(scope, state, owner) {
        return Ok(v8::null(scope).into());
    }
    let Some(value) = context.snapshot().activity.outcome else {
        return Ok(v8::null(scope).into());
    };
    let kind = cb::string(scope, &value.kind);
    let reason = cb::string(scope, &value.reason);
    cb::object(scope, &[("kind", kind), ("reason", reason)])
}

pub(super) fn current_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let owner = owner_arg(scope, args.get(1))?;
    let Some(generation) = generation_arg(args.get(2)) else {
        return Ok(v8::null(scope).into());
    };
    let Some((_, child, _, _)) = active_for_owner(scope, state, generation, owner) else {
        return Ok(v8::null(scope).into());
    };
    let task_bot = v8::Local::<v8::Object>::try_from(args.get(3))
        .map_err(|_| cb::type_error(scope, "TaskBot is not a constructor"))?;
    if cb::catching(scope, |scope| child.instance_of(scope, task_bot))? {
        cb::get(scope, child, "activeTaskName")
    } else {
        Ok(v8::null(scope).into())
    }
}

pub(super) fn stop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let owner = owner_arg(scope, args.get(1))?;
    let Some(generation) = generation_arg(args.get(2)) else {
        return Ok(v8::undefined(scope).into());
    };
    let Some(context) = context_for_generation(state, generation) else {
        return Ok(v8::undefined(scope).into());
    };
    if context.snapshot().activity.in_flight {
        let reason = cb::string(scope, "activity stopped");
        interrupt_impl(scope, state, owner, generation, reason)?;
        return Ok(v8::undefined(scope).into());
    }
    stop_child(
        scope,
        state,
        owner,
        generation,
        CleanupArgs {
            sustain: args.get(3),
            event_signal: args.get(4),
            run_manager: args.get(5),
        },
    )?;
    Ok(v8::undefined(scope).into())
}

pub(super) fn interrupt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let owner = owner_arg(scope, args.get(1))?;
    let Some(generation) = generation_arg(args.get(2)) else {
        return Ok(v8::undefined(scope).into());
    };
    let reason = args.get(3);
    interrupt_impl(scope, state, owner, generation, reason)?;
    Ok(v8::undefined(scope).into())
}

pub(super) fn interrupt_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    owner: v8::Local<'s, v8::Object>,
    generation: u64,
    reason: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    let Some(context) = context_for_generation(state, generation) else {
        return Ok(());
    };
    let Some(child_id) = active_child_id(scope, state, generation, owner) else {
        *state.last_owner.borrow_mut() = Some(v8::Global::new(scope, owner));
        let reason = cb::to_string(scope, reason)?;
        context.interrupt_activity(None, reason);
        return Ok(());
    };
    let in_flight = context.snapshot().activity.in_flight;
    let reason_text = cb::to_string(scope, reason)?;
    context.interrupt_activity(Some(child_id), reason_text);
    if in_flight {
        crate::runtime::lifecycle_v8::abort_activity_waiters(scope, generation, child_id)?;
    } else {
        cb::call_method(scope, owner.into(), "stop", &[], "this.stop")?;
    }
    Ok(())
}

pub(super) fn ignored_randoms<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if !state.randoms_override.get() {
        return Ok(v8::undefined(scope).into());
    }
    let Some(context) = state.context.borrow().as_ref().map(Arc::clone) else {
        return Ok(empty_array(scope));
    };
    let active = state.active.borrow();
    let Some(active) = live_run(&context, &active) else {
        return Ok(empty_array(scope));
    };
    let child_id = active.child_id;
    let child = v8::Local::new(scope, &active.child);
    let result = lineage_v8::enter_activity(scope, ActivityId(child_id), |scope| {
        cb::call_method(scope, child, "ignoredRandoms", &[], "child.ignoredRandoms")
    });
    match result {
        Ok(Ok(value)) if value.is_array() => Ok(value),
        Ok(Ok(_)) | Ok(Err(Throw::Value(_))) | Err(Throw::Value(_)) => Ok(empty_array(scope)),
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

fn empty_array<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
    v8::Array::new(scope, 0).into()
}
