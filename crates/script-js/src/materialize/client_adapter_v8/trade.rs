use super::super::{object_i32, set_key, PENDING};
use super::interfaces::{component_items, widget_by_id};
use super::objects::{new_object, ClientAdapterObjectShape};
use super::values::{array, bool_property, empty_array, property, set_bool, trim_string};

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

pub(super) fn concat_arrays<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    left: v8::Local<'s, v8::Value>,
    right: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let left = array(left).unwrap_or_else(|| empty_array(scope));
    let right = array(right).unwrap_or_else(|| empty_array(scope));
    let output = v8::Array::new(scope, (left.length() + right.length()) as i32);
    for index in 0..left.length() {
        let value = left
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        output
            .set_index(scope, index, value)
            .ok_or_else(|| PENDING.to_string())?;
    }
    for index in 0..right.length() {
        let value = right
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        output
            .set_index(scope, left.length() + index, value)
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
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

pub(super) fn trade_confirm_ready<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let mine_ready = side_offers_ready(scope, facts, &[3542, 3538], 3557)?;
    let theirs_ready = side_offers_ready(scope, facts, &[3532, 3539], 3558)?;
    Ok(v8::Boolean::new(scope, mine_ready && theirs_ready).into())
}

/// Whether one trade side is ready: any of its offer components carries items,
/// or its confirm-text widget is non-empty.
pub(super) fn side_offers_ready<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    offer_ids: &[i32],
    text_id: i32,
) -> Result<bool, String> {
    for id in offer_ids {
        let rows = component_items(scope, facts, *id)?;
        if array(rows).is_some_and(|rows| rows.length() > 0) {
            return Ok(true);
        }
    }
    widget_text_nonempty(scope, facts, text_id)
}

pub(super) fn duel_offers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let modal = object_i32(scope, snapshot, "main_modal_id")?.unwrap_or(-1);
    let (mine, theirs, ready) = match duel_offer_ids(modal) {
        Some((mine_id, their_id)) => {
            let mine = component_items(scope, facts, mine_id)?;
            let theirs = component_items(scope, facts, their_id)?;
            let ready = if modal == 6575 {
                duel_ready_6575(scope, facts, mine_id, their_id)?
            } else {
                duel_ready_6412(scope, facts)?
            };
            (mine, theirs, ready)
        }
        None => (empty_array(scope).into(), empty_array(scope).into(), false),
    };
    let result = new_object(scope, ClientAdapterObjectShape::DuelOffers)?;
    set_bool(scope, result, "ready", ready);
    set_key(scope, result, "mine", mine);
    set_key(scope, result, "theirs", theirs);
    Ok(result.into())
}

/// The `(mine, theirs)` offer component ids for the posted duel modal, when
/// the modal is a known duel.
pub(super) fn duel_offer_ids(modal: i32) -> Option<(i32, i32)> {
    match modal {
        6575 => Some((6669, 6670)),
        6412 => Some((6507, 6508)),
        _ => None,
    }
}

/// Modal 6575 is ready when both offer widgets report `inventory_ready`.
pub(super) fn duel_ready_6575<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    mine_id: i32,
    their_id: i32,
) -> Result<bool, String> {
    let mine_ready = widget_by_id(scope, facts, mine_id)?
        .is_some_and(|row| bool_property(scope, row, "inventory_ready").unwrap_or(false));
    let theirs_ready = widget_by_id(scope, facts, their_id)?
        .is_some_and(|row| bool_property(scope, row, "inventory_ready").unwrap_or(false));
    Ok(mine_ready && theirs_ready)
}

/// Modal 6412 is ready when both confirm-text widgets read `Absolutely
/// nothing!`.
pub(super) fn duel_ready_6412<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<bool, String> {
    let mine_text = duel_widget_text(scope, facts, 6516)?;
    let their_text = duel_widget_text(scope, facts, 6517)?;
    Ok(trim_string(scope, mine_text) == "Absolutely nothing!"
        && trim_string(scope, their_text) == "Absolutely nothing!")
}

/// The `text` of a duel widget, `null` when the widget or its text is absent.
pub(super) fn duel_widget_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    component_id: i32,
) -> Result<v8::Local<'s, v8::Value>, String> {
    Ok(widget_by_id(scope, facts, component_id)?
        .map(|row| property(scope, row, "text"))
        .transpose()?
        .unwrap_or(v8::null(scope).into()))
}
