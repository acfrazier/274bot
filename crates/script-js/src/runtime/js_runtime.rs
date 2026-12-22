//! One script's JavaScript engine: one [`JsContext`] on an [`Engine`].
//!
//! [`Runtime`] is how the isolate thread enters JavaScript from outside a
//! native callback: evaluate a script ([`Runtime::eval`]), call a global
//! function ([`Runtime::call_global`]), run the queued microtasks
//! ([`Runtime::checkpoint`]), and load the card's modules
//! ([`Runtime::load_modules`], `module_loader.rs`).

#[cfg(any(feature = "test-hooks", feature = "memory-profile"))]
use super::engine::HeapUsage;
use super::engine::{Engine, HeapLatch, InterruptHandle};
pub(crate) use super::exception_text::{error_message, exception_message, render_exception};
use crate::js_engine::{
    from_js, to_js, JsContext, PromiseState, PromiseVal, RootPromise, RootVal, Scope, SerdeError,
    Throw, Val,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::cell::RefCell;
use std::rc::Rc;
use std::task::Poll;

/// The `T` of the context `scope` runs in: per-script native state, set with
/// [`Runtime::set_slot`].
pub(crate) fn slot<T: 'static>(scope: &Scope<'_>) -> Option<Rc<T>> {
    scope.slot::<T>()
}

/// Drain the microtask queue of the context `scope` runs in.
pub(crate) fn microtask_checkpoint(scope: &mut Scope<'_>) {
    let _ = scope.drain_microtasks();
}

/// Why an entry into JavaScript failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum JsError {
    /// A thrown exception or an unhandled rejection, rendered.
    #[error("{0}")]
    Exception(String),
    /// Termination unwound the entry.
    #[error("Uncaught Error: execution terminated")]
    Terminated,
    /// The engine reached its heap limit, now or in an earlier entry.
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
    /// The host's side of the entry failed, not the script.
    #[error("{0}")]
    Host(String),
}

impl From<SerdeError> for JsError {
    fn from(error: SerdeError) -> Self {
        Self::Convert(error.to_string())
    }
}

/// Arguments of a host call into a global function.
pub(crate) trait CallArgs {
    fn with<'js, R>(
        &self,
        scope: &Scope<'js>,
        call: impl FnOnce(&[Val<'js>]) -> R,
    ) -> Result<R, SerdeError>;
}

impl CallArgs for () {
    fn with<'js, R>(
        &self,
        _scope: &Scope<'js>,
        call: impl FnOnce(&[Val<'js>]) -> R,
    ) -> Result<R, SerdeError> {
        Ok(call(&[]))
    }
}

macro_rules! call_args {
    ($(($($name:ident: $index:tt),+))+) => {$(
        impl<$($name: Serialize),+> CallArgs for ($($name,)+) {
            fn with<'js, R>(
                &self,
                scope: &Scope<'js>,
                call: impl FnOnce(&[Val<'js>]) -> R,
            ) -> Result<R, SerdeError> {
                let args = [$(to_js(scope, &self.$index)?),+];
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

/// What one turn left for the next checkpoint to report (`queueMicrotask` throws).
#[derive(Default)]
pub(super) struct Uncaught {
    error: RefCell<Option<RootVal>>,
}

impl Uncaught {
    /// A `queueMicrotask` callback threw `error`.
    pub(super) fn report<'js>(&self, scope: &Scope<'js>, error: Val<'js>) {
        let mut slot = self.error.borrow_mut();
        if slot.is_none() {
            *slot = Some(RootVal::new(scope, error));
        }
    }

    fn clear(&self) {
        self.error.borrow_mut().take();
    }
}

/// One script: a [`JsContext`] on an [`Engine`], with its own globals, modules,
/// and microtask queue.
pub(crate) struct Runtime {
    uncaught: Rc<Uncaught>,
    context: JsContext,
    engine: Rc<Engine>,
}

impl Runtime {
    /// Create an engine for this runtime alone and open the runtime on it.
    pub(crate) fn new(heap_limit: Option<usize>) -> Result<Self, String> {
        Self::open(Engine::new(heap_limit)?)
    }

    /// Open a script on `engine`: a fresh context with the host globals
    /// installed, sharing nothing with the engine's other runtimes but the
    /// heap budget.
    pub(crate) fn open(engine: Rc<Engine>) -> Result<Self, String> {
        let context = engine.open_context()?;
        let uncaught = Rc::new(Uncaught::default());
        context.set_slot(Rc::clone(&uncaught));
        let mut runtime = Self {
            context,
            uncaught,
            engine,
        };
        super::host_globals::install(&mut runtime)?;
        Ok(runtime)
    }

    /// Enter this runtime's JS context with a [`Scope`].
    pub(crate) fn with_scope<R>(&mut self, f: impl FnOnce(&mut Scope<'_>) -> R) -> R {
        self.context.with_scope(f)
    }

    pub(crate) fn interrupt_handle(&self) -> InterruptHandle {
        self.engine.interrupt_handle()
    }

    #[cfg(any(feature = "test-hooks", feature = "memory-profile"))]
    pub(crate) fn heap_usage(&self) -> HeapUsage {
        self.engine.heap_usage()
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) fn collect_garbage(&self) -> HeapUsage {
        self.engine.collect_garbage()
    }

    /// Give the runtime's context its `T`: per-script native state a callback
    /// reads with [`slot`]. `false` when it replaced an earlier `T`.
    pub(crate) fn set_slot<T: 'static>(&mut self, value: Rc<T>) -> bool {
        self.context.set_slot(value)
    }

    /// The runtime's `T`, as [`slot`] answers inside its context.
    pub(crate) fn slot<T: 'static>(&mut self) -> Option<Rc<T>> {
        self.context.slot::<T>()
    }

    /// Whether the heap limit was reached.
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

    pub(super) fn heap_latch(&self) -> HeapLatch {
        self.engine.heap().clone()
    }

    pub(super) fn uncaught(&self) -> Rc<Uncaught> {
        Rc::clone(&self.uncaught)
    }

    pub(super) fn throw_to_error<'js>(
        heap: &HeapLatch,
        scope: &Scope<'js>,
        throw: Throw<'js>,
    ) -> JsError {
        if heap.exhausted() {
            return JsError::HeapExhausted;
        }
        match throw {
            Throw::Terminated => JsError::Terminated,
            Throw::Value(val) => JsError::Exception(render_exception(scope, &val, false)),
        }
    }

    /// Evaluate `source` as a classic script in the global scope and read its
    /// completion value. A promise is read through: its fulfilment value is
    /// the result and its rejection the error.
    pub(crate) fn eval<T: DeserializeOwned>(&mut self, source: &str) -> Result<T, JsError> {
        self.admit()?;
        let heap = self.heap_latch();
        let uncaught = Rc::clone(&self.uncaught);
        self.context.with_scope(|scope| {
            let value = match scope.eval(source) {
                Ok(v) => v,
                Err(t) => return Err(Self::throw_to_error(&heap, scope, t)),
            };
            let promise = value.as_promise();
            if let Some(p) = &promise {
                scope.withdraw_rejection(p);
            }
            if let Err(t) = scope.drain_microtasks() {
                return Err(Self::throw_to_error(&heap, scope, t));
            }
            if let Some(p) = &promise {
                scope.withdraw_rejection(p);
            }
            if heap.exhausted() {
                return Err(JsError::HeapExhausted);
            }
            if let Some(error) = take_uncaught(&uncaught, scope) {
                return Err(error);
            }
            let settled = settled_value(scope, value, promise)?;
            let out = from_js(scope, settled).map_err(|e| Self::serde_to_error(&heap, scope, e))?;
            if let Err(t) = scope.drain_microtasks() {
                return Err(Self::throw_to_error(&heap, scope, t));
            }
            if heap.exhausted() {
                return Err(JsError::HeapExhausted);
            }
            if let Some(error) = take_uncaught(&uncaught, scope) {
                return Err(error);
            }
            Ok(out)
        })
    }

    fn serde_to_error(heap: &HeapLatch, scope: &Scope<'_>, error: SerdeError) -> JsError {
        if heap.exhausted() || scope.is_heap_exhausted() {
            JsError::HeapExhausted
        } else if error.is_terminated() || scope.is_interrupted() {
            JsError::Terminated
        } else {
            JsError::Convert(error.to_string())
        }
    }

    /// Call the global function `name` and read its return value as `T`.
    pub(crate) fn call_global<T: DeserializeOwned>(
        &mut self,
        name: &str,
        args: impl CallArgs,
    ) -> Result<T, JsError> {
        let heap = self.heap_latch();
        self.call_with(name, args, |scope, value| {
            from_js(scope, value).map_err(|e| Self::serde_to_error(&heap, scope, e))
        })
    }

    /// Call the global function `name`, which answers with a promise, and keep
    /// that promise for [`HeldPromise::poll`].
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
        read: impl for<'js> FnOnce(&Scope<'js>, Val<'js>) -> Result<R, JsError>,
    ) -> Result<R, JsError> {
        self.admit()?;
        let heap = self.heap_latch();
        let uncaught = Rc::clone(&self.uncaught);
        self.context.with_scope(|scope| {
            let function = global_function(scope, name)?;
            let receiver = scope.undefined();
            let result = args.with(scope, |call_args| function.call(scope, receiver, call_args))?;
            let value = match result {
                Ok(v) => v,
                Err(t) => return Err(Self::throw_to_error(&heap, scope, t)),
            };
            if let Err(t) = scope.drain_microtasks() {
                return Err(Self::throw_to_error(&heap, scope, t));
            }
            let out = read(scope, value)?;
            if let Err(t) = scope.drain_microtasks() {
                return Err(Self::throw_to_error(&heap, scope, t));
            }
            if heap.exhausted() {
                return Err(JsError::HeapExhausted);
            }
            if let Some(error) = take_uncaught(&uncaught, scope) {
                return Err(error);
            }
            Ok(out)
        })
    }

    /// Drain the microtask queue and report what the turn left uncaught.
    pub(crate) fn checkpoint(&mut self) -> Result<(), JsError> {
        self.admit()?;
        let heap = self.heap_latch();
        let uncaught = Rc::clone(&self.uncaught);
        self.context.with_scope(|scope| {
            if let Err(t) = scope.drain_microtasks() {
                return Err(Self::throw_to_error(&heap, scope, t));
            }
            match take_uncaught(&uncaught, scope) {
                Some(error) => Err(error),
                None => Ok(()),
            }
        })
    }
}

fn settled_value<'js>(
    scope: &Scope<'js>,
    value: Val<'js>,
    promise: Option<PromiseVal<'js>>,
) -> Result<Val<'js>, JsError> {
    let Some(promise) = promise else {
        return Ok(value);
    };
    match promise.state() {
        PromiseState::Fulfilled => match promise.result(scope) {
            Some(Ok(v)) => Ok(v),
            Some(Err(reason)) => Err(JsError::Exception(render_exception(scope, &reason, false))),
            None => Ok(scope.undefined()),
        },
        PromiseState::Rejected => {
            let reason = match promise.result(scope) {
                Some(Err(r)) => r,
                Some(Ok(r)) => r,
                None => scope.undefined(),
            };
            Err(JsError::Exception(render_exception(scope, &reason, false)))
        }
        PromiseState::Pending => Err(JsError::Pending("the evaluated promise is still pending")),
    }
}

fn held_promise<'js>(scope: &Scope<'js>, value: Val<'js>) -> Result<HeldPromise, JsError> {
    let Some(promise) = value.as_promise() else {
        let shown = scope.to_js_string(&value).unwrap_or_default();
        return Err(JsError::Convert(format!(
            "Expected a promise, found `{shown}`"
        )));
    };
    Ok(HeldPromise(RootPromise::new(scope, promise)))
}

fn global_function<'js>(
    scope: &Scope<'js>,
    name: &str,
) -> Result<crate::js_engine::FnVal<'js>, JsError> {
    let value = match scope.global().get(scope, name) {
        Ok(v) if !v.is_undefined() => v,
        _ => return Err(JsError::NotFound(name.to_owned())),
    };
    value
        .as_fn()
        .ok_or_else(|| JsError::NotCallable(name.to_owned()))
}

impl Drop for Runtime {
    fn drop(&mut self) {
        {
            let _entry = self
                .context
                .slot::<crate::machine::PooledMachines>()
                .map(crate::machine::PooledMachines::enter);
            crate::machine::on_stop();
        }
        self.uncaught.clear();
    }
}

/// A promise a host call returned, held by the isolate thread across ticks.
pub(crate) struct HeldPromise(RootPromise);

impl HeldPromise {
    /// The promise's state now: its fulfilment value read as `T`, or its
    /// rejection rendered as the error.
    pub(crate) fn poll<T: DeserializeOwned>(
        &self,
        runtime: &mut Runtime,
    ) -> Poll<Result<T, JsError>> {
        if let Err(e) = runtime.admit() {
            return Poll::Ready(Err(e));
        }
        runtime.context.with_scope(|scope| {
            let Some(promise) = self.0.open(scope) else {
                return Poll::Ready(Err(JsError::Host("held promise lost".to_owned())));
            };
            match promise.state() {
                PromiseState::Pending => Poll::Pending,
                PromiseState::Fulfilled => {
                    let value = match promise.result(scope) {
                        Some(Ok(v)) => v,
                        Some(Err(r)) => {
                            return Poll::Ready(Err(JsError::Exception(render_exception(
                                scope, &r, false,
                            ))));
                        }
                        None => scope.undefined(),
                    };
                    Poll::Ready(from_js(scope, value).map_err(JsError::from))
                }
                PromiseState::Rejected => {
                    let reason = match promise.result(scope) {
                        Some(Err(r)) => r,
                        Some(Ok(r)) => r,
                        None => scope.undefined(),
                    };
                    Poll::Ready(Err(JsError::Exception(render_exception(
                        scope, &reason, false,
                    ))))
                }
            }
        })
    }
}

/// Report what the turn left uncaught, clearing it.
pub(super) fn take_uncaught(uncaught: &Uncaught, scope: &Scope<'_>) -> Option<JsError> {
    let error = uncaught.error.borrow_mut().take();
    let rejections = scope.take_unhandled_rejection_values();
    if let Some(error) = error {
        let error = error.open(scope);
        return Some(JsError::Exception(render_exception(scope, &error, false)));
    }
    let reason = rejections.into_iter().next()?;
    Some(JsError::Exception(render_exception(scope, &reason, true)))
}
