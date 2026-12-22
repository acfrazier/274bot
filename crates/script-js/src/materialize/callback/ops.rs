//! Binary operators evaluated by the JS engine for callback helpers: a table of
//! one-line arrow functions compiled once per context and stored in a typed slot.

use super::{not_impl, JsResult, RootVal, Scope, Val};
use crate::runtime::js_runtime::Runtime;
use std::rc::Rc;

/// The operators evaluated by JS for these helpers, by table index.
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

const OPS_SOURCE: &str = "[(a, b) => a >= b, (a, b) => a <= b, (a, b) => a > b, (a, b) => a < b, \
     (a, b) => a + b, (a, b) => a - b, (a, b) => a * b, (a, b) => a / b, () => undefined, \
     (a, b, c) => { 'use strict'; return a[b] = c; }]";

struct OpsTable(RootVal);

/// Compile the operator table into the context and stash it in a private slot.
pub(crate) fn install_ops(runtime: &mut Runtime) -> Result<(), String> {
    let table = runtime.with_scope(|scope| {
        let val = scope
            .eval(OPS_SOURCE)
            .map_err(|_| "callback ops: eval".to_owned())?;
        Ok::<_, String>(RootVal::new(scope, val))
    })?;
    runtime.set_slot(Rc::new(OpsTable(table)));
    Ok(())
}

pub(super) fn op<'js>(scope: &Scope<'js>, which: Op, args: &[Val<'js>]) -> JsResult<'js, Val<'js>> {
    let Some(slot) = scope.slot::<OpsTable>() else {
        return Err(not_impl(scope, "callback operators"));
    };
    let table = slot.0.open(scope);
    let Some(obj) = table.as_obj() else {
        return Err(not_impl(scope, "callback operators"));
    };
    let func = obj.get_index(scope, which as u32)?;
    let Some(func) = func.as_fn() else {
        return Err(not_impl(scope, "callback operators"));
    };
    func.call(scope, scope.undefined(), args)
}

/// Strict `target[key] = value`, including setters and read-only failures.
pub(crate) fn assign<'js>(
    scope: &Scope<'js>,
    target: Val<'js>,
    key: Val<'js>,
    value: Val<'js>,
) -> JsResult<'js, ()> {
    op(scope, Op::Assign, &[target, key, value]).map(|_| ())
}

fn relation<'js>(
    scope: &Scope<'js>,
    which: Op,
    left: Val<'js>,
    right: Val<'js>,
) -> JsResult<'js, bool> {
    let result = op(scope, which, &[left, right])?;
    Ok(result.is_true())
}

pub(crate) fn ge<'js>(scope: &Scope<'js>, left: Val<'js>, right: Val<'js>) -> JsResult<'js, bool> {
    relation(scope, Op::Ge, left, right)
}

pub(crate) fn le<'js>(scope: &Scope<'js>, left: Val<'js>, right: Val<'js>) -> JsResult<'js, bool> {
    relation(scope, Op::Le, left, right)
}

pub(crate) fn gt<'js>(scope: &Scope<'js>, left: Val<'js>, right: Val<'js>) -> JsResult<'js, bool> {
    relation(scope, Op::Gt, left, right)
}

pub(crate) fn lt<'js>(scope: &Scope<'js>, left: Val<'js>, right: Val<'js>) -> JsResult<'js, bool> {
    relation(scope, Op::Lt, left, right)
}

pub(crate) fn add<'js>(
    scope: &Scope<'js>,
    left: Val<'js>,
    right: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    op(scope, Op::Add, &[left, right])
}

pub(crate) fn sub<'js>(
    scope: &Scope<'js>,
    left: Val<'js>,
    right: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    op(scope, Op::Sub, &[left, right])
}

pub(crate) fn mul<'js>(
    scope: &Scope<'js>,
    left: Val<'js>,
    right: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    op(scope, Op::Mul, &[left, right])
}

pub(crate) fn div<'js>(
    scope: &Scope<'js>,
    left: Val<'js>,
    right: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    op(scope, Op::Div, &[left, right])
}
