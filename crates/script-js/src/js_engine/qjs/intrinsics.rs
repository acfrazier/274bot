//! Per-context intrinsics installed before any guest code runs.
//!
//! One init script captures the pristine `Reflect.apply`, `Object.create` and
//! `Promise.prototype.then`, then builds:
//!
//! - the data binder behind `Scope::new_fn_with_data`, which forwards its
//!   arguments through a null-prototype argument list and the captured
//!   `Reflect.apply`, so guest edits to `Function.prototype.call`, array
//!   iterators, or `Array.prototype` indices cannot redirect or observe a call;
//! - a replacement `Promise.prototype.then` that wraps every handler so it
//!   runs with the Continuation-Preserved Embedder Data (CPED) that was active
//!   when the reaction was registered.

use super::hooks::{current_value, set_current, CpedMap};
use rquickjs::{Ctx, Function, Persistent, Value};

const INIT_SOURCE: &str = r#"(function (capture, enter, leave) {
  "use strict";
  var apply = Reflect.apply;
  var create = Object.create;
  var origThen = Promise.prototype.then;
  function wrap(handler, data) {
    return function (value) {
      var previous = enter(data);
      try {
        return handler(value);
      } finally {
        leave(previous);
      }
    };
  }
  Promise.prototype.then = function then(onFulfilled, onRejected) {
    var data = capture();
    return apply(origThen, this, [
      typeof onFulfilled === "function" ? wrap(onFulfilled, data) : onFulfilled,
      typeof onRejected === "function" ? wrap(onRejected, data) : onRejected,
    ]);
  };
  return function bindData(f, d) {
    return function () {
      var args = create(null);
      args[0] = d;
      var n = arguments.length;
      for (var i = 0; i < n; i++) args[i + 1] = arguments[i];
      args.length = n + 1;
      return apply(f, this, args);
    };
  };
})"#;

/// Run the init script in `ctx` (context `key`) and return the data binder.
pub(super) fn install(
    ctx: &Ctx<'_>,
    cped: &CpedMap,
    key: usize,
) -> Result<Persistent<Function<'static>>, String> {
    build(ctx, cped, key).map_err(|e| format!("quickjs intrinsics: {e}"))
}

fn build<'js>(
    ctx: &Ctx<'js>,
    cped: &CpedMap,
    key: usize,
) -> rquickjs::Result<Persistent<Function<'static>>> {
    let init: Function<'js> = ctx.eval(INIT_SOURCE)?;
    let capture = {
        let cped = cped.clone();
        Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> Value<'js> {
            current_value(&cped, &ctx, key)
        })?
    };
    let enter = {
        let cped = cped.clone();
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, data: Value<'js>| -> Value<'js> {
                let previous = current_value(&cped, &ctx, key);
                set_current(&cped, &ctx, key, data);
                previous
            },
        )?
    };
    let leave = {
        let cped = cped.clone();
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, previous: Value<'js>| {
            set_current(&cped, &ctx, key, previous);
        })?
    };
    let bind: Function<'js> = init.call((capture, enter, leave))?;
    Ok(Persistent::save(ctx, bind))
}
