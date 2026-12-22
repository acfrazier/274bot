//! Frozen `toolRestockPlan`: the tool rows to restock from the bank, and
//! whether the bank holds a better tool.

use super::*;

/// The callbacks the restock loop reads through.
struct RestockCtx<'js> {
    skill_level: Callback<'js>,
    inv_count: Callback<'js>,
    bank_count: Callback<'js>,
}

/// `toolRestockPlan(reqs, skillLevel, invCount, bankCount)` preserves the
/// frozen per-row callback order for exact and tiered requirements.
pub(super) fn restock_plan<'js>(
    scope: &mut Scope<'js>,
    reqs: Val<'js>,
    skill_level: Val<'js>,
    inv_count: Val<'js>,
    bank_count: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let (plan, _) = restock_plan_with_better(scope, reqs, skill_level, inv_count, bank_count)?;
    Ok(plan.into_val())
}

fn restock_plan_with_better<'js>(
    scope: &mut Scope<'js>,
    reqs: Val<'js>,
    skill_level: Val<'js>,
    inv_count: Val<'js>,
    bank_count: Val<'js>,
) -> JsResult<'js, (Arr<'js>, bool)> {
    let ctx = RestockCtx {
        skill_level: Callback::plain(scope, skill_level, "skillLevel"),
        inv_count: Callback::plain(scope, inv_count, "invCount"),
        bank_count: Callback::plain(scope, bank_count, "bankCount"),
    };
    let plan = scope.new_array()?;
    let rows = ForOf::open(scope, reqs, "reqs")?;
    let mut better = false;
    while let Some(req) = rows.step(scope)? {
        let row = restock_row(scope, &req, &ctx);
        let (is_tiered, step) = rows.body(scope, row)?;
        if let Some(step) = step {
            better |= is_tiered;
            push(scope, &plan, step)?;
        }
    }
    Ok((plan, better))
}

fn restock_row<'js>(
    scope: &mut Scope<'js>,
    req: &Val<'js>,
    ctx: &RestockCtx<'js>,
) -> JsResult<'js, (bool, Option<Val<'js>>)> {
    let kind = get(scope, req, "kind")?;
    if is_tiered(&kind) {
        return tiered_restock_row(scope, req, ctx).map(|step| (true, step));
    }
    let step = exact_restock_row(scope, req, ctx)?;
    Ok((false, step))
}

/// The `min` / `restock` target of an exact row: `min` (default 1), or `restock`
/// when it is set.
fn restock_target<'js>(scope: &mut Scope<'js>, req: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let min = get(scope, req, "min")?;
    let min = if min.is_null_or_undefined() {
        cb::num(scope, 1.0)
    } else {
        min
    };
    let restock = get(scope, req, "restock")?;
    Ok(if restock.is_null_or_undefined() {
        min
    } else {
        restock
    })
}

/// `Math.min(need, available)`: ToNumber of each argument, in order.
fn min_quantity<'js>(
    scope: &mut Scope<'js>,
    need: &Val<'js>,
    available: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let need = number(scope, need)?;
    let available = number(scope, available)?;
    let qty = if need.is_nan() || available.is_nan() {
        f64::NAN
    } else {
        need.min(available)
    };
    Ok(cb::num(scope, qty))
}

/// An exact requirement row's restock step, or `None` when nothing is needed.
fn exact_restock_row<'js>(
    scope: &mut Scope<'js>,
    req: &Val<'js>,
    ctx: &RestockCtx<'js>,
) -> JsResult<'js, Option<Val<'js>>> {
    let target = restock_target(scope, req)?;
    let name = get(scope, req, "name")?;
    let have = ctx.inv_count.call(scope, &[name])?;
    let need = cb::sub(scope, target, have)?;
    let zero = cb::num(scope, 0.0);
    if cb::le(scope, need.clone(), zero.clone())? {
        return Ok(None);
    }
    let name = get(scope, req, "name")?;
    let available = ctx.bank_count.call(scope, &[name])?;
    if cb::le(scope, available.clone(), zero)? {
        return Ok(None);
    }
    let name = get(scope, req, "name")?;
    let qty = min_quantity(scope, &need, &available)?;
    let equip = get(scope, req, "equip")?;
    let equip = scope.bool(equip.is_true());
    Ok(Some(cb::object(
        scope,
        &[("name", name), ("qty", qty), ("equip", equip)],
    )?))
}

fn tiered_restock_row<'js>(
    scope: &mut Scope<'js>,
    req: &Val<'js>,
    ctx: &RestockCtx<'js>,
) -> JsResult<'js, Option<Val<'js>>> {
    let skill = get(scope, req, "skill")?;
    let level = ctx.skill_level.call(scope, std::slice::from_ref(&skill))?;
    let Some(kind) = tiered_tool_kind(&skill) else {
        return Ok(None);
    };
    let Some(name) = native_best_tool(
        scope,
        kind,
        &level,
        &TierAvailability::InventoryOrBank {
            inventory: ctx.inv_count.clone(),
            bank: ctx.bank_count.clone(),
        },
    )?
    else {
        return Ok(None);
    };
    let name = cb::string(scope, name);
    let zero = cb::num(scope, 0.0);
    let have = ctx.inv_count.call(scope, std::slice::from_ref(&name))?;
    if cb::gt(scope, have, zero.clone())? {
        return Ok(None);
    }
    let available = ctx.bank_count.call(scope, std::slice::from_ref(&name))?;
    if cb::le(scope, available, zero)? {
        return Ok(None);
    }
    let qty = cb::num(scope, 1.0);
    let equip = get(scope, req, "equip")?;
    let equip = scope.bool(equip.is_true());
    Ok(Some(cb::object(
        scope,
        &[("name", name), ("qty", qty), ("equip", equip)],
    )?))
}

pub(super) fn bank_has_better_tool<'js>(
    scope: &mut Scope<'js>,
    reqs: Val<'js>,
    skill_level: Val<'js>,
    inv_count: Val<'js>,
    bank_count: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let (_, better) = restock_plan_with_better(scope, reqs, skill_level, inv_count, bank_count)?;
    Ok(scope.bool(better))
}
