//! The paint stepper: a `◀ label: value ▶` row. A click on an arrow moves the
//! current value through the option list; the middle button only displays it.

use super::js::{
    clear_paint_click, js_property, js_string, js_string_arg, record_buttons, set_property,
};
use super::list::pending_rows;
use super::state::{shape_cache, PaintChromeShapes, STATE};
use super::{BUTTON_H, BUTTON_TRAIL};
use std::rc::Rc;

/// The JS values one native paint stepper operation receives.
struct StepperArgs<'s> {
    record: v8::Local<'s, v8::Value>,
    id: v8::Local<'s, v8::Value>,
    label: v8::Local<'s, v8::Value>,
    values: v8::Local<'s, v8::Value>,
    current: v8::Local<'s, v8::Value>,
    pending: v8::Local<'s, v8::Value>,
    host: v8::Local<'s, v8::Value>,
}

/// `stepper(record, id, label, values, current, pending, host)`.
pub(super) fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    stepper(
        scope,
        StepperArgs {
            record: args.get(1),
            id: args.get(2),
            label: args.get(3),
            values: args.get(4),
            current: args.get(5),
            pending: args.get(6),
            host: args.get(7),
        },
    )
}

fn stepper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: StepperArgs<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let StepperArgs {
        record,
        id,
        label,
        values,
        current,
        pending,
        host,
    } = args;
    pending_rows(scope, pending);
    if STATE.with(|s| s.borrow().collapsed) {
        return Ok(v8::null(scope).into());
    }
    let Some(options) = stepper_options_array(scope, values)? else {
        return Ok(v8::null(scope).into());
    };
    if options.length() == 0 {
        return Ok(v8::null(scope).into());
    }
    let id = js_string_arg(scope, id);
    let label = js_string_arg(scope, label);
    let current_text = js_string_arg(scope, current);
    let current = v8::String::new(scope, &current_text)
        .ok_or_else(|| "paint stepper current string allocation failed".to_string())?;
    let shapes = shape_cache(scope)?;
    let template = v8::Local::new(scope, &shapes.stepper_button);
    let buttons = record_buttons(scope, record)?;
    add_stepper_buttons(scope, buttons, template, &id, &label, &current_text)?;
    let delta = stepper_delta(scope, host, &id)?;
    if delta == 0 {
        return Ok(v8::null(scope).into());
    }
    select_option(scope, &shapes, options, current, delta)
}

/// Appends the prev, middle and next buttons, then spends the button row.
fn add_stepper_buttons<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    buttons: v8::Local<'s, v8::Array>,
    template: v8::Local<'s, v8::ObjectTemplate>,
    id: &str,
    label: &str,
    current_text: &str,
) -> Result<(), String> {
    let middle = format!("{label}: {current_text}");
    let prev_id = format!("step:{id}:prev");
    let mid_id = format!("step:{id}:mid");
    let next_id = format!("step:{id}:next");
    for (button_id, text) in [
        (prev_id.as_str(), "◀"),
        (mid_id.as_str(), middle.as_str()),
        (next_id.as_str(), "▶"),
    ] {
        let button = new_stepper_button(scope, template, button_id, text)?;
        buttons
            .set_index(scope, buttons.length(), button.into())
            .ok_or_else(|| "paint stepper button append failed".to_string())?;
    }
    STATE.with(|s| s.borrow_mut().consume(BUTTON_H + BUTTON_TRAIL));
    Ok(())
}

/// The arrow the user clicked since the last frame: -1 for prev, 1 for next,
/// 0 otherwise. A consumed arrow click is cleared from the host.
fn stepper_delta<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: v8::Local<'s, v8::Value>,
    id: &str,
) -> Result<i64, String> {
    let prev_id = format!("step:{id}:prev");
    let next_id = format!("step:{id}:next");
    let host_object = v8::Local::<v8::Object>::try_from(host)
        .map_err(|_| "paint click host is not an object".to_string())?;
    let click = js_property(scope, host_object.into(), "paintClick")?;
    let click = click.is_string().then(|| js_string_arg(scope, click));
    if click.as_deref() == Some(prev_id.as_str()) {
        clear_paint_click(scope, host_object)?;
        Ok(-1)
    } else if click.as_deref() == Some(next_id.as_str()) {
        clear_paint_click(scope, host_object)?;
        Ok(1)
    } else {
        // The upstream display-only middle click remains pending.
        Ok(0)
    }
}

/// Moves the current option by `delta`, wrapping at both ends. The current
/// value is matched case-insensitively; a value not in the list maps to the
/// first option.
fn select_option<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shapes: &Rc<PaintChromeShapes>,
    options: v8::Local<'s, v8::Array>,
    current: v8::Local<'s, v8::String>,
    delta: i64,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let option_count = options.length();
    let method_key = v8::Local::new(scope, &shapes.lowercase_method_key);
    let current_lower = js_lowercase(scope, current, method_key)?;
    let mut index = 0;
    for candidate_index in 0..option_count {
        let option = stepper_option(scope, options, candidate_index)?;
        let option_lower = js_lowercase(scope, option, method_key)?;
        if option_lower.strict_equals(current_lower) {
            index = candidate_index;
            break;
        }
    }
    let len = i64::from(option_count);
    let target = (i64::from(index) + delta).rem_euclid(len) as u32;
    options
        .get_index(scope, target)
        .ok_or_else(|| "paint stepper selected option lookup failed".to_string())
}

fn new_stepper_button<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    template: v8::Local<'s, v8::ObjectTemplate>,
    id: &str,
    label: &str,
) -> Result<v8::Local<'s, v8::Object>, String> {
    let button = template
        .new_instance(scope)
        .ok_or_else(|| "paint stepper button allocation failed".to_string())?;
    let id = js_string(scope, id)?;
    set_property(scope, button, "id", id)?;
    let label = js_string(scope, label)?;
    set_property(scope, button, "label", label)?;
    Ok(button)
}

fn js_lowercase<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::String>,
    method_key: v8::Local<'s, v8::String>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let receiver: v8::Local<v8::Value> = value.into();
    let boxed = receiver
        .to_object(scope)
        .ok_or_else(|| "paint stepper string conversion failed".to_string())?;
    let method = boxed
        .get(scope, method_key.into())
        .ok_or_else(|| "paint stepper lowercase lookup failed".to_string())?;
    let method = v8::Local::<v8::Function>::try_from(method)
        .map_err(|_| "paint stepper lowercase method is not callable".to_string())?;
    method
        .call(scope, receiver, &[])
        .ok_or_else(|| "paint stepper lowercase call failed".to_string())
}

fn stepper_options_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<Option<v8::Local<'s, v8::Array>>, String> {
    if value.is_null_or_undefined() {
        return Ok(None);
    }
    value
        .to_object(scope)
        .and_then(|object| v8::Local::<v8::Array>::try_from(object).ok())
        .map(Some)
        .ok_or_else(|| "expected paint stepper options".to_string())
}

fn stepper_option<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    options: v8::Local<'s, v8::Array>,
    index: u32,
) -> Result<v8::Local<'s, v8::String>, String> {
    let item = options
        .get_index(scope, index)
        .ok_or_else(|| "paint stepper option lookup failed".to_string())?;
    if item.is_null_or_undefined() {
        return v8::String::new(scope, "")
            .ok_or_else(|| "paint stepper option string allocation failed".to_string());
    }
    item.to_string(scope)
        .or_else(|| v8::String::new(scope, ""))
        .ok_or_else(|| "paint stepper option string allocation failed".to_string())
}
