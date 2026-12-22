//! The paint stepper: a `◀ label: value ▶` row. A click on an arrow moves the
//! current value through the option list; the middle button only displays it.

use super::js::{
    clear_paint_click, js_property, js_string, js_string_arg, record_buttons, set_property,
};
use super::list::pending_rows;
use super::state::STATE;
use super::{BUTTON_H, BUTTON_TRAIL};
use crate::js_engine::{Arr, CallArgs, Scope, Val};
use crate::materialize::callback_v8 as cb;

/// The JS values one native paint stepper operation receives.
struct StepperArgs<'js> {
    record: Val<'js>,
    id: Val<'js>,
    label: Val<'js>,
    values: Val<'js>,
    current: Val<'js>,
    pending: Val<'js>,
    host: Val<'js>,
}

/// `stepper(record, id, label, values, current, pending, host)`.
pub(super) fn run<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> Result<Val<'js>, String> {
    stepper(
        scope,
        StepperArgs {
            record: args.get(scope, 1),
            id: args.get(scope, 2),
            label: args.get(scope, 3),
            values: args.get(scope, 4),
            current: args.get(scope, 5),
            pending: args.get(scope, 6),
            host: args.get(scope, 7),
        },
    )
}

fn stepper<'js>(scope: &Scope<'js>, args: StepperArgs<'js>) -> Result<Val<'js>, String> {
    let StepperArgs {
        record,
        id,
        label,
        values,
        current,
        pending,
        host,
    } = args;
    pending_rows(scope, &pending);
    if STATE.with(|s| s.borrow().collapsed) {
        return Ok(scope.null());
    }
    let Some(options) = stepper_options_array(&values)? else {
        return Ok(scope.null());
    };
    if options.len() == 0 {
        return Ok(scope.null());
    }
    let id = js_string_arg(scope, &id);
    let label = js_string_arg(scope, &label);
    let current_text = js_string_arg(scope, &current);
    let current = scope
        .string(&current_text)
        .map_err(|_| "paint stepper current string allocation failed".to_string())?;
    let buttons = record_buttons(scope, &record)?;
    add_stepper_buttons(scope, &buttons, &id, &label, &current_text)?;
    let delta = stepper_delta(scope, &host, &id)?;
    if delta == 0 {
        return Ok(scope.null());
    }
    select_option(scope, &options, &current, delta)
}

/// Appends the prev, middle and next buttons, then spends the button row.
fn add_stepper_buttons<'js>(
    scope: &Scope<'js>,
    buttons: &Arr<'js>,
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
        let button = new_stepper_button(scope, button_id, text)?;
        buttons
            .set(scope, buttons.len(), button)
            .map_err(|_| "paint stepper button append failed".to_string())?;
    }
    STATE.with(|s| s.borrow_mut().consume(BUTTON_H + BUTTON_TRAIL));
    Ok(())
}

/// The arrow the user clicked since the last frame: -1 for prev, 1 for next,
/// 0 otherwise. A consumed arrow click is cleared from the host.
fn stepper_delta<'js>(scope: &Scope<'js>, host: &Val<'js>, id: &str) -> Result<i64, String> {
    let prev_id = format!("step:{id}:prev");
    let next_id = format!("step:{id}:next");
    let host_object = host
        .as_obj()
        .ok_or_else(|| "paint click host is not an object".to_string())?;
    let click = js_property(scope, &host_object.as_val(), "paintClick")?;
    let click = click.is_string().then(|| js_string_arg(scope, &click));
    if click.as_deref() == Some(prev_id.as_str()) {
        clear_paint_click(scope, &host_object)?;
        Ok(-1)
    } else if click.as_deref() == Some(next_id.as_str()) {
        clear_paint_click(scope, &host_object)?;
        Ok(1)
    } else {
        Ok(0)
    }
}

/// Moves the current option by `delta`, wrapping at both ends. The current
/// value is matched case-insensitively; a value not in the list maps to the
/// first option.
fn select_option<'js>(
    scope: &Scope<'js>,
    options: &Arr<'js>,
    current: &Val<'js>,
    delta: i64,
) -> Result<Val<'js>, String> {
    let option_count = options.len();
    let current_lower = js_lowercase(scope, current)?;
    let mut index = 0;
    for candidate_index in 0..option_count {
        let option = stepper_option(scope, options, candidate_index)?;
        let option_lower = js_lowercase(scope, &option)?;
        if option_lower.strict_equals(&current_lower) {
            index = candidate_index;
            break;
        }
    }
    let len = option_count as i64;
    let target = (index as i64 + delta).rem_euclid(len) as usize;
    options
        .get(scope, target)
        .map_err(|_| "paint stepper selected option lookup failed".to_string())
}

fn new_stepper_button<'js>(scope: &Scope<'js>, id: &str, label: &str) -> Result<Val<'js>, String> {
    let button = scope
        .new_object()
        .map_err(|_| "paint stepper button allocation failed".to_string())?;
    let id = js_string(scope, id)?;
    set_property(scope, &button, "id", id)?;
    let label = js_string(scope, label)?;
    set_property(scope, &button, "label", label)?;
    Ok(button.into_val())
}

fn js_lowercase<'js>(scope: &Scope<'js>, value: &Val<'js>) -> Result<Val<'js>, String> {
    cb::call_method(
        scope,
        value,
        "toLowerCase",
        &[],
        "paint stepper lowercase method",
    )
    .map_err(|_| "paint stepper lowercase call failed".to_string())
}

fn stepper_options_array<'js>(value: &Val<'js>) -> Result<Option<Arr<'js>>, String> {
    if value.is_null_or_undefined() {
        return Ok(None);
    }
    value
        .as_arr()
        .map(Some)
        .ok_or_else(|| "expected paint stepper options".to_string())
}

fn stepper_option<'js>(
    scope: &Scope<'js>,
    options: &Arr<'js>,
    index: usize,
) -> Result<Val<'js>, String> {
    let item = options
        .get(scope, index)
        .map_err(|_| "paint stepper option lookup failed".to_string())?;
    if item.is_null_or_undefined() {
        return js_string(scope, "");
    }
    match scope.to_js_string(&item) {
        Ok(text) => js_string(scope, &text),
        Err(_) => js_string(scope, ""),
    }
}
