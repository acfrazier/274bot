//! `ToolAcquire` as one native call per export: `__rs2b0t_tool_acquire(op, ...args)`.
//!
//! The tables, vendors and planners are `script::acquire::tool`; this module is the JS side. It builds
//! constant exports once per runtime and reads the caller's `AcquireWorld` where frozen code does.
use super::callback_v8::{self as cb, Callback, ForOf, Poll};
use super::tools_v8::{best_from_tiers_with, TierAvailability};
use crate::gather_locations::js_max;
use crate::js_engine::{CallArgs, JsResult, RootVal, Scope, Val};
use crate::runtime::v8_runtime::Runtime;
use api::snapshot::WorldTile;
use script::acquire::tool::{self as acquire, Gear, Plan, Shopkeeper, World};
use std::{cell::RefCell, rc::Rc};

type Value<'js> = Val<'js>;
const SLOT_BOB: usize = 0;
const SLOT_NURMOF: usize = 1;
const SLOT_ANVIL_STAND: usize = 2;
const SLOT_ANVIL_BANK: usize = 3;
const SLOTS: usize = 4;

#[derive(Default)]
struct State {
    tile: Option<RootVal>,
    values: [Option<RootVal>; SLOTS],
}
type Shared = Rc<RefCell<State>>;
mod keep;
mod plans;
mod tables;
mod tiers;
use self::keep::*;
use self::plans::*;
use self::tables::*;
use self::tiers::*;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    if !runtime.set_slot(Shared::default()) {
        return Err("tool acquire state already installed".into());
    }
    cb::install(runtime, "__rs2b0t_tool_acquire", tool_acquire)
}

fn tool_acquire<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    run(scope, args)
}

fn run<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Value<'js>> {
    let op = cb::to_string(scope, &args.get(scope, 0))?;
    match op.as_str() {
        "tables" => tables(scope, args.get(scope, 1)),
        "parseToolAcquireMode" => parse_mode(scope, args.get(scope, 1)),
        "bestOwnedTier" => best_owned_tier(
            scope,
            args.get(scope, 1),
            args.get(scope, 2),
            args.get(scope, 3),
        ),
        "pickaxeShopOffers" => shop_offers(scope, Shopkeeper::Nurmof),
        "axeShopOffers" => shop_offers(scope, Shopkeeper::Bob),
        "bestAffordableShopTier" => best_affordable_shop_tier(
            scope,
            Offering {
                level: args.get(scope, 1),
                tiers: args.get(scope, 2),
                offers: args.get(scope, 3),
                coins: args.get(scope, 4),
                owned: args.get(scope, 5),
            },
        ),
        _ => planner(scope, &args, op.as_str()),
    }
}

fn planner<'js>(
    scope: &mut Scope<'js>,
    args: &CallArgs<'js>,
    op: &str,
) -> JsResult<'js, Value<'js>> {
    match op {
        "bestSmithableAxe" => best_smithable_axe(
            scope,
            args.get(scope, 1),
            args.get(scope, 2),
            args.get(scope, 3),
            args.get(scope, 4),
            args.get(scope, 5),
        ),
        "planBrokenToolRepair" => plan_broken_tool_repair(scope, args.get(scope, 1)),
        "planPickaxeAcquire" => {
            plan_with(scope, args.get(scope, 1), args.get(scope, 2), Gear::Pickaxe)
        }
        "planAxeAcquire" => plan_with(scope, args.get(scope, 1), args.get(scope, 2), Gear::Axe),
        "planGatherToolAcquire" => plan_gather_tool_acquire(
            scope,
            args.get(scope, 1),
            args.get(scope, 2),
            args.get(scope, 3),
        ),
        "coinsToWithdraw" => coins_to_withdraw(scope, args.get(scope, 1), args.get(scope, 2)),
        "canFundPlan" => can_fund_plan(
            scope,
            args.get(scope, 1),
            args.get(scope, 2),
            args.get(scope, 3),
        ),
        "acquireKeepNames" => acquire_keep_names(scope, args.get(scope, 1), args.get(scope, 2)),
        _ => Err(cb::not_impl(scope, "ToolAcquire")),
    }
}

fn shared<'js>(scope: &Scope<'js>) -> JsResult<'js, Shared> {
    crate::runtime::v8_runtime::slot::<RefCell<State>>(scope)
        .ok_or_else(|| cb::not_impl(scope, "ToolAcquire state"))
}

fn null<'js>(scope: &Scope<'js>) -> Value<'js> {
    scope.null()
}
fn boolean<'js>(scope: &Scope<'js>, value: bool) -> Value<'js> {
    cb::boolean(scope, value)
}
fn int<'js>(scope: &Scope<'js>, value: i32) -> Value<'js> {
    cb::num(scope, f64::from(value))
}
fn array<'js>(scope: &Scope<'js>, items: &[Value<'js>]) -> JsResult<'js, Value<'js>> {
    let array = scope.new_array()?;
    for (index, item) in items.iter().enumerate() {
        array.set(scope, index, item.clone())?;
    }
    Ok(array.into_val())
}
fn strings<'js>(scope: &Scope<'js>, items: &[&str]) -> JsResult<'js, Value<'js>> {
    let values: Vec<_> = items.iter().map(|item| cb::string(scope, item)).collect();
    array(scope, &values)
}
fn is_string<'js>(scope: &Scope<'js>, value: &Value<'js>, expected: &str) -> bool {
    value.is_string() && cb::to_string(scope, value).is_ok_and(|value| value == expected)
}

/// `value.toLowerCase()` as text; a value without the method earns the engine's `TypeError`.
fn lowercase<'js>(
    scope: &mut Scope<'js>,
    value: &Value<'js>,
    label: &str,
) -> JsResult<'js, String> {
    let lowered = cb::call_method(scope, value, "toLowerCase", &[], label)?;
    cb::to_string(scope, &lowered)
}
