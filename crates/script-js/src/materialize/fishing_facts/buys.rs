//! Buy plans: the shop cost and vendor lookups, the bait rule, the restocked
//! piece copies, and the plan objects the frozen `planFishingGearBuys` returns.

use super::*;
use crate::fishing_gear::{self as gear, BuyPlan};
use crate::gather_locations::js_max;

pub(super) fn shop_cost<'js>(scope: &Scope<'js>, name: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let lowered = lowercase(scope, name)?;
    let cost = facts(scope, fishing_gear::shop_cost(&lowered))?;
    Ok(match cost {
        Some(cost) => scope.int(cost),
        None => scope.null(),
    })
}

pub(super) fn vendor_for<'js>(
    scope: &Scope<'js>,
    name: &Val<'js>,
    near: Val<'js>,
    tile_class: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let lowered = lowercase(scope, name)?;
    let tables = facts(scope, fishing_gear::fishing_tables())?;
    let shop = tables.vendor_for(&lowered, |harry, gerrant| {
        near_distances(scope, &near, harry, gerrant)
    })?;
    vendor_object(scope, tile_class, tables.vendor(shop))
}

pub(super) fn is_bait<'js>(scope: &Scope<'js>, piece: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let restock = cb::get(scope, piece, "restock")?;
    let restock = cb::number(scope, &restock)?;
    let bait = fishing_gear::is_bait_piece(restock, || {
        let name = cb::get(scope, piece, "name")?;
        lowercase(scope, &name)
    })?;
    Ok(scope.bool(bait))
}

/// Frozen `withBaitTarget`: `{ gear }` where a bait piece is a copy of the caller's piece with `restock` set to
/// the target and every other piece is the caller's own object.
pub(super) fn with_bait<'js>(
    scope: &Scope<'js>,
    method: &Val<'js>,
    bait_qty: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let floored = {
        let value = cb::number(scope, bait_qty)?;
        value.floor()
    };
    let target = js_max(1.0, floored);
    let gear_value = method_gear(scope, method)?;
    let mut host = JsGear::open(
        scope,
        &gear_value,
        "map",
        Counts::Plain(scope.undefined()),
        None,
    )?;
    let (_, flags) = gear::bait_target(&mut host, floored)?;
    let mut out = Vec::with_capacity(flags.len());
    for (piece, bait) in flags.into_iter().enumerate() {
        out.push(if bait {
            copy_with_restock(scope, &host.pieces[piece], target)?
        } else {
            host.pieces[piece].clone()
        });
    }
    let gear_array = array(scope, &out)?;
    cb::object(scope, &[("gear", gear_array)])
}

/// `{ ...piece, restock: target }`: the piece's own enumerable string keys, in order, copied onto a plain
/// object with `restock` set to the target. An own `__proto__` stays an own data property. Nothing about a
/// caller's key list is cached, so callers cannot grow per-context state.
pub(super) fn copy_with_restock<'js>(
    scope: &Scope<'js>,
    piece: &Val<'js>,
    target: f64,
) -> JsResult<'js, Val<'js>> {
    let Some(source) = piece.as_obj() else {
        return Err(cb::not_impl(scope, "bait piece that is not an object"));
    };
    let names = source.own_enumerable_keys(scope)?;
    let mut values = Vec::with_capacity(names.len());
    for name in &names {
        values.push(source.get(scope, name)?);
    }
    let copy = scope.new_object()?;
    for (name, value) in names.iter().zip(values) {
        copy.create_data_property(scope, name, value)?;
    }
    copy.create_data_property(scope, "restock", cb::num(scope, target))?;
    Ok(copy.into_val())
}

/// Which plans a `planFishingGearBuys` family member returns.
#[derive(Clone, Copy)]
pub(super) enum PlanShape {
    /// `planFishingGearBuys`: every plan.
    All,
    /// `planFishingGearAcquire`: the first plan or `null`.
    First,
    /// `fishingGearShopCart`: the plans of the first plan's shop.
    Cart,
}

pub(super) fn plan_buys<'js>(
    scope: &Scope<'js>,
    method: &Val<'js>,
    world: Val<'js>,
    opts: Val<'js>,
    tile_class: &Val<'js>,
    shape: PlanShape,
) -> JsResult<'js, Val<'js>> {
    let (opts, bait_qty) = if opts.is_undefined() {
        (None, 1000.0)
    } else {
        let bait = cb::get(scope, &opts, "baitQty")?;
        let bait = if bait.is_null_or_undefined() {
            cb::num(scope, 1000.0)
        } else {
            bait
        };
        let bait = cb::number(scope, &bait)?;
        (Some(opts), bait)
    };
    let gear_value = method_gear(scope, method)?;
    let mut host = JsGear::open(scope, &gear_value, "", Counts::World(world), opts)?;
    let plans = gear::buy_plans(&mut host, bait_qty)?;
    let plans = match shape {
        PlanShape::Cart => gear::shop_cart(plans),
        PlanShape::First => plans.into_iter().take(1).collect(),
        PlanShape::All => plans,
    };
    if matches!(shape, PlanShape::First) {
        return match plans.first() {
            Some(plan) => plan_object(&mut host, plan, tile_class),
            None => Ok(scope.null()),
        };
    }
    let mut rows = Vec::with_capacity(plans.len());
    for plan in &plans {
        rows.push(plan_object(&mut host, plan, tile_class)?);
    }
    array(scope, &rows)
}

/// `{ kind: 'buy', name, cost, qty, vendor, equip: false, reason }`.
fn plan_object<'js>(
    host: &mut JsGear<'_, 'js>,
    plan: &BuyPlan,
    tile_class: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let name = host.name_value(plan.piece)?;
    let scope = host.scope;
    let tables = facts(scope, fishing_gear::fishing_tables())?;
    let vendor = vendor_object(scope, tile_class, tables.vendor(plan.shop))?;
    let qty = cb::num(scope, plan.qty);
    let shown_qty = cb::to_string(scope, &qty)?;
    let shown_name = cb::to_string(scope, &name)?;
    cb::object(
        scope,
        &[
            ("kind", cb::string(scope, "buy")),
            ("name", name),
            ("cost", cb::num(scope, plan.cost)),
            ("qty", qty),
            ("vendor", vendor),
            ("equip", scope.bool(false)),
            (
                "reason",
                cb::string(scope, &format!("buy {shown_qty}\u{d7} {shown_name}")),
            ),
        ],
    )
}

/// Frozen `buyPlansCost`: `plans.reduce((sum, p) => sum + p.cost, 0)` over the caller's array, skipping holes.
pub(super) fn plans_cost<'js>(scope: &Scope<'js>, plans: &Val<'js>) -> JsResult<'js, Val<'js>> {
    if !plans.is_array() {
        let message = if plans.is_null_or_undefined() {
            "Cannot read properties of undefined (reading 'reduce')"
        } else {
            "plans.reduce is not a function"
        };
        return Err(cb::type_error(scope, message));
    }
    let length = cb::array_length(scope, plans)?;
    let mut sum = cb::num(scope, 0.0);
    for index in 0..length {
        if !cb::has_index(scope, plans, index)? {
            continue;
        }
        let plan = cb::get_index(scope, plans, index)?;
        let cost = cb::get(scope, &plan, "cost")?;
        sum = cb::add(scope, sum, cost)?;
    }
    Ok(sum)
}

/// Frozen `shopableMissingFishingGear`: the names of the missing pieces that have a shop price.
pub(super) fn shopable_missing<'js>(
    scope: &Scope<'js>,
    gear: Val<'js>,
    count: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let mut host = JsGear::open(scope, &gear, "", Counts::Plain(count), None)?;
    let missing = gear::shopable_missing_gear(&mut host)?;
    let mut names = Vec::with_capacity(missing.len());
    for piece in missing {
        names.push(host.name_value(piece)?);
    }
    array(scope, &names)
}
