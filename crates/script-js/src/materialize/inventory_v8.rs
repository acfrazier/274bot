//! Native V8 adapters for posted inventory, equipment, and pack rules.
//!
//! Existing readers operate on the current V8 snapshot with ordinary property
//! semantics. Newly completed backpack helpers use native observation validity.
//! Neither path retains rows or changes the existing interaction queue.

use super::callback_v8 as cb;
use crate::runtime::v8_runtime::Runtime;
use crate::scene::observed::{self, ItemRow};
use script::bank::ops::side_observation;
mod backpack;
mod callbacks;
mod counts;
mod equipment;
mod filters;
mod items;
mod use_on;
use self::backpack::*;
use self::callbacks::*;
use self::counts::*;
use self::equipment::*;
use self::filters::*;
use self::items::*;
use self::use_on::*;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_inventory", inventory_callback)?;
    cb::install(runtime, "__rs2b0t_pack_rules", pack_rules_callback)
}

fn inventory_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = inventory(scope, args);
    cb::finish(scope, rv, result);
}

fn pack_rules_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = pack_rules(scope, args);
    cb::finish(scope, rv, result);
}

fn inventory<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let operation = args.get(0);
    if !operation.is_int32() {
        return Err(cb::not_impl(scope, "Inventory operation"));
    }
    match operation.int32_value(scope).unwrap_or(-1) {
        op @ 0..=5 => inventory_stock_op(scope, &args, op),
        op @ (6..=10 | 15..=17) => inventory_item_op(scope, &args, op),
        op @ (11..=14 | 18 | 19) => equipment_op(scope, &args, op),
        _ => Err(cb::not_impl(scope, "Inventory operation")),
    }
}

/// The backpack and stock reads, operations 0 to 5.
fn inventory_stock_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: i32,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        0 => backpack_rows(scope),
        1 => backpack_capacity(scope, args.get(1)),
        2 => inventory_items(scope, args.get(1)),
        3 => inventory_first(scope, args.get(1), args.get(2)),
        4 => inventory_used(scope),
        5 => inventory_count(scope, args.get(1)),
        _ => Err(cb::not_impl(scope, "Inventory operation")),
    }
}

/// The item queries and actions, operations 6 to 10 and 15 to 17.
fn inventory_item_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: i32,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        6 => inventory_count_by_id(scope, args.get(1)),
        7 => inventory_is_full(scope, args.get(1), args.get(2)),
        8 => inventory_free(scope, args.get(1), args.get(2)),
        9 => inventory_interact(scope, args.get(1), args.get(2)),
        10 => inventory_use_on(scope, args.get(1), args.get(2), args.get(3)),
        15 => inventory_item_init(scope, args.get(1), args.get(2), args.get(3), args.get(4)),
        16 => inventory_item_actions(scope, args.get(1)),
        17 => inventory_contains(scope, args.get(1), args.get(2)),
        _ => Err(cb::not_impl(scope, "Inventory operation")),
    }
}

/// The equipment reads and changes, operations 11 to 14, 18 and 19.
fn equipment_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: i32,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        11 => equipment_items(scope),
        12 => equipment_contains(scope, args.get(1)),
        13 => equipment_equip(scope, args.get(1), args.get(2), args.get(3)),
        14 => equipment_unequip(scope, args.get(1), args.get(2)),
        18 => equipment_equip_by_id(scope, args.get(1)),
        19 => {
            let equipped = equipped_by_id(scope, args.get(1));
            Ok(v8::Boolean::new(scope, equipped).into())
        }
        _ => Err(cb::not_impl(scope, "Inventory operation")),
    }
}

/// Whether the posted equipment holds the item id `id`, when `id` is an int32.
fn equipped_by_id(scope: &mut v8::PinScope, id: v8::Local<v8::Value>) -> bool {
    if !id.is_int32() {
        return false;
    }
    let Some(id) = id.int32_value(scope) else {
        return false;
    };
    observed::with(|scene| equipment_has_id(scene.since_login(), id))
}

fn pack_rules<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let operation = args.get(0);
    if !operation.is_int32() {
        return Err(cb::not_impl(scope, "PackRules operation"));
    }
    match operation.int32_value(scope).unwrap_or(-1) {
        0 => matches_any(scope, args.get(1), args.get(2)),
        1 => count_matching(scope, args.get(1), args.get(2)),
        2 => slots_matching(scope, args.get(1), args.get(2)),
        3 => should_bank(scope, args.get(1), args.get(2), args.get(3)),
        4 => less_than(scope, args.get(1), args.get(2)),
        5 => low_hp_without_food(scope, &args),
        _ => Err(cb::not_impl(scope, "PackRules operation")),
    }
}

/// `a < b` as a boolean, with the frozen comparison's conversions.
fn less_than<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    a: v8::Local<'s, v8::Value>,
    b: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let should = cb::lt(scope, a, b)?;
    Ok(v8::Boolean::new(scope, should).into())
}

/// The low-HP check with no food: HP below the threshold and the food count is zero.
fn low_hp_without_food<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let hp_is_low = cb::lt(scope, args.get(1), args.get(2))?;
    let zero = cb::num(scope, 0.0);
    let no_food = args.get(3).strict_equals(zero);
    Ok(v8::Boolean::new(scope, hp_is_low && no_food).into())
}
