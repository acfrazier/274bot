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

#[derive(Default)]
struct Console {
    /// Columns the open `console.group`s indent by.
    indent: Cell<usize>,
    counts: RefCell<HashMap<String, u64>>,
    timers: RefCell<HashMap<String, Instant>>,
}

/// Most labels `console.count` and `console.time` remember.
const MAX_CONSOLE_LABELS: usize = 256;

pub(super) fn install(runtime: &mut Runtime) -> Result<(), String> {
    let dom_exception = {
        super::v8_runtime::scope!(scope, runtime);
        let source = v8::String::new(scope, DOM_EXCEPTION).ok_or("DOMException: source")?;
        let class = v8::Script::compile(scope, source, None)
            .and_then(|script| script.run(scope))
            .and_then(|class| v8::Local::<v8::Function>::try_from(class).ok())
            .ok_or("DOMException: class")?;
        let global = scope.get_current_context().global(scope);
        for (name, function) in [
            ("setTimeout", v8::Function::new(scope, refuse_timer)),
            ("setInterval", v8::Function::new(scope, refuse_timer)),
            ("setImmediate", v8::Function::new(scope, refuse_timer)),
            ("clearTimeout", v8::Function::new(scope, refuse_timer)),
            ("clearInterval", v8::Function::new(scope, refuse_timer)),
            ("queueMicrotask", v8::Function::new(scope, queue_microtask)),
        ] {
            let key = v8::String::new(scope, name).ok_or("host global: name")?;
            let function = function.ok_or("host global: function")?;
            function.set_name(key);
            global
                .set(scope, key.into(), function.into())
                .ok_or("host global: set")?;
        }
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

/// The `DOMException` constructor this isolate was created with.
pub(super) fn dom_exception<'s>(
    scope: &v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Function>> {
    let globals = scope.get_slot::<Rc<HostGlobals>>()?;
    Some(v8::Local::new(scope, &globals.dom_exception))
}

fn refuse_timer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(message) = v8::String::new(scope, TIMER_REFUSAL) {
        let error = v8::Exception::error(scope, message);
        scope.throw_exception(error);
    }
}

/// `queueMicrotask(callback)`: an error the callback throws is reported by
/// the next checkpoint, as an uncaught error.
fn queue_microtask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let callback = args.get(0);
    if !callback.is_function() {
        if let Some(message) = v8::String::new(scope, "expected a function") {
            let error = v8::Exception::type_error(scope, message);
            scope.throw_exception(error);
        }
        return;
    }
    let task = v8::Function::builder(run_queued_microtask)
        .data(callback)
        .build(scope);
    if let Some(task) = task {
        scope.enqueue_microtask(task);
    }
}

fn run_queued_microtask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(callback) = v8::Local::<v8::Function>::try_from(args.data()) else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    let receiver = v8::undefined(tc).into();
    if callback.call(tc, receiver, &[]).is_some() || tc.has_terminated() {
        return;
    }
    let (Some(error), Some(uncaught)) = (tc.exception(), tc.get_slot::<Rc<Uncaught>>().cloned())
    else {
        return;
    };
    uncaught.report(tc, error);
    tc.reset();
}

#[derive(Clone, Copy)]
enum Stream {
    Out,
    Err,
}

fn install_console(scope: &mut v8::PinScope, global: v8::Local<v8::Object>) -> Result<(), String> {
    let console = v8::Object::new(scope);
    for (name, function) in [
        ("log", v8::Function::new(scope, console_log)),
        ("info", v8::Function::new(scope, console_log)),
        ("debug", v8::Function::new(scope, console_log)),
        ("dir", v8::Function::new(scope, console_dir)),
        ("dirxml", v8::Function::new(scope, console_log)),
        ("table", v8::Function::new(scope, console_dir)),
        ("warn", v8::Function::new(scope, console_error)),
        ("error", v8::Function::new(scope, console_error)),
        ("trace", v8::Function::new(scope, console_trace)),
        ("assert", v8::Function::new(scope, console_assert)),
        ("group", v8::Function::new(scope, console_group)),
        ("groupCollapsed", v8::Function::new(scope, console_group)),
        ("groupEnd", v8::Function::new(scope, console_group_end)),
        ("count", v8::Function::new(scope, console_count)),
        ("countReset", v8::Function::new(scope, console_count_reset)),
        ("time", v8::Function::new(scope, console_time)),
        ("timeLog", v8::Function::new(scope, console_time_log)),
        ("timeEnd", v8::Function::new(scope, console_time_end)),
        ("clear", v8::Function::new(scope, console_clear)),
    ] {
        let key = v8::String::new(scope, name).ok_or("console: name")?;
        let function = function.ok_or("console: function")?;
        function.set_name(key);
        console
            .set(scope, key.into(), function.into())
            .ok_or("console: set")?;
    }
    let key = v8::String::new(scope, "console").ok_or("console: global name")?;
    global
        .define_own_property(
            scope,
            key.into(),
            console.into(),
            v8::PropertyAttribute::DONT_ENUM,
        )
        .ok_or("console: global set")?;
    Ok(())
}

/// Write one console message, indented by the open groups.
fn emit(scope: &v8::PinScope, stream: Stream, message: &str) {
    let indent = scope
        .get_slot::<Rc<HostGlobals>>()
        .map_or(0, |globals| globals.console.indent.get());
    let mut text = String::with_capacity(message.len() + indent + 1);
    for line in message.split('\n') {
        text.extend(std::iter::repeat_n(' ', indent));
        text.push_str(line);
        text.push('\n');
    }
    // A closed or full pipe must not fail the script that logged.
    match stream {
        Stream::Out => {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
        }
        Stream::Err => {
            let mut err = std::io::stderr().lock();
            let _ = err.write_all(text.as_bytes()).and_then(|()| err.flush());
        }
    }
}

fn console_log<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let message = format_args(scope, &args, 0);
    emit(scope, Stream::Out, &message);
}

fn console_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let message = format_args(scope, &args, 0);
    emit(scope, Stream::Err, &message);
}

fn console_dir<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let mut message = String::new();
    inspect::value(scope, args.get(0), &mut message);
    emit(scope, Stream::Out, &message);
}

fn console_trace<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let message = format_args(scope, &args, 0);
    // An error created here carries the caller's stack.
    let stack = v8::String::new(scope, &message).and_then(|message| {
        let error = v8::Exception::error(scope, message).to_object(scope)?;
        let key = v8::String::new(scope, "stack")?;
        let stack = error.get(scope, key.into())?;
        stack.is_string().then(|| stack.to_rust_string_lossy(scope))
    });
    let frames = stack
        .as_deref()
        .and_then(|stack| stack.find("\n    at ").map(|at| &stack[at..]))
        .unwrap_or_default();
    emit(scope, Stream::Err, &format!("Trace: {message}{frames}"));
}

fn console_assert<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.get(0).boolean_value(scope) {
        return;
    }
    let message = if args.length() > 1 {
        format!("Assertion failed: {}", format_args(scope, &args, 1))
    } else {
        "Assertion failed".to_string()
    };
    emit(scope, Stream::Err, &message);
}

fn console_group<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() > 0 {
        let message = format_args(scope, &args, 0);
        emit(scope, Stream::Out, &message);
    }
    if let Some(globals) = scope.get_slot::<Rc<HostGlobals>>() {
        let indent = &globals.console.indent;
        indent.set((indent.get() + 2).min(64));
    }
}

fn console_group_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(globals) = scope.get_slot::<Rc<HostGlobals>>() {
        let indent = &globals.console.indent;
        indent.set(indent.get().saturating_sub(2));
    }
}

/// The label argument of `count` and `time`: `default` when absent.
fn label(scope: &v8::PinScope, args: &v8::FunctionCallbackArguments) -> String {
    let label = args.get(0);
    if label.is_undefined() {
        "default".to_string()
    } else {
        label.to_rust_string_lossy(scope)
    }
}

fn console_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let label = label(scope, &args);
    let Some(globals) = scope.get_slot::<Rc<HostGlobals>>().cloned() else {
        return;
    };
    let count = {
        let mut counts = globals.console.counts.borrow_mut();
        if counts.len() >= MAX_CONSOLE_LABELS && !counts.contains_key(&label) {
            return;
        }
        let count = counts.entry(label.clone()).or_insert(0);
        *count += 1;
        *count
    };
    emit(scope, Stream::Out, &format!("{label}: {count}"));
}

fn console_count_reset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let label = label(scope, &args);
    if let Some(globals) = scope.get_slot::<Rc<HostGlobals>>() {
        globals.console.counts.borrow_mut().remove(&label);
    }
}

fn console_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let label = label(scope, &args);
    if let Some(globals) = scope.get_slot::<Rc<HostGlobals>>() {
        let mut timers = globals.console.timers.borrow_mut();
        if timers.len() < MAX_CONSOLE_LABELS {
            timers.entry(label).or_insert_with(Instant::now);
        }
    }
}

fn console_time_report<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    end: bool,
) {
    let label = label(scope, args);
    let Some(globals) = scope.get_slot::<Rc<HostGlobals>>().cloned() else {
        return;
    };
    let started = if end {
        globals.console.timers.borrow_mut().remove(&label)
    } else {
        globals.console.timers.borrow().get(&label).copied()
    };
    let Some(started) = started else {
        emit(
            scope,
            Stream::Err,
            &format!("Timer '{label}' does not exist"),
        );
        return;
    };
    let mut message = format!("{label}: {}ms", started.elapsed().as_millis());
    if !end && args.length() > 1 {
        message.push(' ');
        message.push_str(&format_args(scope, args, 1));
    }
    emit(scope, Stream::Out, &message);
}

fn console_time_log<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    console_time_report(scope, &args, false);
}

fn console_time_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    console_time_report(scope, &args, true);
}

fn console_clear<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

/// Format the arguments from `first` on as one console message: `%`
/// substitutions of a leading format string, then the rest space-separated.
fn format_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    first: i32,
) -> String {
    let mut out = String::new();
    let mut next = first;
    let head = args.get(first);
    if head.is_string() && args.length() > first + 1 {
        next += 1;
        let format = head.to_rust_string_lossy(scope);
        let mut chars = format.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            let Some(&spec) = chars.peek() else {
                out.push('%');
                break;
            };
            if spec == '%' {
                chars.next();
                out.push('%');
                continue;
            }
            if !matches!(spec, 's' | 'd' | 'i' | 'f' | 'o' | 'O' | 'c') || next >= args.length() {
                out.push('%');
                continue;
            }
            chars.next();
            let arg = args.get(next);
            next += 1;
            match spec {
                's' if arg.is_object() => inspect::value(scope, arg, &mut out),
                's' => out.push_str(&inspect::primitive(scope, arg)),
                'd' | 'i' if arg.is_big_int() => out.push_str(&inspect::primitive(scope, arg)),
                'd' | 'i' | 'f' => {
                    let number = if arg.is_number() {
                        arg.number_value(scope).unwrap_or(f64::NAN)
                    } else if spec == 'f' && arg.is_string() {
                        leading_float(&arg.to_rust_string_lossy(scope))
                    } else {
                        f64::NAN
                    };
                    let number = if spec == 'f' { number } else { number.trunc() };
                    let number = v8::Number::new(scope, number);
                    out.push_str(&inspect::primitive(scope, number.into()));
                }
                'o' | 'O' => inspect::value(scope, arg, &mut out),
                _ => {}
            }
        }
    }
    for index in next..args.length() {
        if !out.is_empty() || index > first {
            out.push(' ');
        }
        let arg = args.get(index);
        if arg.is_string() {
            out.push_str(&arg.to_rust_string_lossy(scope));
        } else {
            inspect::value(scope, arg, &mut out);
        }
    }
    out
}

/// `parseFloat` of `text`: the longest leading decimal literal, else `NaN`.
fn leading_float(text: &str) -> f64 {
    let text = text.trim_start();
    let (sign, digits) = match text.as_bytes().first() {
        Some(b'-') => (-1.0, &text[1..]),
        Some(b'+') => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    if digits.starts_with("Infinity") {
        return sign * f64::INFINITY;
    }
    let bytes = digits.as_bytes();
    let run = |from: usize| {
        bytes[from..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let whole = run(0);
    let mut end = whole;
    let mut fraction = 0;
    if bytes.get(end) == Some(&b'.') {
        fraction = run(end + 1);
        if whole + fraction > 0 {
            end += 1 + fraction;
        }
    }
    if whole + fraction == 0 {
        return f64::NAN;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign_len = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exponent = run(end + 1 + sign_len);
        if exponent > 0 {
            end += 1 + sign_len + exponent;
        }
    }
    sign * digits[..end].parse::<f64>().unwrap_or(f64::NAN)
}

/// Render JS values for the console without running script code: property
/// values come from own data descriptors, accessors print as `[Getter]`.
mod inspect {
    /// Deepest nesting printed; deeper objects print as `[Object]`.
    const MAX_DEPTH: usize = 4;
    /// Most elements or properties printed per object.
    const MAX_ITEMS: u32 = 100;
    /// Most bytes one value may render to.
    const MAX_OUTPUT: usize = 64 * 1024;
    /// A rendered object longer than this breaks across lines.
    const LINE_WIDTH: usize = 80;

    /// A primitive as JS `String()` gives it (`-0` kept).
    pub(super) fn primitive(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> String {
        if value.is_symbol() {
            let description = v8::Local::<v8::Symbol>::try_from(value)
                .ok()
                .and_then(|symbol| symbol.description(scope).to_string(scope))
                .map(|text| text.to_rust_string_lossy(scope))
                .filter(|text| text != "undefined")
                .unwrap_or_default();
            return format!("Symbol({description})");
        }
        if value.is_number() && value.number_value(scope) == Some(0.0) {
            let negative = value.number_value(scope).is_some_and(f64::is_sign_negative);
            return if negative { "-0" } else { "0" }.to_string();
        }
        if value.is_big_int() {
            return format!("{}n", value.to_rust_string_lossy(scope));
        }
        value.to_rust_string_lossy(scope)
    }

    pub(super) fn value<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        out: &mut String,
    ) {
        // A proxy trap or a getter must not turn a log line into a throw.
        v8::tc_scope!(let tc, scope);
        let mut seen = Vec::new();
        let start = out.len();
        render(tc, value, 0, &mut seen, out, start);
        if tc.has_caught() && !tc.has_terminated() {
            tc.reset();
        }
    }

    /// `Date.prototype.toISOString` of a time value, without calling it.
    fn iso_date(time: f64) -> String {
        const DAY_MS: f64 = 86_400_000.0;
        if !time.is_finite() {
            return "Invalid Date".to_string();
        }
        let days = (time / DAY_MS).floor();
        let in_day = (time - days * DAY_MS) as u32;
        // Days since 1970-01-01 to a proleptic Gregorian date (civil-from-days).
        let shifted = days as i64 + 719_468;
        let era = shifted.div_euclid(146_097);
        let day_of_era = shifted.rem_euclid(146_097);
        let year_of_era =
            (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_index = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month_index + 2) / 5 + 1;
        let month = if month_index < 10 {
            month_index + 3
        } else {
            month_index - 9
        };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        let year = match year {
            0..=9999 => format!("{year:04}"),
            _ if year < 0 => format!("-{:06}", -year),
            _ => format!("+{year:06}"),
        };
        format!(
            "{year}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
            in_day / 3_600_000,
            in_day / 60_000 % 60,
            in_day / 1_000 % 60,
            in_day % 1_000
        )
    }

    fn quoted(text: &str, out: &mut String) {
        out.push('"');
        for c in text.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c => out.push(c),
            }
        }
        out.push('"');
    }

    fn render<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        depth: usize,
        seen: &mut Vec<v8::Local<'s, v8::Object>>,
        out: &mut String,
        start: usize,
    ) {
        if out.len() - start > MAX_OUTPUT {
            return;
        }
        if value.is_string() {
            return quoted(&value.to_rust_string_lossy(scope), out);
        }
        if !value.is_object() {
            return out.push_str(&primitive(scope, value));
        }
        // A proxy answers through traps; show what it wraps.
        let value = match v8::Local::<v8::Proxy>::try_from(value) {
            Ok(proxy) => proxy.get_target(scope),
            Err(_) => value,
        };
        let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
            return out.push_str(&primitive(scope, value));
        };
        let name = object.get_constructor_name().to_rust_string_lossy(scope);
        if let Ok(function) = v8::Local::<v8::Function>::try_from(value) {
            let function_name = function.get_name(scope).to_rust_string_lossy(scope);
            out.push_str(&match function_name.as_str() {
                "" => "[Function (anonymous)]".to_string(),
                name => format!("[Function: {name}]"),
            });
            return;
        }
        if value.is_native_error() {
            let stack = v8::String::new(scope, "stack")
                .and_then(|key| object.get_real_named_property(scope, key.into()))
                .filter(|stack| stack.is_string());
            return out.push_str(&match stack {
                Some(stack) => stack.to_rust_string_lossy(scope),
                None => value.to_rust_string_lossy(scope),
            });
        }
        if let Ok(date) = v8::Local::<v8::Date>::try_from(value) {
            return out.push_str(&iso_date(date.value_of()));
        }
        if value.is_reg_exp()
            || value.is_number_object()
            || value.is_string_object()
            || value.is_boolean_object()
            || value.is_big_int_object()
        {
            return out.push_str(&value.to_rust_string_lossy(scope));
        }
        if value.is_promise() {
            return out.push_str("Promise {}");
        }
        if seen.contains(&object) {
            return out.push_str("[Circular]");
        }
        if depth >= MAX_DEPTH {
            out.push_str(if value.is_array() {
                "[Array]"
            } else {
                "[Object]"
            });
            return;
        }
        seen.push(object);
        let mut entries: Vec<String> = Vec::new();
        let mut more = 0;
        let prefix;
        let (open, close);
        if let Ok(array) = v8::Local::<v8::Array>::try_from(value) {
            (open, close) = ('[', ']');
            prefix = String::new();
            let length = array.length();
            for index in 0..length.min(MAX_ITEMS) {
                let mut entry = String::new();
                let key = v8::Integer::new_from_unsigned(scope, index).to_string(scope);
                match key.map(|key| own_data(scope, object, key.into())) {
                    Some(Own::Value(item)) => render(scope, item, depth + 1, seen, &mut entry, 0),
                    Some(Own::Accessor) => entry.push_str("[Getter]"),
                    Some(Own::Absent) | None => entry.push_str("<empty>"),
                }
                entries.push(entry);
            }
            more = length.saturating_sub(MAX_ITEMS);
        } else if let Ok(view) = v8::Local::<v8::TypedArray>::try_from(value) {
            (open, close) = ('[', ']');
            prefix = format!("{name}({}) ", view.length());
            let length = u32::try_from(view.length()).unwrap_or(u32::MAX);
            for index in 0..length.min(MAX_ITEMS) {
                let item = object
                    .get_index(scope, index)
                    .map(|item| primitive(scope, item))
                    .unwrap_or_default();
                entries.push(item);
            }
            more = length.saturating_sub(MAX_ITEMS);
        } else if let Ok(map) = v8::Local::<v8::Map>::try_from(value) {
            (open, close) = ('{', '}');
            prefix = format!("Map({}) ", map.size());
            let pairs = map.as_array(scope);
            let pair_count = pairs.length() / 2;
            for index in 0..pair_count.min(MAX_ITEMS) {
                let mut entry = String::new();
                if let Some(key) = pairs.get_index(scope, index * 2) {
                    render(scope, key, depth + 1, seen, &mut entry, 0);
                }
                entry.push_str(" => ");
                if let Some(item) = pairs.get_index(scope, index * 2 + 1) {
                    render(scope, item, depth + 1, seen, &mut entry, 0);
                }
                entries.push(entry);
            }
            more = pair_count.saturating_sub(MAX_ITEMS);
        } else if let Ok(set) = v8::Local::<v8::Set>::try_from(value) {
            (open, close) = ('{', '}');
            prefix = format!("Set({}) ", set.size());
            let items = set.as_array(scope);
            for index in 0..items.length().min(MAX_ITEMS) {
                let mut entry = String::new();
                if let Some(item) = items.get_index(scope, index) {
                    render(scope, item, depth + 1, seen, &mut entry, 0);
                }
                entries.push(entry);
            }
            more = items.length().saturating_sub(MAX_ITEMS);
        } else {
            (open, close) = ('{', '}');
            prefix = match name.as_str() {
                "Object" => String::new(),
                name => format!("{name} "),
            };
        }
        if !value.is_array() && !value.is_typed_array() {
            let keys = object.get_own_property_names(
                scope,
                v8::GetPropertyNamesArgsBuilder::new()
                    .key_conversion(v8::KeyConversionMode::ConvertToString)
                    .build(),
            );
            if let Some(keys) = keys {
                for index in 0..keys.length().min(MAX_ITEMS) {
                    let Some(key) = keys.get_index(scope, index) else {
                        continue;
                    };
                    let Ok(key_name) = v8::Local::<v8::Name>::try_from(key) else {
                        continue;
                    };
                    let mut entry = key.to_rust_string_lossy(scope);
                    entry.push_str(": ");
                    match own_data(scope, object, key_name) {
                        Own::Value(item) => render(scope, item, depth + 1, seen, &mut entry, 0),
                        Own::Accessor => entry.push_str("[Getter]"),
                        Own::Absent => entry.push_str("undefined"),
                    }
                    entries.push(entry);
                }
                more += keys.length().saturating_sub(MAX_ITEMS);
            }
        }
        seen.pop();
        if more > 0 {
            entries.push(format!("... {more} more items"));
        }
        out.push_str(&prefix);
        if entries.is_empty() {
            out.push(open);
            out.push(close);
            return;
        }
        let width: usize = entries.iter().map(|entry| entry.len() + 2).sum();
        if width <= LINE_WIDTH && entries.iter().all(|entry| !entry.contains('\n')) {
            out.push(open);
            out.push(' ');
            out.push_str(&entries.join(", "));
            out.push(' ');
            out.push(close);
        } else {
            let indent = "  ".repeat(depth + 1);
            out.push(open);
            for entry in &entries {
                out.push('\n');
                out.push_str(&indent);
                out.push_str(&entry.replace('\n', &format!("\n{indent}")));
                out.push(',');
            }
            out.pop();
            out.push('\n');
            out.push_str(&"  ".repeat(depth));
            out.push(close);
        }
    }

    enum Own<'s> {
        Value(v8::Local<'s, v8::Value>),
        Accessor,
        Absent,
    }

    /// The own property `key` of `object` from its descriptor: its value
    /// when it is a data property, without calling an accessor.
    fn own_data<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        key: v8::Local<'s, v8::Name>,
    ) -> Own<'s> {
        let descriptor = object
            .get_own_property_descriptor(scope, key)
            .and_then(|descriptor| v8::Local::<v8::Object>::try_from(descriptor).ok());
        let Some(descriptor) = descriptor else {
            return Own::Absent;
        };
        let Some(value_key) = v8::String::new(scope, "value") else {
            return Own::Absent;
        };
        match descriptor.has_own_property(scope, value_key.into()) {
            Some(true) => descriptor
                .get(scope, value_key.into())
                .map_or(Own::Absent, Own::Value),
            _ => Own::Accessor,
        }
    }
}
