//! In-isolate ShopBuyout Rust helper.
//!
//! JS marshals primitive args into `__rs2b0t_buyout_plan`. This callback
//! builds a typed local request, runs the Rust planner, and materializes
//! the typed result into a JS object. Not a FlatBuffer RPC: no isolate/host
//! buffer, no extra JSON op, no `__rs2b0t_shop` planner payload.

use crate::economy::shop::buyout::{run_buyout_plan, BuyoutPlanRequest, BuyoutPlanResult};
use crate::js_engine::{Obj, Scope, Val};
use crate::materialize::callback_v8::{self as cb, CallArgs, JsResult};
use crate::materialize::js_values::{js_string, js_string_arg, js_string_array};
use crate::runtime::v8_runtime::Runtime;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_buyout_plan", buyout_plan_callback)
}

fn buyout_plan_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    match run(scope, &args).or_else(|reason| fail_obj(scope, &reason)) {
        Ok(value) => Ok(value),
        Err(_) => Ok(scope.null()),
    }
}

fn run<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> Result<Val<'js>, String> {
    let inv = js_string_arg(scope, &args.get(scope, 0));
    let keeper = js_string_arg(scope, &args.get(scope, 1));
    let coins = js_i64(scope, &args.get(scope, 2));
    let stock_objs = js_string_array(scope, &args.get(scope, 3))?;
    let stock_counts = js_i32_array(scope, &args.get(scope, 4))?;
    if stock_objs.len() != stock_counts.len() {
        return Err("stock objs/counts length mismatch".into());
    }
    let chosen = js_string_array(scope, &args.get(scope, 5))?;
    let req = BuyoutPlanRequest {
        inv,
        keeper,
        coins,
        stock: stock_objs.into_iter().zip(stock_counts).collect(),
        chosen,
    };
    let data = crate::scene::selected_data::selected_data();
    let result = run_buyout_plan(data.as_deref(), &req).map_err(|error| format!("{error:?}"))?;
    materialize_result(scope, &result)
}

fn materialize_result<'js>(
    scope: &Scope<'js>,
    result: &BuyoutPlanResult,
) -> Result<Val<'js>, String> {
    let obj = new_object(scope)?;
    set(scope, &obj, "ok", scope.bool(result.ok))?;
    let reason = js_string(scope, &result.reason)?;
    set(scope, &obj, "reason", reason)?;
    let items = scope
        .new_array()
        .map_err(|_| "js array alloc failed".to_string())?;
    for (i, row) in result.items.iter().enumerate() {
        let item = new_object(scope)?;
        let obj_name = js_string(scope, &row.obj)?;
        set(scope, &item, "obj", obj_name)?;
        let name = js_string(scope, &row.name)?;
        set(scope, &item, "name", name)?;
        set(scope, &item, "units", scope.num(f64::from(row.units)))?;
        set(scope, &item, "estCost", scope.num(row.est_cost as f64))?;
        items
            .set(scope, i, item.into_val())
            .map_err(|_| "js array set failed".to_string())?;
    }
    set(scope, &obj, "items", items.into_val())?;
    Ok(obj.into_val())
}

fn fail_obj<'js>(scope: &Scope<'js>, reason: &str) -> Result<Val<'js>, String> {
    let obj = new_object(scope)?;
    set(scope, &obj, "ok", scope.bool(false))?;
    let reason = js_string(scope, reason)?;
    set(scope, &obj, "reason", reason)?;
    let items = scope
        .new_array()
        .map_err(|_| "js array alloc failed".to_string())?;
    set(scope, &obj, "items", items.into_val())?;
    Ok(obj.into_val())
}

fn js_i64<'js>(scope: &Scope<'js>, value: &Val<'js>) -> i64 {
    cb::number(scope, value)
        .ok()
        .filter(|n| n.is_finite())
        .map(|n| n.trunc() as i64)
        .unwrap_or(0)
}

fn js_i32_array<'js>(scope: &Scope<'js>, value: &Val<'js>) -> Result<Vec<i32>, String> {
    if value.is_null_or_undefined() {
        return Ok(Vec::new());
    }
    let arr = value
        .as_arr()
        .ok_or_else(|| "expected number array".to_string())?;
    let mut out = Vec::with_capacity(arr.len());
    for i in 0..arr.len() {
        let item = arr
            .get(scope, i)
            .map_err(|_| "array get failed".to_string())?;
        let n = js_i64(scope, &item).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        out.push(n);
    }
    Ok(out)
}

fn new_object<'js>(scope: &Scope<'js>) -> Result<Obj<'js>, String> {
    scope
        .new_object()
        .map_err(|_| "js object alloc failed".to_string())
}

fn set<'js>(scope: &Scope<'js>, obj: &Obj<'js>, key: &str, value: Val<'js>) -> Result<(), String> {
    obj.set(scope, key, value)
        .map_err(|_| "js object set failed".to_string())
}
