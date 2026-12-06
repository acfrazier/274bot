use super::*;
#[derive(Clone, Copy)]
pub(super) enum WaiterScope {
    Root,
    Activity(lineage_v8::ActivityId),
    All,
}

/// Reject the selected waits with `ScriptAborted`. With `retiring_from`, a machine wait whose
/// native operation started at or after that handle stays parked.
pub(super) fn abort_waiters<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: WaiterScope,
    retiring_from: Option<crate::machine::Handle>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    let queue = wait_queue(scope, global)?;
    let make_aborted = cb::get(scope, global.into(), "__rs2b0t_make_script_aborted")?;
    let activity_value: v8::Local<v8::Value> = match target {
        WaiterScope::Activity(id) => v8::BigInt::new_from_u64(scope, id.0).into(),
        WaiterScope::Root => v8::null(scope).into(),
        WaiterScope::All => v8::undefined(scope).into(),
    };
    let mut retained = 0;
    for index in 0..queue.length() {
        let wait = cb::get_index(scope, queue.into(), index)?;
        let Ok(wait) = v8::Local::<v8::Object>::try_from(wait) else {
            return Err(cb::type_error(
                scope,
                "Execution wait queue contains a non-object",
            ));
        };
        if wait_selected(scope, wait, target, activity_value, retiring_from)? {
            reject_wait(scope, wait, make_aborted)?;
        } else {
            retain_wait(scope, queue, index, retained, wait)?;
            retained += 1;
        }
    }
    compact_queue(scope, queue, retained)?;
    Ok(v8::undefined(scope).into())
}

/// The execution wait queue, read through the global reader.
fn wait_queue<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> JsResult<'s, v8::Local<'s, v8::Array>> {
    let queue_reader = cb::get(scope, global.into(), "__rs2b0t_wait_queue")?;
    let undefined = v8::undefined(scope).into();
    let queue_value = cb::call(scope, queue_reader, undefined, &[], "__rs2b0t_wait_queue")?;
    v8::Local::<v8::Array>::try_from(queue_value)
        .map_err(|_| cb::type_error(scope, "Execution wait queue is not an array"))
}

/// Whether `wait` is aborted by this call: it belongs to the target and is not a retiring
/// machine wait.
fn wait_selected<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wait: v8::Local<'s, v8::Object>,
    target: WaiterScope,
    activity_value: v8::Local<'s, v8::Value>,
    retiring_from: Option<crate::machine::Handle>,
) -> JsResult<'s, bool> {
    let wait_activity = cb::get(scope, wait.into(), "activityId")?;
    let matched = matches!(target, WaiterScope::All) || wait_activity.strict_equals(activity_value);
    Ok(matched && !retiring_machine_wait(scope, wait, retiring_from)?)
}

/// Rejects `wait` with the script-aborted reason.
fn reject_wait<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wait: v8::Local<'s, v8::Object>,
    make_aborted: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    let undefined = v8::undefined(scope).into();
    let reason = cb::call(
        scope,
        make_aborted,
        undefined,
        &[],
        "__rs2b0t_make_script_aborted",
    )?;
    let reject = cb::get(scope, wait.into(), "reject")?;
    cb::call(scope, reject, undefined, &[reason], "wait.reject")?;
    Ok(())
}

/// Moves a kept `wait` from slot `index` down to slot `retained`, unless it is already there.
fn retain_wait<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    queue: v8::Local<'s, v8::Array>,
    index: u32,
    retained: u32,
    wait: v8::Local<'s, v8::Object>,
) -> JsResult<'s, ()> {
    if retained == index {
        return Ok(());
    }
    let retained_ok = cb::catching(scope, |scope| queue.set_index(scope, retained, wait.into()))?;
    if !retained_ok {
        return Err(cb::type_error(
            scope,
            "Execution wait queue could not retain an entry",
        ));
    }
    Ok(())
}

/// Shortens the queue to its `retained` kept entries.
fn compact_queue<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    queue: v8::Local<'s, v8::Array>,
    retained: u32,
) -> JsResult<'s, ()> {
    let length_key = cb::string(scope, "length");
    let length = cb::num(scope, f64::from(retained));
    let compacted = cb::catching(scope, |scope| queue.set(scope, length_key, length))?;
    if !compacted {
        return Err(cb::type_error(
            scope,
            "Execution wait queue could not compact",
        ));
    }
    Ok(())
}

/// A wait a stopping run's `finally` block parked on a native operation it started.
pub(super) fn retiring_machine_wait<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wait: v8::Local<'s, v8::Object>,
    retiring_from: Option<crate::machine::Handle>,
) -> JsResult<'s, bool> {
    let Some(first) = retiring_from else {
        return Ok(false);
    };
    let kind = cb::get(scope, wait.into(), "kind")?;
    if !kind.is_string() || kind.to_rust_string_lossy(scope) != "machine" {
        return Ok(false);
    }
    let handle = cb::get(scope, wait.into(), "handle")?;
    Ok(handle
        .number_value(scope)
        .is_some_and(|handle| handle >= first as f64))
}

pub(crate) fn abort_activity_waiters<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    generation: u64,
    child_id: u64,
) -> JsResult<'s, ()> {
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
