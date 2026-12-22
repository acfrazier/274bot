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

pub(super) fn install_console<'js>(
    scope: &mut Scope<'js>,
    name_function: &FnVal<'js>,
) -> Result<(), String> {
    let console = scope
        .eval("Object.defineProperty(globalThis, 'console', {value: {}, writable: true, configurable: true, enumerable: false}).console")
        .map_err(|_| "console: global set")?
        .as_obj()
        .ok_or("console: global set")?;
    set_functions(
        scope,
        &console,
        name_function,
        &[
            ("log", console_log),
            ("info", console_log),
            ("debug", console_log),
            ("dir", console_dir),
            ("dirxml", console_log),
            ("table", console_dir),
            ("warn", console_error),
            ("error", console_error),
            ("trace", console_trace),
            ("assert", console_assert),
            ("group", console_group),
            ("groupCollapsed", console_group),
            ("groupEnd", console_group_end),
            ("count", console_count),
            ("countReset", console_count_reset),
            ("time", console_time),
            ("timeLog", console_time_log),
            ("timeEnd", console_time_end),
            ("clear", console_clear),
        ],
        "console",
    )
}

/// Write one console message, indented by the open groups.
fn emit(scope: &Scope<'_>, stream: Stream, message: &str) {
    let indent = slot::<HostGlobals>(scope).map_or(0, |globals| globals.console.indent.get());
    let mut text = String::with_capacity(message.len() + indent + 1);
    for line in message.split('\n') {
        text.extend(std::iter::repeat_n(' ', indent));
        text.push_str(line);
        text.push('\n');
    }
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

fn console_log<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    emit(scope, Stream::Out, &format_args(scope, &args, 0));
    Ok(scope.undefined())
}

fn console_error<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    emit(scope, Stream::Err, &format_args(scope, &args, 0));
    Ok(scope.undefined())
}

fn console_dir<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let mut message = String::new();
    inspect::value(scope, args.get(scope, 0), &mut message);
    emit(scope, Stream::Out, &message);
    Ok(scope.undefined())
}

fn console_trace<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let message = format_args(scope, &args, 0);
    let frames = caller_frames(scope, &message);
    emit(scope, Stream::Err, &format!("Trace: {message}{frames}"));
    Ok(scope.undefined())
}

/// The frames of an error created here, which carry the caller's stack.
fn caller_frames(scope: &Scope<'_>, message: &str) -> String {
    let stack = scope
        .new_error(message)
        .as_obj()
        .and_then(|error| error.get(scope, "stack").ok())
        .and_then(|value| value.as_rust_string());
    let frames = stack_frames(stack.as_deref());
    if frames.starts_with("    at ") {
        format!("\n{frames}")
    } else {
        frames.to_owned()
    }
}

/// The stack from its first `at` frame on, or nothing when there is none.
fn stack_frames(stack: Option<&str>) -> &str {
    let Some(stack) = stack else {
        return "";
    };
    if stack.starts_with("    at ") {
        return stack;
    }
    match stack.find("\n    at ") {
        Some(at) => &stack[at..],
        None => "",
    }
}

fn console_assert<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    if args.get(scope, 0).is_truthy() {
        return Ok(scope.undefined());
    }
    let message = if args.len() > 1 {
        format!("Assertion failed: {}", format_args(scope, &args, 1))
    } else {
        "Assertion failed".to_string()
    };
    emit(scope, Stream::Err, &message);
    Ok(scope.undefined())
}

fn console_group<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    if args.len() > 0 {
        let message = format_args(scope, &args, 0);
        emit(scope, Stream::Out, &message);
    }
    if let Some(globals) = slot::<HostGlobals>(scope) {
        let indent = &globals.console.indent;
        indent.set((indent.get() + 2).min(64));
    }
    Ok(scope.undefined())
}

fn console_group_end<'js>(scope: &mut Scope<'js>, _args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    if let Some(globals) = slot::<HostGlobals>(scope) {
        let indent = &globals.console.indent;
        indent.set(indent.get().saturating_sub(2));
    }
    Ok(scope.undefined())
}

/// The label argument of `count` and `time`: `default` when absent.
fn label<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> String {
    let label = args.get(scope, 0);
    if label.is_undefined() {
        "default".to_string()
    } else {
        scope.to_js_string(&label).unwrap_or_default()
    }
}

fn console_count<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let label = label(scope, &args);
    let Some(globals) = slot::<HostGlobals>(scope) else {
        return Ok(scope.undefined());
    };
    let count = {
        let mut counts = globals.console.counts.borrow_mut();
        if counts.len() >= MAX_CONSOLE_LABELS && !counts.contains_key(&label) {
            return Ok(scope.undefined());
        }
        let count = counts.entry(label.clone()).or_insert(0);
        *count += 1;
        *count
    };
    emit(scope, Stream::Out, &format!("{label}: {count}"));
    Ok(scope.undefined())
}

fn console_count_reset<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let label = label(scope, &args);
    if let Some(globals) = slot::<HostGlobals>(scope) {
        globals.console.counts.borrow_mut().remove(&label);
    }
    Ok(scope.undefined())
}

fn console_time<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let label = label(scope, &args);
    if let Some(globals) = slot::<HostGlobals>(scope) {
        let mut timers = globals.console.timers.borrow_mut();
        if timers.len() < MAX_CONSOLE_LABELS {
            timers.entry(label).or_insert_with(Instant::now);
        }
    }
    Ok(scope.undefined())
}

fn console_time_report<'js>(scope: &Scope<'js>, args: &CallArgs<'js>, end: bool) {
    let label = label(scope, args);
    let Some(globals) = slot::<HostGlobals>(scope) else {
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
    if !end && args.len() > 1 {
        message.push(' ');
        message.push_str(&format_args(scope, args, 1));
    }
    emit(scope, Stream::Out, &message);
}

fn console_time_log<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    console_time_report(scope, &args, false);
    Ok(scope.undefined())
}

fn console_time_end<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    console_time_report(scope, &args, true);
    Ok(scope.undefined())
}

fn console_clear<'js>(scope: &mut Scope<'js>, _args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    Ok(scope.undefined())
}
