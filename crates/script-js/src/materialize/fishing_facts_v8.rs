//! The content-derived fishing facts the rs2b0t script API publishes: the pinned
//! whirlpool ids, the Gerrant price list, the bait rule, the two gear vendors and
//! the frozen vendor-selection and buy-plan family.
//!
//! The facts are read from the selected game data and the immutable `api::fishing_gear`
//! statics, never from a compiled rs2b0t table. The plans are `script::fishing_gear`
//! over caller-owned pieces: [`buys`] calls the caller's own count functions exactly
//! where the frozen loops would reach them. The curated fishing tables (methods and
//! gear names) are no longer materialized here; an rs2b0t script that imports them
//! resolves them from its `--catalog` source tree instead.

use super::callback_v8::{self as cb, JsResult};
use crate::runtime::v8_runtime::Runtime;
use api::fishing_gear;

mod buys;
mod host;
mod values;
use self::buys::*;
use self::host::*;
use self::values::*;

type Value<'s> = v8::Local<'s, v8::Value>;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_fishing_facts", fishing_facts)
}

fn fishing_facts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = run(scope, &args);
    cb::finish(scope, rv, result);
}

fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, Value<'s>> {
    let op = args.get(0).to_rust_string_lossy(scope);
    match op.as_str() {
        "whirlpoolIds" => whirlpool_ids(scope),
        "shopCosts" => shop_costs(scope),
        "gerrantOnly" => gerrant_only(scope),
        "shopCost" => shop_cost(scope, args.get(1)),
        "isBait" => is_bait(scope, args.get(1)),
        "gerrantVendor" => vendor(scope, args.get(1), fishing_gear::gerrant_vendor()),
        "harryVendor" => vendor(scope, args.get(1), fishing_gear::harry_vendor()),
        _ => planner(scope, args),
    }
}

fn planner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, Value<'s>> {
    let op = args.get(0).to_rust_string_lossy(scope);
    match op.as_str() {
        "vendorFor" => vendor_for(scope, args.get(1), args.get(2), args.get(3)),
        "withBait" => with_bait(scope, args.get(1), args.get(2)),
        "planBuys" => plan_buys(
            scope,
            args.get(1),
            args.get(2),
            args.get(3),
            args.get(4),
            PlanShape::All,
        ),
        "planAcquire" => plan_buys(
            scope,
            args.get(1),
            args.get(2),
            args.get(3),
            args.get(4),
            PlanShape::First,
        ),
        "buyPlansCost" => plans_cost(scope, args.get(1)),
        "shopCart" => plan_buys(
            scope,
            args.get(1),
            args.get(2),
            args.get(3),
            args.get(4),
            PlanShape::Cart,
        ),
        "shopableMissing" => shopable_missing(scope, args.get(1), args.get(2)),
        _ => Err(cb::type_error(scope, "fishing facts: unknown operation")),
    }
}

/// `WHIRLPOOL_IDS` from the selected content's NPC records; `undefined` (the shim
/// then refuses) without them.
fn whirlpool_ids<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    let Some(data) = crate::scene::selected_data::selected_data() else {
        return Ok(v8::undefined(scope).into());
    };
    let Some(ids) = fishing_gear::whirlpool_ids(data.as_ref()) else {
        return Ok(v8::undefined(scope).into());
    };
    let set = v8::Set::new(scope);
    for id in ids {
        let id = v8::Integer::new(scope, id).into();
        add_to_set(scope, &set, id)?;
    }
    Ok(set.into())
}

/// `FISHING_SHOP_COSTS` in table order: a plain `{ name: cost }` object. A build
/// without local game data publishes the empty table, exactly as the catalog did.
fn shop_costs<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    let Ok(costs) = fishing_gear::fishing_shop_costs() else {
        return cb::object(scope, &[]);
    };
    let fields: Vec<(&str, Value<'s>)> = costs
        .iter()
        .map(|(name, cost)| (*name, v8::Integer::new(scope, *cost).into()))
        .collect();
    cb::object(scope, &fields)
}

/// `GERRANT_ONLY_FISHING`: the lowercase item names only Gerrant stocks, as a Set.
/// A build without local game data publishes the empty set.
fn gerrant_only<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Value<'s>> {
    let Ok(only) = fishing_gear::gerrant_only_fishing() else {
        return Ok(v8::Set::new(scope).into());
    };
    let set = v8::Set::new(scope);
    for name in only {
        let name = cb::string(scope, name);
        add_to_set(scope, &set, name)?;
    }
    Ok(set.into())
}

/// `GERRANT_VENDOR` / `HARRY_VENDOR`: `{ keeper, stand, bankStand }` in that key order, the two stands as
/// instances of the `Tile` class the caller's module passes. Without local game data, returns `undefined`
/// so the shim binds a fail-closed `notImplValue` proxy instead of crashing unrelated module evaluation.
fn vendor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_class: Value<'s>,
    result: Result<&'static fishing_gear::FishingVendor, api::selected::FactError>,
) -> JsResult<'s, Value<'s>> {
    let Ok(vendor) = result else {
        return Ok(v8::undefined(scope).into());
    };
    vendor_object(scope, tile_class, vendor)
}

/// A table the build lacks (no local game data) refuses as a `TypeError` naming the table.
pub(super) fn facts<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    result: Result<T, api::selected::FactError>,
) -> JsResult<'s, T> {
    result.map_err(|error| cb::type_error(scope, &format!("fishing facts: {error:?}")))
}

/// One `Set.add`, surfacing a V8 failure as a throw.
fn add_to_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    set: &v8::Set,
    item: Value<'s>,
) -> JsResult<'s, ()> {
    cb::catching(scope, |s| set.add(s, item))?;
    Ok(())
}
