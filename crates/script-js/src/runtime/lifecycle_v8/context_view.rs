use super::*;
/// The run view of generation `generation`: one object per generation, so
/// `ScriptRunner.ctx` and `Scheduler.active` return the same identity until the
/// generation changes. `null` when no run context is bound.
pub(super) fn context_view<'js>(
    scope: &mut Scope<'js>,
    state: &RegistryState,
    generation: Option<u64>,
) -> JsResult<'js, Val<'js>> {
    let Some(generation) = generation else {
        *state.context_view.borrow_mut() = None;
        return Ok(scope.null());
    };
    if let Some((cached, view)) = state.context_view.borrow().as_ref() {
        if *cached == generation {
            return Ok(view.open(scope));
        }
    }
    let view = build_context_view(scope, generation)?;
    *state.context_view.borrow_mut() = Some((generation, RootVal::new(scope, view.clone())));
    Ok(view)
}

/// The view's `state`, `aborted`, `stopReason`, `activeEvent` and
/// `watchdogHold` accessors and its `abortWaiters` method. Each reads the live
/// run through the runtime dispatcher, bound to this generation.
pub(super) fn build_context_view<'js>(
    scope: &mut Scope<'js>,
    generation: u64,
) -> JsResult<'js, Val<'js>> {
    let view = scope.new_object()?;
    for (key, getter, setter) in [
        ("state", "state", None),
        ("aborted", "aborted", None),
        ("stopReason", "stopReason", None),
        ("activeEvent", "activeEvent", None),
        ("watchdogHold", "watchdogHold", Some("setWatchdogHold")),
    ] {
        let descriptor = scope.new_null_proto_object()?;
        descriptor.set(scope, "get", view_function(scope, getter, generation)?)?;
        if let Some(setter) = setter {
            descriptor.set(scope, "set", view_function(scope, setter, generation)?)?;
        }
        define_view_property(scope, &view, key, descriptor)?;
    }
    let descriptor = scope.new_null_proto_object()?;
    descriptor.set(
        scope,
        "value",
        view_function(scope, "abortWaiters", generation)?,
    )?;
    define_view_property(scope, &view, "abortWaiters", descriptor)?;
    Ok(view.into_val())
}

fn define_view_property<'js>(
    scope: &Scope<'js>,
    view: &Obj<'js>,
    key: &str,
    descriptor: Obj<'js>,
) -> JsResult<'js, ()> {
    let key = scope.string(key).map_err(|error| {
        allocation_error(
            scope,
            error,
            "ScriptRunner context key could not be created",
        )
    })?;
    descriptor.set(scope, "enumerable", scope.bool(true))?;
    define_property(
        scope,
        view,
        key,
        descriptor,
        "ScriptRunner context property could not be defined",
    )
}

/// A native function bound to a run generation, not to the current context.
fn view_function<'js>(
    scope: &Scope<'js>,
    operation: &'static str,
    generation: u64,
) -> JsResult<'js, Val<'js>> {
    scope
        .new_fn(move |scope, args| {
            let token = scope.big_int_u64(generation)?;
            runtime_op(scope, operation, token, args.get(scope, 0))
        })
        .map(FnVal::into_val)
        .map_err(|error| {
            allocation_error(
                scope,
                error,
                "ScriptRunner context function could not be created",
            )
        })
}

/// The Guardian event the host posted, or `null`.
pub(super) fn posted_active_event<'js>(scope: &mut Scope<'js>) -> JsResult<'js, Val<'js>> {
    let global = scope.global();
    let host = global.get(scope, "__rs2b0t_host")?;
    if host.is_null_or_undefined() {
        return Ok(scope.null());
    }
    let snapshot = cb::get(scope, &host, "snapshot")?;
    if snapshot.is_null_or_undefined() {
        return Ok(scope.null());
    }
    let event = cb::get(scope, &snapshot, "guardian_active_event")?;
    if event.is_null_or_undefined() {
        Ok(scope.null())
    } else {
        Ok(event)
    }
}
