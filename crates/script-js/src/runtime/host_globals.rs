//! The web globals an isolate has beyond the language itself, installed once
//! when its context is created:
//!
//! - `console`: formats in Rust and writes to the process's standard output
//!   (`log`, `info`, `debug`, `dir`, `table`, `count`, `time*`, `group`) or
//!   standard error (`warn`, `error`, `trace`, `assert`). It is not the bot
//!   log: `LoopingBot.log` and the host's log and paint drains are separate.
//! - `queueMicrotask`.
//! - `setTimeout`, `setInterval`, `setImmediate`, `clearTimeout`,
//!   `clearInterval`: refused with a catchable error. An isolate has no
//!   clock-driven work; scripts wait with `Execution`.
//! - `DOMException`, the error class of the `crypto` failures.
//! - `crypto` (`crypto_stub.rs`).
//!
//! Nothing else of the web platform exists here (no `URL`, `fetch`, `atob`
//! or `TextEncoder`).

mod console;
mod format;
mod inspect;
mod microtask;

use console::*;
use format::*;
use microtask::*;

use super::v8_runtime::{slot, Runtime, Uncaught};
use crate::js_engine::{CallArgs, FnVal, JsResult, Obj, RootFn, RootObj, Scope, Throw, Val};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Write;
use std::rc::Rc;
use std::time::Instant;

const TIMER_REFUSAL: &str =
    "Timer APIs are unavailable in 274bot isolates; use Execution.delayTicks";

/// The DOM exception class. `name` and `code` are prototype accessors, as
/// the platform defines them.
const DOM_EXCEPTION: &str = r#"(() => {
  const codes = {
    IndexSizeError: 1, HierarchyRequestError: 3, WrongDocumentError: 4,
    InvalidCharacterError: 5, NoModificationAllowedError: 7, NotFoundError: 8,
    NotSupportedError: 9, InUseAttributeError: 10, InvalidStateError: 11,
    SyntaxError: 12, InvalidModificationError: 13, NamespaceError: 14,
    InvalidAccessError: 15, TypeMismatchError: 17, SecurityError: 18,
    NetworkError: 19, AbortError: 20, URLMismatchError: 21,
    QuotaExceededError: 22, TimeoutError: 23, InvalidNodeTypeError: 24,
    DataCloneError: 25,
  };
  class DOMException extends Error {
    #name;
    constructor(message = '', name = 'Error') {
      super(String(message));
      this.#name = String(name);
    }
    get name() { return this.#name; }
    get code() { return codes[this.#name] ?? 0; }
    get [Symbol.toStringTag]() { return 'DOMException'; }
  }
  Object.defineProperty(globalThis, 'DOMException', {
    value: DOMException, writable: true, enumerable: false, configurable: true,
  });
  // Lightweight en-US grouping for Number.prototype.toLocaleString (QuickJS has no ICU).
  Object.defineProperty(Number.prototype, 'toLocaleString', {
    value: function toLocaleString(_locales, options) {
      const n = Number(this);
      if (!Number.isFinite(n)) return String(n);
      const useGrouping = !options || options.useGrouping !== false;
      const maxFrac = options && options.maximumFractionDigits !== undefined
        ? Number(options.maximumFractionDigits) : 3;
      const minFrac = options && options.minimumFractionDigits !== undefined
        ? Number(options.minimumFractionDigits) : 0;
      const neg = n < 0 || Object.is(n, -0);
      const abs = Math.abs(n);
      let raw = Number.isInteger(abs) && minFrac === 0
        ? String(abs)
        : abs.toFixed(Math.max(minFrac, Math.min(20, maxFrac)));
      if (minFrac === 0 && raw.includes('.')) {
        raw = raw.replace(/\.?0+$/, '');
      }
      const [intPart, fracPart] = raw.split('.');
      const grouped = useGrouping ? intPart.replace(/\B(?=(\d{3})+(?!\d))/g, ',') : intPart;
      const sign = neg && (grouped !== '0' || (fracPart && /[1-9]/.test(fracPart))) ? '-' : '';
      return fracPart !== undefined ? `${sign}${grouped}.${fracPart}` : `${sign}${grouped}`;
    },
    writable: true, enumerable: false, configurable: true,
  });
  return DOMException;
})()"#;

/// Per-script state of the host globals (a context slot).
struct HostGlobals {
    dom_exception: RootFn,
    enqueue: RootFn,
    inspect: RootObj,
    console: Console,
}

pub(super) fn install(runtime: &mut Runtime) -> Result<(), String> {
    let globals = runtime.with_scope(|scope| {
        let class = scope
            .eval(DOM_EXCEPTION)
            .map_err(|_| "DOMException: source")?
            .as_fn()
            .ok_or("DOMException: class")?;
        let name_function = scope
            .eval("(fn, name) => Object.defineProperty(fn, 'name', {value: name, configurable: true})")
            .map_err(|_| "host global: name")?
            .as_fn()
            .ok_or("host global: function")?;
        set_functions(
            scope,
            &scope.global(),
            &name_function,
            &[
                ("setTimeout", refuse_timer),
                ("setInterval", refuse_timer),
                ("setImmediate", refuse_timer),
                ("clearTimeout", refuse_timer),
                ("clearInterval", refuse_timer),
                ("queueMicrotask", queue_microtask),
            ],
            "host global",
        )?;
        install_console(scope, &name_function)?;
        super::crypto_stub::install(scope)?;
        Ok::<_, String>(HostGlobals {
            dom_exception: RootFn::new(scope, class),
            enqueue: microtask::install(scope)?,
            inspect: inspect::install(scope)?,
            console: Console::default(),
        })
    })?;
    runtime.set_slot(Rc::new(globals));
    Ok(())
}

type Native = for<'js> fn(&mut Scope<'js>, CallArgs<'js>) -> JsResult<'js, Val<'js>>;

/// Install each named function as a property of `target`, in order.
fn set_functions<'js>(
    scope: &Scope<'js>,
    target: &Obj<'js>,
    name_function: &FnVal<'js>,
    functions: &[(&str, Native)],
    what: &str,
) -> Result<(), String> {
    for &(name, callback) in functions {
        let function = scope
            .new_fn(callback)
            .map_err(|_| format!("{what}: function"))?;
        let key = scope.string(name).map_err(|_| format!("{what}: name"))?;
        let named = name_function
            .call(scope, scope.undefined(), &[function.into_val(), key])
            .map_err(|_| format!("{what}: name"))?;
        target
            .set(scope, name, named)
            .map_err(|_| format!("{what}: set"))?;
    }
    Ok(())
}

/// The `DOMException` constructor this isolate was created with.
pub(super) fn dom_exception<'js>(scope: &Scope<'js>) -> Option<FnVal<'js>> {
    slot::<HostGlobals>(scope)?.dom_exception.open(scope)
}
