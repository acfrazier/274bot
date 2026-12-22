//! Native batching for the frozen pure `Shop.shopOpBatch` helper.
//!
//! Shop option clicks are USER_EVENT packets (`IfButton.ts:5`, `InvButton.ts:5`).
//! The engine allows five per player tick (`ClientGameProtCategory.ts:6`), and
//! `NetworkPlayer.ts:69,141-143` counts successfully handled USER_EVENT packets.
use super::callback_v8 as cb;
use crate::js_engine::{CallArgs, JsResult, Scope, Val};
use crate::runtime::v8_runtime::Runtime;

const USER_EVENT_OPS_PER_TICK: u32 = 5;
const SHOP_STEPS: [i32; 3] = [10, 5, 1];
const SELL_STACK_STEP: i32 = 10;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_shop_op_batch", shop_op_batch)?;
    cb::install(runtime, "__rs2b0t_shop_price", shop_price)
}

fn shop_op_batch<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    run(scope, args)
}

fn run<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let first = args.get(scope, 0);
    if first.is_string() && cb::to_string(scope, &first)? == "sellStackStep" {
        return Ok(cb::num(scope, f64::from(SELL_STACK_STEP)));
    }
    let ops = first
        .as_arr()
        .ok_or_else(|| cb::type_error(scope, "ops.some is not a function"))?;
    let verb = cb::to_string(scope, &args.get(scope, 1))?;
    let mut remaining = args.get(scope, 2);
    let batch = scope.new_array()?;
    let zero = cb::num(scope, 0.0);
    let mut count = 0;

    while count < USER_EVENT_OPS_PER_TICK && cb::gt(scope, remaining.clone(), zero.clone())? {
        let Some(size) = largest_fitting_size(scope, &ops, &verb, &remaining)? else {
            break;
        };
        let index = shop_op_index(scope, &ops, &verb, size)?;
        let value = index.map_or(-1.0, f64::from);
        batch.set(scope, count as usize, cb::num(scope, value))?;
        count += 1;
        remaining = cb::sub(scope, remaining, cb::num(scope, f64::from(size)))?;
    }
    Ok(batch.into_val())
}

/// The largest of `SHOP_STEPS` that is no more than `remaining` and has a
/// matching shop op, if any.
fn largest_fitting_size<'js>(
    scope: &mut Scope<'js>,
    ops: &crate::js_engine::Arr<'js>,
    verb: &str,
    remaining: &Val<'js>,
) -> JsResult<'js, Option<i32>> {
    for size in SHOP_STEPS {
        let size_value = cb::num(scope, f64::from(size));
        if cb::le(scope, size_value, remaining.clone())? && has_shop_op(scope, ops, verb, size)? {
            return Ok(Some(size));
        }
    }
    Ok(None)
}

fn shop_price<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let export = cb::to_string(scope, &args.get(scope, 0))?;
    let price = match export.as_str() {
        "unitPrice" => unit_price_of(scope, &args)?,
        "shopBuyPrice" => shop_buy_price_of(scope, &args)?,
        "buyoutCost" => buyout_cost_of(scope, &args)?,
        _ => return Err(cb::type_error(scope, "unknown native shop price operation")),
    };
    Ok(cb::num(scope, price))
}

/// `unitPrice(item, shop, stock)` as the shop facts compute it.
fn unit_price_of<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, f64> {
    let item = args.get(scope, 1);
    let shop = args.get(scope, 2);
    let stock = cb::number(scope, &args.get(scope, 3))?;
    let baseline = cb::number(scope, &cb::get(scope, &item, "baseline")?)?;
    let delta = cb::number(scope, &cb::get(scope, &shop, "delta")?)?;
    let sell = cb::number(scope, &cb::get(scope, &shop, "sell")?)?;
    let cost = cb::number(scope, &cb::get(scope, &item, "cost")?)?;
    Ok(
        match (
            price_i32(cost),
            price_i32(baseline),
            price_i32(sell),
            price_i32(delta),
            price_i32(stock),
        ) {
            (Some(cost), Some(baseline), Some(sell), Some(delta), Some(stock)) => {
                api::shop_facts::unit_price_values(cost, baseline, sell, delta, stock) as f64
            }
            _ => f64::NAN,
        },
    )
}

/// `shopBuyPrice(cost, bought, sell, delta)` as the shop facts compute it.
fn shop_buy_price_of<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, f64> {
    let cost = cb::number(scope, &args.get(scope, 1))?;
    let bought = cb::number(scope, &args.get(scope, 2))?;
    let sell = cb::number(scope, &args.get(scope, 3))?;
    let delta = cb::number(scope, &args.get(scope, 4))?;
    Ok(
        match (
            price_i32(cost),
            price_i32(bought),
            price_i32(sell),
            price_i32(delta),
        ) {
            (Some(cost), Some(bought), Some(sell), Some(delta)) => {
                api::shop_facts::shop_buy_price(cost, bought, sell, delta) as f64
            }
            _ => f64::NAN,
        },
    )
}

/// `buyoutCost(cost, stock, sell, delta)` as the shop facts compute it.
fn buyout_cost_of<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, f64> {
    let cost = cb::number(scope, &args.get(scope, 1))?;
    let stock = cb::number(scope, &args.get(scope, 2))?;
    let sell = cb::number(scope, &args.get(scope, 3))?;
    let delta = cb::number(scope, &args.get(scope, 4))?;
    Ok(
        match (
            price_i32(cost),
            price_stock(stock),
            price_i32(sell),
            price_i32(delta),
        ) {
            (Some(cost), Some(stock), Some(sell), Some(delta)) => {
                api::shop_facts::buyout_cost(cost, stock, sell, delta) as f64
            }
            _ => f64::NAN,
        },
    )
}

fn price_i32(value: f64) -> Option<i32> {
    (value.is_finite()
        && value.fract() == 0.0
        && value >= f64::from(i32::MIN)
        && value <= f64::from(i32::MAX))
    .then_some(value as i32)
}

fn price_stock(value: f64) -> Option<i32> {
    if !value.is_finite() {
        return None;
    }
    if value <= 0.0 {
        return Some(0);
    }
    Some(value.ceil().min(f64::from(i32::MAX)) as i32)
}

fn has_shop_op<'js>(
    scope: &mut Scope<'js>,
    ops: &crate::js_engine::Arr<'js>,
    verb: &str,
    size: i32,
) -> JsResult<'js, bool> {
    let expected = format!("{verb} {size}");
    for index in 0..ops.len() {
        if !ops.has_index(scope, index as u32)? {
            continue;
        }
        let op = ops.get(scope, index)?;
        if shop_op_matches(scope, &op, &expected)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn shop_op_index<'js>(
    scope: &mut Scope<'js>,
    ops: &crate::js_engine::Arr<'js>,
    verb: &str,
    size: i32,
) -> JsResult<'js, Option<u32>> {
    let expected = format!("{verb} {size}");
    for index in 0..ops.len() {
        let op = ops.get(scope, index)?;
        if shop_op_matches(scope, &op, &expected)? {
            return Ok(Some(index as u32));
        }
    }
    Ok(None)
}

fn shop_op_matches<'js>(scope: &Scope<'js>, op: &Val<'js>, expected: &str) -> JsResult<'js, bool> {
    if op.is_null_or_undefined() {
        return Ok(false);
    }
    if !op.is_string() {
        return Err(cb::type_error(scope, "op.toLowerCase is not a function"));
    }
    Ok(cb::to_string(scope, op)?.to_lowercase() == expected)
}
