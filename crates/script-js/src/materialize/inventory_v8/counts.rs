//! Inventory counting and lookups: first match, name and id matches, used and
//! free slots, and the interaction helpers.

use super::*;

pub(super) fn inventory_contains<'js>(
    scope: &Scope<'js>,
    inventory: Val<'js>,
    name: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let first = cb::call_method(scope, &inventory, "first", &[name], "Inventory.first")?;
    Ok(scope.bool(!first.is_null()))
}

pub(super) fn inventory_first<'js>(
    scope: &Scope<'js>,
    name: Val<'js>,
    constructor: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let wanted = lower_string(scope, name)?;
    let rows = inventory_rows(scope)?;
    let predicate = callback_function(scope, inventory_name_matches, wanted)?;
    let find = cb::get(scope, &rows, "find")?;
    let row = cb::call(scope, &find, rows, &[predicate], "find")?;
    if !cb::truthy(&row) {
        return Ok(scope.null());
    }
    cb::construct(scope, &constructor, &[row], "InvItem")
}

pub(super) fn inventory_name_matches<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    wanted: &Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let row = args.get(scope, 0);
    if !cb::truthy(&row) {
        return Ok(row);
    }
    let name = cb::get(scope, &row, "name")?;
    if !name.is_string() {
        return Ok(scope.bool(false));
    }
    let name = cb::get(scope, &row, "name")?;
    let lowered = cb::call_method(scope, &name, "toLowerCase", &[], "toLowerCase")?;
    Ok(scope.bool(lowered.strict_equals(wanted)))
}

pub(super) fn inventory_used<'js>(scope: &Scope<'js>) -> cb::JsResult<'js, Val<'js>> {
    let rows = inventory_rows(scope)?;
    let predicate = callback_without_data(scope, inventory_named_row)?;
    let filtered = array_filter(scope, &rows, predicate, "filter")?;
    cb::get(scope, &filtered, "length")
}

pub(super) fn inventory_count<'js>(
    scope: &Scope<'js>,
    name: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let wanted = lower_string(scope, name)?;
    let rows = inventory_rows(scope)?;
    let predicate = callback_function(scope, inventory_name_matches, wanted)?;
    let filtered = array_filter(scope, &rows, predicate, "filter")?;
    reduce_item_counts(scope, &filtered)
}

pub(super) fn inventory_count_by_id<'js>(
    scope: &Scope<'js>,
    id: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let rows = inventory_rows(scope)?;
    let length = cb::get(scope, &rows, "length")?;
    if length.strict_equals(&cb::num(scope, 0.0)) {
        return Ok(cb::num(scope, 0.0));
    }
    let has_id = callback_without_data(scope, inventory_has_nonzero_id)?;
    let some = cb::get(scope, &rows, "some")?;
    let any_id = cb::call(scope, &some, rows.clone(), &[has_id], "some")?;
    if !cb::truthy(&any_id) {
        return Err(cb::not_impl(scope, "Inventory.countById"));
    }
    let id = global_call(scope, "Number", &[id])?;
    let predicate = callback_function(scope, inventory_id_matches, id)?;
    let filtered = array_filter(scope, &rows, predicate, "filter")?;
    reduce_item_counts(scope, &filtered)
}

pub(super) fn inventory_has_nonzero_id<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let row = args.get(scope, 0);
    if !cb::truthy(&row) {
        return Ok(row);
    }
    let id = cb::get(scope, &row, "id")?;
    let nonzero = if id.is_number() {
        let id = cb::get(scope, &row, "id")?;
        !id.strict_equals(&cb::num(scope, 0.0))
    } else {
        false
    };
    Ok(scope.bool(nonzero))
}

pub(super) fn inventory_id_matches<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    wanted: &Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let row = args.get(scope, 0);
    if !cb::truthy(&row) {
        return Ok(row);
    }
    let id = cb::get(scope, &row, "id")?;
    Ok(scope.bool(id.strict_equals(wanted)))
}

pub(super) fn reduce_item_counts<'js>(
    scope: &Scope<'js>,
    rows: &Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let reduce = cb::get(scope, rows, "reduce")?;
    let callback = callback_without_data(scope, add_item_count)?;
    let zero = cb::num(scope, 0.0);
    cb::call(scope, &reduce, rows.clone(), &[callback, zero], "reduce")
}

pub(super) fn add_item_count<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let item = args.get(scope, 1);
    let count = cb::get(scope, &item, "count")?;
    let addend = if count.is_number() {
        cb::get(scope, &item, "count")?
    } else {
        cb::num(scope, 0.0)
    };
    cb::add(scope, args.get(scope, 0), addend)
}

pub(super) fn inventory_is_full<'js>(
    scope: &Scope<'js>,
    inventory: Val<'js>,
    host: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let size = inventory_capacity(scope, &host)?;
    let zero = cb::num(scope, 0.0);
    if !cb::gt(scope, size.clone(), zero)? {
        return Ok(scope.bool(false));
    }
    let used = inventory_used_method(scope, &inventory)?;
    let is_full = cb::ge(scope, used, size)?;
    Ok(scope.bool(is_full))
}

pub(super) fn inventory_free<'js>(
    scope: &Scope<'js>,
    inventory: Val<'js>,
    host: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let size = inventory_capacity(scope, &host)?;
    let zero = cb::num(scope, 0.0);
    if !cb::gt(scope, size.clone(), zero.clone())? {
        return Ok(zero);
    }
    let math = scope.global().get(scope, "Math")?;
    let max = cb::get(scope, &math, "max")?;
    let used = inventory_used_method(scope, &inventory)?;
    let remaining = cb::sub(scope, size, used)?;
    cb::call(scope, &max, math, &[zero, remaining], "Math.max")
}

pub(super) fn inventory_used_method<'js>(
    scope: &Scope<'js>,
    inventory: &Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let used = cb::get(scope, inventory, "used")?;
    cb::call(scope, &used, inventory.clone(), &[], "Inventory.used")
}

pub(super) fn inventory_interact<'js>(
    scope: &Scope<'js>,
    item: Val<'js>,
    action: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let name = cb::get(scope, &item, "name")?;
    let action = global_string(scope, action)?;
    let op = cb::string(scope, "held");
    cb::object(scope, &[("op", op), ("name", name), ("action", action)])
}
