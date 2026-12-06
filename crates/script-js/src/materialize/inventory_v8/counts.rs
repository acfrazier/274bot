//! Inventory counting and lookups: first match, name and id matches, used and
//! free slots, and the interaction helpers.

use super::*;

pub(super) fn inventory_contains<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    inventory: v8::Local<'s, v8::Value>,
    name: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let first = cb::call_method(scope, inventory, "first", &[name], "Inventory.first")?;
    Ok(v8::Boolean::new(scope, !first.is_null()).into())
}

pub(super) fn inventory_first<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Value>,
    constructor: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let wanted = lower_string(scope, name)?;
    let rows = inventory_rows(scope)?;
    let predicate = callback_function(
        scope,
        inventory_name_matches,
        wanted,
        1,
        "Inventory.first find",
    )?;
    let find = cb::get(scope, rows, "find")?;
    let row = cb::call(scope, find, rows, &[predicate], "find")?;
    if !cb::truthy(scope, row) {
        return Ok(v8::null(scope).into());
    }
    cb::construct(scope, constructor, &[row], "InvItem")
}

pub(super) fn inventory_name_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let row = args.get(0);
        if !cb::truthy(scope, row) {
            return Ok(row);
        }
        let name = cb::get(scope, row, "name")?;
        if !name.is_string() {
            return Ok(v8::Boolean::new(scope, false).into());
        }
        let name = cb::get(scope, row, "name")?;
        let lowered = cb::call_method(scope, name, "toLowerCase", &[], "toLowerCase")?;
        Ok(v8::Boolean::new(scope, lowered.strict_equals(args.data())).into())
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn inventory_used<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let rows = inventory_rows(scope)?;
    let predicate = callback_without_data(scope, inventory_named_row, 1, "Inventory.used filter")?;
    let filtered = array_filter(scope, rows, predicate, "filter")?;
    cb::get(scope, filtered, "length")
}

pub(super) fn inventory_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let wanted = lower_string(scope, name)?;
    let rows = inventory_rows(scope)?;
    let predicate = callback_function(
        scope,
        inventory_name_matches,
        wanted,
        1,
        "Inventory.count filter",
    )?;
    let filtered = array_filter(scope, rows, predicate, "filter")?;
    reduce_item_counts(scope, filtered)
}

pub(super) fn inventory_count_by_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let rows = inventory_rows(scope)?;
    let length = cb::get(scope, rows, "length")?;
    if length.strict_equals(cb::num(scope, 0.0)) {
        return Ok(cb::num(scope, 0.0));
    }
    let has_id = callback_without_data(
        scope,
        inventory_has_nonzero_id,
        1,
        "Inventory.countById some",
    )?;
    let some = cb::get(scope, rows, "some")?;
    let any_id = cb::call(scope, some, rows, &[has_id], "some")?;
    if !cb::truthy(scope, any_id) {
        return Err(cb::not_impl(scope, "Inventory.countById"));
    }
    let id = global_call(scope, "Number", &[id])?;
    let predicate = callback_function(
        scope,
        inventory_id_matches,
        id,
        1,
        "Inventory.countById filter",
    )?;
    let filtered = array_filter(scope, rows, predicate, "filter")?;
    reduce_item_counts(scope, filtered)
}

pub(super) fn inventory_has_nonzero_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let row = args.get(0);
        if !cb::truthy(scope, row) {
            return Ok(row);
        }
        let id = cb::get(scope, row, "id")?;
        let nonzero = if id.is_number() {
            let id = cb::get(scope, row, "id")?;
            !id.strict_equals(cb::num(scope, 0.0))
        } else {
            false
        };
        Ok(v8::Boolean::new(scope, nonzero).into())
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn inventory_id_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let row = args.get(0);
        if !cb::truthy(scope, row) {
            return Ok(row);
        }
        let id = cb::get(scope, row, "id")?;
        Ok(v8::Boolean::new(scope, id.strict_equals(args.data())).into())
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn reduce_item_counts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let reduce = cb::get(scope, rows, "reduce")?;
    let callback = callback_without_data(scope, add_item_count, 2, "Inventory count reduce")?;
    let zero = cb::num(scope, 0.0);
    cb::call(scope, reduce, rows, &[callback, zero], "reduce")
}

pub(super) fn add_item_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let count = cb::get(scope, args.get(1), "count")?;
        let addend = if count.is_number() {
            cb::get(scope, args.get(1), "count")?
        } else {
            cb::num(scope, 0.0)
        };
        cb::add(scope, args.get(0), addend)
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn inventory_is_full<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    inventory: v8::Local<'s, v8::Value>,
    host: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let size = inventory_capacity(scope, host)?;
    let zero = cb::num(scope, 0.0);
    if !cb::gt(scope, size, zero)? {
        return Ok(v8::Boolean::new(scope, false).into());
    }
    let used = inventory_used_method(scope, inventory)?;
    let is_full = cb::ge(scope, used, size)?;
    Ok(v8::Boolean::new(scope, is_full).into())
}

pub(super) fn inventory_free<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    inventory: v8::Local<'s, v8::Value>,
    host: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let size = inventory_capacity(scope, host)?;
    let zero = cb::num(scope, 0.0);
    if !cb::gt(scope, size, zero)? {
        return Ok(zero);
    }
    let global = scope.get_current_context().global(scope);
    let math = cb::get(scope, global.into(), "Math")?;
    let max = cb::get(scope, math, "max")?;
    let used = inventory_used_method(scope, inventory)?;
    let remaining = cb::sub(scope, size, used)?;
    let zero = cb::num(scope, 0.0);
    cb::call(scope, max, math, &[zero, remaining], "Math.max")
}

pub(super) fn inventory_used_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    inventory: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let used = cb::get(scope, inventory, "used")?;
    cb::call(scope, used, inventory, &[], "Inventory.used")
}

pub(super) fn inventory_interact<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: v8::Local<'s, v8::Value>,
    action: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let name = cb::get(scope, item, "name")?;
    let action = global_string(scope, action)?;
    let op = cb::string(scope, "held");
    cb::object(scope, &[("op", op), ("name", name), ("action", action)])
}
