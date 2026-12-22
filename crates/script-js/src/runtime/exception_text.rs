//! Rendering of JS exceptions and error objects into the text a host log line
//! or a load failure carries.

use crate::js_engine::{Obj, Scope, Val};

/// Whether `value` has `Error.prototype` on its prototype chain (the
/// `instanceof Error` test, without running script code).
fn is_error<'js>(scope: &Scope<'js>, value: &Val<'js>) -> bool {
    if value.is_error() {
        return true;
    }
    let Some(object) = value.as_obj() else {
        return false;
    };
    let Some(error_prototype) = scope
        .new_error("")
        .as_obj()
        .and_then(|err| err.get_prototype())
    else {
        return false;
    };
    let mut prototype = object.get_prototype();
    for _ in 0..64 {
        let Some(current) = prototype else {
            return false;
        };
        if current.strict_equals(&error_prototype) {
            return true;
        }
        prototype = current.get_prototype();
    }
    false
}

/// The own or inherited string property `key`, read without a getter running
/// twice. `None` when absent/throwing or not a string; `Some(None)` when
/// `undefined`.
fn string_property<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    key: &str,
) -> Option<Option<String>> {
    let value = object.get(scope, key).ok()?;
    if value.is_undefined() {
        Some(None)
    } else {
        value.as_rust_string().map(Some)
    }
}

/// `error.message` when `exception` is an `Error` with string `name` and
/// `message` properties.
pub(crate) fn error_message<'js>(scope: &Scope<'js>, exception: &Val<'js>) -> Option<String> {
    if !is_error(scope, exception) {
        return None;
    }
    let object = exception.as_obj()?;
    string_property(scope, &object, "name")?;
    string_property(scope, &object, "message")?
}

/// One-line text of `exception` (`Uncaught <value>`).
pub(crate) fn exception_message<'js>(scope: &Scope<'js>, exception: &Val<'js>) -> String {
    if let Some(object) = exception.as_obj().filter(|_| is_error(scope, exception)) {
        let name = string_property(scope, &object, "name")
            .flatten()
            .unwrap_or_else(|| "Error".to_owned());
        let text = string_property(scope, &object, "message")
            .flatten()
            .unwrap_or_default();
        return describe_error("Uncaught", &name, &text);
    }
    let shown = scope
        .to_js_string(exception)
        .unwrap_or_else(|_| "<unprintable>".to_owned());
    format!("Uncaught {shown}")
}

/// Render a thrown value for a log line.
pub(crate) fn render_exception<'js>(
    scope: &Scope<'js>,
    exception: &Val<'js>,
    in_promise: bool,
) -> String {
    let prefix = if in_promise {
        "Uncaught (in promise)"
    } else {
        "Uncaught"
    };
    let Some(object) = exception.as_obj().filter(|_| is_error(scope, exception)) else {
        let shown = scope
            .to_js_string(exception)
            .unwrap_or_else(|_| "<unprintable>".to_owned());
        return format!("{prefix} {shown}");
    };
    let (name, text) = match (
        string_property(scope, &object, "name"),
        string_property(scope, &object, "message"),
    ) {
        (Some(name), Some(text)) => (name, text),
        _ => (None, None),
    };
    let name = name.unwrap_or_else(|| "Error".to_owned());
    let text = text.unwrap_or_default();
    let stack = string_property(scope, &object, "stack").flatten();
    if let Some(stack) = stack.filter(|s| !s.trim().is_empty()) {
        // QuickJS `error.stack` contains only the frame lines (without header).
        let stack = stack.trim_end();
        if stack.starts_with("    at ") || stack.starts_with("at ") {
            let bare = describe_error("", &name, &text);
            return format!("{bare}\n{stack}");
        }
        return stack.to_owned();
    }
    describe_error(prefix, &name, &text)
}

fn describe_error(prefix: &str, name: &str, text: &str) -> String {
    let body = match (name.is_empty(), text.is_empty()) {
        (false, false) => format!("{name}: {text}"),
        (false, true) => name.to_owned(),
        (true, false) => text.to_owned(),
        (true, true) => String::new(),
    };
    match (prefix.is_empty(), body.is_empty()) {
        (true, _) => body,
        (false, true) => prefix.to_owned(),
        (false, false) => format!("{prefix} {body}"),
    }
}
