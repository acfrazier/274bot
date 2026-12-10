//! One script's JavaScript engine: one context on a V8 isolate.
//!
//! [`Runtime`] is how the isolate thread enters JavaScript from outside a
//! native callback: evaluate a script ([`Runtime::eval`]), call a global
//! function ([`Runtime::call_global`]), run the queued microtasks
//! ([`Runtime::checkpoint`]) and load the card's modules
//! ([`Runtime::load_modules`], `module_loader.rs`). The isolate itself is an
//! [`Engine`] (`engine.rs`): [`Runtime::new`] creates one for this runtime
//! alone, [`Runtime::open`] adds a runtime to an engine that hosts others.
//!
//! # Per-script state
//!
//! Everything a script owns belongs to its context, never to the isolate:
//! the global object, the module registry, the microtask queue, the uncaught
//! report and the native state of the materializers. Native state lives in
//! context slots ([`Runtime::set_slot`], [`slot`]); a native callback reads
//! the slot of the context V8 runs it in, so a callback of one script cannot
//! reach the state of another script on the same isolate.
//!
//! # Scheduling
//!
//! There is no event loop. Each context has its own microtask queue with
//! V8's automatic policy: the queue runs when the outermost call into that
//! context returns, so a continuation an entry made ready has run when the
//! entry returns, and an entry never runs another context's continuations.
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
//!   consumed, and the fence of a pool (`pool.rs`) does the same between its
//!   slots.
//! - Reaching the heap limit terminates the running entry and latches the
//!   engine: every later entry of every runtime on it is refused with
//!   [`JsError::HeapExhausted`] without running JavaScript, so the heap
//!   budget is a bound, not a hint. Code that enters JavaScript from a scope
//!   asks [`heap_exhausted`](super::engine::heap_exhausted) first. The owner
//!   retires a latched engine (`isolate/thread.rs`).
//!
//! # Ownership
//!
//! Only [`v8::IsolateHandle`] leaves the isolate thread. Every `v8::Global`
//! lives in this struct or in a context slot. Dropping the runtime clears
//! both, which leaves its context to the collector; the engine is disposed
//! with its last runtime.

use super::engine::{Engine, HeapLatch};
use super::exception_text::located_message;
pub(crate) use super::exception_text::{error_message, exception_message, render_exception};
use crate::materialize::value_v8;
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::cell::{RefCell, RefMut};
use std::rc::Rc;
use std::task::Poll;

/// Open a handle scope in the runtime's context and bind `&mut` of it to
/// `$scope`, as `v8::scope!` does. It coerces to `&mut v8::PinScope`. The
/// runtime stays mutably borrowed while the scope lives.
macro_rules! scope {
    ($scope:ident, $runtime:expr) => {
        let (mut isolate, context) = $crate::runtime::v8_runtime::Runtime::enter($runtime);
        v8::scope!(let handle_scope, &mut *isolate);
        let context = v8::Local::new(handle_scope, context);
        let $scope = &mut v8::ContextScope::new(handle_scope, context);
    };
}
pub(crate) use scope;

/// The `T` of the context `scope` runs in: per-script native state, set
/// with [`Runtime::set_slot`].
pub(crate) fn slot<T: 'static>(scope: &v8::PinScope) -> Option<Rc<T>> {
    scope.get_current_context().get_slot::<T>()
}

/// Run the microtask queue of the context `scope` runs in.
pub(crate) fn microtask_checkpoint(scope: &mut v8::PinScope) {
    let context = scope.get_current_context();
    if let Some(queue) = context.get_microtask_queue() {
        queue.perform_checkpoint(scope);
    }
}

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

/// V8's report of a promise rejected with no handler, for the context that
/// created the promise.
pub(super) extern "C" fn promise_rejected(message: v8::PromiseRejectMessage) {
    // SAFETY: V8 calls this on the isolate's own thread while that thread is
    // inside the isolate, and the message's handles are rooted by the caller
    // for the whole call. The scope does not outlive the call.
    v8::callback_scope!(unsafe scope, &message);
    let promise = message.get_promise();
    let Some(uncaught) = promise
        .get_creation_context(scope)
        .and_then(|context| context.get_slot::<Uncaught>())
    else {
        return;
    };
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

/// One script: a context of a V8 isolate, with its own globals, modules and
/// microtask queue.
pub(crate) struct Runtime {
    context: v8::Global<v8::Context>,
    uncaught: Rc<Uncaught>,
    pub(super) loader: Rc<super::module_loader::Loader>,
    /// The root of the context's microtask queue; released before the
    /// isolate, which the engine below disposes.
    _microtasks: v8::MicrotaskQueueHandle,
    engine: Rc<Engine>,
}

impl Runtime {
    /// Create an isolate for this runtime alone and open the runtime on it.
    /// `heap_limit` caps the V8 heap in bytes; `None` keeps V8's own cap.
    /// Reaching the cap latches the runtime.
    pub(crate) fn new(heap_limit: Option<usize>) -> Result<Self, String> {
        Self::open(Engine::new(heap_limit))
    }

    /// Open a script on `engine`: a fresh context with the host globals
    /// installed, sharing nothing with the engine's other runtimes but the
    /// heap budget.
    pub(crate) fn open(engine: Rc<Engine>) -> Result<Self, String> {
        let (context, microtasks) = create_context(&mut engine.isolate());
        let mut runtime = Self {
            context,
            uncaught: Rc::default(),
            loader: Rc::default(),
            _microtasks: microtasks,
            engine,
        };
        let (uncaught, loader) = (Rc::clone(&runtime.uncaught), Rc::clone(&runtime.loader));
        runtime.set_slot(uncaught);
        runtime.set_slot(loader);
        super::host_globals::install(&mut runtime)?;
        Ok(runtime)
    }

    /// The isolate outside any entry: its handle, statistics and collection
    /// requests.
    pub(crate) fn isolate(&mut self) -> RefMut<'_, v8::OwnedIsolate> {
        self.engine.isolate()
    }

    /// The parts a handle scope in the runtime's context borrows ([`scope!`]):
    /// the isolate for this one entry, and the context.
    pub(crate) fn enter(&mut self) -> (RefMut<'_, v8::OwnedIsolate>, &v8::Global<v8::Context>) {
        (self.engine.isolate(), &self.context)
    }

    /// Give the runtime's context its `T`: per-script native state a
    /// callback reads with [`slot`]. `false` when it replaced an earlier `T`.
    pub(crate) fn set_slot<T: 'static>(&mut self, value: Rc<T>) -> bool {
        scope!(scope, self);
        scope.get_current_context().set_slot(value).is_none()
    }

    /// The runtime's `T`, as [`slot`] answers inside its context.
    pub(crate) fn slot<T: 'static>(&mut self) -> Option<Rc<T>> {
        scope!(scope, self);
        slot(scope)
    }

    /// Whether the heap limit was reached. The runtime then refuses every
    /// entry, and its owner retires it.
    pub(crate) fn heap_exhausted(&self) -> bool {
        self.engine.heap().exhausted()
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
        failure(heap, scope, terminated, exception)
    }

    /// The heap latch, for an entry that holds a scope on the runtime.
    pub(super) fn heap_latch(&self) -> HeapLatch {
        self.engine.heap().clone()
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
        let heap = self.heap_latch();
        let uncaught = Rc::clone(&self.uncaught);
        scope!(scope, self);
        v8::tc_scope!(let tc, scope);
        let Some(value) = run_source(tc, source)? else {
            let (terminated, exception) = (tc.has_terminated(), tc.exception());
            return Err(failure(&heap, tc, terminated, exception));
        };
        let promise = v8::Local::<v8::Promise>::try_from(value).ok();
        if let Some(promise) = promise {
            promise.mark_as_handled();
            uncaught.withdraw(promise);
        }
        microtask_checkpoint(tc);
        if tc.has_terminated() {
            return Err(failure(&heap, tc, true, None));
        }
        if let Some(error) = take_uncaught(&uncaught, tc) {
            return Err(error);
        }
        let value = settled_value(tc, value, promise)?;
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
        self.call_with(name, args, held_promise)
    }

    fn call_with<R>(
        &mut self,
        name: &str,
        args: impl CallArgs,
        read: impl for<'s> FnOnce(&v8::PinScope<'s, '_>, v8::Local<'s, v8::Value>) -> Result<R, JsError>,
    ) -> Result<R, JsError> {
        self.admit()?;
        let heap = self.heap_latch();
        scope!(scope, self);
        let function = global_function(scope, name)?;
        v8::tc_scope!(let tc, scope);
        let receiver = v8::undefined(tc).into();
        let result = args.with(tc, |args| function.call(tc, receiver, args))?;
        match result {
            Some(value) => read(tc, value),
            None if heap.exhausted() => Err(JsError::HeapExhausted),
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
        let heap = self.heap_latch();
        let uncaught = Rc::clone(&self.uncaught);
        let platform = self.engine.platform().clone();
        scope!(scope, self);
        v8::tc_scope!(let tc, scope);
        while v8::Platform::pump_message_loop(&platform, tc, false) {
            if tc.has_terminated() || heap.exhausted() {
                return Err(failure(&heap, tc, true, None));
            }
        }
        microtask_checkpoint(tc);
        if tc.has_terminated() || heap.exhausted() {
            return Err(failure(&heap, tc, true, None));
        }
        match take_uncaught(&uncaught, tc) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// A fresh context with a microtask queue of its own, so its continuations
/// run in its own entries only.
fn create_context(
    isolate: &mut v8::OwnedIsolate,
) -> (v8::Global<v8::Context>, v8::MicrotaskQueueHandle) {
    let microtasks = v8::MicrotaskQueue::new(isolate, v8::MicrotasksPolicy::Auto);
    v8::scope!(let scope, isolate);
    let options = v8::ContextOptions {
        microtask_queue: Some(std::ptr::from_ref::<v8::MicrotaskQueue>(&microtasks).cast_mut()),
        ..Default::default()
    };
    let context = v8::Context::new(scope, options);
    (v8::Global::new(scope, context), microtasks)
}

/// Compiles and runs `source` as a classic script in the global scope. `None`
/// when it threw; the caller reads the failure from its own scope.
fn run_source<'s>(
    tc: &mut v8::PinScope<'s, '_>,
    source: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, JsError> {
    let Some(code) = v8::String::new(tc, source) else {
        return Err(JsError::Host("script exceeds the V8 string limit".into()));
    };
    let name = v8::String::empty(tc).into();
    let origin = script_origin(tc, name, false);
    Ok(v8::Script::compile(tc, code, Some(&origin)).and_then(|script| script.run(tc)))
}

/// The value an entry answers with: a promise's fulfilment value, or its
/// rejection as the error. A value that is not a promise passes through.
fn settled_value<'s>(
    tc: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    promise: Option<v8::Local<'s, v8::Promise>>,
) -> Result<v8::Local<'s, v8::Value>, JsError> {
    let Some(promise) = promise else {
        return Ok(value);
    };
    match promise.state() {
        v8::PromiseState::Fulfilled => Ok(promise.result(tc)),
        v8::PromiseState::Rejected => {
            let reason = promise.result(tc);
            Err(JsError::Exception(render_exception(tc, reason, false)))
        }
        v8::PromiseState::Pending => {
            Err(JsError::Pending("the evaluated promise is still pending"))
        }
    }
}

/// The promise a global call answered with, held for polling.
fn held_promise<'s>(
    scope: &v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<HeldPromise, JsError> {
    let promise = v8::Local::<v8::Promise>::try_from(value).map_err(|_| {
        JsError::Convert(format!(
            "Expected a promise, found `{}`",
            value.to_rust_string_lossy(scope)
        ))
    })?;
    Ok(HeldPromise(v8::Global::new(scope, promise)))
}

/// The global function `name`, which must be present and callable.
fn global_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
) -> Result<v8::Local<'s, v8::Function>, JsError> {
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
    Ok(function)
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.uncaught.clear();
        self.loader.clear();
        scope!(scope, self);
        scope.get_current_context().clear_all_slots();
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
    heap: &HeapLatch,
    scope: &mut v8::PinScope,
    terminated: bool,
    exception: Option<v8::Local<v8::Value>>,
) -> JsError {
    if heap.exhausted() {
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
