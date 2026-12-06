//! The catalog's op dispatch: each `__rs2b0t_gather_catalog` op to its table or
//! lookup.

use super::*;

pub(super) fn dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, Value<'s>> {
    let operation = args.get(0);
    if !operation.is_int32() {
        return Err(cb::not_impl(scope, "gather catalog member"));
    }
    let op = operation.int32_value(scope).unwrap_or(-1);
    if op < MINING_LABEL {
        remember_tile(scope, args.get(1))?;
        // A build without local game data loads every script that imports a catalog module:
        // the constant tables are then empty (or `undefined` for a single row), and only a
        // member that needs a table refuses.
        if gather_camps::mining_camps().is_err() {
            return Ok(unavailable_table(scope, op));
        }
        return table_member(scope, op);
    }
    member(scope, args, op)
}

fn table_member<'s>(scope: &mut v8::PinScope<'s, '_>, op: i32) -> JsResult<'s, Value<'s>> {
    match op {
        WOODCUTTING_TABLE => woodcutting_table(scope),
        MINING_TABLE => mining_table(scope),
        FISHING_TABLE => fishing_table(scope),
        METHODS_TABLE => methods_table(scope),
        MINING_LABELS => mining_labels(scope),
        WHIRLPOOL_IDS => whirlpool_ids(scope),
        SHOP_COSTS => shop_costs(scope),
        COOK_SURFACES => surface_array(scope),
        THREE_TICK_FLY_GEAR => three_tick_fly_gear(scope),
        _ => list_member(scope, op),
    }
}

fn list_member<'s>(scope: &mut v8::PinScope<'s, '_>, op: i32) -> JsResult<'s, Value<'s>> {
    match op {
        SHILO_VENDOR => shilo_vendor(scope),
        GERRANT_VENDOR => vendor_object(scope, FishingShop::Gerrant),
        HARRY_VENDOR => vendor_object(scope, FishingShop::Harry),
        METHOD_OPTIONS => {
            let names = facts(scope, fishing_gear::method_names())?;
            Ok(strings(scope, names))
        }
        GEAR_NAMES => {
            let names = facts(scope, fishing_gear::all_gear_names())?;
            Ok(strings(scope, names))
        }
        GERRANT_ONLY => {
            let only = facts(scope, fishing_gear::gerrant_only_fishing())?;
            let items: Vec<Value<'s>> = only.iter().map(|name| cb::string(scope, name)).collect();
            set_of(scope, &items)
        }
        _ => Err(cb::not_impl(scope, "gather catalog member")),
    }
}

fn member<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: i32,
) -> JsResult<'s, Value<'s>> {
    match op {
        KEEP_NAMES | GEAR_LABEL | HAS_GEAR | MISSING_GEAR | RESTOCK_PLAN | SPOT_MATCHES
        | SHOPABLE_MISSING => gear_member(scope, args, op),
        SHOP_COST | VENDOR_FOR | IS_BAIT | WITH_BAIT | PLAN_BUYS | PLAN_ACQUIRE | SHOP_CART
        | PLANS_COST => plan_member(scope, args, op),
        _ => cook_member(scope, args, op),
    }
}

fn gear_member<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: i32,
) -> JsResult<'s, Value<'s>> {
    match op {
        KEEP_NAMES => keep_names(scope, args.get(1)),
        GEAR_LABEL => gear_label(scope, args.get(1)),
        HAS_GEAR => has_gear(scope, args.get(1), args.get(2)),
        MISSING_GEAR => missing_gear(scope, args.get(1), args.get(2)),
        RESTOCK_PLAN => restock_plan(scope, args.get(1), args.get(2), args.get(3)),
        SPOT_MATCHES => spot_matches(scope, args.get(1), args.get(2)),
        SHOPABLE_MISSING => shopable_missing(scope, args.get(1), args.get(2)),
        _ => Err(cb::not_impl(scope, "gather catalog member")),
    }
}

fn plan_member<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: i32,
) -> JsResult<'s, Value<'s>> {
    match op {
        SHOP_COST => shop_cost(scope, args.get(1)),
        VENDOR_FOR => vendor_for(scope, args.get(1), args.get(2)),
        IS_BAIT => is_bait(scope, args.get(1)),
        WITH_BAIT => with_bait(scope, args.get(1), args.get(2)),
        PLAN_BUYS => plan_buys(scope, args.get(1), args.get(2), args.get(3), PlanShape::All),
        PLAN_ACQUIRE => plan_buys(
            scope,
            args.get(1),
            args.get(2),
            args.get(3),
            PlanShape::First,
        ),
        SHOP_CART => plan_buys(
            scope,
            args.get(1),
            args.get(2),
            args.get(3),
            PlanShape::Cart,
        ),
        PLANS_COST => plans_cost(scope, args.get(1)),
        _ => Err(cb::not_impl(scope, "gather catalog member")),
    }
}

fn cook_member<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: i32,
) -> JsResult<'s, Value<'s>> {
    match op {
        MINING_LABEL => mining_label(scope, args.get(1)),
        RESOLVE_METHOD => resolve_method(scope, args.get(1)),
        COOK_SURFACE_FOR => cook_surface_for_camp(scope, args.get(1), args.get(2)),
        RESOLVE_COOK => {
            resolve_cook_surface(scope, args.get(1), args.get(2), args.get(3), args.get(4))
        }
        WITH_THREE_TICK_FLY_GEAR => with_three_tick_fly_gear(scope, args.get(1)),
        _ => Err(cb::not_impl(scope, "gather catalog member")),
    }
}

/// Frozen `miningLocationLabel` (`miningLocations.ts:55-59`): the row's own `name` value, or the formatted label
/// when `recommendedCombat != null`.
pub(super) fn mining_label<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    loc: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let recommended = cb::get(scope, loc, "recommendedCombat")?;
    if recommended.is_null_or_undefined() {
        return cb::get(scope, loc, "name");
    }
    let name = cb::get(scope, loc, "name")?;
    let name = cb::to_string(scope, name)?;
    let recommended = cb::get(scope, loc, "recommendedCombat")?;
    let recommended = cb::to_string(scope, recommended)?;
    Ok(cb::string(
        scope,
        &format!("{name} ({recommended} Combat recommended)"),
    ))
}

/// Frozen `resolveFishMethod` (`fishingMethods.ts:90-92`): the exact-name method, else the first, as the one
/// materialized method object.
pub(super) fn resolve_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let methods = methods_table(scope)?;
    let index = match name.is_string() {
        true => {
            let wanted = cb::to_string(scope, name)?;
            facts(scope, fishing_gear::fishing_methods())?
                .iter()
                .position(|method| method.name == wanted)
                .unwrap_or(0)
        }
        false => 0,
    };
    cb::get_index(scope, methods, index as u32)
}
