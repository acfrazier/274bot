//! `useOn`: the inventory item-on-item and item-on-target interaction.

use super::*;

type Value<'s> = v8::Local<'s, v8::Value>;

pub(super) fn inventory_use_on<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: Value<'s>,
    target: Value<'s>,
    identity_key: Value<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    if !cb::truthy(scope, target) {
        return Ok(v8::Boolean::new(scope, false).into());
    }
    let first_name = cb::get(scope, target, "name")?;
    if cb::truthy(scope, first_name) {
        let target_identity = symbol_property(scope, target, identity_key)?;
        if cb::truthy(scope, target_identity) {
            return inventory_target_use_on(scope, source, target, identity_key);
        }
        let first_snap = cb::get(scope, target, "snap")?;
        if !cb::truthy(scope, first_snap) {
            return inventory_target_use_on(scope, source, target, identity_key);
        }
    }

    let second_name = cb::get(scope, target, "name")?;
    if !cb::truthy(scope, second_name) {
        return Ok(v8::Boolean::new(scope, false).into());
    }
    let second_snap = cb::get(scope, target, "snap")?;
    if !cb::truthy(scope, second_snap) {
        return Ok(v8::Boolean::new(scope, false).into());
    }
    world_target_use_on(scope, source, target, identity_key)
}

/// An inventory target (a named row with no snapshot): the row's ids and slots.
fn inventory_target_use_on<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: Value<'s>,
    target: Value<'s>,
    identity_key: Value<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let target_identity = symbol_property(scope, target, identity_key)?;
    let name = cb::get(scope, source, "name")?;
    let target_name = cb::get(scope, target, "name")?;
    let (source_id, source_slot) = identity_fields(scope, source, identity_key)?;
    let target_id = optional_identity_field(scope, target_identity, "id")?;
    let target_slot = optional_identity_field(scope, target_identity, "slot")?;
    let op = cb::string(scope, "use-on");
    let kind = cb::string(scope, "inv");
    let zero = cb::num(scope, 0.0);
    let index = v8::null(scope).into();
    cb::object(
        scope,
        &[
            ("op", op),
            ("name", name),
            ("kind", kind),
            ("target_name", target_name),
            ("source_item_id", source_id),
            ("source_item_slot", source_slot),
            ("target_item_id", target_id),
            ("target_item_slot", target_slot),
            ("x", zero),
            ("z", zero),
            ("level", zero),
            ("index", index),
        ],
    )
}

/// A world target (a snapshot with a constructor): its kind, name, coordinates and index.
fn world_target_use_on<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: Value<'s>,
    target: Value<'s>,
    identity_key: Value<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let kind = target_kind(scope, target)?;
    let source_name = cb::get(scope, source, "name")?;
    let target_name = target_display_name(scope, target)?;
    let (source_id, source_slot) = identity_fields(scope, source, identity_key)?;
    let zero = cb::num(scope, 0.0);
    let x = snap_coordinate(scope, target, "x", zero)?;
    let z = snap_coordinate(scope, target, "z", zero)?;
    let level = snap_coordinate(scope, target, "level", zero)?;
    let index = npc_index(scope, target, kind)?;
    let op = cb::string(scope, "use-on");
    let kind = cb::string(scope, kind);
    cb::object(
        scope,
        &[
            ("op", op),
            ("name", source_name),
            ("kind", kind),
            ("target_name", target_name),
            ("source_item_id", source_id),
            ("source_item_slot", source_slot),
            ("x", x),
            ("z", z),
            ("level", level),
            ("index", index),
        ],
    )
}

/// The target's kind from its constructor name; any other class is not implemented.
fn target_kind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: Value<'s>,
) -> cb::JsResult<'s, &'static str> {
    let constructor = cb::get(scope, target, "constructor")?;
    let constructor_name = optional_property(scope, constructor, "name")?;
    let npc = cb::string(scope, "Npc");
    let loc = cb::string(scope, "Loc");
    let ground_item = cb::string(scope, "GroundItem");
    let player = cb::string(scope, "Player");
    if constructor_name.strict_equals(npc) {
        Ok("npc")
    } else if constructor_name.strict_equals(loc) {
        Ok("loc")
    } else if constructor_name.strict_equals(ground_item) {
        Ok("obj")
    } else if constructor_name.strict_equals(player) {
        Ok("player")
    } else {
        Err(cb::not_impl(scope, "Inventory.useOn"))
    }
}

/// The target's own name, or its snapshot's name when the target has none.
fn target_display_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: Value<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let target_name_value = cb::get(scope, target, "name")?;
    if !target_name_value.is_null_or_undefined() {
        return Ok(target_name_value);
    }
    let snap = cb::get(scope, target, "snap")?;
    let snap_name = optional_property(scope, snap, "name")?;
    Ok(nullish_or(snap_name, v8::null(scope).into()))
}

/// The item's identity id and slot, each read through the identity symbol.
fn identity_fields<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: Value<'s>,
    identity_key: Value<'s>,
) -> cb::JsResult<'s, (Value<'s>, Value<'s>)> {
    let identity = symbol_property(scope, item, identity_key)?;
    let id = optional_identity_field(scope, identity, "id")?;
    let identity = symbol_property(scope, item, identity_key)?;
    let slot = optional_identity_field(scope, identity, "slot")?;
    Ok((id, slot))
}

/// One coordinate from the target's snapshot, `zero` when it is absent.
fn snap_coordinate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: Value<'s>,
    key: &str,
    zero: Value<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let snap = cb::get(scope, target, "snap")?;
    let value = optional_property(scope, snap, key)?;
    Ok(nullish_or(value, zero))
}

/// The NPC index: the snapshot's, else the target's own; `null` for other kinds.
fn npc_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: Value<'s>,
    kind: &str,
) -> cb::JsResult<'s, Value<'s>> {
    if kind != "npc" {
        return Ok(v8::null(scope).into());
    }
    let snap = cb::get(scope, target, "snap")?;
    let index = optional_property(scope, snap, "index")?;
    if !index.is_null_or_undefined() {
        return Ok(index);
    }
    let target_index = cb::get(scope, target, "index")?;
    Ok(nullish_or(target_index, v8::null(scope).into()))
}
