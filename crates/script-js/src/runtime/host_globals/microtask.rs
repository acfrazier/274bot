use super::*;

pub(super) fn refuse_timer<'js>(
    scope: &mut Scope<'js>,
    _args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    Err(scope.error_val(TIMER_REFUSAL))
}

/// Awaiting a primitive queues exactly one job without consulting a script's
/// replacement `Promise` or `then`. The job owns the callback until it runs.
pub(super) fn install(scope: &mut Scope<'_>) -> Result<RootFn, String> {
    let factory = scope
        .eval("run => async callback => { await 0; run(callback); }")
        .map_err(|_| "queueMicrotask: source")?
        .as_fn()
        .ok_or("queueMicrotask: factory")?;
    let run = scope
        .new_fn(run_queued_microtask)
        .map_err(|_| "queueMicrotask: runner")?;
    let enqueue = factory
        .call(scope, scope.undefined(), &[run.into_val()])
        .map_err(|_| "queueMicrotask: install")?
        .as_fn()
        .ok_or("queueMicrotask: enqueue")?;
    Ok(RootFn::new(scope, enqueue))
}

pub(super) fn queue_microtask<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let callback = args.get(scope, 0);
    if !callback.is_function() {
        return Err(scope.type_error("expected a function"));
    }
    let enqueue = slot::<HostGlobals>(scope)
        .and_then(|globals| globals.enqueue.open(scope))
        .ok_or_else(|| scope.error_val("queueMicrotask: enqueue"))?;
    enqueue.call(scope, scope.undefined(), &[callback])?;
    Ok(scope.undefined())
}

/// Discard the return value, including promises. A synchronous throw belongs
/// to the next checkpoint, not to the promise used for scheduling.
fn run_queued_microtask<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let callback = args
        .get(scope, 0)
        .as_fn()
        .ok_or_else(|| scope.type_error("expected a function"))?;
    match callback.call(scope, scope.undefined(), &[]) {
        Ok(_) => {}
        Err(Throw::Terminated) => return Err(Throw::Terminated),
        Err(Throw::Value(error)) => {
            if let Some(uncaught) = slot::<Uncaught>(scope) {
                uncaught.report(scope, error);
            }
        }
    }
    Ok(scope.undefined())
}
