//! The binary operators V8 evaluates for the callback helpers: a table of
//! one-line arrow functions compiled once per context and called by index.

use super::{catching, not_impl, JsResult};
use crate::runtime::v8_runtime::Runtime;

/// The operators V8 evaluates for these helpers, by table index.
#[derive(Clone, Copy)]
pub(super) enum Op {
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

pub(super) fn op<'s>(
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
