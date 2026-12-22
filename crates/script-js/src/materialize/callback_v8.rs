//! Caller-callback invocation for typed JS helpers (engine-agnostic over
//! [`crate::js_engine`]).

mod ops;
pub(crate) use ops::{add, assign, div, ge, gt, install_ops, le, lt, mul, sub};
use ops::{op, Op};

pub(crate) use crate::js_engine::{CallArgs, JsResult, RootVal, Scope, Throw, Val};
use crate::runtime::v8_runtime::Runtime;
use std::cell::Cell;

/// Install `callback` as a global function named `name`.
pub(crate) fn install<F>(runtime: &mut Runtime, name: &str, callback: F) -> Result<(), String>
where
    F: for<'a> Fn(&mut Scope<'a>, CallArgs<'a>) -> JsResult<'a, Val<'a>> + 'static,
{
    runtime.with_scope(|scope| install_in(scope, name, callback))
}

/// [`install`] from a scope the caller already holds.
pub(crate) fn install_in<F>(scope: &mut Scope<'_>, name: &str, callback: F) -> Result<(), String>
where
    F: for<'a> Fn(&mut Scope<'a>, CallArgs<'a>) -> JsResult<'a, Val<'a>> + 'static,
{
    let func = scope.new_fn(callback).map_err(|_| format!("{name}: fn"))?;
    scope
        .global()
        .set(scope, name, func.into_val())
        .map_err(|_| format!("{name}: set"))?;
    Ok(())
}

/// A `TypeError` the frozen body itself would raise.
pub(crate) fn type_error<'js>(scope: &Scope<'js>, message: &str) -> Throw<'js> {
    scope.type_error(message)
}

/// Add the shared not-implemented kind to a Rust-raised compatibility error.
pub(crate) fn not_implemented_error<'js>(scope: &Scope<'js>, message: &str) -> Val<'js> {
    let error = scope.new_error(message);
    if let Some(obj) = error.as_obj() {
        if let Ok(kind_val) = scope.string("not-implemented") {
            let _ = obj.set(scope, "kind", kind_val);
        }
    }
    error
}

/// The shim's explicit `notImpl(feature)` error (`not impl: <feature>`).
pub(crate) fn not_impl<'js>(scope: &Scope<'js>, feature: &str) -> Throw<'js> {
    let text = format!("not impl: {feature}");
    Throw::Value(not_implemented_error(scope, &text))
}

fn nullish_name(value: &Val<'_>) -> &'static str {
    if value.is_null() {
        "null"
    } else {
        "undefined"
    }
}

/// `target[key]`: getters run; `undefined`/`null` targets throw the engine's
/// `Cannot read properties of …` `TypeError`.
pub(crate) fn get<'js>(
    scope: &Scope<'js>,
    target: &Val<'js>,
    key: &str,
) -> JsResult<'js, Val<'js>> {
    if target.is_null_or_undefined() {
        let message = format!(
            "Cannot read properties of {} (reading '{key}')",
            nullish_name(target)
        );
        return Err(type_error(scope, &message));
    }
    let obj = scope.to_object(target)?;
    obj.get(scope, key)
}

/// `target[index]`.
pub(crate) fn get_index<'js>(
    scope: &Scope<'js>,
    target: &Val<'js>,
    index: u32,
) -> JsResult<'js, Val<'js>> {
    if target.is_null_or_undefined() {
        let message = format!(
            "Cannot read properties of {} (reading '{index}')",
            nullish_name(target)
        );
        return Err(type_error(scope, &message));
    }
    let obj = scope.to_object(target)?;
    obj.get_index(scope, index)
}

/// `func.call(recv, ...args)`. A non-callable `func` is the frozen call site's
/// `<label> is not a function` `TypeError`, raised only when the call is reached.
pub(crate) fn call<'js>(
    scope: &Scope<'js>,
    func: &Val<'js>,
    recv: Val<'js>,
    args: &[Val<'js>],
    label: &str,
) -> JsResult<'js, Val<'js>> {
    let Some(func) = func.as_fn() else {
        return Err(type_error(scope, &format!("{label} is not a function")));
    };
    func.call(scope, recv, args)
}

/// `target.key(...args)`: one property read, then a call with `this = target`.
pub(crate) fn call_method<'js>(
    scope: &Scope<'js>,
    target: &Val<'js>,
    key: &str,
    args: &[Val<'js>],
    label: &str,
) -> JsResult<'js, Val<'js>> {
    let func = get(scope, target, key)?;
    call(scope, &func, target.clone(), args, label)
}

/// `new ctor(...args)`.
pub(crate) fn construct<'js>(
    scope: &Scope<'js>,
    ctor: &Val<'js>,
    args: &[Val<'js>],
    label: &str,
) -> JsResult<'js, Val<'js>> {
    let Some(ctor) = ctor.as_fn() else {
        return Err(type_error(scope, &format!("{label} is not a constructor")));
    };
    ctor.construct(scope, args)
}

/// A caller-supplied function and the receiver the frozen call site uses.
#[derive(Clone)]
pub(crate) struct Callback<'js> {
    func: Val<'js>,
    recv: Val<'js>,
    label: &'static str,
}

impl<'js> Callback<'js> {
    /// `label(...)` called as a plain function (`this` is `undefined`).
    pub(crate) fn plain(scope: &Scope<'js>, func: Val<'js>, label: &'static str) -> Self {
        Self {
            func,
            recv: scope.undefined(),
            label,
        }
    }

    /// `recv.label(...)`, with the method already read from `recv`.
    pub(crate) fn method(func: Val<'js>, recv: Val<'js>, label: &'static str) -> Self {
        Self { func, recv, label }
    }

    pub(crate) fn call(&self, scope: &Scope<'js>, args: &[Val<'js>]) -> JsResult<'js, Val<'js>> {
        call(scope, &self.func, self.recv.clone(), args, self.label)
    }

    /// The call's JS truthiness (`if (cb(x))`, `!!cb(x)`, `a && cb(x)`).
    pub(crate) fn truthy(&self, scope: &Scope<'js>, args: &[Val<'js>]) -> JsResult<'js, bool> {
        let value = self.call(scope, args)?;
        Ok(truthy(&value))
    }

    /// Keep this callback (function and receiver) past the native call.
    pub(crate) fn hold(&self, scope: &Scope<'js>) -> HeldCallback {
        HeldCallback {
            func: RootVal::new(scope, self.func.clone()),
            recv: RootVal::new(scope, self.recv.clone()),
            label: self.label,
        }
    }
}

/// A [`Callback`] held across ticks.
#[derive(Clone)]
pub(crate) struct HeldCallback {
    func: RootVal,
    recv: RootVal,
    label: &'static str,
}

impl HeldCallback {
    /// The callback again, in the current scope.
    pub(crate) fn open<'js>(&self, scope: &Scope<'js>) -> Callback<'js> {
        Callback {
            func: self.func.open(scope),
            recv: self.recv.open(scope),
            label: self.label,
        }
    }
}

/// JS `ToBoolean` (never throws).
pub(crate) fn truthy(value: &Val<'_>) -> bool {
    value.is_truthy()
}

/// JS `ToNumber` (runs `valueOf`/`toString`).
pub(crate) fn number<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, f64> {
    scope.to_js_number(value)
}

/// JS `ToString`.
pub(crate) fn to_string<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, String> {
    scope.to_js_string(value)
}

/// A loop that may run without entering JS polls for termination at least this often.
pub(crate) const POLL_EVERY: u32 = 256;

/// Termination polling for a loop driven by script data.
#[derive(Default)]
pub(crate) struct Poll(Cell<u32>);

impl Poll {
    pub(crate) fn check<'js>(&self, scope: &Scope<'js>) -> JsResult<'js, ()> {
        let count = self.0.get().wrapping_add(1);
        self.0.set(count);
        if count.is_multiple_of(POLL_EVERY) {
            if scope.is_interrupted() || scope.is_heap_exhausted() {
                return Err(Throw::Terminated);
            }
            op(scope, Op::Poll, &[])?;
        }
        Ok(())
    }
}

/// A JS string value (an over-long string degrades to `""`).
pub(crate) fn string<'js>(scope: &Scope<'js>, s: &str) -> Val<'js> {
    scope
        .string(s)
        .unwrap_or_else(|_| scope.string("").unwrap_or_else(|_| scope.undefined()))
}

pub(crate) fn num<'js>(scope: &Scope<'js>, n: f64) -> Val<'js> {
    scope.num(n)
}

pub(crate) fn boolean<'js>(scope: &Scope<'js>, b: bool) -> Val<'js> {
    scope.bool(b)
}

/// A plain object literal `{ key: value, ... }` in field order.
pub(crate) fn object<'js>(
    scope: &Scope<'js>,
    fields: &[(&str, Val<'js>)],
) -> JsResult<'js, Val<'js>> {
    let obj = scope.new_object()?;
    for (key, value) in fields {
        obj.create_data_property(scope, key, value.clone())?;
    }
    Ok(obj.into_val())
}

/// The frozen `for (const x of iterable)` over the caller's own iterable.
pub(crate) struct ForOf<'js> {
    iterator: Val<'js>,
    next: Val<'js>,
    poll: Poll,
}

impl<'js> ForOf<'js> {
    /// `GetIterator(iterable)`; `label` names the iterable in the frozen
    /// `<label> is not iterable` `TypeError`.
    pub(crate) fn open(scope: &Scope<'js>, iterable: Val<'js>, label: &str) -> JsResult<'js, Self> {
        if iterable.is_null_or_undefined() {
            return Err(type_error(scope, &format!("{label} is not iterable")));
        }
        let symbol = scope.symbol_iterator()?;
        let obj = scope.to_object(&iterable)?;
        let method = obj.get_val(scope, &symbol)?;
        if !method.is_function() {
            return Err(type_error(scope, &format!("{label} is not iterable")));
        }
        let iterator = call(scope, &method, iterable, &[], label)?;
        if !iterator.is_object() {
            return Err(type_error(
                scope,
                "Result of the Symbol.iterator method is not an object",
            ));
        }
        let next = get(scope, &iterator, "next")?;
        Ok(Self {
            iterator,
            next,
            poll: Poll::default(),
        })
    }

    /// One `IteratorStep`: the next value, or `None` once the iterator is done.
    pub(crate) fn step(&self, scope: &Scope<'js>) -> JsResult<'js, Option<Val<'js>>> {
        self.poll.check(scope)?;
        let result = self.call_method(scope, &self.next)?;
        if !result.is_object() {
            let shown = to_string(scope, &result).unwrap_or_default();
            return Err(type_error(
                scope,
                &format!("Iterator result {shown} is not an object"),
            ));
        }
        let done = get(scope, &result, "done")?;
        if truthy(&done) {
            return Ok(None);
        }
        Ok(Some(get(scope, &result, "value")?))
    }

    fn call_method(&self, scope: &Scope<'js>, method: &Val<'js>) -> JsResult<'js, Val<'js>> {
        if !method.is_function() {
            let kind = method.type_of();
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
        call(scope, method, self.iterator.clone(), &[], "iterator method")
    }

    /// Leaving the loop with a `return`/`break`: `IteratorClose` (normal).
    pub(crate) fn close(&self, scope: &Scope<'js>) -> JsResult<'js, ()> {
        let ret = get(scope, &self.iterator, "return")?;
        if ret.is_null_or_undefined() {
            return Ok(());
        }
        let result = self.call_method(scope, &ret)?;
        if !result.is_object() {
            let shown = to_string(scope, &result).unwrap_or_default();
            return Err(type_error(
                scope,
                &format!("Iterator result {shown} is not an object"),
            ));
        }
        Ok(())
    }

    /// A loop body's outcome: a throw closes the iterator (`IteratorClose`
    /// with a throw completion) and propagates the body's throw.
    pub(crate) fn body<T>(
        &self,
        scope: &Scope<'js>,
        outcome: JsResult<'js, T>,
    ) -> JsResult<'js, T> {
        let thrown = match outcome {
            Ok(value) => return Ok(value),
            Err(Throw::Terminated) => return Err(Throw::Terminated),
            Err(thrown) => thrown,
        };
        let closed = match get(scope, &self.iterator, "return") {
            Ok(ret) if ret.is_null_or_undefined() => Ok(()),
            Ok(ret) => self.call_method(scope, &ret).map(|_| ()),
            Err(error) => Err(error),
        };
        match closed {
            Err(Throw::Terminated) => Err(Throw::Terminated),
            _ => Err(thrown),
        }
    }
}

pub(crate) fn array_length<'js>(scope: &Scope<'js>, array: &Val<'js>) -> JsResult<'js, u32> {
    let length = get(scope, array, "length")?;
    let length = number(scope, &length)?;
    Ok(if length.is_nan() || length <= 0.0 {
        0
    } else {
        length.min(f64::from(u32::MAX)) as u32
    })
}

pub(crate) fn has_index<'js>(
    scope: &Scope<'js>,
    array: &Val<'js>,
    index: u32,
) -> JsResult<'js, bool> {
    let obj = scope.to_object(array)?;
    obj.has_index(scope, index)
}
