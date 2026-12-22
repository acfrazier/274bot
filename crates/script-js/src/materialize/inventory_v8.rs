//! Native V8 adapters for posted inventory, equipment, and pack rules.
//!
//! Existing readers operate on the current V8 snapshot with ordinary property
//! semantics. Newly completed backpack helpers use native observation validity.
//! Neither path retains rows or changes the existing interaction queue.

use super::callback_v8 as cb;
use crate::js_engine::{CallArgs, Scope, Val};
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

fn inventory_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    inventory(scope, args)
}

fn pack_rules_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    pack_rules(scope, args)
}

fn inventory<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> cb::JsResult<'js, Val<'js>> {
    let operation = args.get(scope, 0);
    let Some(operation) = operation
        .as_small_integer()
        .and_then(|n| i32::try_from(n).ok())
    else {
        return Err(cb::not_impl(scope, "Inventory operation"));
    };
    match operation {
        op @ 0..=5 => inventory_stock_op(scope, args, op),
        op @ (6..=10 | 15..=17) => inventory_item_op(scope, args, op),
        op @ (11..=14 | 18 | 19) => equipment_op(scope, args, op),
        _ => Err(cb::not_impl(scope, "Inventory operation")),
    }
}

/// The backpack and stock reads, operations 0 to 5.
fn inventory_stock_op<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
    op: i32,
) -> cb::JsResult<'js, Val<'js>> {
    match op {
        0 => backpack_rows(scope),
        1 => backpack_capacity(scope, args.get(scope, 1)),
        2 => inventory_items(scope, args.get(scope, 1)),
        3 => inventory_first(scope, args.get(scope, 1), args.get(scope, 2)),
        4 => inventory_used(scope),
        5 => inventory_count(scope, args.get(scope, 1)),
        _ => Err(cb::not_impl(scope, "Inventory operation")),
    }
}

/// The item queries and actions, operations 6 to 10 and 15 to 17.
fn inventory_item_op<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
    op: i32,
) -> cb::JsResult<'js, Val<'js>> {
    match op {
        6 => inventory_count_by_id(scope, args.get(scope, 1)),
        7 => inventory_is_full(scope, args.get(scope, 1), args.get(scope, 2)),
        8 => inventory_free(scope, args.get(scope, 1), args.get(scope, 2)),
        9 => inventory_interact(scope, args.get(scope, 1), args.get(scope, 2)),
        10 => inventory_use_on(
            scope,
            args.get(scope, 1),
            args.get(scope, 2),
            args.get(scope, 3),
        ),
        15 => inventory_item_init(
            scope,
            args.get(scope, 1),
            args.get(scope, 2),
            args.get(scope, 3),
            args.get(scope, 4),
        ),
        16 => inventory_item_actions(scope, args.get(scope, 1)),
        17 => inventory_contains(scope, args.get(scope, 1), args.get(scope, 2)),
        _ => Err(cb::not_impl(scope, "Inventory operation")),
    }
}

/// The equipment reads and changes, operations 11 to 14, 18 and 19.
fn equipment_op<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
    op: i32,
) -> cb::JsResult<'js, Val<'js>> {
    match op {
        11 => equipment_items(scope),
        12 => equipment_contains(scope, args.get(scope, 1)),
        13 => equipment_equip(
            scope,
            args.get(scope, 1),
            args.get(scope, 2),
            args.get(scope, 3),
        ),
        14 => equipment_unequip(scope, args.get(scope, 1), args.get(scope, 2)),
        18 => equipment_equip_by_id(scope, args.get(scope, 1)),
        19 => {
            let equipped = equipped_by_id(scope, args.get(scope, 1));
            Ok(scope.bool(equipped))
        }
        _ => Err(cb::not_impl(scope, "Inventory operation")),
    }
}

/// Whether the posted equipment holds the item id `id`, when `id` is an int32.
fn equipped_by_id(_scope: &Scope<'_>, id: Val<'_>) -> bool {
    let Some(id) = id.as_small_integer().and_then(|n| i32::try_from(n).ok()) else {
        return false;
    };
    observed::with(|scene| equipment_has_id(scene.since_login(), id))
}

fn pack_rules<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> cb::JsResult<'js, Val<'js>> {
    let operation = args.get(scope, 0);
    let Some(operation) = operation
        .as_small_integer()
        .and_then(|n| i32::try_from(n).ok())
    else {
        return Err(cb::not_impl(scope, "PackRules operation"));
    };
    match operation {
        0 => matches_any(scope, args.get(scope, 1), args.get(scope, 2)),
        1 => count_matching(scope, args.get(scope, 1), args.get(scope, 2)),
        2 => slots_matching(scope, args.get(scope, 1), args.get(scope, 2)),
        3 => should_bank(
            scope,
            args.get(scope, 1),
            args.get(scope, 2),
            args.get(scope, 3),
        ),
        4 => less_than(scope, args.get(scope, 1), args.get(scope, 2)),
        5 => low_hp_without_food(scope, args),
        _ => Err(cb::not_impl(scope, "PackRules operation")),
    }
}

/// `a < b` as a boolean, with the frozen comparison's conversions.
fn less_than<'js>(scope: &mut Scope<'js>, a: Val<'js>, b: Val<'js>) -> cb::JsResult<'js, Val<'js>> {
    let should = cb::lt(scope, a, b)?;
    Ok(scope.bool(should))
}

/// The low-HP check with no food: HP below the threshold and the food count is zero.
fn low_hp_without_food<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let hp = args.get(scope, 1);
    let threshold = args.get(scope, 2);
    let hp_is_low = cb::lt(scope, hp, threshold)?;
    let no_food = args.get(scope, 3).strict_equals(&scope.num(0.0));
    Ok(scope.bool(hp_is_low && no_food))
}
