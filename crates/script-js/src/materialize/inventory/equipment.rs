//! Equipment reads and equip/unequip operations over the worn items.

use super::*;

pub(super) fn equipment_items<'js>(scope: &Scope<'js>) -> cb::JsResult<'js, Val<'js>> {
    let rows = equipment_rows(scope)?;
    let predicate = callback_without_data(scope, inventory_named_row)?;
    let filtered = array_filter(scope, &rows, predicate, "filter")?;
    let mapper = callback_without_data(scope, equipment_item)?;
    array_map(scope, &filtered, mapper, "map")
}

pub(super) fn equipment_item<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let row = args.get(scope, 0);
    let slot = cb::get(scope, &row, "slot")?;
    let slot = if slot.is_number() {
        slot
    } else {
        cb::num(scope, 0.0)
    };
    let name = cb::get(scope, &row, "name")?;
    let count = cb::get(scope, &row, "count")?;
    let count = if count.is_number() {
        count
    } else {
        cb::num(scope, 1.0)
    };
    let id = cb::get(scope, &row, "id")?;
    let id = if id.is_number() {
        id
    } else {
        cb::num(scope, 0.0)
    };
    cb::object(
        scope,
        &[("slot", slot), ("name", name), ("count", count), ("id", id)],
    )
}

pub(super) fn equipment_contains<'js>(
    scope: &Scope<'js>,
    name: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let wanted = lower_string(scope, name)?;
    let rows = equipment_rows(scope)?;
    let predicate = callback_function(scope, inventory_name_matches, wanted)?;
    let some = cb::get(scope, &rows, "some")?;
    cb::call(scope, &some, rows, &[predicate], "some")
}

pub(super) fn equipment_equip<'js>(
    scope: &Scope<'js>,
    name: Val<'js>,
    equipment: Val<'js>,
    inventory: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let contains = cb::get(scope, &equipment, "contains")?;
    let equipped = cb::call(
        scope,
        &contains,
        equipment,
        std::slice::from_ref(&name),
        "Equipment.contains",
    )?;
    if cb::truthy(&equipped) {
        return Ok(scope.bool(true));
    }
    let first = cb::get(scope, &inventory, "first")?;
    let held = cb::call(
        scope,
        &first,
        inventory,
        std::slice::from_ref(&name),
        "Inventory.first",
    )?;
    if !cb::truthy(&held) {
        return Ok(scope.bool(false));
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

pub(super) fn equipment_equip_by_id<'js>(
    scope: &Scope<'js>,
    value: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let Some(id) = value.as_small_integer().and_then(|n| i32::try_from(n).ok()) else {
        return Ok(scope.bool(false));
    };
    observed::with(|scene| {
        let obs = scene.since_login();
        if equipment_has_id(obs, id) {
            return Ok(scope.bool(true));
        }
        let Some((slot, name)) = inventory_slot(&obs, id) else {
            return Ok(scope.bool(false));
        };
        // The 289 OPHELD path closes the bank and executes the item action
        // on the same packet (OpHeldHandler.ts:54–56, bank.rs2:16, equip.rs2:1).
        let fields = [
            ("op", cb::string(scope, "wear")),
            ("name", cb::string(scope, name)),
            ("id", value),
            ("slot", scope.int(slot)),
        ];
        cb::object(scope, &fields)
    })
}

pub(super) fn equipment_unequip<'js>(
    scope: &Scope<'js>,
    name: Val<'js>,
    equipment: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let contains = cb::get(scope, &equipment, "contains")?;
    let equipped = cb::call(
        scope,
        &contains,
        equipment,
        std::slice::from_ref(&name),
        "Equipment.contains",
    )?;
    if !cb::truthy(&equipped) {
        return Ok(scope.bool(true));
    }
    let name = global_string(scope, name)?;
    let op = cb::string(scope, "unequip");
    cb::object(scope, &[("op", op), ("name", name)])
}
