//! Engine-agnostic JavaScript runtime seam for `script-js`.
//!
//! All of `runtime/`, `materialize/`, `machine/`, and `compat/` program against
//! the types re-exported from this module rather than importing any JS engine
//! crate directly. The active backend (`qjs`, QuickJS-ng via `rquickjs`) lives
//! strictly inside `js_engine/qjs/`, so swapping the interpreter later (for
//! example to a pure-Rust bytecode VM) touches only `js_engine/`.

mod qjs;

#[cfg(test)]
mod tests;

pub(crate) use qjs::{
    from_js, to_js, Arr, CallArgs, Engine, FnVal, HeapLatch, Interrupt, JsContext, JsResult,
    MapVal, Obj, PromiseState, PromiseVal, ResolverVal, RootFn, RootObj, RootPromise, RootVal,
    Scope, SerdeError, Throw, TypedArrayFill, Val,
};
