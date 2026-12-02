//! Caller-callback invocation for typed V8 helpers.
//!
//! Operator decision Q1 (2026-09-23, `FENCE.md`): Rust invokes the catalog
//! script's own JS callbacks directly. A frozen rs2b0t helper such as
//! `bestPickaxe(level, available)` or `potionToSip({plans, held, levels})`
//! becomes one native call: the shim passes the caller's arguments unchanged,
//! and the Rust helper walks the loop, calling the caller's functions in the
//! frozen order with the frozen arguments and receiver. This module is the one
//! mechanism every such helper uses; it is local V8 marshalling inside the
//! isolate, never a host transport (the FlatBuffer stays the only
//! isolate/host wire, and nothing here sends a game action).
//!
//! # Contract
//!
//! - Every JS-observable step — a property read (getters run), a call, a
//!   `ToNumber`/`ToString` conversion, an iterator step — goes through
//!   [`catching`], so a throw becomes [`Throw::Value`] carrying the thrown value
//!   itself. [`finish`] rethrows that value at the helper boundary, so the
//!   script's `catch` sees exactly what its callback threw (same object, same
//!   stack).
//! - A watchdog termination is [`Throw::Terminated`]: it is rethrown inside
//!   the `TryCatch` that saw it and nothing else runs.
//! - Errors the frozen body itself would raise (reading a property of
//!   `undefined`, calling a non-function, iterating a non-iterable) are
//!   `TypeError`s with the engine's message shape ([`type_error`]).
//! - [`ForOf`] is the frozen `for...of`: the caller's iterator is acquired
//!   once, `next` is read once, a returning hit closes it with a normal
//!   completion and a throwing body closes it with a throw completion.
//! - Truthiness is JS `ToBoolean` ([`truthy`]). The binary operators
//!   (`>=`, `<=`, `>`, `<`, `+`, `-`, `*`, `/`: [`ge`] … [`div`]) are
//!   evaluated by V8 itself through a table of one-line arrow functions
//!   compiled once per context ([`install_ops`]), so `ToPrimitive`
//!   (`@@toPrimitive`, `valueOf`/`toString` order), string comparison by
//!   UTF-16 code units, BigInt and the engine's error messages are exactly
//!   JS. [`number`] is `ToNumber` (a BigInt throws, as `Math.floor` does).
//! - Loops driven by script data give every iteration its own `HandleScope`
//!   ([`iteration`], escaping only what the loop keeps). Handles are not
//!   flat: each iteration's escape slot lives in the parent scope, so a loop
//!   grows by a few bytes per iteration until the call returns (about 8 B
//!   for `chooseTarget`, about 65 B for `runInDir`, whose visited tiles stay
//!   reachable). The loops call into V8 at least every [`POLL_EVERY`]
//!   iterations ([`Poll`], built into [`ForOf::step`]), so a watchdog
//!   termination requested while a loop runs only builtins, or no JS at all,
//!   still surfaces as [`Throw::Terminated`]; the tick budget therefore caps
//!   that growth. F03 step machines follow the same rule.
//!
//! # Callbacks held across ticks (F03 step machines)
//!
//! [`Callback`] is borrowed for one native call: its `Local` handles die with
//! the call's `HandleScope`. A Rust step machine that must keep a caller hook
//! across ticks promotes it with [`Callback::hold`], stores the
//! [`HeldCallback`] (two `v8::Global`s) in its row, and re-opens it with
//! [`HeldCallback::open`] inside a fresh scope for each call. An async hook's
//! returned promise is kept as a `v8::Global<v8::Promise>` and its
//! `Promise::state()` polled once per tick (`Pending` → wait, `Fulfilled` →
//! `result()`, `Rejected` → the rejection value, handed back unchanged to
//! the script that awaits the machine). The host is `crate::machine`; the V8
//! side is `load/machine_v8.rs`.

use crate::runtime::v8_runtime::Runtime;
use std::cell::Cell;

/// Why a JS-observable step did not produce a value.
pub(crate) enum Throw<'s> {
    /// The value a callback, getter or conversion threw (or a frozen
    /// `TypeError` this helper raises); rethrown unchanged by [`finish`].
    Value(v8::Local<'s, v8::Value>),
    /// Execution was terminated; already rethrown, nothing else may run.
    Terminated,
}

pub(crate) type JsResult<'s, T> = Result<T, Throw<'s>>;

/// Install `callback` as a global function named `name`.
pub(crate) fn install(
    runtime: &mut Runtime,
    name: &str,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) -> Result<(), String> {
    crate::runtime::v8_runtime::scope!(scope, runtime);
    install_in(scope, name, callback)
}

/// [`install`] from a scope the caller already holds.
pub(crate) fn install_in(
    scope: &mut v8::PinScope,
    name: &str,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) -> Result<(), String> {
    let global = scope.get_current_context().global(scope);
    let key = v8::String::new(scope, name).ok_or_else(|| format!("{name}: name"))?;
    let func = v8::Function::new(scope, callback).ok_or_else(|| format!("{name}: fn"))?;
    global
        .set(scope, key.into(), func.into())
        .ok_or_else(|| format!("{name}: set"))?;
    Ok(())
}

/// The helper boundary: return the value, or rethrow what was thrown.
pub(crate) fn finish<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    mut rv: v8::ReturnValue,
    result: JsResult<'s, v8::Local<'s, v8::Value>>,
) {
    match result {
        Ok(value) => rv.set(value),
        Err(Throw::Value(exception)) => {
            scope.throw_exception(exception);
        }
        Err(Throw::Terminated) => {}
    }
}

/// Run one JS-observable V8 operation, turning a throw into [`Throw`].
pub(crate) fn catching<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    f: impl FnOnce(&mut v8::PinScope<'s, '_>) -> Option<T>,
) -> JsResult<'s, T> {
    v8::tc_scope!(let tc, scope);
    if let Some(value) = f(tc) {
        return Ok(value);
    }
    if tc.has_terminated() || !tc.can_continue() {
        tc.rethrow();
        return Err(Throw::Terminated);
    }
    match tc.exception() {
        Some(exception) => Err(Throw::Value(exception)),
        None => {
            let message = v8::String::new(tc, "callback helper: empty V8 result")
                .unwrap_or_else(|| v8::String::empty(tc));
            Err(Throw::Value(v8::Exception::error(tc, message)))
        }
    }
}

/// A `TypeError` the frozen body itself would raise.
pub(crate) fn type_error<'s>(scope: &mut v8::PinScope<'s, '_>, message: &str) -> Throw<'s> {
    let message = v8::String::new(scope, message).unwrap_or_else(|| v8::String::empty(scope));
    Throw::Value(v8::Exception::type_error(scope, message))
}

/// Add the shared not-implemented kind to a Rust-raised compatibility error.
pub(crate) fn not_implemented_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    message: &str,
) -> v8::Local<'s, v8::Value> {
    let message = v8::String::new(scope, message).unwrap_or_else(|| v8::String::empty(scope));
    let error = v8::Exception::error(scope, message);
    let Some(object) = error.to_object(scope) else {
        return error;
    };
    let key = v8::String::new(scope, "kind").unwrap_or_else(|| v8::String::empty(scope));
    let value =
        v8::String::new(scope, "not-implemented").unwrap_or_else(|| v8::String::empty(scope));
    let _ = object.set(scope, key.into(), value.into());
    error
}

/// The shim's explicit `notImpl(feature)` error (`not impl: <feature>`).
pub(crate) fn not_impl<'s>(scope: &mut v8::PinScope<'s, '_>, feature: &str) -> Throw<'s> {
    let text = format!("not impl: {feature}");
    Throw::Value(not_implemented_error(scope, &text))
}

fn nullish_name(value: v8::Local<v8::Value>) -> &'static str {
    if value.is_null() {
        "null"
    } else {
        "undefined"
    }
}

/// `target[key]`: getters run; `undefined`/`null` targets throw the engine's
/// `Cannot read properties of …` `TypeError`.
pub(crate) fn get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Value>,
    key: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if target.is_null_or_undefined() {
        let message = format!(
            "Cannot read properties of {} (reading '{key}')",
            nullish_name(target)
        );
        return Err(type_error(scope, &message));
    }
    let name = string(scope, key);
    catching(scope, |s| target.to_object(s)?.get(s, name))
}

/// `target[index]`.
pub(crate) fn get_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Value>,
    index: u32,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if target.is_null_or_undefined() {
        let message = format!(
            "Cannot read properties of {} (reading '{index}')",
            nullish_name(target)
        );
        return Err(type_error(scope, &message));
    }
    catching(scope, |s| target.to_object(s)?.get_index(s, index))
}

/// `func.call(recv, ...args)`. A non-callable `func` is the frozen call site's
/// `<label> is not a function` `TypeError`, raised only when the call is reached.
pub(crate) fn call<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    func: v8::Local<'s, v8::Value>,
    recv: v8::Local<'s, v8::Value>,
    args: &[v8::Local<'s, v8::Value>],
    label: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Ok(func) = v8::Local::<v8::Function>::try_from(func) else {
        return Err(type_error(scope, &format!("{label} is not a function")));
    };
    catching(scope, |s| func.call(s, recv, args))
}

/// `target.key(...args)`: one property read, then a call with `this = target`.
pub(crate) fn call_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Value>,
    key: &str,
    args: &[v8::Local<'s, v8::Value>],
    label: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let func = get(scope, target, key)?;
    call(scope, func, target, args, label)
}

/// `new ctor(...args)`.
pub(crate) fn construct<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctor: v8::Local<'s, v8::Value>,
    args: &[v8::Local<'s, v8::Value>],
    label: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Ok(ctor) = v8::Local::<v8::Function>::try_from(ctor) else {
        return Err(type_error(scope, &format!("{label} is not a constructor")));
    };
    catching(scope, |s| ctor.new_instance(s, args).map(Into::into))
}

/// A caller-supplied function and the receiver the frozen call site uses.
///
/// Typed only by where it came from: calling a non-function throws the frozen
/// `TypeError` at the call, not when the helper starts (a frozen helper that
/// never reaches the call never notices).
#[derive(Clone, Copy)]
pub(crate) struct Callback<'s> {
    func: v8::Local<'s, v8::Value>,
    recv: v8::Local<'s, v8::Value>,
    label: &'static str,
}

impl<'s> Callback<'s> {
    /// `label(...)` called as a plain function (`this` is `undefined`).
    pub(crate) fn plain(
        scope: &mut v8::PinScope<'s, '_>,
        func: v8::Local<'s, v8::Value>,
        label: &'static str,
    ) -> Self {
        Self {
            func,
            recv: v8::undefined(scope).into(),
            label,
        }
    }

    /// `recv.label(...)`, with the method already read from `recv`.
    pub(crate) fn method(
        func: v8::Local<'s, v8::Value>,
        recv: v8::Local<'s, v8::Value>,
        label: &'static str,
    ) -> Self {
        Self { func, recv, label }
    }

    pub(crate) fn call(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        args: &[v8::Local<'s, v8::Value>],
    ) -> JsResult<'s, v8::Local<'s, v8::Value>> {
        call(scope, self.func, self.recv, args, self.label)
    }

    /// The call's JS truthiness (`if (cb(x))`, `!!cb(x)`, `a && cb(x)`).
    pub(crate) fn truthy(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        args: &[v8::Local<'s, v8::Value>],
    ) -> JsResult<'s, bool> {
        let value = self.call(scope, args)?;
        Ok(truthy(scope, value))
    }

    /// Keep this callback (function and receiver) past the native call.
    pub(crate) fn hold(&self, scope: &mut v8::PinScope<'s, '_>) -> HeldCallback {
        HeldCallback {
            func: v8::Global::new(scope, self.func),
            recv: v8::Global::new(scope, self.recv),
            label: self.label,
        }
    }
}

/// A [`Callback`] held across ticks. Must be dropped before its isolate.
pub(crate) struct HeldCallback {
    func: v8::Global<v8::Value>,
    recv: v8::Global<v8::Value>,
    label: &'static str,
}

impl HeldCallback {
    /// The callback again, in the current scope.
    pub(crate) fn open<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> Callback<'s> {
        Callback {
            func: v8::Local::new(scope, &self.func),
            recv: v8::Local::new(scope, &self.recv),
            label: self.label,
        }
    }
}

/// JS `ToBoolean` (never throws).
pub(crate) fn truthy(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> bool {
    value.boolean_value(scope)
}

/// JS `ToNumber` (runs `valueOf`/`toString`).
pub(crate) fn number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, f64> {
    if value.is_number() {
        return Ok(value.number_value(scope).unwrap_or(f64::NAN));
    }
    catching(scope, |s| value.number_value(s))
}

/// JS `ToString`.
pub(crate) fn to_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, String> {
    let s = catching(scope, |s| value.to_string(s))?;
    Ok(s.to_rust_string_lossy(scope))
}

/// The operators V8 evaluates for these helpers, by table index.
#[derive(Clone, Copy)]
enum Op {
    Ge,
    Le,
    Gt,
    Lt,
    Add,
    Sub,
    Mul,
    Div,
    Poll,
    Assign,
}

/// One arrow function per [`Op`], in order. `Poll` does nothing: entering it
/// is what lets V8 service a pending termination request.
const OPS_SOURCE: &str = "[(a, b) => a >= b, (a, b) => a <= b, (a, b) => a > b, (a, b) => a < b, \
     (a, b) => a + b, (a, b) => a - b, (a, b) => a * b, (a, b) => a / b, () => undefined, \
     (a, b, c) => { 'use strict'; return a[b] = c; }]";

/// Private (script-invisible) key of the operator table on the context global.
const OPS_KEY: &str = "rs2b0t.callback_v8.ops";

/// Compile the operator table into the main context. Installed before any
/// helper that uses [`ge`] … [`div`] or [`Poll`].
pub(crate) fn install_ops(runtime: &mut Runtime) -> Result<(), String> {
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let global = scope.get_current_context().global(scope);
    let source = v8::String::new(scope, OPS_SOURCE).ok_or("callback ops: source")?;
    let script = v8::Script::compile(scope, source, None).ok_or("callback ops: compile")?;
    let table = script.run(scope).ok_or("callback ops: run")?;
    let name = v8::String::new(scope, OPS_KEY).ok_or("callback ops: key")?;
    let key = v8::Private::for_api(scope, Some(name));
    global
        .set_private(scope, key, table)
        .ok_or("callback ops: set")?;
    Ok(())
}

fn op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: Op,
    args: &[v8::Local<'s, v8::Value>],
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    let name = v8::String::new(scope, OPS_KEY).unwrap_or_else(|| v8::String::empty(scope));
    let key = v8::Private::for_api(scope, Some(name));
    let func = global
        .get_private(scope, key)
        .and_then(|table| table.to_object(scope))
        .and_then(|table| table.get_index(scope, op as u32))
        .and_then(|func| v8::Local::<v8::Function>::try_from(func).ok());
    let Some(func) = func else {
        return Err(not_impl(scope, "callback operators"));
    };
    let recv = v8::undefined(scope).into();
    catching(scope, |s| func.call(s, recv, args))
}

/// Strict `target[key] = value`, including setters and read-only failures.
pub(crate) fn assign<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Value>,
    key: v8::Local<'s, v8::Value>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    op(scope, Op::Assign, &[target, key, value]).map(|_| ())
}

fn relation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    which: Op,
    left: v8::Local<'s, v8::Value>,
    right: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    let result = op(scope, which, &[left, right])?;
    Ok(result.is_true())
}

/// `left >= right`.
pub(crate) fn ge<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    left: v8::Local<'s, v8::Value>,
    right: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    relation(scope, Op::Ge, left, right)
}

/// `left <= right`.
pub(crate) fn le<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    left: v8::Local<'s, v8::Value>,
    right: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    relation(scope, Op::Le, left, right)
}

/// `left > right`.
pub(crate) fn gt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    left: v8::Local<'s, v8::Value>,
    right: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    relation(scope, Op::Gt, left, right)
}

/// `left < right`.
pub(crate) fn lt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    left: v8::Local<'s, v8::Value>,
    right: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    relation(scope, Op::Lt, left, right)
}

/// `left + right`.
pub(crate) fn add<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    left: v8::Local<'s, v8::Value>,
    right: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    op(scope, Op::Add, &[left, right])
}

/// `left - right`.
pub(crate) fn sub<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    left: v8::Local<'s, v8::Value>,
    right: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    op(scope, Op::Sub, &[left, right])
}

/// `left * right`.
pub(crate) fn mul<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    left: v8::Local<'s, v8::Value>,
    right: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    op(scope, Op::Mul, &[left, right])
}

/// `left / right`.
pub(crate) fn div<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    left: v8::Local<'s, v8::Value>,
    right: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    op(scope, Op::Div, &[left, right])
}

/// A loop that may run without entering JS calls into V8 at least this often.
pub(crate) const POLL_EVERY: u32 = 256;

/// Termination polling for a loop driven by script data.
///
/// A watchdog `TerminateExecution` is a V8 interrupt: it is serviced only when
/// JS runs. A native loop over holes, or one whose callbacks are builtins,
/// could otherwise run to completion after the tick budget. Every
/// [`POLL_EVERY`]th [`Poll::check`] enters a no-op JS function; a pending
/// termination then surfaces as [`Throw::Terminated`].
#[derive(Default)]
pub(crate) struct Poll(Cell<u32>);

impl Poll {
    pub(crate) fn check<'s>(&self, scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, ()> {
        let count = self.0.get().wrapping_add(1);
        self.0.set(count);
        if count.is_multiple_of(POLL_EVERY) {
            op(scope, Op::Poll, &[])?;
        }
        Ok(())
    }
}

/// What one loop iteration hands back to its loop.
pub(crate) enum Flow<'s> {
    /// Run the next iteration, carrying a value the loop keeps (if any).
    Continue(Option<v8::Local<'s, v8::Value>>),
    /// Leave the loop with a value (if any).
    Break(Option<v8::Local<'s, v8::Value>>),
}

/// Close one loop iteration's own `HandleScope`: escape the one value the
/// iteration hands back, or the thrown value; everything else it created is
/// released with the scope.
///
/// ```text
/// loop {
///     v8::escapable_handle_scope!(let scope, scope);
///     let flow = one_iteration(scope, ...);
///     match cb::iteration(scope, flow)? { ... }
/// }
/// ```
pub(crate) fn iteration<'i, 'e>(
    scope: &mut v8::PinnedRef<'i, v8::EscapableHandleScope<'_, 'e>>,
    result: JsResult<'i, Flow<'i>>,
) -> JsResult<'e, Flow<'e>> {
    match result {
        Ok(Flow::Continue(value)) => Ok(Flow::Continue(value.map(|v| scope.escape(v)))),
        Ok(Flow::Break(value)) => Ok(Flow::Break(value.map(|v| scope.escape(v)))),
        Err(Throw::Value(thrown)) => Err(Throw::Value(scope.escape(thrown))),
        Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}

/// A V8 string value (an over-long string degrades to `""`).
pub(crate) fn string<'s>(scope: &mut v8::PinScope<'s, '_>, s: &str) -> v8::Local<'s, v8::Value> {
    v8::String::new(scope, s)
        .unwrap_or_else(|| v8::String::empty(scope))
        .into()
}

pub(crate) fn num<'s>(scope: &mut v8::PinScope<'s, '_>, n: f64) -> v8::Local<'s, v8::Value> {
    v8::Number::new(scope, n).into()
}

/// A plain object literal `{ key: value, ... }` in field order.
pub(crate) fn object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fields: &[(&str, v8::Local<'s, v8::Value>)],
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let obj = v8::Object::new(scope);
    for (key, value) in fields {
        let key = string(scope, key);
        catching(scope, |s| obj.create_data_property(s, key.cast(), *value))?;
    }
    Ok(obj.into())
}

/// The frozen `for (const x of iterable)` over the caller's own iterable.
pub(crate) struct ForOf<'s> {
    iterator: v8::Local<'s, v8::Value>,
    next: v8::Local<'s, v8::Value>,
    poll: Poll,
}

impl<'s> ForOf<'s> {
    /// `GetIterator(iterable)`; `label` names the iterable in the frozen
    /// `<label> is not iterable` `TypeError`.
    pub(crate) fn open(
        scope: &mut v8::PinScope<'s, '_>,
        iterable: v8::Local<'s, v8::Value>,
        label: &str,
    ) -> JsResult<'s, Self> {
        if iterable.is_null_or_undefined() {
            return Err(type_error(scope, &format!("{label} is not iterable")));
        }
        let symbol: v8::Local<v8::Value> = v8::Symbol::get_iterator(scope).into();
        let method = catching(scope, |s| iterable.to_object(s)?.get(s, symbol))?;
        if !method.is_function() {
            return Err(type_error(scope, &format!("{label} is not iterable")));
        }
        let iterator = call(scope, method, iterable, &[], label)?;
        if !iterator.is_object() {
            return Err(type_error(
                scope,
                "Result of the Symbol.iterator method is not an object",
            ));
        }
        let next = get(scope, iterator, "next")?;
        Ok(Self {
            iterator,
            next,
            poll: Poll::default(),
        })
    }

    /// One `IteratorStep`: the next value, or `None` once the iterator is done.
    /// A throwing `next` does not close the iterator (frozen semantics). Call
    /// it inside the loop's per-iteration scope ([`iteration`]); it polls for
    /// termination ([`Poll`]) because a builtin `next` never services one.
    pub(crate) fn step(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
        self.poll.check(scope)?;
        let result = self.call_method(scope, self.next)?;
        if !result.is_object() {
            let shown = to_string(scope, result).unwrap_or_default();
            return Err(type_error(
                scope,
                &format!("Iterator result {shown} is not an object"),
            ));
        }
        let done = get(scope, result, "done")?;
        if truthy(scope, done) {
            return Ok(None);
        }
        Ok(Some(get(scope, result, "value")?))
    }

    /// Call an iterator protocol method; a non-callable one is the engine's
    /// `<type> <value> is not a function` `TypeError`.
    fn call_method(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        method: v8::Local<'s, v8::Value>,
    ) -> JsResult<'s, v8::Local<'s, v8::Value>> {
        if !method.is_function() {
            let kind = method.type_of(scope).to_rust_string_lossy(scope);
            let shown = if method.is_object() {
                String::from("#<Object>")
            } else {
                to_string(scope, method).unwrap_or_default()
            };
            return Err(type_error(
                scope,
                &format!("{kind} {shown} is not a function"),
            ));
        }
        call(scope, method, self.iterator, &[], "iterator method")
    }

    /// Leaving the loop with a `return`/`break`: `IteratorClose` (normal).
    pub(crate) fn close(&self, scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, ()> {
        let ret = get(scope, self.iterator, "return")?;
        if ret.is_null_or_undefined() {
            return Ok(());
        }
        let result = self.call_method(scope, ret)?;
        if !result.is_object() {
            let shown = to_string(scope, result).unwrap_or_default();
            return Err(type_error(
                scope,
                &format!("Iterator result {shown} is not an object"),
            ));
        }
        Ok(())
    }

    /// A loop body's outcome: a throw closes the iterator (`IteratorClose`
    /// with a throw completion: `return` runs, its own outcome is dropped) and
    /// the body's throw is what propagates.
    pub(crate) fn body<T>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        outcome: JsResult<'s, T>,
    ) -> JsResult<'s, T> {
        let thrown = match outcome {
            Ok(value) => return Ok(value),
            Err(Throw::Terminated) => return Err(Throw::Terminated),
            Err(thrown) => thrown,
        };
        let closed = get(scope, self.iterator, "return").and_then(|ret| {
            if ret.is_null_or_undefined() {
                Ok(())
            } else {
                self.call_method(scope, ret).map(|_| ())
            }
        });
        match closed {
            Err(Throw::Terminated) => Err(Throw::Terminated),
            _ => Err(thrown),
        }
    }
}
pub(crate) fn array_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Value>,
) -> JsResult<'s, u32> {
    let length = get(scope, array, "length")?;
    let length = number(scope, length)?;
    Ok(if length.is_nan() || length <= 0.0 {
        0
    } else {
        length.min(f64::from(u32::MAX)) as u32
    })
}

pub(crate) fn has_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Value>,
    index: u32,
) -> JsResult<'s, bool> {
    catching(scope, |s| array.to_object(s)?.has_index(s, index))
}
