//! The isolate's JavaScript engine: one owned V8 isolate and its one context.
//!
//! [`Runtime`] is how the isolate thread enters JavaScript from outside a
//! native callback: evaluate a script ([`Runtime::eval`]), call a global
//! function ([`Runtime::call_global`]), run the queued microtasks
//! ([`Runtime::checkpoint`]) and load the card's modules
//! ([`Runtime::load_modules`], `module_loader.rs`). Native callbacks reach
//! per-isolate state through isolate slots, as the materializers do.
//!
//! # Scheduling
//!
//! There is no event loop. The microtask policy is V8's automatic one: the
//! queue runs when the outermost call into JavaScript returns, so a
//! continuation an entry made ready has run when the entry returns.
//! [`Runtime::checkpoint`] runs the queue once more on request and reports
//! what the queue left behind. It first runs the work V8 itself queued for
//! the isolate's thread (collection steps, finalization callbacks), which
//! otherwise waits forever: nothing else asks the platform for it. Time never
//! advances a script: timers are refused (`host_globals.rs`) and every wait
//! settles from a Rust completion on a later tick.
//!
//! # Failures
//!
//! - A thrown exception is a [`JsError::Exception`] carrying its rendered
//!   text (the stack when it has frames, otherwise `Uncaught <name>:
//!   <message>` and the source position).
//! - A promise rejected with no handler when a checkpoint ends is reported
//!   once, by that checkpoint, as `Uncaught (in promise) ...`. Only the first
//!   of a checkpoint is reported; a handler added before the checkpoint
//!   withdraws the report. Every candidate is kept until then, so none is
//!   lost behind earlier ones that gained a handler.
//! - `TerminateExecution` unwinds the entry it interrupts and is
//!   [`JsError::Terminated`]. The request is consumed by that unwind; the
//!   teardown protocol (`isolate/teardown.rs`) cancels a request no entry
//!   consumed.
//! - Reaching the heap limit terminates the running entry and latches the
//!   runtime: every later entry is refused with [`JsError::HeapExhausted`]
//!   without running JavaScript, so the heap budget is a bound, not a hint.
//!   Code that enters JavaScript from a scope asks [`heap_exhausted`] first.
//!   The isolate thread retires a latched runtime (`isolate/thread.rs`).
//!
//! # Ownership
//!
//! Only [`v8::IsolateHandle`] leaves the isolate thread. Every `v8::Global`
//! lives in this struct or in an isolate slot, and both are dropped before
//! the isolate is disposed.

use crate::materialize::value_v8;
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::Poll;

/// Open a handle scope in the runtime's context and bind `&mut` of it to
/// `$scope`, as `v8::scope!` does. It coerces to `&mut v8::PinScope`. The
/// runtime stays mutably borrowed while the scope lives.
macro_rules! scope {
    ($scope:ident, $runtime:expr) => {
        let (isolate, context) =
            $crate::runtime::v8_runtime::Runtime::isolate_and_context($runtime);
        v8::scope!(let handle_scope, isolate);
        let context = v8::Local::new(handle_scope, context);
        let $scope = &mut v8::ContextScope::new(handle_scope, context);
    };
}
pub(crate) use scope;

/// Why an entry into JavaScript failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum JsError {
    /// A thrown exception or an unhandled rejection, rendered.
    #[error("{0}")]
    Exception(String),
    /// `TerminateExecution` unwound the entry.
    #[error("Uncaught Error: execution terminated")]
    Terminated,
    /// The isolate reached its heap limit, now or in an earlier entry.
    #[error("Heap exhausted")]
    HeapExhausted,
    /// The global the host calls is missing.
    #[error("{0} could not be found in global, or module exports")]
    NotFound(String),
    #[error("{0} is not a function")]
    NotCallable(String),
    /// An argument or result does not have the shape its Rust type reads.
    #[error("value could not be deserialized: {0}")]
    Convert(String),
    /// The entry returned a promise that nothing in this entry can settle.
    #[error("Module timed out: {0}")]
    Pending(&'static str),
    /// The host's side of the entry failed, not the script: a module that
    /// cannot be loaded, a dispatch that could not run.
    #[error("{0}")]
    Host(String),
}

impl From<value_v8::Error> for JsError {
    fn from(error: value_v8::Error) -> Self {
        Self::Convert(error.to_string())
    }
}

/// Arguments of a host call into a global function, built without an
/// intermediate array.
pub(crate) trait CallArgs {
    fn with<'s, R>(
        &self,
        scope: &v8::PinScope<'s, '_>,
        call: impl FnOnce(&[v8::Local<'s, v8::Value>]) -> R,
    ) -> Result<R, value_v8::Error>;
}

impl CallArgs for () {
    fn with<'s, R>(
        &self,
        _scope: &v8::PinScope<'s, '_>,
        call: impl FnOnce(&[v8::Local<'s, v8::Value>]) -> R,
    ) -> Result<R, value_v8::Error> {
        Ok(call(&[]))
    }
}

macro_rules! call_args {
    ($(($($name:ident: $index:tt),+))+) => {$(
        impl<$($name: Serialize),+> CallArgs for ($($name,)+) {
            fn with<'s, R>(
                &self,
                scope: &v8::PinScope<'s, '_>,
                call: impl FnOnce(&[v8::Local<'s, v8::Value>]) -> R,
            ) -> Result<R, value_v8::Error> {
                let args = [$(value_v8::to_v8(scope, &self.$index)?),+];
                Ok(call(&args))
            }
        }
    )+};
}

call_args! {
    (A: 0)
    (A: 0, B: 1)
    (A: 0, B: 1, C: 2)
}

/// Shared with V8's near-heap-limit callback.
struct HeapGuard {
    terminate: v8::IsolateHandle,
    exhausted: AtomicBool,
}

/// The heap latch of a runtime, for a holder that cannot borrow the runtime
/// (a scope borrows it, or a closure runs while it is lent). Also the
/// isolate slot [`heap_exhausted`] reads.
pub(super) struct HeapLatch(Arc<HeapGuard>);

impl HeapLatch {
    /// Whether the runtime reached its heap limit.
    pub(super) fn exhausted(&self) -> bool {
        self.0.exhausted.load(Ordering::Acquire)
    }
}

/// Whether `isolate` reached its heap limit. It then runs no JavaScript
/// again: an entry that holds only a scope asks here before it calls.
pub(crate) fn heap_exhausted(isolate: &v8::Isolate) -> bool {
    isolate
        .get_slot::<HeapLatch>()
        .is_some_and(HeapLatch::exhausted)
}

/// Terminate the running entry and latch the runtime. The limit is raised
/// for the unwind only: V8 aborts the process if the termination itself
/// cannot allocate.
extern "C" fn near_heap_limit(data: *mut c_void, current: usize, _initial: usize) -> usize {
    // SAFETY: `data` points into the `Arc<HeapGuard>` allocation that
    // `Runtime::heap` owns, which never moves. V8 holds the pointer only
    // while this callback is registered: `Runtime::new` registers it on the
    // assembled `Runtime`, and `Runtime::drop` removes it before any field
    // is released, on an unwind out of `new` as well. So `Runtime::heap`
    // keeps the guard alive for every call. `HeapGuard` is `Sync`, so the
    // shared borrow is sound on any thread V8 reports from.
    let guard = unsafe { &*data.cast::<HeapGuard>() };
    guard.exhausted.store(true, Ordering::Release);
    guard.terminate.terminate_execution();
    current.saturating_mul(5)
}

/// What one turn left for the next checkpoint to report.
#[derive(Default)]
pub(super) struct Uncaught {
    /// Promises rejected with no handler, oldest first, with their reasons.
    /// None is dropped before the checkpoint: the one left out could be the
    /// only one still unhandled. Each entry keeps its promise alive in the
    /// heap, so the heap limit bounds the table.
    rejections: RefCell<Vec<(v8::Global<v8::Promise>, v8::Global<v8::Value>)>>,
    /// The first error a `queueMicrotask` callback threw.
    error: RefCell<Option<v8::Global<v8::Value>>>,
}

impl Uncaught {
    /// A `queueMicrotask` callback threw `error`.
    pub(super) fn report(&self, scope: &v8::PinScope, error: v8::Local<v8::Value>) {
        let mut slot = self.error.borrow_mut();
        if slot.is_none() {
            *slot = Some(v8::Global::new(scope, error));
        }
    }

    /// The host observes `promise` itself: its rejection is not unhandled.
    fn withdraw(&self, promise: v8::Local<v8::Promise>) {
        self.rejections
            .borrow_mut()
            .retain(|(pending, _)| *pending != promise);
    }

    fn clear(&self) {
        self.rejections.borrow_mut().clear();
        self.error.borrow_mut().take();
    }
}

extern "C" fn promise_rejected(message: v8::PromiseRejectMessage) {
    // SAFETY: V8 calls this on the isolate's own thread while that thread is
    // inside the isolate, and the message's handles are rooted by the caller
    // for the whole call. The scope does not outlive the call.
    v8::callback_scope!(unsafe scope, &message);
    let Some(uncaught) = scope.get_slot::<Rc<Uncaught>>().cloned() else {
        return;
    };
    let promise = message.get_promise();
    match message.get_event() {
        v8::PromiseRejectEvent::PromiseRejectWithNoHandler => {
            let reason = message
                .get_value()
                .unwrap_or_else(|| v8::undefined(scope).into());
            uncaught.rejections.borrow_mut().push((
                v8::Global::new(scope, promise),
                v8::Global::new(scope, reason),
            ));
        }
        v8::PromiseRejectEvent::PromiseHandlerAddedAfterReject => uncaught.withdraw(promise),
        v8::PromiseRejectEvent::PromiseRejectAfterResolved
        | v8::PromiseRejectEvent::PromiseResolveAfterResolved => {}
    }
}

/// One V8 isolate with its context.
pub(crate) struct Runtime {
    // Field order is drop order: every handle goes before the isolate, and
    // the heap guard after it. V8 holds a raw pointer to the guard from
    // `new` until `Drop` removes the heap callback.
    context: v8::Global<v8::Context>,
    uncaught: Rc<Uncaught>,
    pub(super) loader: Rc<super::module_loader::Loader>,
    isolate: v8::OwnedIsolate,
    heap: Arc<HeapGuard>,
    /// The process platform, which queues V8's own tasks for this isolate.
    platform: v8::SharedRef<v8::Platform>,
}

impl Runtime {
    /// Create the isolate and its context with the host globals installed.
    /// `heap_limit` caps the V8 heap in bytes; `None` keeps V8's own cap.
    /// Reaching the cap latches the runtime.
    pub(crate) fn new(heap_limit: Option<usize>) -> Result<Self, String> {
        let mut params = v8::CreateParams::default();
        if let Some(limit) = heap_limit {
            params = params.heap_limits(0, limit);
        }
        let mut isolate = v8::Isolate::new(params);
        isolate.set_microtasks_policy(v8::MicrotasksPolicy::Auto);
        isolate.set_capture_stack_trace_for_uncaught_exceptions(true, 10);
        isolate.set_promise_reject_callback(promise_rejected);
        isolate.set_host_import_module_dynamically_callback(super::module_loader::dynamic_import);
        isolate.set_host_initialize_import_meta_object_callback(
            super::module_loader::initialize_import_meta,
        );
        let heap = Arc::new(HeapGuard {
            terminate: isolate.thread_safe_handle(),
            exhausted: AtomicBool::new(false),
        });
        let uncaught = Rc::new(Uncaught::default());
        let loader = Rc::new(super::module_loader::Loader::default());
        isolate.set_slot(Rc::clone(&uncaught));
        isolate.set_slot(Rc::clone(&loader));
        isolate.set_slot(HeapLatch(Arc::clone(&heap)));
        let context = {
            v8::scope!(let scope, &mut isolate);
            let context = v8::Context::new(scope, v8::ContextOptions::default());
            v8::Global::new(scope, context)
        };
        let mut runtime = Self {
            context,
            uncaught,
            loader,
            isolate,
            heap,
            platform: v8::V8::get_current_platform(),
        };
        // V8 gets the guard pointer only now, from the assembled value: every
        // exit from here on, an unwind included, drops `runtime` as a whole,
        // and its `Drop` removes the callback before any field is released.
        runtime.isolate.add_near_heap_limit_callback(
            near_heap_limit,
            Arc::as_ptr(&runtime.heap).cast_mut().cast(),
        );
        super::host_globals::install(&mut runtime)?;
        Ok(runtime)
    }

    pub(crate) fn isolate(&mut self) -> &mut v8::Isolate {
        &mut self.isolate
    }

    /// The parts a handle scope in the runtime's context borrows ([`scope!`]).
    pub(crate) fn isolate_and_context(
        &mut self,
    ) -> (&mut v8::OwnedIsolate, &v8::Global<v8::Context>) {
        (&mut self.isolate, &self.context)
    }

    /// Whether the heap limit was reached. The runtime then refuses every
    /// entry, and its owner retires it.
    pub(crate) fn heap_exhausted(&self) -> bool {
        self.heap.exhausted.load(Ordering::Acquire)
    }

    /// Refuse an entry once the heap limit was reached.
    pub(super) fn admit(&self) -> Result<(), JsError> {
        if self.heap_exhausted() {
            Err(JsError::HeapExhausted)
        } else {
            Ok(())
        }
    }

    /// Why an entry whose V8 call returned nothing failed.
    pub(super) fn failure_in(
        heap: &HeapLatch,
        scope: &mut v8::PinScope,
        terminated: bool,
        exception: Option<v8::Local<v8::Value>>,
    ) -> JsError {
        failure(&heap.0, scope, terminated, exception)
    }

    /// The heap latch, for an entry that holds a scope on the runtime.
    pub(super) fn heap_latch(&self) -> HeapLatch {
        HeapLatch(Arc::clone(&self.heap))
    }

    /// What the turn leaves for a checkpoint, for an entry that holds a
    /// scope on the runtime.
    pub(super) fn uncaught(&self) -> Rc<Uncaught> {
        Rc::clone(&self.uncaught)
    }

    /// Evaluate `source` as a classic script in the global scope and read
    /// its completion value. A promise is read through: its fulfilment value
    /// is the result and its rejection the error. A promise still pending
    /// after the microtask queue ran cannot settle inside this call.
    pub(crate) fn eval<T: DeserializeOwned>(&mut self, source: &str) -> Result<T, JsError> {
        self.admit()?;
        let heap = Arc::clone(&self.heap);
        let uncaught = Rc::clone(&self.uncaught);
        scope!(scope, self);
        v8::tc_scope!(let tc, scope);
        let Some(code) = v8::String::new(tc, source) else {
            return Err(JsError::Host("script exceeds the V8 string limit".into()));
        };
        let name = v8::String::empty(tc).into();
        let origin = script_origin(tc, name, false);
        let value = v8::Script::compile(tc, code, Some(&origin)).and_then(|script| script.run(tc));
        let Some(value) = value else {
            let (terminated, exception) = (tc.has_terminated(), tc.exception());
            return Err(failure(&heap, tc, terminated, exception));
        };
        let promise = v8::Local::<v8::Promise>::try_from(value).ok();
        if let Some(promise) = promise {
            promise.mark_as_handled();
            uncaught.withdraw(promise);
        }
        tc.perform_microtask_checkpoint();
        if tc.has_terminated() {
            return Err(failure(&heap, tc, true, None));
        }
        if let Some(error) = take_uncaught(&uncaught, tc) {
            return Err(error);
        }
        let value = match promise {
            None => value,
            Some(promise) => match promise.state() {
                v8::PromiseState::Fulfilled => promise.result(tc),
                v8::PromiseState::Rejected => {
                    let reason = promise.result(tc);
                    return Err(JsError::Exception(render_exception(tc, reason, false)));
                }
                v8::PromiseState::Pending => {
                    return Err(JsError::Pending("the evaluated promise is still pending"))
                }
            },
        };
        Ok(value_v8::from_v8(tc, value)?)
    }

    /// Call the global function `name` and read its return value as `T`.
    /// The microtask queue runs as the call returns; unhandled rejections
    /// wait for the next [`Runtime::checkpoint`].
    pub(crate) fn call_global<T: DeserializeOwned>(
        &mut self,
        name: &str,
        args: impl CallArgs,
    ) -> Result<T, JsError> {
        self.call_with(name, args, |scope, value| {
            Ok(value_v8::from_v8(scope, value)?)
        })
    }

    /// Call the global function `name`, which answers with a promise, and
    /// keep that promise for [`HeldPromise::poll`].
    pub(crate) fn call_global_promise(
        &mut self,
        name: &str,
        args: impl CallArgs,
    ) -> Result<HeldPromise, JsError> {
        self.call_with(name, args, |scope, value| {
            let promise = v8::Local::<v8::Promise>::try_from(value).map_err(|_| {
                JsError::Convert(format!(
                    "Expected a promise, found `{}`",
                    value.to_rust_string_lossy(scope)
                ))
            })?;
            Ok(HeldPromise(v8::Global::new(scope, promise)))
        })
    }

    fn call_with<R>(
        &mut self,
        name: &str,
        args: impl CallArgs,
        read: impl for<'s> FnOnce(&v8::PinScope<'s, '_>, v8::Local<'s, v8::Value>) -> Result<R, JsError>,
    ) -> Result<R, JsError> {
        self.admit()?;
        let heap = Arc::clone(&self.heap);
        scope!(scope, self);
        let global = scope.get_current_context().global(scope);
        let Some(key) = v8::String::new(scope, name) else {
            return Err(JsError::NotFound(name.to_string()));
        };
        let function = match global.get(scope, key.into()) {
            Some(function) if !function.is_undefined() => function,
            _ => return Err(JsError::NotFound(name.to_string())),
        };
        let Ok(function) = v8::Local::<v8::Function>::try_from(function) else {
            return Err(JsError::NotCallable(name.to_string()));
        };
        v8::tc_scope!(let tc, scope);
        let receiver = v8::undefined(tc).into();
        let result = args.with(tc, |args| function.call(tc, receiver, args))?;
        match result {
            Some(value) => read(tc, value),
            None if heap.exhausted.load(Ordering::Acquire) => Err(JsError::HeapExhausted),
            None if tc.has_terminated() => Err(JsError::Terminated),
            None => Err(JsError::Exception(match tc.message() {
                Some(message) => located_message(tc, message),
                None => "Unknown error during function execution".into(),
            })),
        }
    }

    /// Run V8's queued tasks for this isolate and the microtask queue, then
    /// report what the turn left uncaught: the first unhandled rejection, or
    /// the first error a `queueMicrotask` callback threw.
    pub(crate) fn checkpoint(&mut self) -> Result<(), JsError> {
        self.admit()?;
        let heap = Arc::clone(&self.heap);
        let uncaught = Rc::clone(&self.uncaught);
        let platform = self.platform.clone();
        scope!(scope, self);
        // A queued task can reach the heap limit: none runs after that.
        while v8::Platform::pump_message_loop(&platform, scope, false) {
            if heap.exhausted.load(Ordering::Acquire) {
                return Err(JsError::HeapExhausted);
            }
        }
        v8::tc_scope!(let tc, scope);
        tc.perform_microtask_checkpoint();
        if tc.has_terminated() || heap.exhausted.load(Ordering::Acquire) {
            return Err(failure(&heap, tc, true, None));
        }
        match take_uncaught(&uncaught, tc) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // V8 must not keep its pointer to the heap guard past this value.
        self.isolate
            .remove_near_heap_limit_callback(near_heap_limit, 0);
        // The slots hold these too; release what they retain before the
        // fields (and then the isolate) go.
        self.uncaught.clear();
        self.loader.clear();
    }
}

/// A promise a host call returned, held by the isolate thread across ticks.
/// Dropped before its isolate.
pub(crate) struct HeldPromise(v8::Global<v8::Promise>);

impl HeldPromise {
    /// The promise's state now: its fulfilment value read as `T`, or its
    /// rejection rendered as the error. A runtime at its heap limit is not
    /// entered: the read would run script (a rejection's getters).
    pub(crate) fn poll<T: DeserializeOwned>(
        &self,
        runtime: &mut Runtime,
    ) -> Poll<Result<T, JsError>> {
        if let Err(e) = runtime.admit() {
            return Poll::Ready(Err(e));
        }
        scope!(scope, runtime);
        let promise = v8::Local::new(scope, &self.0);
        match promise.state() {
            v8::PromiseState::Pending => Poll::Pending,
            v8::PromiseState::Fulfilled => {
                let value = promise.result(scope);
                Poll::Ready(value_v8::from_v8(scope, value).map_err(JsError::from))
            }
            v8::PromiseState::Rejected => {
                let reason = promise.result(scope);
                Poll::Ready(Err(JsError::Exception(render_exception(
                    scope, reason, false,
                ))))
            }
        }
    }
}

/// Report what the turn left uncaught, clearing it.
pub(super) fn take_uncaught(uncaught: &Uncaught, scope: &mut v8::PinScope) -> Option<JsError> {
    let error = uncaught.error.borrow_mut().take();
    let rejections = std::mem::take(&mut *uncaught.rejections.borrow_mut());
    if let Some(error) = error {
        let error = v8::Local::new(scope, error);
        return Some(JsError::Exception(render_exception(scope, error, false)));
    }
    let (_, reason) = rejections.into_iter().next()?;
    let reason = v8::Local::new(scope, reason);
    Some(JsError::Exception(render_exception(scope, reason, true)))
}

fn failure(
    heap: &HeapGuard,
    scope: &mut v8::PinScope,
    terminated: bool,
    exception: Option<v8::Local<v8::Value>>,
) -> JsError {
    if heap.exhausted.load(Ordering::Acquire) {
        return JsError::HeapExhausted;
    }
    if terminated {
        return JsError::Terminated;
    }
    match exception {
        Some(exception) => JsError::Exception(render_exception(scope, exception, false)),
        None => JsError::Exception("Uncaught".into()),
    }
}

/// The origin of a script or module named `name` (its URL).
pub(super) fn script_origin<'s>(
    scope: &v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Value>,
    is_module: bool,
) -> v8::ScriptOrigin<'s> {
    v8::ScriptOrigin::new(
        scope, name, 0, 0, false, -1, None, false, false, is_module, None,
    )
}

/// `<script>:<line>: <message>` for an exception a host call did not catch.
fn located_message(scope: &v8::PinScope, message: v8::Local<v8::Message>) -> String {
    let text = message.get(scope).to_rust_string_lossy(scope);
    match message.get_script_resource_name(scope) {
        Some(name) => {
            let name = name.to_rust_string_lossy(scope);
            let line = message.get_line_number(scope).unwrap_or_default();
            format!("{name}:{line}: {text}")
        }
        None => text,
    }
}

/// Whether `value` has `Error.prototype` on its prototype chain (the
/// `instanceof Error` test, without running script code).
fn is_error(scope: &v8::PinScope, value: v8::Local<v8::Value>) -> bool {
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        return false;
    };
    let empty = v8::String::empty(scope);
    let Some(error_prototype) = v8::Exception::error(scope, empty)
        .to_object(scope)
        .and_then(|error| error.get_prototype(scope))
    else {
        return false;
    };
    let mut prototype = object.get_prototype(scope);
    // A proxy in the chain may answer forever; an error's chain is short.
    for _ in 0..64 {
        let Some(current) = prototype else {
            return false;
        };
        if current.strict_equals(error_prototype) {
            return true;
        }
        let Ok(current) = v8::Local::<v8::Object>::try_from(current) else {
            return false;
        };
        prototype = current.get_prototype(scope);
    }
    false
}

/// The own or inherited string property `key`, read without a getter
/// running twice. `None` when it is absent or not a string.
fn string_property(
    scope: &v8::PinScope,
    object: v8::Local<v8::Object>,
    key: &str,
) -> Option<Option<String>> {
    let key = v8::String::new(scope, key)?;
    let value = object.get(scope, key.into())?;
    if value.is_undefined() {
        Some(None)
    } else if value.is_string() {
        Some(Some(value.to_rust_string_lossy(scope)))
    } else {
        None
    }
}

/// `error.message` when `exception` is an `Error` with string `name` and
/// `message` properties.
pub(crate) fn error_message(
    scope: &mut v8::PinScope,
    exception: v8::Local<v8::Value>,
) -> Option<String> {
    // The reads below may run a getter; what it throws is not this error.
    v8::tc_scope!(let scope, scope);
    if !is_error(scope, exception) {
        return None;
    }
    let object = v8::Local::<v8::Object>::try_from(exception).ok()?;
    string_property(scope, object, "name")?;
    string_property(scope, object, "message")?
}

/// V8's own one-line text of `exception` (`Uncaught <value>`).
pub(crate) fn exception_message(scope: &v8::PinScope, exception: v8::Local<v8::Value>) -> String {
    let message = v8::Exception::create_message(scope, exception);
    message.get(scope).to_rust_string_lossy(scope)
}

/// Render a thrown value for a log line.
///
/// An `Error` with stack frames is its stack. Any other `Error` is
/// `Uncaught <name>: <message>` followed by the source position when V8
/// knows one (a syntax error). Any other value is V8's `Uncaught <value>`.
/// `in_promise` marks an unhandled rejection.
pub(crate) fn render_exception(
    scope: &mut v8::PinScope,
    exception: v8::Local<v8::Value>,
    in_promise: bool,
) -> String {
    // The reads below may run a getter; what it throws is not this error.
    v8::tc_scope!(let tc, scope);
    render_exception_caught(tc, exception, in_promise)
}

fn render_exception_caught(
    scope: &v8::PinScope,
    exception: v8::Local<v8::Value>,
    in_promise: bool,
) -> String {
    let prefix = if in_promise {
        "Uncaught (in promise)"
    } else {
        "Uncaught"
    };
    let message = v8::Exception::create_message(scope, exception);
    let object = v8::Local::<v8::Object>::try_from(exception)
        .ok()
        .filter(|_| is_error(scope, exception));
    let Some(object) = object else {
        let text = message.get(scope).to_rust_string_lossy(scope);
        return match text.strip_prefix("Uncaught ") {
            Some(rest) => format!("{prefix} {rest}"),
            None => text,
        };
    };
    // A name or message that is present but not a string hides both, as a
    // typed read of `{ name, message }` does.
    let (name, text) = match (
        string_property(scope, object, "name"),
        string_property(scope, object, "message"),
    ) {
        (Some(name), Some(text)) => (name, text),
        _ => (None, None),
    };
    let stack = string_property(scope, object, "stack").flatten();
    if let Some(stack) = stack.filter(|stack| stack.lines().nth(1).is_some()) {
        return stack;
    }
    let name = name.unwrap_or_else(|| "Error".into());
    let text = text.unwrap_or_default();
    let mut rendered = match (name.is_empty(), text.is_empty()) {
        (false, false) => format!("{prefix} {name}: {text}"),
        (false, true) => format!("{prefix} {name}"),
        (true, false) => format!("{prefix} {text}"),
        (true, true) => prefix.to_string(),
    };
    if let Some(resource) = message
        .get_script_resource_name(scope)
        .filter(|resource| resource.is_string())
    {
        let resource = resource.to_rust_string_lossy(scope);
        if let Some(line) = message.get_line_number(scope) {
            let column = message.get_start_column() + 1;
            rendered.push_str(&format!("\n    at {resource}:{line}:{column}"));
        }
    }
    rendered
}
