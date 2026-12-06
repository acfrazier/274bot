//! Player, location and ground-item snapshot readers and interaction requests.

use super::values::*;
use super::views::*;
use crate::materialize::callback_v8::{self as cb, JsResult};
use crate::materialize::entity_pages;

pub(super) fn player_combat_level<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, row, "combat_level")?;
    if level.is_number() {
        let integer = number_is_integer(scope, level)?;
        if cb::truthy(scope, integer) {
            return Ok(level);
        }
    }
    Ok(cb::num(scope, 0.0))
}

pub(super) fn ground_item_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let first = entity_snap_field(scope, instance, "count")?;
    if first.is_number() {
        entity_snap_field(scope, instance, "count")
    } else {
        Ok(cb::num(scope, 1.0))
    }
}

pub(super) fn loc_interact<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    action: v8::Local<'s, v8::Value>,
    queue: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if interaction_index(scope, instance, action)? == -1.0 {
        return Ok(boolean(scope, false));
    }
    let request = loc_request(scope, instance, action)?;
    queue_interaction(scope, queue, request)?;
    Ok(boolean(scope, true))
}

pub(super) fn loc_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    action: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    let x = cb::get(scope, row, "x")?;
    let row = entity_instance_snap(scope, instance)?;
    let z = cb::get(scope, row, "z")?;
    let level = level_or_zero(scope, instance)?;
    let verb = string_call(scope, action)?;
    let op = cb::string(scope, "loc");
    let request = cb::object(
        scope,
        &[
            ("op", op),
            ("x", x),
            ("z", z),
            ("level", level),
            ("action", verb),
        ],
    )?;
    let global = global(scope);
    let number = cb::get(scope, global.into(), "Number")?;
    let is_integer = cb::get(scope, number, "isInteger")?;
    let row = entity_instance_snap(scope, instance)?;
    let id = cb::get(scope, row, "id")?;
    let integer = cb::call(scope, is_integer, number, &[id], "Number.isInteger")?;
    if cb::truthy(scope, integer) {
        let key = cb::string(scope, "id");
        cb::assign(scope, request, key, id)?;
    }
    Ok(request)
}

pub(super) fn player_interact<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    action: v8::Local<'s, v8::Value>,
    queue: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if interaction_index(scope, instance, action)? == -1.0 {
        return Ok(boolean(scope, false));
    }
    let row = entity_instance_snap(scope, instance)?;
    let name = cb::get(scope, row, "name")?;
    let name = if name.is_null_or_undefined() {
        v8::String::new(scope, "")
            .unwrap_or_else(|| v8::String::empty(scope))
            .into()
    } else {
        name
    };
    let verb = string_call(scope, action)?;
    let op = cb::string(scope, "player");
    let request = cb::object(scope, &[("op", op), ("name", name), ("action", verb)])?;
    queue_interaction(scope, queue, request)?;
    Ok(boolean(scope, true))
}

pub(super) fn ground_item_interact<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    action: v8::Local<'s, v8::Value>,
    queue: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if interaction_index(scope, instance, action)? == -1.0 {
        return Ok(boolean(scope, false));
    }
    let row = entity_instance_snap(scope, instance)?;
    let x = cb::get(scope, row, "x")?;
    let z = cb::get(scope, row, "z")?;
    let id = cb::get(scope, row, "id")?;
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, row, "level")?;
    let level = if level.is_null_or_undefined() {
        cb::num(scope, 0.0)
    } else {
        level
    };
    let row = entity_instance_snap(scope, instance)?;
    let name = cb::get(scope, row, "name")?;
    let name = if name.is_null_or_undefined() {
        null(scope)
    } else {
        name
    };
    let verb = string_call(scope, action)?;
    let op = cb::string(scope, "obj");
    let request = cb::object(
        scope,
        &[
            ("op", op),
            ("x", x),
            ("z", z),
            ("level", level),
            ("name", name),
            ("action", verb),
            ("id", id),
        ],
    )?;
    queue_interaction(scope, queue, request)?;
    Ok(boolean(scope, true))
}

pub(super) fn input_take_obj<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    lx: v8::Local<'s, v8::Value>,
    lz: v8::Local<'s, v8::Value>,
    id: v8::Local<'s, v8::Value>,
    op: v8::Local<'s, v8::Value>,
    queue: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some((lx, lz, id, slot)) = take_coordinates(scope, lx, lz, id, op) else {
        return Ok(boolean(scope, false));
    };
    let Some([id, x, z, level, name, action]) = ground_take_target(scope, lx, lz, id, slot) else {
        return Ok(boolean(scope, false));
    };
    let op = cb::string(scope, "obj");
    let request = cb::object(
        scope,
        &[
            ("op", op),
            ("x", x),
            ("z", z),
            ("level", level),
            ("name", name),
            ("action", action),
            ("id", id),
        ],
    )?;
    queue_interaction(scope, queue, request)?;
    Ok(boolean(scope, true))
}

/// Read the four ground-take inputs as integers, or `None` when any is not one.
pub(super) fn take_coordinates<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    lx: v8::Local<'s, v8::Value>,
    lz: v8::Local<'s, v8::Value>,
    id: v8::Local<'s, v8::Value>,
    op: v8::Local<'s, v8::Value>,
) -> Option<(i32, i32, i32, usize)> {
    if !lx.is_number() || !lz.is_number() {
        return None;
    }
    let (Some(lx), Some(lz), Some(id), Some(op)) = (
        lx.number_value(scope),
        lz.number_value(scope),
        id.number_value(scope),
        op.number_value(scope),
    ) else {
        return None;
    };
    if ![lx, lz, id, op]
        .into_iter()
        .all(|value| value.is_finite() && value.fract() == 0.0)
        || op <= 0.0
    {
        return None;
    }
    let (Some(lx), Some(lz), Some(id), Some(slot)) = (
        i32::try_from(lx as i64).ok(),
        i32::try_from(lz as i64).ok(),
        i32::try_from(id as i64).ok(),
        usize::try_from(op as i64).ok(),
    ) else {
        return None;
    };
    Some((lx, lz, id, slot))
}

/// The ground item a take names in the current scene's pages, as request values.
pub(super) fn ground_take_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    lx: i32,
    lz: i32,
    id: i32,
    slot: usize,
) -> Option<[v8::Local<'s, v8::Value>; 6]> {
    let state = entity_pages::state(scope)?;
    let level = here_level()?;
    let pages = state.borrow();
    let rows = pages.generation.ground.as_deref()?;
    let row = rows
        .iter()
        .find(|row| row.id == id && row.x == lx && row.z == lz && row.level == level)?;
    let action = row.actions.get(slot - 1)?;
    if action.is_empty() || action.eq_ignore_ascii_case("hidden") {
        return None;
    }
    let name = match row.name.as_deref() {
        Some(name) => cb::string(scope, name),
        None => null(scope),
    };
    Some([
        cb::num(scope, f64::from(row.id)),
        cb::num(scope, f64::from(row.x)),
        cb::num(scope, f64::from(row.z)),
        cb::num(scope, f64::from(row.level)),
        name,
        cb::string(scope, action),
    ])
}

/// The level of the scene's current tile, when the scene has one.
pub(super) fn here_level() -> Option<i32> {
    let here = crate::scene::observed::with(|scene| scene.latest().here());
    here.map(|tile| tile.level)
}
