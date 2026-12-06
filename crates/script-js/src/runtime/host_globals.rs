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

use super::v8_runtime::{Runtime, Uncaught};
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
  return DOMException;
})()"#;

/// Per-isolate state of the host globals (an isolate slot).
struct HostGlobals {
    dom_exception: v8::Global<v8::Function>,
    console: Console,
}

pub(super) fn install(runtime: &mut Runtime) -> Result<(), String> {
    let dom_exception = {
        super::v8_runtime::scope!(scope, runtime);
        let source = v8::String::new(scope, DOM_EXCEPTION).ok_or("DOMException: source")?;
        let class = v8::Script::compile(scope, source, None)
            .and_then(|script| script.run(scope))
            .and_then(|class| v8::Local::<v8::Function>::try_from(class).ok())
            .ok_or("DOMException: class")?;
        let global = scope.get_current_context().global(scope);
        install_timers_and_microtasks(scope, global)?;
        install_console(scope, global)?;
        super::crypto_stub::install(scope)?;
        v8::Global::new(scope, class)
    };
    runtime.isolate().set_slot(Rc::new(HostGlobals {
        dom_exception,
        console: Console::default(),
    }));
    Ok(())
}

/// The timer globals, each refused, and `queueMicrotask`.
fn install_timers_and_microtasks<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<v8::Object>,
) -> Result<(), String> {
    let functions = [
        ("setTimeout", v8::Function::new(scope, refuse_timer)),
        ("setInterval", v8::Function::new(scope, refuse_timer)),
        ("setImmediate", v8::Function::new(scope, refuse_timer)),
        ("clearTimeout", v8::Function::new(scope, refuse_timer)),
        ("clearInterval", v8::Function::new(scope, refuse_timer)),
        ("queueMicrotask", v8::Function::new(scope, queue_microtask)),
    ];
    set_functions(scope, global, functions, "host global")
}

/// Install each named function as a property of `target`, in order. `what` names the
/// target in the error messages.
fn set_functions<'s, const N: usize>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<v8::Object>,
    functions: [(&str, Option<v8::Local<'s, v8::Function>>); N],
    what: &str,
) -> Result<(), String> {
    for (name, function) in functions {
        let key = v8::String::new(scope, name).ok_or_else(|| format!("{what}: name"))?;
        let function = function.ok_or_else(|| format!("{what}: function"))?;
        function.set_name(key);
        target
            .set(scope, key.into(), function.into())
            .ok_or_else(|| format!("{what}: set"))?;
    }
    Ok(())
}

/// The `DOMException` constructor this isolate was created with.
pub(super) fn dom_exception<'s>(
    scope: &v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Function>> {
    let globals = scope.get_slot::<Rc<HostGlobals>>()?;
    Some(v8::Local::new(scope, &globals.dom_exception))
}
