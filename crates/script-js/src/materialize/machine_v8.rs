//! V8 marshalling for the step-machine host (`crate::machine`).
//!
//! - `__rs2b0t_machine_start(family, args, hooks)` holds the family's
//!   declared callbacks off `hooks`, begins the machine and returns its
//!   start envelope.
//! - `__rs2b0t_machine_take(handle)` is the parked wait's poll
//!   (`undefined` while the machine runs).
//! - [`step`] is the isolate thread's per-tick step, with script callbacks
//!   invoked through the one callback path (`callback_v8`), each followed
//!   by a microtask checkpoint; a kick polls the callback promise without
//!   draining unrelated queued microtasks. A promise still pending is
//!   held and its state polled.
//! - [`resume_callbacks`] runs after the tick's pump; [`settle_waits`]
//!   then resolves awaits for rows that ended in the same tick
//!   (`__rs2b0t_settle_machines`).
//!
//! Nothing here sends to the host: machine ops join the tick's
//! InteractReq batch in Rust.

use super::callback_v8::{self, Callback, HeldCallback, Throw};
use crate::machine::{self, Called, Hook, Outcome, Pending, Reply, Started, Take, Thrown};
use crate::materialize::value_v8;
use crate::runtime::v8_runtime::{JsError, Runtime};
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;

mod value_objects;
use value_objects::{value_to_v8, ValueShapes};

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    // An existing cache stays; it holds shapes only, never a materialized
    // value.
    runtime
        .isolate()
        .set_slot(Rc::new(RefCell::new(ValueShapes::default())));
    callback_v8::install(runtime, "__rs2b0t_machine_start", start_callback)?;
    #[cfg(feature = "test-hooks")]
    callback_v8::install(runtime, "__rs2b0t_test_machine_host", test_host_callback)?;
    callback_v8::install(runtime, "__rs2b0t_machine_take", take_callback)
}

/// Test seam: the machine host as JSON text, for the seat page tests.
#[cfg(feature = "test-hooks")]
fn test_host_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let text = machine::test_host_report().to_string();
    if let Some(value) = v8::String::new(scope, &text) {
        rv.set(value.into());
    }
}

/// Step every live machine once, before the tick's other JS. `claimed`
/// is join's claim on the tick: once it holds, no further callback runs.
pub(crate) fn step(runtime: &mut Runtime, claimed: &dyn Fn() -> bool) {
    machine::step(&mut RuntimeJs { runtime, claimed });
}
/// Re-evaluate opted-in machines against a changed snapshot without advancing
/// the tick or resetting their callback budget.
pub(crate) fn snapshot_step(
    runtime: &mut Runtime,
    tick: u64,
    evidence_sequence: u64,
    claimed: &dyn Fn() -> bool,
) {
    machine::snapshot_step(&mut RuntimeJs { runtime, claimed }, tick, evidence_sequence);
}

/// Step only the native rows that the posted seat page changed and no pass
/// has read, keeping the callback budget. Returns the rows it stepped.
pub(crate) fn seat_step(runtime: &mut Runtime, claimed: &dyn Fn() -> bool) -> machine::SteppedRows {
    machine::seat_step(&mut RuntimeJs { runtime, claimed })
}

/// After a seat page step and its drain, resume the stepped rows whose
/// callback promise settled. No other row resumes.
pub(crate) fn resume_callbacks_seat(
    runtime: &mut Runtime,
    stepped: &machine::SteppedRows,
    claimed: &dyn Fn() -> bool,
) {
    machine::resume_seat(&mut RuntimeJs { runtime, claimed }, stepped);
}

/// After the tick's pump, resume rows whose callback promise settled.
/// Kept separate from [`settle_waits`] because callbacks are not the script
/// loop continuation and must not inherit its interrupt stage.
pub(crate) fn resume_callbacks(runtime: &mut Runtime, claimed: &dyn Fn() -> bool) {
    machine::resume(&mut RuntimeJs { runtime, claimed });
}

/// Settle awaits for machine rows that ended during this tick.
pub(crate) fn settle_waits(
    runtime: &mut Runtime,
    claimed: &dyn Fn() -> bool,
) -> Result<(), JsError> {
    if machine::any_settled() && !claimed() {
        super::lineage_v8::call_global::<()>(runtime, "__rs2b0t_settle_machines", ())?;
    }
    Ok(())
}

/// Settle only the awaits of outcomes whose seat terminal is above
/// `release_floor`: the terminals the seat published after the last accepted
/// seat answer dispatch. The handle list lives on the stack; the JS array of
/// it exists only when a terminal qualifies (once per ended request, not per
/// wake), and the shim re-parks every other machine wait without taking it.
pub(crate) fn settle_waits_seat(
    runtime: &mut Runtime,
    release_floor: u64,
    claimed: &dyn Fn() -> bool,
) -> Result<(), JsError> {
    let released = machine::settled_above(release_floor);
    let handles = released.as_slice();
    if !handles.is_empty() && !claimed() {
        super::lineage_v8::call_global::<()>(runtime, "__rs2b0t_settle_machines", (handles,))?;
    }
    Ok(())
}

fn start_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    super::lineage_v8::assert_guarded(scope);
    let parent = match super::lineage_v8::resolve_lineage(scope) {
        super::lineage_v8::Lineage::Root => None,
        super::lineage_v8::Lineage::Token(handle) => Some(handle),
        super::lineage_v8::Lineage::Foreign => {
            let reason = callback_v8::string(scope, "lineage carrier is not installed");
            let envelope = envelope(scope, "refused", "reason", reason);
            return callback_v8::finish(scope, rv, envelope);
        }
    };
    let family = args.get(0).to_rust_string_lossy(scope);
    let hooks = match hold_hooks(scope, &family, args.get(2)) {
        Ok(hooks) => hooks,
        Err(throw) => return callback_v8::finish(scope, rv, Err(throw)),
    };
    let at = js_queue_len(scope);
    let started = match value_v8::from_v8::<Value>(scope, args.get(1)) {
        Ok(value) => machine::start_with_parent(&family, value, hooks, at, parent),
        Err(e) => Started::Refused(format!("{family} arguments: {e}")),
    };
    if let Started::Running(handle) = &started {
        if machine::kick_on_start(&family) {
            machine::kick(*handle, &mut ScopeJs { scope });
        }
    }
    let envelope = started_envelope(scope, started);
    callback_v8::finish(scope, rv, envelope);
}

/// The envelope a start reports: running with its handle, settled with its
/// outcome, or refused with its reason.
fn started_envelope<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    started: Started,
) -> callback_v8::JsResult<'s, v8::Local<'s, v8::Value>> {
    match started {
        Started::Running(handle) => {
            let handle = callback_v8::num(scope, handle as f64);
            envelope(scope, "running", "handle", handle)
        }
        Started::Settled(outcome) => outcome_envelope(scope, outcome),
        Started::Refused(reason) => {
            let reason = callback_v8::string(scope, &reason);
            envelope(scope, "refused", "reason", reason)
        }
    }
}

/// `hooks[name]` for each declared callback, read once now and called as
/// `hooks.name(...)`. A family without callbacks never reads `hooks`.
fn hold_hooks<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    family: &str,
    hooks: v8::Local<'s, v8::Value>,
) -> Result<Vec<Hook>, Throw<'s>> {
    let names = machine::callbacks_of(family).unwrap_or_default();
    let mut held = Vec::with_capacity(names.len());
    for &name in names {
        let func = callback_v8::get(scope, hooks, name)?;
        held.push(Hook {
            present: !func.is_null_or_undefined(),
            callback: Callback::method(func, hooks, name).hold(scope),
        });
    }
    Ok(held)
}

fn take_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    super::lineage_v8::assert_guarded(scope);
    let handle = args.get(0).number_value(scope).unwrap_or(0.0) as machine::Handle;
    if let Take::Settled(outcome) = machine::take(handle) {
        let envelope = outcome_envelope(scope, outcome);
        callback_v8::finish(scope, rv, envelope);
    }
}

fn outcome_envelope<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    outcome: Outcome,
) -> callback_v8::JsResult<'s, v8::Local<'s, v8::Value>> {
    match outcome {
        Outcome::Done(value) => {
            let value = value_to_v8(scope, &value, 0)
                .map_err(|e| callback_v8::type_error(scope, &format!("machine value: {e}")))?;
            envelope(scope, "done", "value", value)
        }
        Outcome::Refused(reason) => {
            let reason = callback_v8::string(scope, &reason);
            envelope(scope, "refused", "reason", reason)
        }
        Outcome::Failed(thrown) => {
            let error = match thrown.value() {
                Some(value) => v8::Local::new(scope, value),
                None if thrown.is_not_implemented() => {
                    callback_v8::not_implemented_error(scope, thrown.message())
                }
                None => {
                    let message = v8::String::new(scope, thrown.message())
                        .unwrap_or_else(|| v8::String::empty(scope));
                    v8::Exception::error(scope, message)
                }
            };
            envelope(scope, "failed", "error", error)
        }
        Outcome::Aborted(why) => {
            let reason = callback_v8::string(scope, why.as_str());
            envelope(scope, "aborted", "reason", reason)
        }
    }
}

/// `{ kind, [field]: value }`.
fn envelope<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: &str,
    field: &str,
    value: v8::Local<'s, v8::Value>,
) -> callback_v8::JsResult<'s, v8::Local<'s, v8::Value>> {
    let kind = callback_v8::string(scope, kind);
    callback_v8::object(scope, &[("kind", kind), (field, value)])
}

/// Length of `__rs2b0t_host.interact`: where machine ops sit in the tick
/// batch relative to the rows JS queued.
fn js_queue_len(scope: &mut v8::PinScope) -> usize {
    let context = scope.get_current_context();
    let global = context.global(scope);
    let Some(host_key) = v8::String::new(scope, "__rs2b0t_host") else {
        return 0;
    };
    let Some(host) = global
        .get(scope, host_key.into())
        .and_then(|host| host.to_object(scope))
    else {
        return 0;
    };
    let Some(interact_key) = v8::String::new(scope, "interact") else {
        return 0;
    };
    let Some(rows) = host
        .get(scope, interact_key.into())
        .and_then(|rows| v8::Local::<v8::Object>::try_from(rows).ok())
    else {
        return 0;
    };
    let Some(length_key) = v8::String::new(scope, "length") else {
        return 0;
    };
    // The guarded append-only queue is a Proxy, not a V8 Array handle.
    rows.get(scope, length_key.into())
        .filter(|length| length.is_number())
        .and_then(|length| length.number_value(scope))
        .filter(|length| (0.0..=u32::MAX as f64).contains(length) && length.fract() == 0.0)
        .map_or(0, |length| length as usize)
}

/// Drive a just-started row from the start callback's own scope.
struct ScopeJs<'a, 's, 'i> {
    scope: &'a mut v8::PinScope<'s, 'i>,
}

impl machine::Js for ScopeJs<'_, '_, '_> {
    fn queue_len(&mut self) -> usize {
        js_queue_len(self.scope)
    }

    fn call(&mut self, _hook: Option<&HeldCallback>, _args: &[Value]) -> Called {
        // V8 machine calls must carry their owning row.
        Called::Terminated
    }

    fn call_for(
        &mut self,
        handle: machine::Handle,
        hook: Option<&HeldCallback>,
        args: &[Value],
    ) -> Called {
        // Nested in the caller's JS: draining the isolate queue here would
        // run unrelated microtasks before the caller continues (M-187).
        call_hook(self.scope, handle, hook, args, false)
    }

    fn poll(&mut self, pending: &Pending) -> Option<Reply> {
        poll_promise(self.scope, pending)
    }

    /// A start runs inside the caller's own script call: join's claim is
    /// checked when that call returns. A callback terminated inside the
    /// kick ends the kick itself ([`machine::Called::Terminated`]).
    fn claimed(&mut self) -> bool {
        false
    }

    fn game_messages_mark(&mut self) -> f64 {
        super::chatbox_v8::native_mark(self.scope)
    }
}

/// The isolate runtime as the machine host's script side.
struct RuntimeJs<'r> {
    runtime: &'r mut Runtime,
    claimed: &'r dyn Fn() -> bool,
}

impl machine::Js for RuntimeJs<'_> {
    fn queue_len(&mut self) -> usize {
        crate::runtime::v8_runtime::scope!(scope, self.runtime);
        js_queue_len(scope)
    }

    fn call(&mut self, _hook: Option<&HeldCallback>, _args: &[Value]) -> Called {
        // V8 machine calls must carry their owning row.
        Called::Terminated
    }

    fn call_for(
        &mut self,
        handle: machine::Handle,
        hook: Option<&HeldCallback>,
        args: &[Value],
    ) -> Called {
        let called = {
            crate::runtime::v8_runtime::scope!(scope, self.runtime);
            call_hook(scope, handle, hook, args, true)
        };
        // `drive` found the pass unhalted just before this call. A
        // terminate armed since then hit this call's own JS: its
        // microtasks run as the outermost call returns, and V8 consumes a
        // termination there without reporting it. The heap limit ends the
        // call the same way.
        match called {
            Called::Settled(_) | Called::Pending(_) if self.claimed() => Called::Terminated,
            called => called,
        }
    }

    fn poll(&mut self, pending: &Pending) -> Option<Reply> {
        crate::runtime::v8_runtime::scope!(scope, self.runtime);
        poll_promise(scope, pending)
    }

    fn claimed(&mut self) -> bool {
        (self.claimed)() || self.runtime.heap_exhausted()
    }

    fn game_messages_mark(&mut self) -> f64 {
        crate::runtime::v8_runtime::scope!(scope, self.runtime);
        super::chatbox_v8::native_mark(scope)
    }
}

fn call_hook(
    scope: &mut v8::PinScope,
    handle: machine::Handle,
    hook: Option<&HeldCallback>,
    args: &[Value],
    drain_microtasks: bool,
) -> Called {
    // A runtime at its heap limit runs no more JavaScript.
    if crate::runtime::v8_runtime::heap_exhausted(scope) {
        return Called::Terminated;
    }
    let Some(hook) = hook else {
        return Called::Settled(Reply::Threw(Thrown::new("undeclared machine callback")));
    };
    match super::lineage_v8::enter_hook(scope, handle, |scope| {
        call_hook_inner(scope, hook, args, drain_microtasks)
    }) {
        Ok(called) => called,
        Err(Throw::Value(exception)) => Called::Settled(Reply::Threw(thrown(scope, exception))),
        Err(Throw::Terminated) => Called::Terminated,
    }
}

fn call_hook_inner(
    scope: &mut v8::PinScope,
    hook: &HeldCallback,
    args: &[Value],
    drain_microtasks: bool,
) -> Called {
    let callback = hook.open(scope);
    let argv = match hook_arguments(scope, args) {
        Ok(argv) => argv,
        Err(failure) => return Called::Settled(Reply::Threw(failure)),
    };
    let value = match callback.call(scope, &argv) {
        Ok(value) => value,
        Err(Throw::Value(exception)) => {
            return settle_exception(scope, exception, drain_microtasks)
        }
        // Rethrown; the host stops driving and no family sees it as a throw.
        Err(Throw::Terminated) => return Called::Terminated,
    };
    let Ok(promise) = v8::Local::<v8::Promise>::try_from(value) else {
        return settle_value(scope, value, drain_microtasks);
    };
    // The host observes the rejection; it is not an unhandled one.
    if let Some(noop) = v8::Function::new(
        scope,
        |_: &mut v8::PinScope, _: v8::FunctionCallbackArguments, _: v8::ReturnValue| {},
    ) {
        promise.catch(scope, noop);
    }
    // An `await` on something already settled resumes here, as it
    // would in the frozen driver's own microtask flush. A kick skips
    // the isolate drain and polls this promise instead (M-187).
    if checkpoint_terminated(scope, drain_microtasks) {
        return Called::Terminated;
    }
    Called::Pending(v8::Global::new(scope, promise))
}

/// The hook's arguments converted to V8 values, or the failure for the first
/// one that does not convert.
fn hook_arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &[Value],
) -> Result<Vec<v8::Local<'s, v8::Value>>, Thrown> {
    let mut argv = Vec::with_capacity(args.len());
    for arg in args {
        match value_v8::to_v8(scope, arg) {
            Ok(value) => argv.push(value),
            Err(e) => return Err(Thrown::new(format!("callback argument: {e}"))),
        }
    }
    Ok(argv)
}

/// A hook call that threw: the termination checkpoint, then the thrown reply.
fn settle_exception(
    scope: &mut v8::PinScope,
    exception: v8::Local<v8::Value>,
    drain_microtasks: bool,
) -> Called {
    if checkpoint_terminated(scope, drain_microtasks) {
        return Called::Terminated;
    }
    Called::Settled(Reply::Threw(thrown(scope, exception)))
}

/// A hook call that returned a plain value: the termination checkpoint, then
/// the settled reply.
fn settle_value(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
    drain_microtasks: bool,
) -> Called {
    if checkpoint_terminated(scope, drain_microtasks) {
        return Called::Terminated;
    }
    Called::Settled(settled_value(scope, value))
}

/// Optionally run the callback's microtasks, then report termination.
///
/// A tick step is the outermost JS, so it drains: an already-settled
/// `await` answers in this call (N1(a)), and a continuation's terminate
/// is visible. A kick is nested in the caller's turn; draining would run
/// unrelated queued microtasks before the caller continues (M-187). The
/// host still polls this callback's promise, so an already-fulfilled
/// return settles without touching the rest of the queue. Inside a kick a
/// continuation runs later, in the caller's microtasks, so its
/// termination is not seen here. At the outermost level V8 consumes it;
/// [`RuntimeJs`] reports that case from the host's halt flag.
fn checkpoint_terminated(scope: &mut v8::PinScope, drain_microtasks: bool) -> bool {
    if drain_microtasks {
        scope.perform_microtask_checkpoint();
    }
    scope.is_execution_terminating()
}

fn poll_promise(scope: &mut v8::PinScope, pending: &Pending) -> Option<Reply> {
    let promise = v8::Local::new(scope, pending);
    match promise.state() {
        v8::PromiseState::Pending => None,
        v8::PromiseState::Fulfilled => {
            let value = promise.result(scope);
            Some(settled_value(scope, value))
        }
        v8::PromiseState::Rejected => {
            let reason = promise.result(scope);
            Some(Reply::Threw(thrown(scope, reason)))
        }
    }
}

fn settled_value(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> Reply {
    match value_v8::from_v8::<Value>(scope, value) {
        Ok(value) => Reply::Value(value),
        Err(e) => Reply::Threw(Thrown::new(format!("callback result: {e}"))),
    }
}

/// The thrown value itself, with its message (`new Error('x')` → `x`,
/// else V8's text).
fn thrown(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> Thrown {
    let message = crate::runtime::v8_runtime::error_message(scope, value)
        .unwrap_or_else(|| crate::runtime::v8_runtime::exception_message(scope, value));
    Thrown::js(message, v8::Global::new(scope, value))
}
