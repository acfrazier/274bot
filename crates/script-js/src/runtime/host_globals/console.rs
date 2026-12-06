use super::*;
#[derive(Default)]
pub(super) struct Console {
    /// Columns the open `console.group`s indent by.
    indent: Cell<usize>,
    counts: RefCell<HashMap<String, u64>>,
    timers: RefCell<HashMap<String, Instant>>,
}

/// Most labels `console.count` and `console.time` remember.
pub(super) const MAX_CONSOLE_LABELS: usize = 256;

#[derive(Clone, Copy)]
pub(super) enum Stream {
    Out,
    Err,
}

pub(super) fn install_console(
    scope: &mut v8::PinScope,
    global: v8::Local<v8::Object>,
) -> Result<(), String> {
    let console = v8::Object::new(scope);
    install_console_output(scope, console)?;
    install_console_groups(scope, console)?;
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

/// The output methods of `console`: `log` through `assert`.
fn install_console_output<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    console: v8::Local<v8::Object>,
) -> Result<(), String> {
    let methods = [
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
    ];
    set_functions(scope, console, methods, "console")
}

/// The grouping, counting and timing methods of `console`: `group` through `clear`.
fn install_console_groups<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    console: v8::Local<v8::Object>,
) -> Result<(), String> {
    let methods = [
        ("group", v8::Function::new(scope, console_group)),
        ("groupCollapsed", v8::Function::new(scope, console_group)),
        ("groupEnd", v8::Function::new(scope, console_group_end)),
        ("count", v8::Function::new(scope, console_count)),
        ("countReset", v8::Function::new(scope, console_count_reset)),
        ("time", v8::Function::new(scope, console_time)),
        ("timeLog", v8::Function::new(scope, console_time_log)),
        ("timeEnd", v8::Function::new(scope, console_time_end)),
        ("clear", v8::Function::new(scope, console_clear)),
    ];
    set_functions(scope, console, methods, "console")
}

/// Write one console message, indented by the open groups.
pub(super) fn emit(scope: &v8::PinScope, stream: Stream, message: &str) {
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

pub(super) fn console_log<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let message = format_args(scope, &args, 0);
    emit(scope, Stream::Out, &message);
}

pub(super) fn console_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let message = format_args(scope, &args, 0);
    emit(scope, Stream::Err, &message);
}

pub(super) fn console_dir<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let mut message = String::new();
    inspect::value(scope, args.get(0), &mut message);
    emit(scope, Stream::Out, &message);
}

pub(super) fn console_trace<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let message = format_args(scope, &args, 0);
    let frames = caller_frames(scope, &message);
    emit(scope, Stream::Err, &format!("Trace: {message}{frames}"));
}

/// The frames of an error created here, which carry the caller's stack.
fn caller_frames<'s>(scope: &mut v8::PinScope<'s, '_>, message: &str) -> String {
    let stack = v8::String::new(scope, message).and_then(|message| {
        let error = v8::Exception::error(scope, message).to_object(scope)?;
        let key = v8::String::new(scope, "stack")?;
        let stack = error.get(scope, key.into())?;
        if stack.is_string() {
            Some(stack.to_rust_string_lossy(scope))
        } else {
            None
        }
    });
    stack_frames(stack.as_deref()).to_string()
}

/// The stack from its first `at` frame on, or nothing when there is none.
fn stack_frames(stack: Option<&str>) -> &str {
    let Some(stack) = stack else {
        return "";
    };
    match stack.find("\n    at ") {
        Some(at) => &stack[at..],
        None => "",
    }
}

pub(super) fn console_assert<'s>(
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

pub(super) fn console_group<'s>(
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

pub(super) fn console_group_end<'s>(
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
pub(super) fn label(scope: &v8::PinScope, args: &v8::FunctionCallbackArguments) -> String {
    let label = args.get(0);
    if label.is_undefined() {
        "default".to_string()
    } else {
        label.to_rust_string_lossy(scope)
    }
}

pub(super) fn console_count<'s>(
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

pub(super) fn console_count_reset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let label = label(scope, &args);
    if let Some(globals) = scope.get_slot::<Rc<HostGlobals>>() {
        globals.console.counts.borrow_mut().remove(&label);
    }
}

pub(super) fn console_time<'s>(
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

pub(super) fn console_time_report<'s>(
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

pub(super) fn console_time_log<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    console_time_report(scope, &args, false);
}

pub(super) fn console_time_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    console_time_report(scope, &args, true);
}

pub(super) fn console_clear<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}
