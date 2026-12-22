//! NPC snapshot readers: level, size, network position, targeting and interaction.

use super::values::*;
use super::views::*;
use crate::materialize::callback_v8::{self as cb, JsResult, Scope, Val};
use crate::materialize::entity_pages;

pub(super) fn npc_level<'js>(scope: &Scope<'js>, instance: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, &row, "combat_level")?;
    if !level.is_number() {
        return Err(cb::not_impl(scope, "Npc.level"));
    }
    entity_snap_field(scope, instance, "combat_level")
}

pub(super) fn npc_size<'js>(scope: &Scope<'js>, instance: &Val<'js>) -> JsResult<'js, Val<'js>> {
    require_positive_integer_size(scope, instance, "Npc.size")?;
    entity_snap_field(scope, instance, "size")
}

/// Refuse unless the NPC's `size` is an integer of at least 1.
fn require_positive_integer_size<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    feature: &str,
) -> JsResult<'js, ()> {
    let first = entity_snap_field(scope, instance, "size")?;
    if !first.is_number() {
        return Err(cb::not_impl(scope, feature));
    }
    let integer = snap_number_is_integer(scope, instance, "size")?;
    if !cb::truthy(&integer) {
        return Err(cb::not_impl(scope, feature));
    }
    let size = entity_snap_field(scope, instance, "size")?;
    let one = cb::num(scope, 1.0);
    if cb::lt(scope, size, one)? {
        return Err(cb::not_impl(scope, feature));
    }
    Ok(())
}

pub(super) fn npc_network_origin<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    tile_ctor: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    npc_origin_guard(scope, instance)?;
    let row = entity_instance_snap(scope, instance)?;
    let x = cb::get(scope, &row, "nx")?;
    let row = entity_instance_snap(scope, instance)?;
    let z = cb::get(scope, &row, "nz")?;
    let level = level_or_zero(scope, instance)?;
    let input = cb::object(scope, &[("x", x), ("z", z), ("level", level)])?;
    cb::call_method(scope, tile_ctor, "from", &[input], "Tile.from")
}

/// Refuse a network origin unless the NPC's size and network coordinates are integers.
fn npc_origin_guard<'js>(scope: &Scope<'js>, instance: &Val<'js>) -> JsResult<'js, ()> {
    require_positive_integer_size(scope, instance, "Npc.networkOrigin")?;
    for key in ["nx", "nz"] {
        let integer = snap_number_is_integer(scope, instance, key)?;
        if !cb::truthy(&integer) {
            return Err(cb::not_impl(scope, "Npc.networkOrigin"));
        }
    }
    Ok(())
}

pub(super) fn npc_network_tile<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    tile_ctor: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let row = entity_instance_snap(scope, instance)?;
    let network_x = cb::get(scope, &row, "network_x")?;
    let x = if network_x.is_null_or_undefined() {
        let row = entity_instance_snap(scope, instance)?;
        cb::get(scope, &row, "x")?
    } else {
        network_x
    };
    let row = entity_instance_snap(scope, instance)?;
    let network_z = cb::get(scope, &row, "network_z")?;
    let z = if network_z.is_null_or_undefined() {
        let row = entity_instance_snap(scope, instance)?;
        cb::get(scope, &row, "z")?
    } else {
        network_z
    };
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, &row, "level")?;
    let level = if level.is_null_or_undefined() {
        cb::num(scope, 0.0)
    } else {
        level
    };
    let input = cb::object(scope, &[("x", x), ("z", z), ("level", level)])?;
    cb::call_method(scope, tile_ctor, "from", &[input], "Tile.from")
}

pub(super) fn npc_valid<'js>(scope: &Scope<'js>, instance: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let state = entity_pages::state(scope)
        .ok_or_else(|| cb::type_error(scope, "native entity pages unavailable"))?;
    let pages = state.borrow();
    let Some(npcs) = pages.generation.npcs.as_ref() else {
        return Ok(scope.bool(false));
    };
    if npcs.is_empty() {
        return Ok(scope.bool(false));
    }
    let own_row = entity_instance_snap(scope, instance)?;
    let own_object = own_row.as_obj();
    if pages.npcs.iter().enumerate().any(|(index, original)| {
        index < npcs.len()
            && original
                .open(scope)
                .zip(own_object.as_ref())
                .is_some_and(|(original, own)| original.strict_equals(own))
    }) {
        return Ok(scope.bool(true));
    }
    let matched = npc_index_name_match(scope, instance, own_row, &npcs[..])?;
    Ok(scope.bool(matched))
}

fn npc_index_name_match<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    own_row: Val<'js>,
    npcs: &[crate::scene::observed::EntityRow],
) -> JsResult<'js, bool> {
    for (index, npc) in npcs.iter().enumerate() {
        let own_row = if index == 0 {
            own_row.clone()
        } else {
            entity_instance_snap(scope, instance)?
        };
        let own_index = cb::get(scope, &own_row, "index")?;
        let native_index = cb::num(scope, f64::from(npc.index));
        if !native_index.strict_equals(&own_index) {
            continue;
        }
        let name = match npc.name.as_deref() {
            Some(name) => cb::string(scope, name),
            None => scope.null(),
        };
        let own_row = entity_instance_snap(scope, instance)?;
        let own_name = cb::get(scope, &own_row, "name")?;
        if name.strict_equals(&own_name) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn npc_interact<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    action: &Val<'js>,
    queue: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let slot = interaction_index(scope, instance, action)?;
    if slot == -1.0 {
        return Ok(scope.bool(false));
    }
    let verb = string_call(scope, action.clone())?;
    if !npc_action_allowed(scope, instance, &verb)? {
        return Ok(scope.bool(false));
    }
    let request = npc_request(scope, instance, &verb)?;
    queue_interaction(scope, queue, request)?;
    Ok(scope.bool(true))
}

fn npc_action_allowed<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    verb: &Val<'js>,
) -> JsResult<'js, bool> {
    let global = scope.global();
    let selected = global.get(scope, "__rs2b0t_selected_facts")?;
    let row = entity_instance_snap(scope, instance)?;
    let id = cb::get(scope, &row, "id")?;
    let key = cb::string(scope, "thieving-ready");
    let allowed = cb::call(
        scope,
        &selected,
        global.into_val(),
        &[key, id, verb.clone()],
        "globalThis.__rs2b0t_selected_facts",
    )?;
    Ok(cb::truthy(&allowed))
}

fn npc_request<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    verb: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let row = entity_instance_snap(scope, instance)?;
    let name = cb::get(scope, &row, "name")?;
    let name = if name.is_null_or_undefined() {
        cb::string(scope, "")
    } else {
        name
    };
    let row = entity_instance_snap(scope, instance)?;
    let index = cb::get(scope, &row, "index")?;
    let op = cb::string(scope, "npc");
    cb::object(
        scope,
        &[
            ("op", op),
            ("name", name),
            ("action", verb.clone()),
            ("index", index),
        ],
    )
}
