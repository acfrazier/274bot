//! Pack filters: name patterns, the pack count reductions, the matching-item
//! counts and slots, and the bank predicate.

use super::*;

pub(super) fn matches_any<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Value>,
    patterns: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    if name.is_null_or_undefined() {
        return Ok(v8::Boolean::new(scope, false).into());
    }
    let name = lower_string(scope, name)?;
    let patterns = if cb::truthy(scope, patterns) {
        patterns
    } else {
        v8::Array::new(scope, 0).into()
    };
    let some = cb::get(scope, patterns, "some")?;
    let predicate = callback_function(scope, pattern_matches, name, 1, "matchesAny some")?;
    cb::call(scope, some, patterns, &[predicate], "some")
}

pub(super) fn pattern_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let pattern = global_string(scope, args.get(0))?;
        let trimmed = cb::call_method(scope, pattern, "trim", &[], "trim")?;
        let lowered = cb::call_method(scope, trimmed, "toLowerCase", &[], "toLowerCase")?;
        let length = cb::get(scope, lowered, "length")?;
        let zero = cb::num(scope, 0.0);
        if !cb::gt(scope, length, zero)? {
            return Ok(v8::Boolean::new(scope, false).into());
        }
        let matched = cb::call_method(scope, args.data(), "includes", &[lowered], "includes")?;
        Ok(matched)
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn pack_count_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let item = args.get(0);
        if !cb::truthy(scope, item) {
            return Ok(item);
        }
        let name = cb::get(scope, item, "name")?;
        matches_any(scope, name, args.data())
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn pack_count_reduce<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let count = cb::get(scope, args.get(1), "count")?;
        let addend = if count.is_number() {
            count
        } else {
            cb::num(scope, 0.0)
        };
        cb::add(scope, args.get(0), addend)
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn matching_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: v8::Local<'s, v8::Value>,
    patterns: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let items = or_empty_array(scope, items);
    let filter = cb::get(scope, items, "filter")?;
    let predicate = callback_function(scope, pack_count_filter, patterns, 1, "pack rule filter")?;
    cb::call(scope, filter, items, &[predicate], "filter")
}

pub(super) fn count_matching<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: v8::Local<'s, v8::Value>,
    patterns: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let filtered = matching_filter(scope, items, patterns)?;
    let reduce = cb::get(scope, filtered, "reduce")?;
    let reducer = callback_without_data(scope, pack_count_reduce, 2, "pack rule reduce")?;
    let zero = cb::num(scope, 0.0);
    cb::call(scope, reduce, filtered, &[reducer, zero], "reduce")
}

pub(super) fn slots_matching<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: v8::Local<'s, v8::Value>,
    patterns: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let filtered = matching_filter(scope, items, patterns)?;
    cb::get(scope, filtered, "length")
}

pub(super) fn should_bank<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    loot_slots: v8::Local<'s, v8::Value>,
    bank_at: v8::Local<'s, v8::Value>,
    inventory_full: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    if cb::ge(scope, loot_slots, bank_at)? {
        return Ok(v8::Boolean::new(scope, true).into());
    }
    if !cb::truthy(scope, inventory_full) {
        return Ok(inventory_full);
    }
    let zero = cb::num(scope, 0.0);
    let has_loot = cb::gt(scope, loot_slots, zero)?;
    Ok(v8::Boolean::new(scope, has_loot).into())
}
