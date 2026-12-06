//! Host-side and isolate-thread teardown: Stop, the `onStop` hook, its one
//! absolute deadline on the process supervisor, and the exactly-once teardown
//! that the isolate thread runs.

use super::teardown::*;
use super::*;

/// The supervisor's expired deadline. The decision and the termination share
/// the teardown mutex, so a deadline never terminates a later eval, a Pause
/// that was resumed, or an isolate that has left the hook.
pub(super) fn run_deadline(
    teardown: &Mutex<Teardown>,
    kind: DeadlineKind,
    handle: &impl Terminate,
) {
    let mut st = teardown.lock().unwrap_or_else(|poison| poison.into_inner());
    match kind {
        DeadlineKind::Execution { id, owner } => {
            if let DeadlineVerdict::Cut(_) = st.state.execution_deadline_due(id, owner) {
                handle.terminate();
            }
        }
        DeadlineKind::Hook => {
            if st.state.hook_deadline_due() {
                handle.terminate();
            }
        }
    }
}

/// Stop, from the host: end the running phase and terminate the tick eval.
pub(super) fn begin_stop(teardown: &Mutex<Teardown>, terminate: Option<&impl Terminate>) {
    let mut st = lock_after_isolate_failure(teardown);
    if st.state.begin_stop() {
        if let Some(handle) = terminate {
            handle.terminate();
        }
    }
}

/// A failed setup terminates its isolate while Stop has not entered the hook.
pub(super) fn terminate_before_hook(
    teardown: &Mutex<Teardown>,
    terminate: Option<&impl Terminate>,
) {
    let st = lock_after_isolate_failure(teardown);
    if st.state.terminates_before_hook() {
        if let Some(handle) = terminate {
            handle.terminate();
        }
    }
}

/// Raw Drop: revoke the handle's authority. A live thread stays charged to
/// the supervisor until it really exits.
pub(super) fn revoke(teardown: &Mutex<Teardown>) {
    lock_after_isolate_failure(teardown).state.revoke();
}

pub(super) fn enter_teardown_hook(teardown: &Mutex<Teardown>, now: Instant) -> bool {
    let mut st = teardown
        .lock()
        .expect("isolate teardown state mutex is not poisoned");
    #[cfg(any(test, feature = "test-hooks"))]
    let hook_timeout = st.test_hook_timeout.unwrap_or(ON_STOP_DEADLINE);
    #[cfg(not(any(test, feature = "test-hooks")))]
    let hook_timeout = ON_STOP_DEADLINE;
    st.state.enter_hook(now, hook_timeout).is_ok()
}

pub(super) fn finish_teardown_hook(teardown: &Mutex<Teardown>) {
    teardown
        .lock()
        .expect("isolate teardown state mutex is not poisoned")
        .state
        .finish_hook();
}

pub(super) fn drain_bot_log(runtime: &mut Runtime, out: &Sender<ThreadMsg>) {
    let bot_log: Result<Vec<String>, JsError> =
        crate::materialize::lineage_v8::call_global(runtime, "__rs2b0t_drain_log", ());
    if let Ok(rows) = bot_log {
        for line in rows {
            let _ = out.send(ThreadMsg::Log(line));
        }
    }
}

pub(super) fn take_hook_entry_delay(teardown: &Mutex<Teardown>) -> Option<Duration> {
    teardown
        .lock()
        .expect("isolate teardown state mutex is not poisoned")
        .hook_entry_delay
        .take()
}

/// The hook's one absolute deadline, while the hook owns V8. The phase check
/// and the eventual terminate share the teardown mutex.
pub(super) fn hook_deadline(teardown: &Mutex<Teardown>) -> Option<Instant> {
    let st = teardown
        .lock()
        .expect("isolate teardown state mutex is not poisoned");
    if st.fail_hook_registration {
        return None;
    }
    st.state.hook_deadline()
}

/// Register the hook's one absolute deadline on the process supervisor.
pub(super) fn arm_hook_deadline(
    runtime: &mut Runtime,
    teardown: &std::sync::Arc<Mutex<Teardown>>,
) -> bool {
    let Some(deadline) = hook_deadline(teardown) else {
        return false;
    };
    runtime.cancel_terminate();
    let handle = runtime.isolate().thread_safe_handle();
    if super::supervisor::get()
        .and_then(|service| service.arm_hook(teardown.clone(), handle, deadline))
        .is_err()
    {
        return false;
    }
    if let Some(delay) = take_hook_entry_delay(teardown) {
        std::thread::sleep(delay);
    }
    true
}

pub(super) fn complete_teardown_without_hook(
    runtime: &mut Runtime,
    out: &Sender<ThreadMsg>,
    teardown: &std::sync::Arc<Mutex<Teardown>>,
    diagnostic: Option<&str>,
) {
    if let Some(line) = diagnostic {
        let _ = out.send(ThreadMsg::Log(line.to_string()));
    }
    finish_teardown_hook(teardown);
    runtime.cancel_terminate();
    let _ = out.send(ThreadMsg::Stopped);
}

/// Exactly-once isolate-thread teardown. The shared supervisor enforces
/// the 50 ms hook-entry budget across getter, body and log drain.
///
/// Fail closed: if no deadline owner can be created, skip user
/// getter/body/drain, emit a native diagnostic, and finish cleanup.
pub(super) fn teardown_once(
    runtime: &mut Runtime,
    out: &Sender<ThreadMsg>,
    invoke_hook: bool,
    teardown: &std::sync::Arc<Mutex<Teardown>>,
    proof: &std::sync::Arc<TeardownProofInner>,
) {
    if !enter_teardown_hook(teardown, Instant::now()) {
        return;
    }
    if !invoke_hook {
        complete_teardown_without_hook(runtime, out, teardown, None);
        return;
    }
    if !arm_hook_deadline(runtime, teardown) {
        complete_teardown_without_hook(
            runtime,
            out,
            teardown,
            Some("onStop skipped: no deadline owner"),
        );
        return;
    }
    proof
        .invoked
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let threw: Result<Option<String>, JsError> =
        crate::materialize::lineage_v8::call_global(runtime, "__rs2b0t_invoke_on_stop", ());
    match threw {
        Ok(Some(msg)) => {
            let _ = out.send(ThreadMsg::Log(format!("onStop threw: {msg}")));
        }
        Ok(None) => {}
        Err(e) => {
            let _ = out.send(ThreadMsg::Log(format!("onStop threw: {e}")));
        }
    }
    drain_bot_log(runtime, out);
    let _ = crate::materialize::lineage_v8::eval::<()>(
        runtime,
        "if (globalThis.__rs2b0t_host) globalThis.__rs2b0t_host.interact = []",
    );
    finish_teardown_hook(teardown);
    runtime.cancel_terminate();
    let _ = out.send(ThreadMsg::Stopped);
}
