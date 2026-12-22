//! The content-derived fishing facts the rs2b0t script API publishes: the pinned
//! whirlpool ids, the Gerrant price list, the bait rule, the two gear vendors and
//! the frozen vendor-selection and buy-plan family.
//!
//! The facts are read from the selected game data and the immutable `api::fishing_gear`
//! statics, never from a compiled rs2b0t table. The plans are `crate::fishing_gear`
//! over caller-owned pieces: [`buys`] calls the caller's own count functions exactly
//! where the frozen loops would reach them. The curated fishing tables (methods and
//! gear names) are no longer materialized here; an rs2b0t script that imports them
//! resolves them from its `--catalog` source tree instead.

use super::callback_v8::{self as cb, CallArgs, JsResult, Scope, Val};
use crate::runtime::v8_runtime::Runtime;
use api::fishing_gear;

mod buys;
mod host;
mod values;
use self::buys::*;
use self::host::*;
use self::values::*;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_fishing_facts", fishing_facts)
}

fn fishing_facts<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let op = scope.to_js_string(&args.get(scope, 0)).unwrap_or_default();
    match op.as_str() {
        "whirlpoolIds" => whirlpool_ids(scope),
        "shopCosts" => shop_costs(scope),
        "gerrantOnly" => gerrant_only(scope),
        "shopCost" => shop_cost(scope, &args.get(scope, 1)),
        "isBait" => is_bait(scope, &args.get(scope, 1)),
        "gerrantVendor" => vendor(scope, &args.get(scope, 1), fishing_gear::gerrant_vendor()),
        "harryVendor" => vendor(scope, &args.get(scope, 1), fishing_gear::harry_vendor()),
        _ => planner(scope, &op, &args),
    }
}

fn planner<'js>(scope: &Scope<'js>, op: &str, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let plan = |scope: &Scope<'js>, shape| {
        plan_buys(
            scope,
            &args.get(scope, 1),
            args.get(scope, 2),
            args.get(scope, 3),
            &args.get(scope, 4),
            shape,
        )
    };
    match op {
        "vendorFor" => vendor_for(
            scope,
            &args.get(scope, 1),
            args.get(scope, 2),
            &args.get(scope, 3),
        ),
        "withBait" => with_bait(scope, &args.get(scope, 1), &args.get(scope, 2)),
        "planBuys" => plan(scope, PlanShape::All),
        "planAcquire" => plan(scope, PlanShape::First),
        "buyPlansCost" => plans_cost(scope, &args.get(scope, 1)),
        "shopCart" => plan(scope, PlanShape::Cart),
        "shopableMissing" => shopable_missing(scope, args.get(scope, 1), args.get(scope, 2)),
        _ => Err(cb::type_error(scope, "fishing facts: unknown operation")),
    }
}

/// `new Set()`.
fn new_set<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let constructor = scope.global().get(scope, "Set")?;
    cb::construct(scope, &constructor, &[], "Set")
}

/// `WHIRLPOOL_IDS` from the selected content's NPC records; `undefined` (the shim
/// then refuses) without them.
fn whirlpool_ids<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let Some(data) = crate::scene::selected_data::selected_data() else {
        return Ok(scope.undefined());
    };
    let Some(ids) = fishing_gear::whirlpool_ids(data.as_ref()) else {
        return Ok(scope.undefined());
    };
    let set = new_set(scope)?;
    for id in ids {
        add_to_set(scope, &set, scope.int(id))?;
    }
    Ok(set)
}

/// `FISHING_SHOP_COSTS` in table order: a plain `{ name: cost }` object. A build
/// without local game data publishes the empty table, exactly as the catalog did.
fn shop_costs<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let Ok(costs) = fishing_gear::fishing_shop_costs() else {
        return cb::object(scope, &[]);
    };
    let fields: Vec<(&str, Val<'js>)> = costs
        .iter()
        .map(|(name, cost)| (*name, scope.int(*cost)))
        .collect();
    cb::object(scope, &fields)
}

/// `GERRANT_ONLY_FISHING`: the lowercase item names only Gerrant stocks, as a Set.
/// A build without local game data publishes the empty set.
fn gerrant_only<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let set = new_set(scope)?;
    let Ok(only) = fishing_gear::gerrant_only_fishing() else {
        return Ok(set);
    };
    for name in only {
        add_to_set(scope, &set, cb::string(scope, name))?;
    }
    Ok(set)
}

/// `GERRANT_VENDOR` / `HARRY_VENDOR`: `{ keeper, stand, bankStand }` in that key order, the two stands as
/// instances of the `Tile` class the caller's module passes. Without local game data, returns `undefined`
/// so the shim binds a fail-closed `notImplValue` proxy instead of crashing unrelated module evaluation.
fn vendor<'js>(
    scope: &Scope<'js>,
    tile_class: &Val<'js>,
    result: Result<&'static fishing_gear::FishingVendor, api::selected::FactError>,
) -> JsResult<'js, Val<'js>> {
    let Ok(vendor) = result else {
        return Ok(scope.undefined());
    };
    vendor_object(scope, tile_class, vendor)
}

/// A table the build lacks (no local game data) refuses as a `TypeError` naming the table.
pub(super) fn facts<'js, T>(
    scope: &Scope<'js>,
    result: Result<T, api::selected::FactError>,
) -> JsResult<'js, T> {
    result.map_err(|error| cb::type_error(scope, &format!("fishing facts: {error:?}")))
}

/// One `Set.add`.
fn add_to_set<'js>(scope: &Scope<'js>, set: &Val<'js>, item: Val<'js>) -> JsResult<'js, ()> {
    cb::call_method(scope, set, "add", &[item], "set.add")?;
    Ok(())
}
