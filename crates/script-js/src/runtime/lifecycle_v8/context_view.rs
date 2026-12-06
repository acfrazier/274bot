use super::*;
/// The run view of generation `generation`: one object per generation, so
/// `ScriptRunner.ctx` and `Scheduler.active` return the same identity until the
/// generation changes. `null` when no run context is bound.
pub(super) fn context_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &RegistryState,
    generation: Option<u64>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some(generation) = generation else {
        *state.context_view.borrow_mut() = None;
        return Ok(v8::null(scope).into());
    };
    if let Some((cached, view)) = state.context_view.borrow().as_ref() {
        if *cached == generation {
            return Ok(v8::Local::new(scope, view).into());
        }
    }
    let view = build_context_view(scope, generation)?;
    *state.context_view.borrow_mut() = Some((generation, v8::Global::new(scope, view)));
    Ok(view.into())
}

/// The view's `state`, `aborted`, `stopReason`, `activeEvent` and
/// `watchdogHold` accessors and its `abortWaiters` method. Each reads the live
/// run through the runtime dispatcher, bound to this generation.
pub(super) fn build_context_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    generation: u64,
) -> JsResult<'s, v8::Local<'s, v8::Object>> {
    let view = v8::Object::new(scope);
    let token: v8::Local<v8::Value> = v8::BigInt::new_from_u64(scope, generation).into();
    for (key, getter, setter) in [
        ("state", "state", None),
        ("aborted", "aborted", None),
        ("stopReason", "stopReason", None),
        ("activeEvent", "activeEvent", None),
        ("watchdogHold", "watchdogHold", Some("setWatchdogHold")),
    ] {
        let getter = view_function(scope, getter, token)?;
        let setter: v8::Local<v8::Value> = match setter {
            Some(operation) => view_function(scope, operation, token)?.into(),
            None => v8::undefined(scope).into(),
        };
        let mut descriptor = v8::PropertyDescriptor::new_from_get_set(getter.into(), setter);
        descriptor.set_enumerable(true);
        descriptor.set_configurable(false);
        define_view_property(scope, view, key, &descriptor)?;
    }
    let abort_waiters = view_function(scope, "abortWaiters", token)?;
    let mut descriptor = v8::PropertyDescriptor::new_from_value(abort_waiters.into());
    descriptor.set_enumerable(true);
    descriptor.set_configurable(false);
    define_view_property(scope, view, "abortWaiters", &descriptor)?;
    Ok(view)
}

pub(super) fn define_view_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    view: v8::Local<'s, v8::Object>,
    key: &str,
    descriptor: &v8::PropertyDescriptor,
) -> JsResult<'s, ()> {
    let key = v8::String::new(scope, key)
        .ok_or_else(|| cb::type_error(scope, "ScriptRunner context key could not be created"))?;
    let defined = cb::catching(scope, |scope| {
        view.define_property(scope, key.into(), descriptor)
    })?;
    if defined {
        Ok(())
    } else {
        Err(cb::type_error(
            scope,
            "ScriptRunner context property could not be defined",
        ))
    }
}

/// A native function that runs `operation` for the generation `token`.
pub(super) fn view_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    operation: &str,
    token: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Function>> {
    let operation = cb::string(scope, operation);
    let data = v8::Array::new_with_elements(scope, &[operation, token]);
    v8::Function::builder(context_view_callback)
        .data(data.into())
        .build(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptRunner context function could not be created"))
}

pub(super) fn context_view_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let data = args.data();
        let operation = cb::get_index(scope, data, 0)?.to_rust_string_lossy(scope);
        let token = cb::get_index(scope, data, 1)?;
        runtime_op(scope, &operation, token, args.get(0))
    })();
    cb::finish(scope, rv, result);
}

/// The Guardian event the host posted, or `null`.
pub(super) fn posted_active_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    let host = cb::get(scope, global.into(), "__rs2b0t_host")?;
    if host.is_null_or_undefined() {
        return Ok(v8::null(scope).into());
    }
    let snapshot = cb::get(scope, host, "snapshot")?;
    if snapshot.is_null_or_undefined() {
        return Ok(v8::null(scope).into());
    }
    let event = cb::get(scope, snapshot, "guardian_active_event")?;
    if event.is_null_or_undefined() {
        Ok(v8::null(scope).into())
    } else {
        Ok(event)
    }
}
