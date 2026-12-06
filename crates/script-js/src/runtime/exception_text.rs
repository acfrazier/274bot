//! Rendering of V8 exceptions and error objects into the text a host log
//! line or a load failure carries.

/// `<script>:<line>: <message>` for an exception a host call did not catch.
pub(super) fn located_message(scope: &v8::PinScope, message: v8::Local<v8::Message>) -> String {
    let text = message.get(scope).to_rust_string_lossy(scope);
    match message.get_script_resource_name(scope) {
        Some(name) => {
            let name = name.to_rust_string_lossy(scope);
            let line = message.get_line_number(scope).unwrap_or_default();
            format!("{name}:{line}: {text}")
        }
        None => text,
    }
}

/// Whether `value` has `Error.prototype` on its prototype chain (the
/// `instanceof Error` test, without running script code).
fn is_error(scope: &v8::PinScope, value: v8::Local<v8::Value>) -> bool {
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        return false;
    };
    let empty = v8::String::empty(scope);
    let Some(error_prototype) = v8::Exception::error(scope, empty)
        .to_object(scope)
        .and_then(|error| error.get_prototype(scope))
    else {
        return false;
    };
    let mut prototype = object.get_prototype(scope);
    // A proxy in the chain may answer forever; an error's chain is short.
    for _ in 0..64 {
        let Some(current) = prototype else {
            return false;
        };
        if current.strict_equals(error_prototype) {
            return true;
        }
        let Ok(current) = v8::Local::<v8::Object>::try_from(current) else {
            return false;
        };
        prototype = current.get_prototype(scope);
    }
    false
}

/// The own or inherited string property `key`, read without a getter
/// running twice. `None` when it is absent or not a string.
fn string_property(
    scope: &v8::PinScope,
    object: v8::Local<v8::Object>,
    key: &str,
) -> Option<Option<String>> {
    let key = v8::String::new(scope, key)?;
    let value = object.get(scope, key.into())?;
    if value.is_undefined() {
        Some(None)
    } else if value.is_string() {
        Some(Some(value.to_rust_string_lossy(scope)))
    } else {
        None
    }
}

/// `error.message` when `exception` is an `Error` with string `name` and
/// `message` properties.
pub(crate) fn error_message(
    scope: &mut v8::PinScope,
    exception: v8::Local<v8::Value>,
) -> Option<String> {
    // The reads below may run a getter; what it throws is not this error.
    v8::tc_scope!(let scope, scope);
    if !is_error(scope, exception) {
        return None;
    }
    let object = v8::Local::<v8::Object>::try_from(exception).ok()?;
    string_property(scope, object, "name")?;
    string_property(scope, object, "message")?
}

/// V8's own one-line text of `exception` (`Uncaught <value>`).
pub(crate) fn exception_message(scope: &v8::PinScope, exception: v8::Local<v8::Value>) -> String {
    let message = v8::Exception::create_message(scope, exception);
    message.get(scope).to_rust_string_lossy(scope)
}

/// Render a thrown value for a log line.
///
/// An `Error` with stack frames is its stack. Any other `Error` is
/// `Uncaught <name>: <message>` followed by the source position when V8
/// knows one (a syntax error). Any other value is V8's `Uncaught <value>`.
/// `in_promise` marks an unhandled rejection.
pub(crate) fn render_exception(
    scope: &mut v8::PinScope,
    exception: v8::Local<v8::Value>,
    in_promise: bool,
) -> String {
    // The reads below may run a getter; what it throws is not this error.
    v8::tc_scope!(let tc, scope);
    render_exception_caught(tc, exception, in_promise)
}

fn render_exception_caught(
    scope: &v8::PinScope,
    exception: v8::Local<v8::Value>,
    in_promise: bool,
) -> String {
    let prefix = if in_promise {
        "Uncaught (in promise)"
    } else {
        "Uncaught"
    };
    let message = v8::Exception::create_message(scope, exception);
    let object = v8::Local::<v8::Object>::try_from(exception)
        .ok()
        .filter(|_| is_error(scope, exception));
    let Some(object) = object else {
        return render_non_error(scope, message, prefix);
    };
    render_error_object(scope, message, object, prefix)
}

/// A thrown value that is not an error object: V8's own message, with its
/// `Uncaught` prefix replaced by the caller's.
fn render_non_error(scope: &v8::PinScope, message: v8::Local<v8::Message>, prefix: &str) -> String {
    let text = message.get(scope).to_rust_string_lossy(scope);
    match text.strip_prefix("Uncaught ") {
        Some(rest) => format!("{prefix} {rest}"),
        None => text,
    }
}

fn render_error_object(
    scope: &v8::PinScope,
    message: v8::Local<v8::Message>,
    object: v8::Local<v8::Object>,
    prefix: &str,
) -> String {
    // A name or message that is present but not a string hides both, as a
    // typed read of `{ name, message }` does.
    let (name, text) = match (
        string_property(scope, object, "name"),
        string_property(scope, object, "message"),
    ) {
        (Some(name), Some(text)) => (name, text),
        _ => (None, None),
    };
    let stack = string_property(scope, object, "stack").flatten();
    if let Some(stack) = stack.filter(|stack| stack.lines().nth(1).is_some()) {
        return stack;
    }
    let name = name.unwrap_or_else(|| "Error".into());
    let text = text.unwrap_or_default();
    let rendered = describe_error(prefix, &name, &text);
    with_script_location(scope, message, rendered)
}

fn describe_error(prefix: &str, name: &str, text: &str) -> String {
    match (name.is_empty(), text.is_empty()) {
        (false, false) => format!("{prefix} {name}: {text}"),
        (false, true) => format!("{prefix} {name}"),
        (true, false) => format!("{prefix} {text}"),
        (true, true) => prefix.to_string(),
    }
}

/// Appends `at resource:line:column` when V8 knows the script location.
fn with_script_location(
    scope: &v8::PinScope,
    message: v8::Local<v8::Message>,
    mut rendered: String,
) -> String {
    if let Some(resource) = message
        .get_script_resource_name(scope)
        .filter(|resource| resource.is_string())
    {
        let resource = resource.to_rust_string_lossy(scope);
        if let Some(line) = message.get_line_number(scope) {
            let column = message.get_start_column() + 1;
            rendered.push_str(&format!("\n    at {resource}:{line}:{column}"));
        }
    }
    rendered
}
