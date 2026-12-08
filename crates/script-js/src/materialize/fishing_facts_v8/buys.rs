//! Buy plans: the shop cost and vendor lookups, the bait rule, the restocked
//! piece copies, and the plan objects the frozen `planFishingGearBuys` returns.

use super::*;
use script::fishing_gear::{self as gear, BuyPlan};
use script::gather_locations::js_max;

pub(super) fn shop_cost<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let lowered = lowercase(scope, name)?;
    let cost = facts(scope, fishing_gear::shop_cost(&lowered))?;
    Ok(match cost {
        Some(cost) => v8::Integer::new(scope, cost).into(),
        None => v8::null(scope).into(),
    })
}

pub(super) fn vendor_for<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: Value<'s>,
    near: Value<'s>,
    tile_class: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let lowered = lowercase(scope, name)?;
    let tables = facts(scope, fishing_gear::fishing_tables())?;
    let shop = tables.vendor_for(&lowered, |harry, gerrant| {
        near_distances(scope, near, harry, gerrant)
    })?;
    vendor_object(scope, tile_class, tables.vendor(shop))
}

pub(super) fn is_bait<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    piece: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let restock = cb::get(scope, piece, "restock")?;
    let restock = cb::number(scope, restock)?;
    let bait = fishing_gear::is_bait_piece(restock, || {
        let name = cb::get(scope, piece, "name")?;
        lowercase(scope, name)
    })?;
    Ok(boolean(scope, bait))
}

/// Frozen `withBaitTarget`: `{ gear }` where a bait piece is a copy of the caller's piece with `restock` set to
/// the target and every other piece is the caller's own object.
pub(super) fn with_bait<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: Value<'s>,
    bait_qty: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let floored = {
        let value = cb::number(scope, bait_qty)?;
        value.floor()
    };
    let target = js_max(1.0, floored);
    let gear_value = method_gear(scope, method)?;
    let nothing = undefined(scope);
    let mut host = V8Gear::open(scope, gear_value, "map", Counts::Plain(nothing), None)?;
    let (_, flags) = gear::bait_target(&mut host, floored)?;
    let mut out = Vec::with_capacity(flags.len());
    for (piece, bait) in flags.into_iter().enumerate() {
        out.push(if bait {
            copy_with_restock(host.scope, host.pieces[piece], target)?
        } else {
            host.pieces[piece]
        });
    }
    let gear_array = array(host.scope, &out);
    cb::object(host.scope, &[("gear", gear_array)])
}

/// `{ ...piece, restock: target }`: the piece's own enumerable keys, in order, copied onto a plain object with
/// `restock` set to the target. Whatever string, index or symbol keys the caller gave it (including an own
/// `__proto__`, which stays an own data property) are copied by spread semantics: nothing about a caller's key
/// list is cached, so callers cannot grow the per-isolate state.
pub(super) fn copy_with_restock<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    piece: Value<'s>,
    target: f64,
) -> JsResult<'s, Value<'s>> {
    let Ok(source) = v8::Local::<v8::Object>::try_from(piece) else {
        return Err(cb::not_impl(scope, "bait piece that is not an object"));
    };
    let names = own_enumerable_keys(scope, source)?;
    let values = own_values(scope, source, &names)?;
    let target = cb::num(scope, target);
    spread_with_restock(scope, &names, &values, target)
}

/// The source's own enumerable keys, in order.
fn own_enumerable_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
) -> JsResult<'s, Vec<v8::Local<'s, v8::Name>>> {
    let mut options = v8::GetPropertyNamesArgsBuilder::new();
    options
        .mode(v8::KeyCollectionMode::OwnOnly)
        .property_filter(v8::PropertyFilter::ONLY_ENUMERABLE)
        .index_filter(v8::IndexFilter::IncludeIndices)
        .key_conversion(v8::KeyConversionMode::ConvertToString);
    let listed = cb::catching(scope, |s| source.get_own_property_names(s, options.build()))?;
    let length = listed.length();
    let mut names: Vec<v8::Local<'s, v8::Name>> = Vec::with_capacity(length as usize);
    for index in 0..length {
        let name = cb::get_index(scope, listed.into(), index)?;
        let Ok(name) = v8::Local::<v8::Name>::try_from(name) else {
            return Err(cb::type_error(
                scope,
                "fishing facts: a property key is neither a string nor a symbol",
            ));
        };
        names.push(name);
    }
    Ok(names)
}

/// The source's values under `names`, read in key order.
fn own_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    names: &[v8::Local<'s, v8::Name>],
) -> JsResult<'s, Vec<Value<'s>>> {
    let mut values: Vec<Value<'s>> = Vec::with_capacity(names.len());
    for name in names {
        values.push(cb::catching(scope, |s| source.get(s, (*name).into()))?);
    }
    Ok(values)
}

/// A fresh object with the piece's entries, then `restock: target`.
fn spread_with_restock<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    names: &[v8::Local<'s, v8::Name>],
    values: &[Value<'s>],
    target: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let copy = v8::Object::new(scope);
    let restock = key(scope, "restock");
    let named = names
        .iter()
        .zip(values)
        .map(|(name, value)| (*name, *value))
        .chain(std::iter::once((restock.into(), target)));
    for (name, value) in named {
        if !cb::catching(scope, |s| copy.create_data_property(s, name, value))? {
            return Err(cb::type_error(
                scope,
                "fishing facts: could not set a property",
            ));
        }
    }
    Ok(copy.into())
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

pub(super) fn plan_buys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: Value<'s>,
    world: Value<'s>,
    opts: Value<'s>,
    tile_class: Value<'s>,
    shape: PlanShape,
) -> JsResult<'s, Value<'s>> {
    let (opts, bait_qty) = if opts.is_undefined() {
        (None, 1000.0)
    } else {
        let bait = cb::get(scope, opts, "baitQty")?;
        let bait = if bait.is_null_or_undefined() {
            cb::num(scope, 1000.0)
        } else {
            bait
        };
        let bait = cb::number(scope, bait)?;
        (Some(opts), bait)
    };
    let gear_value = method_gear(scope, method)?;
    let mut host = V8Gear::open(scope, gear_value, "", Counts::World(world), opts)?;
    let plans = gear::buy_plans(&mut host, bait_qty)?;
    let plans = match shape {
        PlanShape::Cart => gear::shop_cart(plans),
        PlanShape::First => plans.into_iter().take(1).collect(),
        PlanShape::All => plans,
    };
    if matches!(shape, PlanShape::First) {
        return match plans.first() {
            Some(plan) => plan_object(&mut host, plan, tile_class),
            None => Ok(v8::null(host.scope).into()),
        };
    }
    let mut rows = Vec::with_capacity(plans.len());
    for plan in &plans {
        rows.push(plan_object(&mut host, plan, tile_class)?);
    }
    Ok(array(host.scope, &rows))
}

/// `{ kind: 'buy', name, cost, qty, vendor, equip: false, reason }`.
fn plan_object<'s>(
    host: &mut V8Gear<'_, 's, '_>,
    plan: &BuyPlan,
    tile_class: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let name = host.name_value(plan.piece)?;
    let scope = &mut *host.scope;
    let tables = facts(scope, fishing_gear::fishing_tables())?;
    let vendor = vendor_object(scope, tile_class, tables.vendor(plan.shop))?;
    let qty = cb::num(scope, plan.qty);
    let shown_qty = cb::to_string(scope, qty)?;
    let shown_name = cb::to_string(scope, name)?;
    let values = [
        cb::string(scope, "buy"),
        name,
        cb::num(scope, plan.cost),
        qty,
        vendor,
        boolean(scope, false),
        cb::string(scope, &format!("buy {shown_qty}\u{d7} {shown_name}")),
    ];
    cb::object(
        scope,
        &[
            ("kind", values[0]),
            ("name", values[1]),
            ("cost", values[2]),
            ("qty", values[3]),
            ("vendor", values[4]),
            ("equip", values[5]),
            ("reason", values[6]),
        ],
    )
}

/// Frozen `buyPlansCost`: `plans.reduce((sum, p) => sum + p.cost, 0)` over the caller's array, skipping holes.
pub(super) fn plans_cost<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    plans: Value<'s>,
) -> JsResult<'s, Value<'s>> {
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
        let cost = cb::get(scope, plan, "cost")?;
        sum = cb::add(scope, sum, cost)?;
    }
    Ok(sum)
}

/// Frozen `shopableMissingFishingGear`: the names of the missing pieces that have a shop price.
pub(super) fn shopable_missing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    gear: Value<'s>,
    count: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let mut host = V8Gear::open(scope, gear, "", Counts::Plain(count), None)?;
    let missing = gear::shopable_missing_gear(&mut host)?;
    let mut names = Vec::with_capacity(missing.len());
    for piece in missing {
        names.push(host.name_value(piece)?);
    }
    Ok(array(host.scope, &names))
}
