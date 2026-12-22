//! Player, location and ground-item snapshot readers and interaction requests.

use super::values::*;
use super::views::*;
use crate::materialize::callback_v8::{self as cb, JsResult, Scope, Val};
use crate::materialize::entity_pages;

pub(super) fn player_combat_level<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, &row, "combat_level")?;
    if level.is_number() {
        let integer = number_is_integer(scope, level.clone())?;
        if cb::truthy(&integer) {
            return Ok(level);
        }
    }
    Ok(cb::num(scope, 0.0))
}

pub(super) fn ground_item_count<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let first = entity_snap_field(scope, instance, "count")?;
    if first.is_number() {
        entity_snap_field(scope, instance, "count")
    } else {
        Ok(cb::num(scope, 1.0))
    }
}

pub(super) fn loc_interact<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    action: &Val<'js>,
    queue: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if interaction_index(scope, instance, action)? == -1.0 {
        return Ok(scope.bool(false));
    }
    let request = loc_request(scope, instance, action)?;
    queue_interaction(scope, queue, request)?;
    Ok(scope.bool(true))
}

fn loc_request<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    action: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let row = entity_instance_snap(scope, instance)?;
    let x = cb::get(scope, &row, "x")?;
    let row = entity_instance_snap(scope, instance)?;
    let z = cb::get(scope, &row, "z")?;
    let level = level_or_zero(scope, instance)?;
    let verb = string_call(scope, action.clone())?;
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
    let row = entity_instance_snap(scope, instance)?;
    let id = cb::get(scope, &row, "id")?;
    let integer = number_is_integer(scope, id.clone())?;
    if cb::truthy(&integer) {
        let key = cb::string(scope, "id");
        cb::assign(scope, request.clone(), key, id)?;
    }
    Ok(request)
}

pub(super) fn player_interact<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    action: &Val<'js>,
    queue: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if interaction_index(scope, instance, action)? == -1.0 {
        return Ok(scope.bool(false));
    }
    let row = entity_instance_snap(scope, instance)?;
    let name = cb::get(scope, &row, "name")?;
    let name = if name.is_null_or_undefined() {
        cb::string(scope, "")
    } else {
        name
    };
    let verb = string_call(scope, action.clone())?;
    let op = cb::string(scope, "player");
    let request = cb::object(scope, &[("op", op), ("name", name), ("action", verb)])?;
    queue_interaction(scope, queue, request)?;
    Ok(scope.bool(true))
}

pub(super) fn ground_item_interact<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    action: &Val<'js>,
    queue: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if interaction_index(scope, instance, action)? == -1.0 {
        return Ok(scope.bool(false));
    }
    let row = entity_instance_snap(scope, instance)?;
    let x = cb::get(scope, &row, "x")?;
    let z = cb::get(scope, &row, "z")?;
    let id = cb::get(scope, &row, "id")?;
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, &row, "level")?;
    let level = if level.is_null_or_undefined() {
        cb::num(scope, 0.0)
    } else {
        level
    };
    let row = entity_instance_snap(scope, instance)?;
    let name = cb::get(scope, &row, "name")?;
    let name = if name.is_null_or_undefined() {
        scope.null()
    } else {
        name
    };
    let verb = string_call(scope, action.clone())?;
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
    Ok(scope.bool(true))
}

pub(super) fn input_take_obj<'js>(
    scope: &Scope<'js>,
    lx: &Val<'js>,
    lz: &Val<'js>,
    id: &Val<'js>,
    op: &Val<'js>,
    queue: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some((lx, lz, id, slot)) = take_coordinates(scope, lx, lz, id, op) else {
        return Ok(scope.bool(false));
    };
    let Some([id, x, z, level, name, action]) = ground_take_target(scope, lx, lz, id, slot) else {
        return Ok(scope.bool(false));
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
    Ok(scope.bool(true))
}

/// Read the four ground-take inputs as integers, or `None` when any is not one.
fn take_coordinates<'js>(
    scope: &Scope<'js>,
    lx: &Val<'js>,
    lz: &Val<'js>,
    id: &Val<'js>,
    op: &Val<'js>,
) -> Option<(i32, i32, i32, usize)> {
    if !lx.is_number() || !lz.is_number() {
        return None;
    }
    let number = |value: &Val<'js>| cb::number(scope, value).ok();
    let (Some(lx), Some(lz), Some(id), Some(op)) = (number(lx), number(lz), number(id), number(op))
    else {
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
fn ground_take_target<'js>(
    scope: &Scope<'js>,
    lx: i32,
    lz: i32,
    id: i32,
    slot: usize,
) -> Option<[Val<'js>; 6]> {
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
        None => scope.null(),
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
fn here_level() -> Option<i32> {
    let here = crate::scene::observed::with(|scene| scene.latest().here());
    here.map(|tile| tile.level)
}
