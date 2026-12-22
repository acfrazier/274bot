//! Modal, chat and trade-screen readers: the open modal's id, texts and buttons,
//! the chat options, the trade confirm and duel offers, and the modal close state.

use super::*;

/// The global slot that remembers the open modal session between observations.
const MODAL_SESSION_KEY: &str = "__rs2b0t_client_adapter_modal_session";

/// A modal id as the shim read it: a number, else `-1`.
pub(super) fn modal_id<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    key: &str,
) -> JsResult<'js, f64> {
    let value = property(scope, snapshot, key)?;
    if value.is_number() {
        cb::number(scope, &value)
    } else {
        Ok(-1.0)
    }
}

pub(super) fn modals<'js>(scope: &Scope<'js>, snapshot: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let object = new_object(scope, ClientAdapterObjectShape::Modals)?;
    for (key, source) in [
        ("main", "main_modal_id"),
        ("chat", "chat_modal_id"),
        ("side", "side_modal_id"),
    ] {
        let value = property(scope, snapshot, source)?;
        let value = js_i32(&value).unwrap_or(-1);
        set_i32(scope, &object, key, value)?;
    }
    Ok(object.into_val())
}

pub(super) fn chat_options<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let source = property(scope, snapshot, "chat_options")?;
    let Some(source) = array(&source) else {
        return Ok(empty_array(scope)?.into_val());
    };
    let output = scope.new_array()?;
    for index in 0..source.len() {
        let row = source.get(scope, index)?;
        let text = property(scope, &row, "text")?;
        let id = property(scope, &row, "comId")?;
        let id = js_i32(&id).unwrap_or(-1);
        let result = new_object(scope, ClientAdapterObjectShape::ChatOption)?;
        set_key(scope, &result, "text", text)?;
        set_i32(scope, &result, "comId", id)?;
        output.set(scope, index, result.into_val())?;
    }
    Ok(output.into_val())
}

pub(super) fn modal_texts<'js>(
    scope: &Scope<'js>,
    owner: &Val<'js>,
    key: &str,
    root_owner: Option<(&Val<'js>, &str)>,
) -> JsResult<'js, Val<'js>> {
    let pair = property(scope, owner, key)?;
    if pair.is_null_or_undefined() {
        return Ok(empty_array(scope)?.into_val());
    }
    if let Some((root_owner, root_key)) = root_owner {
        let expected = object_i32(scope, root_owner, root_key)?.unwrap_or(-1);
        let root = object_i32(scope, &pair, "root")?.unwrap_or(-1);
        if root != expected || expected < 0 {
            return Ok(empty_array(scope)?.into_val());
        }
    }
    let texts = property(scope, &pair, "texts")?;
    copy_string_array(scope, &texts)
}

pub(super) fn hint_tile<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    facts: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let tile = property(scope, snapshot, "hint_tile")?;
    if tile.is_null_or_undefined() {
        return Ok(scope.null());
    }
    let Some(x) = object_i32(scope, &tile, "x")? else {
        return Ok(scope.null());
    };
    let Some(z) = object_i32(scope, &tile, "z")? else {
        return Ok(scope.null());
    };
    let here = property(scope, snapshot, "here")?;
    let here_level = object_i32(scope, &here, "level")?;
    let facts_level = if facts.is_null_or_undefined() {
        None
    } else {
        object_i32(scope, facts, "hint_tile_level")?
    };
    let level = facts_level.or(here_level).unwrap_or(0);
    tile_object(scope, x, z, level)
}

pub(super) fn main_modal_button_near_text<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    facts: &Val<'js>,
    label: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let root = object_i32(scope, snapshot, "main_modal_id")?.unwrap_or(-1);
    if root < 0 {
        return Ok(scope.int(-1));
    }
    let wanted = js_to_string(scope, label)?.to_lowercase();
    let rows = widget_rows_under(scope, facts, root)?;
    let mut text = None;
    for row in &rows {
        if text_row_matches(scope, row, &wanted)? {
            text = Some(row);
            break;
        }
    }
    let Some(text) = text else {
        return Ok(scope.int(-1));
    };
    let (tx, ty) = widget_centre(scope, text)?;
    let id = nearest_button_id(scope, &rows, tx, ty)?;
    Ok(scope.int(id))
}

/// A text row (`type_` 4) whose lowercased text contains `wanted`.
fn text_row_matches<'js>(scope: &Scope<'js>, row: &Val<'js>, wanted: &str) -> JsResult<'js, bool> {
    if object_i32(scope, row, "type_")? != Some(4) {
        return Ok(false);
    }
    let text = property(scope, row, "text")?;
    Ok(text
        .as_rust_string()
        .is_some_and(|text| text.to_lowercase().contains(wanted)))
}

/// The centre of a widget row, as `(x, y)` in the tile plane.
fn widget_centre<'js>(scope: &Scope<'js>, row: &Val<'js>) -> JsResult<'js, (f64, f64)> {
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
fn nearest_button_id<'js>(
    scope: &Scope<'js>,
    rows: &[Val<'js>],
    tx: f64,
    ty: f64,
) -> JsResult<'js, i32> {
    let mut closest: Option<(f64, i32)> = None;
    for row in rows {
        if !matches!(object_i32(scope, row, "button_type")?, Some(1 | 2 | 5)) {
            continue;
        }
        let x = f64::from(object_i32(scope, row, "x")?.unwrap_or(0))
            + f64::from(object_i32(scope, row, "width")?.unwrap_or(0)) / 2.0;
        let y = f64::from(object_i32(scope, row, "y")?.unwrap_or(0))
            + f64::from(object_i32(scope, row, "height")?.unwrap_or(0)) / 2.0;
        let distance = (x - tx).hypot(y - ty);
        let id = object_i32(scope, row, "component_id")?.unwrap_or(-1);
        if closest.is_none_or(|(best, _)| distance < best) {
            closest = Some((distance, id));
        }
    }
    Ok(closest.map_or(-1, |(_, id)| id))
}

pub(super) fn modal_buttons<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    root: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let root = js_i32(root).unwrap_or(-1);
    let rows = widget_rows_under(scope, facts, root)?;
    let mut hidden = HashMap::with_capacity(rows.len());
    let output = scope.new_array()?;
    let mut out_index = 0;
    for row in &rows {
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
        output.set(scope, out_index, item.into_val())?;
        out_index += 1;
    }
    Ok(output.into_val())
}

/// One modal button's `{ comId, label, menu, hidden, pause }` object.
fn modal_button<'js>(
    scope: &Scope<'js>,
    row: &Val<'js>,
    id: i32,
    button_type: i32,
    is_hidden: bool,
) -> JsResult<'js, Obj<'js>> {
    let label = string_property(scope, row, "text")?;
    let menu = string_property(scope, row, "button_text")?;
    let item = new_object(scope, ClientAdapterObjectShape::ModalButton)?;
    set_i32(scope, &item, "comId", id)?;
    set_key(scope, &item, "label", label)?;
    set_key(scope, &item, "menu", menu)?;
    set_bool(scope, &item, "hidden", is_hidden)?;
    set_bool(scope, &item, "pause", button_type == 6)?;
    Ok(item)
}

pub(super) fn trade_confirm_offers<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let result = new_object(scope, ClientAdapterObjectShape::TradeConfirmOffers)?;
    let mine_small = component_items(scope, facts, 3542)?;
    let mine_large = component_items(scope, facts, 3538)?;
    let their_small = component_items(scope, facts, 3532)?;
    let their_large = component_items(scope, facts, 3539)?;
    let mine = concat_arrays(scope, &mine_small, &mine_large)?;
    let theirs = concat_arrays(scope, &their_small, &their_large)?;
    set_key(scope, &result, "mine", mine)?;
    set_key(scope, &result, "theirs", theirs)?;
    Ok(result.into_val())
}

pub(super) fn trade_confirm_ready<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let mine_ready = side_has_items(scope, facts, &[3542, 3538], 3557)?;
    let theirs_ready = side_has_items(scope, facts, &[3532, 3539], 3558)?;
    Ok(scope.bool(mine_ready && theirs_ready))
}

/// Whether one side of the trade confirm screen shows offered items or its status text.
fn side_has_items<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    item_ids: &[i32],
    text_id: i32,
) -> JsResult<'js, bool> {
    let lists = item_ids
        .iter()
        .map(|id| component_items(scope, facts, *id))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(lists.iter().any(has_item_rows) || widget_text_nonempty(scope, facts, text_id)?)
}

/// Whether a component's item list is an array with at least one row.
fn has_item_rows(rows: &Val<'_>) -> bool {
    array(rows).is_some_and(|rows| rows.len() > 0)
}

pub(super) fn widget_text_nonempty<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    component_id: i32,
) -> JsResult<'js, bool> {
    let Some(row) = widget_by_id(scope, facts, component_id)? else {
        return Ok(false);
    };
    let text = property(scope, &row, "text")?;
    Ok(text.as_rust_string().is_some_and(|text| !text.is_empty()))
}

pub(super) fn duel_offers<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    facts: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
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
        (
            empty_array(scope)?.into_val(),
            empty_array(scope)?.into_val(),
            false,
        )
    };
    let result = new_object(scope, ClientAdapterObjectShape::DuelOffers)?;
    set_bool(scope, &result, "ready", ready)?;
    set_key(scope, &result, "mine", mine)?;
    set_key(scope, &result, "theirs", theirs)?;
    Ok(result.into_val())
}

/// Whether the widget row `component_id` exists and has its inventory ready.
fn inventory_ready<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    component_id: i32,
) -> JsResult<'js, bool> {
    match widget_by_id(scope, facts, component_id)? {
        Some(row) => bool_property(scope, &row, "inventory_ready"),
        None => Ok(false),
    }
}

/// Whether both duel sides are ready: the inventory flags on the first duel modal, else both
/// sides' "Absolutely nothing!" text.
fn duel_ready<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    modal: i32,
    mine_id: i32,
    their_id: i32,
) -> JsResult<'js, bool> {
    if modal == 6575 {
        let mine_ready = inventory_ready(scope, facts, mine_id)?;
        let theirs_ready = inventory_ready(scope, facts, their_id)?;
        return Ok(mine_ready && theirs_ready);
    }
    let mine_text = duel_text(scope, facts, 6516)?;
    let their_text = duel_text(scope, facts, 6517)?;
    Ok(trim_string(&mine_text) == "Absolutely nothing!"
        && trim_string(&their_text) == "Absolutely nothing!")
}

/// The `text` of the widget row `component_id`, or `null` when there is no such row.
fn duel_text<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    component_id: i32,
) -> JsResult<'js, Val<'js>> {
    match widget_by_id(scope, facts, component_id)? {
        Some(row) => property(scope, &row, "text"),
        None => Ok(scope.null()),
    }
}

pub(super) fn modal_close_observation<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    facts: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let attached = bool_property(scope, facts, "attached")?;
    let ingame = bool_property(scope, snapshot, "ingame")?;
    let session = property(scope, facts, "session_generation")?;
    let generation = property(scope, facts, "modal_close_generation")?;
    let session_number = cb::number(scope, &session)?;
    let generation_number = cb::number(scope, &generation)?;
    let global = scope.global();
    if !attached
        || !ingame
        || !is_safe_count(session_number)
        || !is_safe_count(generation_number)
        || session_number < 0.0
        || generation_number < 0.0
    {
        global.set(scope, MODAL_SESSION_KEY, scope.null())?;
        return Ok(scope.null());
    }
    let token = modal_session_token(scope, &global, session_number)?;
    let state = new_object(scope, ClientAdapterObjectShape::ModalCloseState)?;
    set_number(scope, &state, "session_generation", session_number)?;
    set_key(scope, &state, "token", token.clone())?;
    global.set(scope, MODAL_SESSION_KEY, state.into_val())?;
    let result = new_object(scope, ClientAdapterObjectShape::ModalCloseObservation)?;
    set_key(scope, &result, "session", token)?;
    set_number(scope, &result, "generation", generation_number)?;
    Ok(result.into_val())
}

/// Whether a count is a finite whole number within the exact integer range of a double.
fn is_safe_count(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0
}

/// The token of the stored modal session when it is the same session, else a fresh symbol.
fn modal_session_token<'js>(
    scope: &Scope<'js>,
    global: &Obj<'js>,
    session_number: f64,
) -> JsResult<'js, Val<'js>> {
    let previous = global.get(scope, MODAL_SESSION_KEY)?;
    let previous_session = property(scope, &previous, "session_generation")?;
    let previous_session = cb::number(scope, &previous_session)?;
    if previous.is_object() && previous_session == session_number {
        return property(scope, &previous, "token");
    }
    let symbol = global.get(scope, "Symbol")?;
    let description = scope.string("client-adapter-session")?;
    cb::call(scope, &symbol, scope.undefined(), &[description], "Symbol")
}
