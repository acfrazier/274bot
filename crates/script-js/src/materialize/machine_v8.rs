//! JavaScript marshalling for the step-machine host (`crate::machine`).
//!
//! `__rs2b0t_machine_start(family, args, hooks)` holds the family's declared
//! callbacks, begins the machine and returns its start envelope. The parked
//! wait polls `__rs2b0t_machine_take(handle)` (`undefined` while running).
//! A tick drains microtasks after each callback; a kick only polls its own
//! promise, leaving unrelated microtasks for the caller's checkpoint.
//!
//! Nothing here sends to the host: machine ops join the tick's InteractReq
//! batch in Rust.

use super::{callback_v8 as cb, chatbox_v8 as chatbox, lineage_v8 as lineage};
use crate::js_engine::{
    from_js, to_js, CallArgs, JsResult, PromiseState, RootFn, RootPromise, RootVal, Scope, Throw,
    Val,
};
use crate::machine::{self, Called, Hook, Outcome, Pending, Reply, Started, Take, Thrown};
use crate::runtime::v8_runtime::{error_message, exception_message, JsError, Runtime};
use cb::{Callback, HeldCallback};
use serde_json::Value;
use std::rc::Rc;

mod value_objects;
use value_objects::machine_value;

/// The host polls callback promises itself. Mark future rejections handled
/// before a checkpoint can report them as uncaught, without consulting a
/// script's replacement `promise.catch` or `promise.then`.
struct PromiseObserver(RootFn);

impl PromiseObserver {
    fn new(scope: &mut Scope<'_>) -> Option<Self> {
        let observe = scope
            .eval(
                "((then, ignore) => promise => then(promise, undefined, ignore))\
                 (Function.call.bind(Promise.prototype.then), () => {})",
            )
            .ok()?
            .as_fn()?;
        Some(Self(RootFn::new(scope, observe)))
    }
}

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    let observer = runtime
        .with_scope(PromiseObserver::new)
        .ok_or("machine promise observer")?;
    if !runtime.set_slot(Rc::new(observer)) {
        return Err("machine promise observer already installed".into());
    }
    cb::install(runtime, "__rs2b0t_machine_start", start_callback)?;
    #[cfg(feature = "test-hooks")]
    cb::install(runtime, "__rs2b0t_test_machine_host", test_host_callback)?;
    cb::install(runtime, "__rs2b0t_machine_take", take_callback)
}

/// Test seam: the machine host as JSON text, for the seat page tests.
#[cfg(feature = "test-hooks")]
fn test_host_callback<'js>(
    scope: &mut Scope<'js>,
    _args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    scope.string(&machine::test_host_report().to_string())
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
        lineage::call_global::<()>(runtime, "__rs2b0t_settle_machines", ())?;
    }
    Ok(())
}

/// Settle only awaits whose seat terminal was published after the last
/// accepted seat answer dispatch. The shim re-parks all other waits.
pub(crate) fn settle_waits_seat(
    runtime: &mut Runtime,
    release_floor: u64,
    claimed: &dyn Fn() -> bool,
) -> Result<(), JsError> {
    let released = machine::settled_above(release_floor);
    let handles = released.as_slice();
    if !handles.is_empty() && !claimed() {
        lineage::call_global::<()>(runtime, "__rs2b0t_settle_machines", (handles,))?;
    }
    Ok(())
}

fn start_callback<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    lineage::assert_guarded(scope);
    let parent = match lineage::resolve_lineage(scope) {
        lineage::Lineage::Root => None,
        lineage::Lineage::Token(handle) => Some(handle),
        lineage::Lineage::Foreign => {
            let reason = scope.string("lineage carrier is not installed")?;
            return envelope(scope, "refused", "reason", reason);
        }
    };
    let family = cb::to_string(scope, &args.get(scope, 0))?;
    let hooks = hold_hooks(scope, &family, args.get(scope, 2))?;
    let at = js_queue_len(scope);
    let started = match from_js::<Value>(scope, args.get(scope, 1)) {
        Ok(value) => machine::start_with_parent(&family, value, hooks, at, parent),
        Err(e) => Started::Refused(format!("{family} arguments: {e}")),
    };
    if let Started::Running(handle) = &started {
        if machine::kick_on_start(&family) {
            machine::kick(*handle, &mut ScopeJs { scope });
        }
    }
    match started {
        Started::Running(handle) => envelope(scope, "running", "handle", scope.num(handle as f64)),
        Started::Settled(outcome) => outcome_envelope(scope, outcome),
        Started::Refused(reason) => envelope(scope, "refused", "reason", scope.string(&reason)?),
    }
}

/// Read each declared hook once and preserve `hooks` as its receiver. A
/// family without callbacks never reads `hooks`.
fn hold_hooks<'js>(scope: &Scope<'js>, family: &str, hooks: Val<'js>) -> JsResult<'js, Vec<Hook>> {
    let names = machine::callbacks_of(family).unwrap_or_default();
    let mut held = Vec::with_capacity(names.len());
    for &name in names {
        let func = cb::get(scope, &hooks, name)?;
        held.push(Hook {
            present: !func.is_null_or_undefined(),
            callback: Callback::method(func, hooks.clone(), name).hold(scope),
        });
    }
    Ok(held)
}

fn take_callback<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    lineage::assert_guarded(scope);
    let handle = cb::number(scope, &args.get(scope, 0))? as machine::Handle;
    match machine::take(handle) {
        Take::Settled(outcome) => outcome_envelope(scope, outcome),
        Take::Pending => Ok(scope.undefined()),
    }
}

fn outcome_envelope<'js>(scope: &Scope<'js>, outcome: Outcome) -> JsResult<'js, Val<'js>> {
    match outcome {
        Outcome::Done(value) => envelope(scope, "done", "value", machine_value(scope, &value, 0)?),
        Outcome::Refused(reason) => envelope(scope, "refused", "reason", scope.string(&reason)?),
        Outcome::Failed(thrown) => {
            let error = match thrown.value() {
                Some(value) => value.open(scope),
                None if thrown.is_not_implemented() => {
                    cb::not_implemented_error(scope, thrown.message())
                }
                None => scope.new_error(thrown.message()),
            };
            envelope(scope, "failed", "error", error)
        }
        Outcome::Aborted(why) => envelope(scope, "aborted", "reason", scope.string(why.as_str())?),
    }
}

/// `{ kind, [field]: value }`.
fn envelope<'js>(
    scope: &Scope<'js>,
    kind: &str,
    field: &str,
    value: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    cb::object(scope, &[("kind", scope.string(kind)?), (field, value)])
}

/// Length of `__rs2b0t_host.interact`: where machine ops sit in the tick
/// batch relative to the rows JS queued.
fn js_queue_len(scope: &Scope<'_>) -> usize {
    scope
        .global()
        .get(scope, "__rs2b0t_host")
        .and_then(|host| cb::get(scope, &host, "interact"))
        .and_then(|rows| cb::get(scope, &rows, "length"))
        .ok()
        .and_then(|length| length.as_f64())
        .filter(|length| (0.0..=u32::MAX as f64).contains(length) && length.fract() == 0.0)
        .map_or(0, |length| length as usize)
}

/// Drive a just-started row from the start callback's own scope.
struct ScopeJs<'a, 'js> {
    scope: &'a mut Scope<'js>,
}

impl machine::Js for ScopeJs<'_, '_> {
    fn queue_len(&mut self) -> usize {
        js_queue_len(self.scope)
    }

    fn call(&mut self, _hook: Option<&HeldCallback>, _args: &[Value]) -> Called {
        Called::Terminated
    }

    fn call_for(
        &mut self,
        handle: machine::Handle,
        hook: Option<&HeldCallback>,
        args: &[Value],
    ) -> Called {
        call_hook(self.scope, handle, hook, args, false)
    }

    fn poll(&mut self, pending: &Pending) -> Option<Reply> {
        poll_promise(self.scope, pending)
    }

    /// The kick is still nested in the script call. Join's claim is checked
    /// when that call returns; termination inside a hook ends the kick itself.
    fn claimed(&mut self) -> bool {
        false
    }

    fn game_messages_mark(&mut self) -> f64 {
        chatbox::native_mark(self.scope)
    }
}

/// The isolate runtime as the machine host's script side.
struct RuntimeJs<'r> {
    runtime: &'r mut Runtime,
    claimed: &'r dyn Fn() -> bool,
}

impl machine::Js for RuntimeJs<'_> {
    fn queue_len(&mut self) -> usize {
        self.runtime.with_scope(|scope| js_queue_len(scope))
    }

    fn call(&mut self, _hook: Option<&HeldCallback>, _args: &[Value]) -> Called {
        Called::Terminated
    }

    fn call_for(
        &mut self,
        handle: machine::Handle,
        hook: Option<&HeldCallback>,
        args: &[Value],
    ) -> Called {
        let called = self
            .runtime
            .with_scope(|scope| call_hook(scope, handle, hook, args, true));
        match called {
            Called::Settled(_) | Called::Pending(_) if self.claimed() => Called::Terminated,
            called => called,
        }
    }

    fn poll(&mut self, pending: &Pending) -> Option<Reply> {
        self.runtime
            .with_scope(|scope| poll_promise(scope, pending))
    }

    fn claimed(&mut self) -> bool {
        (self.claimed)() || self.runtime.heap_exhausted()
    }

    fn game_messages_mark(&mut self) -> f64 {
        self.runtime.with_scope(|scope| chatbox::native_mark(scope))
    }
}

fn call_hook(
    scope: &mut Scope<'_>,
    handle: machine::Handle,
    hook: Option<&HeldCallback>,
    args: &[Value],
    drain_microtasks: bool,
) -> Called {
    if scope.is_heap_exhausted() || scope.is_interrupted() {
        return Called::Terminated;
    }
    let Some(hook) = hook else {
        return Called::Settled(Reply::Threw(Thrown::new("undeclared machine callback")));
    };
    match lineage::enter_hook(scope, handle, |scope| {
        call_hook_inner(scope, hook, args, drain_microtasks)
    }) {
        Ok(called) => called,
        Err(Throw::Value(exception)) => Called::Settled(Reply::Threw(thrown(scope, exception))),
        Err(Throw::Terminated) => Called::Terminated,
    }
}

fn call_hook_inner(
    scope: &mut Scope<'_>,
    hook: &HeldCallback,
    args: &[Value],
    drain_microtasks: bool,
) -> Called {
    let callback = hook.open(scope);
    let mut argv = Vec::with_capacity(args.len());
    for arg in args {
        match to_js(scope, arg) {
            Ok(value) => argv.push(value),
            Err(e) => {
                return Called::Settled(Reply::Threw(Thrown::new(format!(
                    "callback argument: {e}"
                ))))
            }
        }
    }
    let result = callback.call(scope, &argv);
    let promise = match &result {
        Ok(value) => value.as_promise(),
        Err(Throw::Value(_)) => None,
        Err(Throw::Terminated) => return Called::Terminated,
    };
    if let Some(promise) = &promise {
        match promise.state() {
            PromiseState::Pending => {
                let Some(observer) = scope
                    .slot::<PromiseObserver>()
                    .and_then(|f| f.0.open(scope))
                else {
                    return Called::Terminated;
                };
                match observer.call(scope, scope.undefined(), &[promise.clone().into_val()]) {
                    Ok(_) => (),
                    Err(Throw::Terminated) => return Called::Terminated,
                    Err(Throw::Value(error)) => {
                        return Called::Settled(Reply::Threw(thrown(scope, error)))
                    }
                }
            }
            PromiseState::Rejected => scope.withdraw_rejection(promise),
            PromiseState::Fulfilled => (),
        }
    }
    // A tick drains even on a synchronous throw. A nested kick must not run
    // unrelated queued jobs before the script that started it continues.
    if drain_microtasks {
        crate::runtime::v8_runtime::microtask_checkpoint(scope);
    }
    if scope.is_interrupted() || scope.is_heap_exhausted() {
        return Called::Terminated;
    }
    if let Some(promise) = promise {
        return Called::Pending(RootPromise::new(scope, promise));
    }
    match result {
        Ok(value) => Called::Settled(settled_value(scope, value)),
        Err(Throw::Value(exception)) => Called::Settled(Reply::Threw(thrown(scope, exception))),
        Err(Throw::Terminated) => Called::Terminated,
    }
}

fn poll_promise(scope: &Scope<'_>, pending: &Pending) -> Option<Reply> {
    let Some(promise) = pending.open(scope) else {
        return Some(Reply::Threw(Thrown::new("held machine promise lost")));
    };
    match promise.result(scope)? {
        Ok(value) => Some(settled_value(scope, value)),
        Err(reason) => Some(Reply::Threw(thrown(scope, reason))),
    }
}

fn settled_value<'js>(scope: &Scope<'js>, value: Val<'js>) -> Reply {
    match from_js::<Value>(scope, value) {
        Ok(value) => Reply::Value(value),
        Err(e) => Reply::Threw(Thrown::new(format!("callback result: {e}"))),
    }
}

/// Keep the thrown value itself, not just the host-facing message.
fn thrown<'js>(scope: &Scope<'js>, value: Val<'js>) -> Thrown {
    let message = error_message(scope, &value).unwrap_or_else(|| exception_message(scope, &value));
    Thrown::js(message, RootVal::new(scope, value))
}
