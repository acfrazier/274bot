//! Equipment reads and equip/unequip operations over the worn items.

use super::*;

pub(super) fn equipment_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let rows = equipment_rows(scope)?;
    let predicate = callback_without_data(scope, inventory_named_row, 1, "Equipment.items filter")?;
    let filtered = array_filter(scope, rows, predicate, "filter")?;
    let mapper = callback_without_data(scope, equipment_item, 1, "Equipment.items map")?;
    array_map(scope, filtered, mapper, "map")
}

pub(super) fn equipment_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let row = args.get(0);
        let name = cb::get(scope, row, "name")?;
        let count = cb::get(scope, row, "count")?;
        let count = if count.is_number() {
            cb::get(scope, row, "count")?
        } else {
            cb::num(scope, 1.0)
        };
        let id = cb::get(scope, row, "id")?;
        let id = if id.is_number() {
            cb::get(scope, row, "id")?
        } else {
            cb::num(scope, 0.0)
        };
        cb::object(scope, &[("name", name), ("count", count), ("id", id)])
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn equipment_contains<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let wanted = lower_string(scope, name)?;
    let rows = equipment_rows(scope)?;
    let predicate = callback_function(
        scope,
        inventory_name_matches,
        wanted,
        1,
        "Equipment.contains some",
    )?;
    let some = cb::get(scope, rows, "some")?;
    cb::call(scope, some, rows, &[predicate], "some")
}

pub(super) fn equipment_equip<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Value>,
    equipment: v8::Local<'s, v8::Value>,
    inventory: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let contains = cb::get(scope, equipment, "contains")?;
    let equipped = cb::call(scope, contains, equipment, &[name], "Equipment.contains")?;
    if cb::truthy(scope, equipped) {
        return Ok(v8::Boolean::new(scope, true).into());
    }
    let first = cb::get(scope, inventory, "first")?;
    let held = cb::call(scope, first, inventory, &[name], "Inventory.first")?;
    if !cb::truthy(scope, held) {
        return Ok(v8::Boolean::new(scope, false).into());
    }
    let name = global_string(scope, name)?;
    let op = cb::string(scope, "wear");
    cb::object(scope, &[("op", op), ("name", name)])
}

pub(super) fn equipment_has_id(obs: observed::Lens<'_>, id: i32) -> bool {
    let Some(rows) = obs.equipment() else {
        return false;
    };
    for row in rows.iter() {
        if row.id == id && row.count > 0 {
            return true;
        }
    }
    false
}

/// The slot and name of the first inventory row holding `id`, when both are set.
fn inventory_slot<'a>(obs: &'a observed::Lens<'a>, id: i32) -> Option<(i32, &'a str)> {
    for row in obs.inv()?.iter() {
        if row.id == id && row.count > 0 {
            return Some((row.slot?, row.name.as_deref()?));
        }
    }
    None
}

pub(super) fn equipment_equip_by_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some(id) = value.is_int32().then(|| value.int32_value(scope)).flatten() else {
        return Ok(v8::Boolean::new(scope, false).into());
    };
    observed::with(|scene| {
        let obs = scene.since_login();
        if equipment_has_id(obs, id) {
            return Ok(v8::Boolean::new(scope, true).into());
        }
        let Some((slot, name)) = inventory_slot(&obs, id) else {
            return Ok(v8::Boolean::new(scope, false).into());
        };
        // The 289 OPHELD path closes the bank and executes the item action
        // on the same packet (OpHeldHandler.ts:54–56, bank.rs2:16, equip.rs2:1).
        let fields = [
            ("op", cb::string(scope, "wear")),
            ("name", cb::string(scope, name)),
            ("id", value),
            ("slot", v8::Integer::new(scope, slot).into()),
        ];
        cb::object(scope, &fields)
    })
}

pub(super) fn equipment_unequip<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Value>,
    equipment: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let contains = cb::get(scope, equipment, "contains")?;
    let equipped = cb::call(scope, contains, equipment, &[name], "Equipment.contains")?;
    if !cb::truthy(scope, equipped) {
        return Ok(v8::Boolean::new(scope, true).into());
    }
    let name = global_string(scope, name)?;
    let op = cb::string(scope, "unequip");
    cb::object(scope, &[("op", op), ("name", name)])
}
