//! Modal, chat and trade-screen readers: the open modal's id, texts and buttons,
//! the chat options, the trade confirm and duel offers, and the modal close state.

use super::*;

/// A modal id as the shim read it: a number, else `-1`.
pub(super) fn modal_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    key: &str,
) -> Result<f64, String> {
    let value = property(scope, snapshot, key)?;
    if value.is_number() {
        value.number_value(scope).ok_or_else(|| PENDING.to_string())
    } else {
        Ok(-1.0)
    }
}

pub(super) fn modals<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let object = new_object(scope, ClientAdapterObjectShape::Modals)?;
    for (key, source) in [
        ("main", "main_modal_id"),
        ("chat", "chat_modal_id"),
        ("side", "side_modal_id"),
    ] {
        let value = property(scope, snapshot, source)?;
        let value = js_i32(scope, value)?.unwrap_or(-1);
        set_i32(scope, object, key, value);
    }
    Ok(object.into())
}

pub(super) fn chat_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let source = property(scope, snapshot, "chat_options")?;
    let Some(source) = array(source) else {
        return Ok(empty_array(scope).into());
    };
    let output = v8::Array::new(scope, source.length() as i32);
    for index in 0..source.length() {
        let row = source
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        let text = property(scope, row, "text")?;
        let id = property(scope, row, "comId")?;
        let id = js_i32(scope, id)?.unwrap_or(-1);
        let result = new_object(scope, ClientAdapterObjectShape::ChatOption)?;
        set_key(scope, result, "text", text);
        set_i32(scope, result, "comId", id);
        output
            .set_index(scope, index, result.into())
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
}

pub(super) fn modal_texts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Value>,
    key: &str,
    root_owner: Option<(v8::Local<'s, v8::Value>, &str)>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let pair = property(scope, owner, key)?;
    if pair.is_null() || pair.is_undefined() {
        return Ok(empty_array(scope).into());
    }
    if let Some((root_owner, root_key)) = root_owner {
        let expected = object_i32(scope, root_owner, root_key)?.unwrap_or(-1);
        let root = object_i32(scope, pair, "root")?.unwrap_or(-1);
        if root != expected || expected < 0 {
            return Ok(empty_array(scope).into());
        }
    }
    let texts = property(scope, pair, "texts")?;
    copy_string_array(scope, texts)
}

pub(super) fn hint_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let tile = property(scope, snapshot, "hint_tile")?;
    if tile.is_null() || tile.is_undefined() {
        return Ok(v8::null(scope).into());
    }
    let Some(x) = object_i32(scope, tile, "x")? else {
        return Ok(v8::null(scope).into());
    };
    let Some(z) = object_i32(scope, tile, "z")? else {
        return Ok(v8::null(scope).into());
    };
    let here = property(scope, snapshot, "here")?;
    let here_level = object_i32(scope, here, "level")?;
    let facts_level = if facts.is_null() || facts.is_undefined() {
        None
    } else {
        object_i32(scope, facts, "hint_tile_level")?
    };
    let level = facts_level.or(here_level).unwrap_or(0);
    tile_object(scope, x, z, level)
}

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
    let text = rows
        .iter()
        .find(|row| text_row_matches(scope, **row, &wanted));
    let Some(text) = text else {
        return Ok(v8::Integer::new(scope, -1).into());
    };
    let (tx, ty) = widget_centre(scope, *text)?;
    let id = nearest_button_id(scope, &rows, tx, ty)?;
    Ok(v8::Integer::new(scope, id).into())
}

/// A text row (`type_` 4) whose lowercased text contains `wanted`.
fn text_row_matches<'s>(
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

/// The centre of a widget row, as `(x, y)` in the tile plane.
fn widget_centre<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Value>,
) -> Result<(f64, f64), String> {
    let x = object_i32(scope, row, "x")?.unwrap_or(0);
    let y = object_i32(scope, row, "y")?.unwrap_or(0);
    let width = object_i32(scope, row, "width")?.unwrap_or(0);
    let height = object_i32(scope, row, "height")?.unwrap_or(0);
    Ok((
        f64::from(x) + f64::from(width) / 2.0,
        f64::from(y) + f64::from(height) / 2.0,
    ))
}

/// The id of the button row nearest `(tx, ty)`, or `-1` when no button row is near.
fn nearest_button_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: &[v8::Local<'s, v8::Value>],
    tx: f64,
    ty: f64,
) -> Result<i32, String> {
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
    Ok(closest.map_or(-1, |(_, id)| id))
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
        let item = modal_button(scope, row, id, button_type, is_hidden)?;
        output
            .set_index(scope, out_index, item.into())
            .ok_or_else(|| PENDING.to_string())?;
        out_index += 1;
    }
    Ok(output.into())
}

/// One modal button's `{ comId, label, menu, hidden, pause }` object.
fn modal_button<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Value>,
    id: i32,
    button_type: i32,
    is_hidden: bool,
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

pub(super) fn trade_confirm_offers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let result = new_object(scope, ClientAdapterObjectShape::TradeConfirmOffers)?;
    let mine_small = component_items(scope, facts, 3542)?;
    let mine_large = component_items(scope, facts, 3538)?;
    let their_small = component_items(scope, facts, 3532)?;
    let their_large = component_items(scope, facts, 3539)?;
    let mine = concat_arrays(scope, mine_small, mine_large)?;
    let theirs = concat_arrays(scope, their_small, their_large)?;
    set_key(scope, result, "mine", mine);
    set_key(scope, result, "theirs", theirs);
    Ok(result.into())
}

pub(super) fn trade_confirm_ready<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let mine_ready = side_has_items(scope, facts, &[3542, 3538], 3557)?;
    let theirs_ready = side_has_items(scope, facts, &[3532, 3539], 3558)?;
    Ok(v8::Boolean::new(scope, mine_ready && theirs_ready).into())
}

/// Whether one side of the trade confirm screen shows offered items or its status text.
fn side_has_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    item_ids: &[i32],
    text_id: i32,
) -> Result<bool, String> {
    let lists = item_ids
        .iter()
        .map(|id| component_items(scope, facts, *id))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(lists.iter().any(|rows| has_item_rows(*rows))
        || widget_text_nonempty(scope, facts, text_id)?)
}

/// Whether a component's item list is an array with at least one row.
fn has_item_rows(rows: v8::Local<'_, v8::Value>) -> bool {
    array(rows).is_some_and(|rows| rows.length() > 0)
}

pub(super) fn widget_text_nonempty<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    component_id: i32,
) -> Result<bool, String> {
    let Some(row) = widget_by_id(scope, facts, component_id)? else {
        return Ok(false);
    };
    let text = property(scope, row, "text")?;
    Ok(text.is_string() && !text.to_rust_string_lossy(scope).is_empty())
}

pub(super) fn duel_offers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let modal = object_i32(scope, snapshot, "main_modal_id")?.unwrap_or(-1);
    let ids = match modal {
        6575 => Some((6669, 6670)),
        6412 => Some((6507, 6508)),
        _ => None,
    };
    let (mine, theirs, ready) = if let Some((mine_id, their_id)) = ids {
        let mine = component_items(scope, facts, mine_id)?;
        let theirs = component_items(scope, facts, their_id)?;
        let ready = duel_ready(scope, facts, modal, mine_id, their_id)?;
        (mine, theirs, ready)
    } else {
        (empty_array(scope).into(), empty_array(scope).into(), false)
    };
    let result = new_object(scope, ClientAdapterObjectShape::DuelOffers)?;
    set_bool(scope, result, "ready", ready);
    set_key(scope, result, "mine", mine);
    set_key(scope, result, "theirs", theirs);
    Ok(result.into())
}

/// Whether both duel sides are ready: the inventory flags on the first duel modal, else both
/// sides' "Absolutely nothing!" text.
fn duel_ready<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    modal: i32,
    mine_id: i32,
    their_id: i32,
) -> Result<bool, String> {
    if modal == 6575 {
        let mine_ready = widget_by_id(scope, facts, mine_id)?
            .is_some_and(|row| bool_property(scope, row, "inventory_ready").unwrap_or(false));
        let theirs_ready = widget_by_id(scope, facts, their_id)?
            .is_some_and(|row| bool_property(scope, row, "inventory_ready").unwrap_or(false));
        return Ok(mine_ready && theirs_ready);
    }
    let mine_text = duel_text(scope, facts, 6516)?;
    let their_text = duel_text(scope, facts, 6517)?;
    Ok(trim_string(scope, mine_text) == "Absolutely nothing!"
        && trim_string(scope, their_text) == "Absolutely nothing!")
}

/// The `text` of the widget row `component_id`, or `null` when there is no such row.
fn duel_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    component_id: i32,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let text = widget_by_id(scope, facts, component_id)?
        .map(|row| property(scope, row, "text"))
        .transpose()?;
    Ok(text.unwrap_or(v8::null(scope).into()))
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
        || !is_safe_count(session_number)
        || !is_safe_count(generation_number)
        || session_number < 0.0
        || generation_number < 0.0
    {
        clear_modal_session(scope, global, state_key)?;
        return Ok(v8::null(scope).into());
    }
    let token = modal_session_token(scope, global, state_key, session_number)?;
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

/// Whether a count is a finite whole number within the exact integer range of a double.
fn is_safe_count(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

/// Clears the stored modal session.
fn clear_modal_session<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    state_key: v8::Local<'s, v8::Value>,
) -> Result<(), String> {
    let null = v8::null(scope);
    global
        .set(scope, state_key, null.into())
        .ok_or_else(|| PENDING.to_string())?;
    Ok(())
}

/// The token of the stored modal session when it is the same session, else a fresh symbol.
fn modal_session_token<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    state_key: v8::Local<'s, v8::Value>,
    session_number: f64,
) -> Result<v8::Local<'s, v8::Value>, String> {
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
