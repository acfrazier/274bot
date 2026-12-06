use super::super::{js_i32, js_to_string, object_i32, set_key, v8_str, PENDING};
use super::interfaces::widget_rows_under;
use super::objects::{new_object, ClientAdapterObjectShape};
use super::values::{bool_property, property, set_bool, set_i32, set_number};
use std::collections::HashMap;

pub(super) fn main_modal_button_near_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    label: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let root = object_i32(scope, snapshot, "main_modal_id")?.unwrap_or(-1);
    if root < 0 {
        return Ok(v8::Integer::new(scope, -1).into());
    }
    let wanted = js_to_string(scope, label)?.to_lowercase();
    let rows = widget_rows_under(scope, facts, root)?;
    let Some(text) = rows
        .iter()
        .find(|row| row_text_contains(scope, **row, &wanted))
    else {
        return Ok(v8::Integer::new(scope, -1).into());
    };
    let text_x = object_i32(scope, *text, "x")?.unwrap_or(0);
    let text_y = object_i32(scope, *text, "y")?.unwrap_or(0);
    let text_w = object_i32(scope, *text, "width")?.unwrap_or(0);
    let text_h = object_i32(scope, *text, "height")?.unwrap_or(0);
    let (tx, ty) = widget_centre(text_x, text_w, text_y, text_h);
    let closest = nearest_modal_button(scope, &rows, tx, ty)?;
    Ok(v8::Integer::new(scope, closest.map_or(-1, |(_, id)| id)).into())
}

/// Whether the row is a type-4 text row whose lowercased text contains
/// `wanted`.
pub(super) fn row_text_contains<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Value>,
    wanted: &str,
) -> bool {
    object_i32(scope, row, "type_").ok().flatten() == Some(4)
        && property(scope, row, "text").ok().is_some_and(|value| {
            value.is_string()
                && value
                    .to_rust_string_lossy(scope)
                    .to_lowercase()
                    .contains(wanted)
        })
}

/// The centre of a widget rectangle as `(x, y)`.
pub(super) fn widget_centre(x: i32, width: i32, y: i32, height: i32) -> (f64, f64) {
    let tx = f64::from(x) + f64::from(width) / 2.0;
    let ty = f64::from(y) + f64::from(height) / 2.0;
    (tx, ty)
}

/// The `(distance, component_id)` of the type-1/2/5 button whose centre is
/// closest to `(tx, ty)`, when there is one.
pub(super) fn nearest_modal_button<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: &[v8::Local<'s, v8::Value>],
    tx: f64,
    ty: f64,
) -> Result<Option<(f64, i32)>, String> {
    let mut closest: Option<(f64, i32)> = None;
    for row in rows {
        if !matches!(object_i32(scope, *row, "button_type")?, Some(1 | 2 | 5)) {
            continue;
        }
        let x = f64::from(object_i32(scope, *row, "x")?.unwrap_or(0))
            + f64::from(object_i32(scope, *row, "width")?.unwrap_or(0)) / 2.0;
        let y = f64::from(object_i32(scope, *row, "y")?.unwrap_or(0))
            + f64::from(object_i32(scope, *row, "height")?.unwrap_or(0)) / 2.0;
        let distance = (x - tx).hypot(y - ty);
        let id = object_i32(scope, *row, "component_id")?.unwrap_or(-1);
        if closest.is_none_or(|(best, _)| distance < best) {
            closest = Some((distance, id));
        }
    }
    Ok(closest)
}

pub(super) fn modal_buttons<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    root: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let root = js_i32(scope, root)?.unwrap_or(-1);
    let rows = widget_rows_under(scope, facts, root)?;
    let mut hidden = HashMap::with_capacity(rows.len());
    let output = v8::Array::new(scope, 0);
    let mut out_index = 0;
    for row in rows {
        let id = object_i32(scope, row, "component_id")?.unwrap_or(-1);
        let parent = object_i32(scope, row, "parent_id")?.unwrap_or(-1);
        let inherited = hidden.get(&parent).copied().unwrap_or(false);
        let is_hidden = inherited || bool_property(scope, row, "hidden")?;
        hidden.insert(id, is_hidden);
        let button_type = object_i32(scope, row, "button_type")?.unwrap_or(0);
        if button_type <= 0 || button_type == 3 {
            continue;
        }
        let item = modal_button_item(scope, row, id, is_hidden, button_type)?;
        output
            .set_index(scope, out_index, item.into())
            .ok_or_else(|| PENDING.to_string())?;
        out_index += 1;
    }
    Ok(output.into())
}

/// One posted modal button as the adapter object.
pub(super) fn modal_button_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Value>,
    id: i32,
    is_hidden: bool,
    button_type: i32,
) -> Result<v8::Local<'s, v8::Object>, String> {
    let text = property(scope, row, "text")?;
    let label = if text.is_string() {
        text
    } else {
        v8_str(scope, "")?
    };
    let menu = property(scope, row, "button_text")?;
    let menu = if menu.is_string() {
        menu
    } else {
        v8_str(scope, "")?
    };
    let item = new_object(scope, ClientAdapterObjectShape::ModalButton)?;
    set_i32(scope, item, "comId", id);
    set_key(scope, item, "label", label);
    set_key(scope, item, "menu", menu);
    set_bool(scope, item, "hidden", is_hidden);
    set_bool(scope, item, "pause", button_type == 6);
    Ok(item)
}

pub(super) fn modal_close_observation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let attached = bool_property(scope, facts, "attached")?;
    let ingame = bool_property(scope, snapshot, "ingame")?;
    let session = property(scope, facts, "session_generation")?;
    let generation = property(scope, facts, "modal_close_generation")?;
    let session_number = session.number_value(scope).unwrap_or(f64::NAN);
    let generation_number = generation.number_value(scope).unwrap_or(f64::NAN);
    let context = scope.get_current_context();
    let global = context.global(scope);
    let state_key = v8_str(scope, "__rs2b0t_client_adapter_modal_session")?;
    if !attached
        || !ingame
        || !is_safe_generation(session_number)
        || !is_safe_generation(generation_number)
        || session_number < 0.0
        || generation_number < 0.0
    {
        clear_modal_session(scope, global, state_key)?;
        return Ok(v8::null(scope).into());
    }
    let token = modal_session_token(scope, &global, state_key, session_number)?;
    let state = new_object(scope, ClientAdapterObjectShape::ModalCloseState)?;
    set_number(scope, state, "session_generation", session_number);
    set_key(scope, state, "token", token);
    global
        .set(scope, state_key, state.into())
        .ok_or_else(|| PENDING.to_string())?;
    let result = new_object(scope, ClientAdapterObjectShape::ModalCloseObservation)?;
    set_key(scope, result, "session", token);
    set_number(scope, result, "generation", generation_number);
    Ok(result.into())
}

/// Clears this isolate's modal-close session state.
pub(super) fn clear_modal_session<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    state_key: v8::Local<'s, v8::Value>,
) -> Result<(), String> {
    let null = v8::null(scope);
    global
        .set(scope, state_key, null.into())
        .ok_or_else(|| PENDING.to_string())
        .map(|_| ())
}

/// Whether a posted generation reads as a finite, integral, safe-integer
/// non-negative number.
pub(super) fn is_safe_generation(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

/// The token for the current modal-close session: the stored token when the
/// same session generation was already stored, else a fresh symbol.
pub(super) fn modal_session_token<'g>(
    scope: &mut v8::PinScope<'g, '_>,
    global: &v8::Local<'g, v8::Object>,
    state_key: v8::Local<'g, v8::Value>,
    session_number: f64,
) -> Result<v8::Local<'g, v8::Value>, String> {
    let previous = global
        .get(scope, state_key)
        .ok_or_else(|| PENDING.to_string())?;
    let previous_session = property(scope, previous, "session_generation")?;
    let previous_session = previous_session.number_value(scope).unwrap_or(f64::NAN);
    if previous.is_object() && previous_session == session_number {
        return property(scope, previous, "token");
    }
    let description =
        v8::String::new(scope, "client-adapter-session").ok_or_else(|| PENDING.to_string())?;
    Ok(v8::Symbol::new(scope, Some(description)).into())
}
