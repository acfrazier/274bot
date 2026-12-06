//! Frozen `toolRestockPlan`: the tool rows to restock from the bank, and
//! whether the bank holds a better tool.

use super::*;

/// The output array and the callbacks the restock loop reads through.
#[derive(Clone, Copy)]
struct RestockCtx<'s> {
    plan: v8::Local<'s, v8::Array>,
    skill_level: Callback<'s>,
    inv_count: Callback<'s>,
    bank_count: Callback<'s>,
}

/// `toolRestockPlan(reqs, skillLevel, invCount, bankCount)` preserves the
/// frozen per-row callback order for exact and tiered requirements.
pub(super) fn restock_plan<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: v8::Local<'s, v8::Value>,
    skill_level: v8::Local<'s, v8::Value>,
    inv_count: v8::Local<'s, v8::Value>,
    bank_count: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let (plan, _) = restock_plan_with_better(scope, reqs, skill_level, inv_count, bank_count)?;
    Ok(plan.into())
}

pub(super) fn restock_plan_with_better<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: v8::Local<'s, v8::Value>,
    skill_level: v8::Local<'s, v8::Value>,
    inv_count: v8::Local<'s, v8::Value>,
    bank_count: v8::Local<'s, v8::Value>,
) -> JsResult<'s, (v8::Local<'s, v8::Array>, bool)> {
    let skill_level = Callback::plain(scope, skill_level, "skillLevel");
    let inv_count = Callback::plain(scope, inv_count, "invCount");
    let bank_count = Callback::plain(scope, bank_count, "bankCount");
    let ctx = RestockCtx {
        plan: v8::Array::new(scope, 0),
        skill_level,
        inv_count,
        bank_count,
    };
    let rows = ForOf::open(scope, reqs, "reqs")?;
    let mut better = false;
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = restock_iteration(scope, &rows, ctx, &mut better);
        if let Flow::Break(_) = cb::iteration(scope, flow)? {
            break;
        }
    }
    Ok((ctx.plan, better))
}

fn restock_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: &ForOf<'s>,
    ctx: RestockCtx<'s>,
    better: &mut bool,
) -> JsResult<'s, Flow<'s>> {
    let Some(req) = rows.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let row = restock_row(scope, req, ctx.skill_level, ctx.inv_count, ctx.bank_count);
    let (is_tiered, step) = rows.body(scope, row)?;
    if let Some(step) = step {
        *better |= is_tiered;
        let len = ctx.plan.length();
        cb::catching(scope, |s| ctx.plan.set_index(s, len, step))?;
    }
    Ok(Flow::Continue(None))
}

pub(super) fn restock_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: v8::Local<'s, v8::Value>,
    skill_level: Callback<'s>,
    inv_count: Callback<'s>,
    bank_count: Callback<'s>,
) -> JsResult<'s, (bool, Option<v8::Local<'s, v8::Value>>)> {
    let kind = get(scope, req, "kind")?;
    if is_tiered(scope, kind) {
        return tiered_restock_row(scope, req, skill_level, inv_count, bank_count)
            .map(|step| (true, step));
    }
    let step = exact_restock_row(scope, req, inv_count, bank_count)?;
    Ok((false, step))
}

/// The `min` / `restock` target of an exact row: `min` (default 1), or `restock`
/// when it is set.
fn restock_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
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
fn min_quantity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    need: v8::Local<'s, v8::Value>,
    available: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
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
fn exact_restock_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: v8::Local<'s, v8::Value>,
    inv_count: Callback<'s>,
    bank_count: Callback<'s>,
) -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
    let target = restock_target(scope, req)?;
    let name = get(scope, req, "name")?;
    let have = inv_count.call(scope, &[name])?;
    let need = cb::sub(scope, target, have)?;
    let zero = cb::num(scope, 0.0);
    if cb::le(scope, need, zero)? {
        return Ok(None);
    }
    let name = get(scope, req, "name")?;
    let available = bank_count.call(scope, &[name])?;
    if cb::le(scope, available, zero)? {
        return Ok(None);
    }
    let name = get(scope, req, "name")?;
    let qty = min_quantity(scope, need, available)?;
    let equip = get(scope, req, "equip")?;
    let equip = v8::Boolean::new(scope, equip.is_true()).into();
    Ok(Some(cb::object(
        scope,
        &[("name", name), ("qty", qty), ("equip", equip)],
    )?))
}

pub(super) fn tiered_restock_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: v8::Local<'s, v8::Value>,
    skill_level: Callback<'s>,
    inv_count: Callback<'s>,
    bank_count: Callback<'s>,
) -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
    let skill = get(scope, req, "skill")?;
    let level = skill_level.call(scope, &[skill])?;
    let Some(kind) = tiered_tool_kind(scope, skill) else {
        return Ok(None);
    };
    let Some(name) = native_best_tool(
        scope,
        kind,
        level,
        TierAvailability::InventoryOrBank {
            inventory: inv_count,
            bank: bank_count,
        },
    )?
    else {
        return Ok(None);
    };
    let name = cb::string(scope, name);
    let zero = cb::num(scope, 0.0);
    let have = inv_count.call(scope, &[name])?;
    if cb::gt(scope, have, zero)? {
        return Ok(None);
    }
    let available = bank_count.call(scope, &[name])?;
    if cb::le(scope, available, zero)? {
        return Ok(None);
    }
    let qty = cb::num(scope, 1.0);
    let equip = get(scope, req, "equip")?;
    let equip = v8::Boolean::new(scope, equip.is_true()).into();
    Ok(Some(cb::object(
        scope,
        &[("name", name), ("qty", qty), ("equip", equip)],
    )?))
}

pub(super) fn bank_has_better_tool<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reqs: v8::Local<'s, v8::Value>,
    skill_level: v8::Local<'s, v8::Value>,
    inv_count: v8::Local<'s, v8::Value>,
    bank_count: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let (_, better) = restock_plan_with_better(scope, reqs, skill_level, inv_count, bank_count)?;
    Ok(v8::Boolean::new(scope, better).into())
}
