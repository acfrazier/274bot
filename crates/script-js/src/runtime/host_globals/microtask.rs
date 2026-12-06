use super::*;
pub(super) fn refuse_timer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(message) = v8::String::new(scope, TIMER_REFUSAL) {
        let error = v8::Exception::error(scope, message);
        scope.throw_exception(error);
    }
}

/// `queueMicrotask(callback)`: an error the callback throws is reported by
/// the next checkpoint, as an uncaught error.
pub(super) fn queue_microtask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let callback = args.get(0);
    if !callback.is_function() {
        if let Some(message) = v8::String::new(scope, "expected a function") {
            let error = v8::Exception::type_error(scope, message);
            scope.throw_exception(error);
        }
        return;
    }
    let task = v8::Function::builder(run_queued_microtask)
        .data(callback)
        .build(scope);
    if let Some(task) = task {
        scope.enqueue_microtask(task);
    }
}

pub(super) fn run_queued_microtask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(callback) = v8::Local::<v8::Function>::try_from(args.data()) else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    let receiver = v8::undefined(tc).into();
    if callback.call(tc, receiver, &[]).is_some() || tc.has_terminated() {
        return;
    }
    let (Some(error), Some(uncaught)) = (tc.exception(), tc.get_slot::<Rc<Uncaught>>().cloned())
    else {
        return;
    };
    uncaught.report(tc, error);
    tc.reset();
}
