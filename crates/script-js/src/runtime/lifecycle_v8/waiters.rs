use super::*;
#[derive(Clone, Copy)]
pub(super) enum WaiterScope {
    Root,
    Activity(lineage_v8::ActivityId),
    All,
}

/// Reject the selected waits with `ScriptAborted`. With `retiring_from`, a machine wait whose
/// native operation started at or after that handle stays parked.
pub(super) fn abort_waiters<'js>(
    scope: &mut Scope<'js>,
    target: WaiterScope,
    retiring_from: Option<crate::machine::Handle>,
) -> JsResult<'js, Val<'js>> {
    let global = scope.global();
    let queue_reader = global.get(scope, "__rs2b0t_wait_queue")?;
    let queue = cb::call(
        scope,
        &queue_reader,
        scope.undefined(),
        &[],
        "__rs2b0t_wait_queue",
    )?;
    if !queue.is_array() {
        return Err(cb::type_error(
            scope,
            "Execution wait queue is not an array",
        ));
    }
    let make_aborted = global.get(scope, "__rs2b0t_make_script_aborted")?;
    let activity_id = match target {
        WaiterScope::Activity(id) => scope.big_int_u64(id.0)?,
        WaiterScope::Root => scope.null(),
        WaiterScope::All => scope.undefined(),
    };
    let mut retained = 0;
    for index in 0..cb::array_length(scope, &queue)? {
        let wait = cb::get_index(scope, &queue, index)?
            .as_obj()
            .ok_or_else(|| cb::type_error(scope, "Execution wait queue contains a non-object"))?;
        let activity = wait.get(scope, "activityId")?;
        let matched = matches!(target, WaiterScope::All) || activity.strict_equals(&activity_id);
        if matched && !retiring_machine_wait(scope, &wait, retiring_from)? {
            let reason = cb::call(
                scope,
                &make_aborted,
                scope.undefined(),
                &[],
                "__rs2b0t_make_script_aborted",
            )?;
            let reject = wait.get(scope, "reject")?;
            cb::call(scope, &reject, scope.undefined(), &[reason], "wait.reject")?;
        } else {
            if retained != index {
                set_property(
                    scope,
                    &queue,
                    scope.num(f64::from(retained)),
                    wait.into_val(),
                    "Execution wait queue could not retain an entry",
                )?;
            }
            retained += 1;
        }
    }
    set_property(
        scope,
        &queue,
        scope.string("length")?,
        scope.num(f64::from(retained)),
        "Execution wait queue could not compact",
    )?;
    Ok(scope.undefined())
}

/// A wait a stopping run's `finally` block parked on a native operation it started.
pub(super) fn retiring_machine_wait<'js>(
    scope: &mut Scope<'js>,
    wait: &Obj<'js>,
    retiring_from: Option<crate::machine::Handle>,
) -> JsResult<'js, bool> {
    let Some(first) = retiring_from else {
        return Ok(false);
    };
    let kind = wait.get(scope, "kind")?;
    if kind.as_rust_string().as_deref() != Some("machine") {
        return Ok(false);
    }
    let handle = wait.get(scope, "handle")?;
    Ok(cb::number(scope, &handle)? >= first as f64)
}

pub(crate) fn abort_activity_waiters<'js>(
    scope: &mut Scope<'js>,
    generation: u64,
    child_id: u64,
) -> JsResult<'js, ()> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptRunner runtime state is not installed"))?;
    let context = state.runtime_context.borrow().as_ref().map(Arc::clone);
    let Some(context) = context else {
        return Ok(());
    };
    let snapshot = context.snapshot();
    if snapshot.generation != generation || !context.owns_activity(child_id) {
        return Ok(());
    }
    let _ = abort_waiters(
        scope,
        WaiterScope::Activity(lineage_v8::ActivityId(child_id)),
        None,
    )?;
    Ok(())
}
