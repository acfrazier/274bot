//! Inventory item shaping: the item field readers and the `Item` objects the
//! inventory exports hand to JS.

use super::*;

pub(super) fn integer_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Value>,
    field: &str,
) -> cb::JsResult<'s, bool> {
    let global = scope.get_current_context().global(scope);
    let number = cb::get(scope, global.into(), "Number")?;
    let function = cb::get(scope, number, "isInteger")?;
    let value = cb::get(scope, row, field)?;
    let result = cb::call(scope, function, number, &[value], "Number.isInteger")?;
    Ok(cb::truthy(scope, result))
}

pub(super) fn assign_item_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Value>,
    field: &str,
    value: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, ()> {
    let key = cb::string(scope, field);
    cb::assign(scope, target, key, value)
}

pub(super) fn inventory_item_init<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Value>,
    row: v8::Local<'s, v8::Value>,
    identity_key: v8::Local<'s, v8::Value>,
    row_key: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    // Read both isInteger callees before their corresponding argument getters.
    // Identity eligibility precedes ordinary field writes; its retained values
    // are read again only after those writes, as in the original constructor.
    let has_identity = integer_field(scope, row, "id")? && integer_field(scope, row, "slot")? && {
        let slot = cb::get(scope, row, "slot")?;
        let zero = cb::num(scope, 0.0);
        cb::ge(scope, slot, zero)?
    };
    for &(field, initialization) in &crate::shim::INV_ITEM_FIELDS {
        let value = cb::get(scope, row, field)?;
        let value = match initialization {
            crate::shim::InvItemFieldInit::NullishZero if value.is_null_or_undefined() => {
                cb::num(scope, 0.0)
            }
            crate::shim::InvItemFieldInit::NullishMinusOne if value.is_null_or_undefined() => {
                cb::num(scope, -1.0)
            }
            crate::shim::InvItemFieldInit::StrictTrue => {
                v8::Boolean::new(scope, value.is_true()).into()
            }
            _ => value,
        };
        assign_item_field(scope, target, field, value)?;
    }
    let identity = if has_identity {
        let id = cb::get(scope, row, "id")?;
        let slot = cb::get(scope, row, "slot")?;
        cb::object(scope, &[("id", id), ("slot", slot)])?
    } else {
        v8::null(scope).into()
    };
    cb::assign(scope, target, identity_key, identity)?;
    cb::assign(scope, target, row_key, row)?;
    Ok(v8::undefined(scope).into())
}

pub(super) fn inventory_item_actions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    let array = cb::get(scope, global.into(), "Array")?;
    let function = cb::get(scope, array, "isArray")?;
    let ops = cb::get(scope, row, "ops")?;
    let is_array = cb::call(scope, function, array, &[ops], "Array.isArray")?;
    if cb::truthy(scope, is_array) {
        let ops = cb::get(scope, row, "ops")?;
        cb::call_method(scope, ops, "slice", &[], "slice")
    } else {
        Ok(v8::Array::new(scope, 0).into())
    }
}

pub(super) fn inventory_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    constructor: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let rows = inventory_rows(scope)?;
    let predicate = callback_without_data(scope, inventory_named_row, 1, "Inventory.items filter")?;
    let filtered = array_filter(scope, rows, predicate, "filter")?;
    let mapper = callback_function(scope, construct_inventory_item, constructor, 1, "InvItem")?;
    array_map(scope, filtered, mapper, "map")
}

pub(super) fn inventory_named_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let row = args.get(0);
        if !cb::truthy(scope, row) {
            return Ok(row);
        }
        cb::get(scope, row, "name")
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn construct_inventory_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let constructor = args.data();
    let result = cb::construct(scope, constructor, &[args.get(0)], "InvItem");
    cb::finish(scope, rv, result);
}
