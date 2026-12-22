//! Pack filters: name patterns, the pack count reductions, the matching-item
//! counts and slots, and the bank predicate.

use super::*;

pub(super) fn matches_any<'js>(
    scope: &Scope<'js>,
    name: Val<'js>,
    patterns: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    if name.is_null_or_undefined() {
        return Ok(scope.bool(false));
    }
    let name = lower_string(scope, name)?;
    let patterns = or_empty_array(scope, patterns)?;
    let some = cb::get(scope, &patterns, "some")?;
    let predicate = callback_function(scope, pattern_matches, name)?;
    cb::call(scope, &some, patterns, &[predicate], "some")
}

pub(super) fn pattern_matches<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    name: &Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let pattern = global_string(scope, args.get(scope, 0))?;
    let trimmed = cb::call_method(scope, &pattern, "trim", &[], "trim")?;
    let lowered = cb::call_method(scope, &trimmed, "toLowerCase", &[], "toLowerCase")?;
    let length = cb::get(scope, &lowered, "length")?;
    let zero = cb::num(scope, 0.0);
    if !cb::gt(scope, length, zero)? {
        return Ok(scope.bool(false));
    }
    cb::call_method(scope, name, "includes", &[lowered], "includes")
}

pub(super) fn pack_count_filter<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    patterns: &Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let item = args.get(scope, 0);
    if !cb::truthy(&item) {
        return Ok(item);
    }
    let name = cb::get(scope, &item, "name")?;
    matches_any(scope, name, patterns.clone())
}

pub(super) fn pack_count_reduce<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let count = cb::get(scope, &args.get(scope, 1), "count")?;
    let addend = if count.is_number() {
        count
    } else {
        cb::num(scope, 0.0)
    };
    cb::add(scope, args.get(scope, 0), addend)
}

pub(super) fn matching_filter<'js>(
    scope: &Scope<'js>,
    items: Val<'js>,
    patterns: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let items = or_empty_array(scope, items)?;
    let filter = cb::get(scope, &items, "filter")?;
    let predicate = callback_function(scope, pack_count_filter, patterns)?;
    cb::call(scope, &filter, items, &[predicate], "filter")
}

pub(super) fn count_matching<'js>(
    scope: &Scope<'js>,
    items: Val<'js>,
    patterns: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let filtered = matching_filter(scope, items, patterns)?;
    let reduce = cb::get(scope, &filtered, "reduce")?;
    let reducer = callback_without_data(scope, pack_count_reduce)?;
    let zero = cb::num(scope, 0.0);
    cb::call(scope, &reduce, filtered, &[reducer, zero], "reduce")
}

pub(super) fn slots_matching<'js>(
    scope: &Scope<'js>,
    items: Val<'js>,
    patterns: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let filtered = matching_filter(scope, items, patterns)?;
    cb::get(scope, &filtered, "length")
}

pub(super) fn should_bank<'js>(
    scope: &Scope<'js>,
    loot_slots: Val<'js>,
    bank_at: Val<'js>,
    inventory_full: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    if cb::ge(scope, loot_slots.clone(), bank_at)? {
        return Ok(scope.bool(true));
    }
    if !cb::truthy(&inventory_full) {
        return Ok(inventory_full);
    }
    let zero = cb::num(scope, 0.0);
    let has_loot = cb::gt(scope, loot_slots, zero)?;
    Ok(scope.bool(has_loot))
}
