//! NPC snapshot readers: level, size, network position, targeting and interaction.

use super::values::*;
use super::views::*;
use crate::materialize::callback_v8::{self as cb, JsResult};
use crate::materialize::entity_pages;

pub(super) fn npc_level<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, row, "combat_level")?;
    if !level.is_number() {
        return Err(cb::not_impl(scope, "Npc.level"));
    }
    entity_snap_field(scope, instance, "combat_level")
}

pub(super) fn npc_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let first = entity_snap_field(scope, instance, "size")?;
    if !first.is_number() {
        return Err(cb::not_impl(scope, "Npc.size"));
    }
    let integer = snap_number_is_integer(scope, instance, "size")?;
    if !cb::truthy(scope, integer) {
        return Err(cb::not_impl(scope, "Npc.size"));
    }
    let size = entity_snap_field(scope, instance, "size")?;
    let one = cb::num(scope, 1.0);
    if cb::lt(scope, size, one)? {
        return Err(cb::not_impl(scope, "Npc.size"));
    }
    entity_snap_field(scope, instance, "size")
}

pub(super) fn npc_network_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    tile_ctor: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    npc_origin_guard(scope, instance)?;
    let row = entity_instance_snap(scope, instance)?;
    let x = cb::get(scope, row, "nx")?;
    let row = entity_instance_snap(scope, instance)?;
    let z = cb::get(scope, row, "nz")?;
    let level = level_or_zero(scope, instance)?;
    let input = cb::object(scope, &[("x", x), ("z", z), ("level", level)])?;
    cb::call_method(scope, tile_ctor, "from", &[input], "Tile.from")
}

/// Refuse a network origin unless the NPC's size and network coordinates are integers.
pub(super) fn npc_origin_guard<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    let first_size = entity_snap_field(scope, instance, "size")?;
    if !first_size.is_number() {
        return Err(cb::not_impl(scope, "Npc.networkOrigin"));
    }
    let integer = snap_number_is_integer(scope, instance, "size")?;
    if !cb::truthy(scope, integer) {
        return Err(cb::not_impl(scope, "Npc.networkOrigin"));
    }
    let size = entity_snap_field(scope, instance, "size")?;
    let one = cb::num(scope, 1.0);
    if cb::lt(scope, size, one)? {
        return Err(cb::not_impl(scope, "Npc.networkOrigin"));
    }
    for key in ["nx", "nz"] {
        let integer = snap_number_is_integer(scope, instance, key)?;
        if !cb::truthy(scope, integer) {
            return Err(cb::not_impl(scope, "Npc.networkOrigin"));
        }
    }
    Ok(())
}

pub(super) fn npc_network_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    tile_ctor: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    let network_x = cb::get(scope, row, "network_x")?;
    let x = if network_x.is_null_or_undefined() {
        let row = entity_instance_snap(scope, instance)?;
        cb::get(scope, row, "x")?
    } else {
        network_x
    };
    let row = entity_instance_snap(scope, instance)?;
    let network_z = cb::get(scope, row, "network_z")?;
    let z = if network_z.is_null_or_undefined() {
        let row = entity_instance_snap(scope, instance)?;
        cb::get(scope, row, "z")?
    } else {
        network_z
    };
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, row, "level")?;
    let level = if level.is_null_or_undefined() {
        cb::num(scope, 0.0)
    } else {
        level
    };
    let input = cb::object(scope, &[("x", x), ("z", z), ("level", level)])?;
    cb::call_method(scope, tile_ctor, "from", &[input], "Tile.from")
}

pub(super) fn npc_valid<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let state = entity_pages::state(scope)
        .ok_or_else(|| cb::type_error(scope, "native entity pages unavailable"))?;
    let pages = state.borrow();
    let Some(npcs) = pages.generation.npcs.as_ref() else {
        return Ok(boolean(scope, false));
    };
    if npcs.is_empty() {
        return Ok(boolean(scope, false));
    }
    let own_row = entity_instance_snap(scope, instance)?;
    if pages.npcs.iter().enumerate().any(|(index, original)| {
        index < npcs.len() && own_row.strict_equals(v8::Local::new(scope, original).into())
    }) {
        return Ok(boolean(scope, true));
    }
    let matched = npc_index_name_match(scope, instance, own_row, &npcs[..])?;
    Ok(boolean(scope, matched))
}

pub(super) fn npc_index_name_match<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    own_row: v8::Local<'s, v8::Value>,
    npcs: &[crate::scene::observed::EntityRow],
) -> JsResult<'s, bool> {
    for (index, npc) in npcs.iter().enumerate() {
        let own_row = if index == 0 {
            own_row
        } else {
            entity_instance_snap(scope, instance)?
        };
        let own_index = cb::get(scope, own_row, "index")?;
        let native_index = cb::num(scope, f64::from(npc.index));
        if !native_index.strict_equals(own_index) {
            continue;
        }
        let name = match npc.name.as_deref() {
            Some(name) => cb::string(scope, name),
            None => null(scope),
        };
        let own_row = entity_instance_snap(scope, instance)?;
        let own_name = cb::get(scope, own_row, "name")?;
        if name.strict_equals(own_name) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn npc_interact<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    action: v8::Local<'s, v8::Value>,
    queue: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let slot = interaction_index(scope, instance, action)?;
    if slot == -1.0 {
        return Ok(boolean(scope, false));
    }
    let verb = string_call(scope, action)?;
    if !npc_action_allowed(scope, instance, verb)? {
        return Ok(boolean(scope, false));
    }
    let request = npc_request(scope, instance, verb)?;
    queue_interaction(scope, queue, request)?;
    Ok(boolean(scope, true))
}

pub(super) fn npc_action_allowed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    verb: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    let global = global(scope);
    let selected = cb::get(scope, global.into(), "__rs2b0t_selected_facts")?;
    let row = entity_instance_snap(scope, instance)?;
    let id = cb::get(scope, row, "id")?;
    let key = js_text(scope, "thieving-ready");
    let allowed = cb::call(
        scope,
        selected,
        global.into(),
        &[key.into(), id, verb],
        "globalThis.__rs2b0t_selected_facts",
    )?;
    Ok(cb::truthy(scope, allowed))
}

pub(super) fn npc_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    verb: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    let name = cb::get(scope, row, "name")?;
    let name = if name.is_null_or_undefined() {
        js_text(scope, "").into()
    } else {
        name
    };
    let row = entity_instance_snap(scope, instance)?;
    let index = cb::get(scope, row, "index")?;
    let op = cb::string(scope, "npc");
    cb::object(
        scope,
        &[
            ("op", op),
            ("name", name),
            ("action", verb),
            ("index", index),
        ],
    )
}
