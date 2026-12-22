//! Inventory item shaping: the item field readers and the `Item` objects the
//! inventory exports hand to JS.

use super::*;

pub(super) fn integer_field<'js>(
    scope: &Scope<'js>,
    row: &Val<'js>,
    field: &str,
) -> cb::JsResult<'js, bool> {
    let number = scope.global().get(scope, "Number")?;
    let function = cb::get(scope, &number, "isInteger")?;
    let value = cb::get(scope, row, field)?;
    let result = cb::call(scope, &function, number, &[value], "Number.isInteger")?;
    Ok(cb::truthy(&result))
}

pub(super) fn assign_item_field<'js>(
    scope: &Scope<'js>,
    target: &Val<'js>,
    field: &str,
    value: Val<'js>,
) -> cb::JsResult<'js, ()> {
    let key = cb::string(scope, field);
    cb::assign(scope, target.clone(), key, value)
}

pub(super) fn inventory_item_init<'js>(
    scope: &Scope<'js>,
    target: Val<'js>,
    row: Val<'js>,
    identity_key: Val<'js>,
    row_key: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let has_identity =
        integer_field(scope, &row, "id")? && integer_field(scope, &row, "slot")? && {
            let slot = cb::get(scope, &row, "slot")?;
            let zero = cb::num(scope, 0.0);
            cb::ge(scope, slot, zero)?
        };
    for &(field, initialization) in &crate::shim::INV_ITEM_FIELDS {
        let value = cb::get(scope, &row, field)?;
        let value = match initialization {
            crate::shim::InvItemFieldInit::NullishZero if value.is_null_or_undefined() => {
                cb::num(scope, 0.0)
            }
            crate::shim::InvItemFieldInit::NullishMinusOne if value.is_null_or_undefined() => {
                cb::num(scope, -1.0)
            }
            crate::shim::InvItemFieldInit::StrictTrue => scope.bool(value.is_true()),
            _ => value,
        };
        assign_item_field(scope, &target, field, value)?;
    }
    let identity = if has_identity {
        let id = cb::get(scope, &row, "id")?;
        let slot = cb::get(scope, &row, "slot")?;
        cb::object(scope, &[("id", id), ("slot", slot)])?
    } else {
        scope.null()
    };
    assign_item_field(scope, &target, "snap", row.clone())?;
    cb::assign(scope, target.clone(), identity_key, identity)?;
    cb::assign(scope, target, row_key, row)?;
    Ok(scope.undefined())
}

pub(super) fn inventory_item_actions<'js>(
    scope: &Scope<'js>,
    row: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let array = scope.global().get(scope, "Array")?;
    let function = cb::get(scope, &array, "isArray")?;
    let ops = cb::get(scope, &row, "ops")?;
    let is_array = cb::call(scope, &function, array, &[ops], "Array.isArray")?;
    if cb::truthy(&is_array) {
        let ops = cb::get(scope, &row, "ops")?;
        cb::call_method(scope, &ops, "slice", &[], "slice")
    } else {
        Ok(scope.new_array()?.into_val())
    }
}

pub(super) fn inventory_items<'js>(
    scope: &Scope<'js>,
    constructor: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let rows = inventory_rows(scope)?;
    let predicate = callback_without_data(scope, inventory_named_row)?;
    let filtered = array_filter(scope, &rows, predicate, "filter")?;
    let mapper = callback_function(scope, construct_inventory_item, constructor)?;
    array_map(scope, &filtered, mapper, "map")
}

pub(super) fn inventory_named_row<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let row = args.get(scope, 0);
    if !cb::truthy(&row) {
        return Ok(row);
    }
    cb::get(scope, &row, "name")
}

pub(super) fn construct_inventory_item<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    constructor: &Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    cb::construct(scope, constructor, &[args.get(scope, 0)], "InvItem")
}
