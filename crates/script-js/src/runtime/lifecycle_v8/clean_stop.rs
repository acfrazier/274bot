use super::*;
/// The isolate tick loop's entry that rejects a stopping run's waits.
pub(crate) const CLEAN_STOP_DRAIN: &str = "__rs2b0t_clean_stop_drain";

/// rs2b0t `ScriptRunner.stop` (`ScriptRunner.ts:275-294`): the run reads `stopping`, and its
/// waits reject (`Scheduler.ts:43-46`, `ScriptContext.ts:121-127`) until the isolate retires.
pub(super) struct CleanStopRequest {
    /// The first reason; rs2b0t keeps the first `stop()` reason.
    pub(super) reason: Option<String>,
    /// Machines started from this handle on belong to the retiring run's `finally`
    /// blocks; the drain leaves their waits parked so the host still acts on them.
    pub(super) first_retiring_handle: crate::machine::Handle,
}

/// Whether the script asked its run to stop; the isolate tick loop retires the run cleanly.
pub(crate) fn clean_stop_requested(runtime: &mut Runtime) -> bool {
    runtime
        .slot::<RegistryState>()
        .is_some_and(|state| state.clean_stop.borrow().is_some())
}

/// `__rs2b0t_clean_stop_drain()`: reject every wait of a stopping run except the native
/// operations its `finally` blocks started. A run that was not asked to stop keeps its waits.
pub(super) fn clean_stop_drain_callback<'js>(
    scope: &mut Scope<'js>,
    _args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptRunner runtime state is not installed"))?;
    let retiring = state
        .clean_stop
        .borrow()
        .as_ref()
        .map(|request| request.first_retiring_handle);
    match retiring {
        Some(first) => abort_waiters(scope, WaiterScope::All, Some(first)),
        None => Ok(scope.undefined()),
    }
}

/// `ScriptRunner.stop(reason)` and `AbstractBot.requestFinish(reason)`: mark the host stop the
/// tick loop reads, and enter `stopping` at once, as rs2b0t does inside `stop()`.
pub(super) fn request_clean_stop<'js>(
    scope: &mut Scope<'js>,
    state: &RegistryState,
    reason: Val<'js>,
    finish: Val<'js>,
) -> JsResult<'js, ()> {
    let global = scope.global();
    let host = global.get(scope, "__rs2b0t_host")?;
    if !host.is_object() {
        return Err(cb::type_error(
            scope,
            "ScriptRunner host handle is not installed",
        ));
    }
    let requested = cb::string(scope, "stopRequested");
    let yes = scope.bool(true);
    cb::assign(scope, host.clone(), requested, yes.clone())?;
    if reason.is_string() {
        let key = cb::string(scope, "stopReason");
        cb::assign(scope, host.clone(), key, reason.clone())?;
    }
    if cb::truthy(&finish) {
        let key = cb::string(scope, "requestFinishRequested");
        cb::assign(scope, host, key, yes)?;
    }
    let mut clean_stop = state.clean_stop.borrow_mut();
    if clean_stop.is_none() {
        *clean_stop = Some(CleanStopRequest {
            reason: reason.as_rust_string(),
            first_retiring_handle: crate::machine::next_handle(),
        });
    }
    Ok(())
}
