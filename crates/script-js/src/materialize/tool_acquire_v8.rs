//! `ToolAcquire` (frozen `bot/api/acquisition/ToolAcquire.ts`) as one native call per export:
//! `__rs2b0t_tool_acquire(op, ...args)`.
//!
//! The tables, vendors and planners are `script::acquire::tool`; this module is the V8 side. It builds the constant
//! exports once per isolate (the vendor and anvil objects are shared by identity with the plans that name them),
//! reads the caller's `AcquireWorld` and arrays where the frozen code reads them, and builds plan objects in the
//! frozen field order. The fishing members of the module are `fishing_gear.js` (their own native binding),
//! re-exported here; `walkToToolVendor` is the `tool-vendor-walk` machine.

use super::callback_v8::{self as cb, Callback, Flow, ForOf, JsResult, Poll, Throw};
use super::tools_v8::{best_from_tiers_with, TierAvailability};
use crate::runtime::v8_runtime::Runtime;
use api::snapshot::WorldTile;
use script::acquire::tool::{self as acquire, Gear, Plan, Shopkeeper, World};
use script::gather_locations::js_max;
use std::{cell::RefCell, rc::Rc};

type Value<'s> = v8::Local<'s, v8::Value>;

const SLOT_BOB: usize = 0;
const SLOT_NURMOF: usize = 1;
const SLOT_ANVIL_STAND: usize = 2;
const SLOT_ANVIL_BANK: usize = 3;
const SLOTS: usize = 4;

/// Per-isolate state: the `Tile` class the module registered and the objects plans share by identity. It holds
/// no per-bot rows; stopping the isolate drops every `Global` on its owning thread.
#[derive(Default)]
struct State {
    tile: Option<v8::Global<v8::Value>>,
    values: [Option<v8::Global<v8::Value>>; SLOTS],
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

fn tool_acquire<'s>(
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
        "tables" => tables(scope, args.get(1)),
        "parseToolAcquireMode" => parse_mode(scope, args.get(1)),
        "bestOwnedTier" => best_owned_tier(scope, args.get(1), args.get(2), args.get(3)),
        "pickaxeShopOffers" => shop_offers(scope, Shopkeeper::Nurmof),
        "axeShopOffers" => shop_offers(scope, Shopkeeper::Bob),
        "bestAffordableShopTier" => best_affordable_shop_tier(
            scope,
            Offering {
                level: args.get(1),
                tiers: args.get(2),
                offers: args.get(3),
                coins: args.get(4),
                owned: args.get(5),
            },
        ),
        _ => planner(scope, args, op.as_str()),
    }
}

fn planner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: &str,
) -> JsResult<'s, Value<'s>> {
    match op {
        "bestSmithableAxe" => best_smithable_axe(
            scope,
            args.get(1),
            args.get(2),
            args.get(3),
            args.get(4),
            args.get(5),
        ),
        "planBrokenToolRepair" => plan_broken_tool_repair(scope, args.get(1)),
        "planPickaxeAcquire" => plan_with(scope, args.get(1), args.get(2), Gear::Pickaxe),
        "planAxeAcquire" => plan_with(scope, args.get(1), args.get(2), Gear::Axe),
        "planGatherToolAcquire" => {
            plan_gather_tool_acquire(scope, args.get(1), args.get(2), args.get(3))
        }
        "coinsToWithdraw" => coins_to_withdraw(scope, args.get(1), args.get(2)),
        "canFundPlan" => can_fund_plan(scope, args.get(1), args.get(2), args.get(3)),
        "acquireKeepNames" => acquire_keep_names(scope, args.get(1), args.get(2)),
        _ => Err(cb::not_impl(scope, "ToolAcquire")),
    }
}

fn shared<'s>(scope: &mut v8::PinScope<'s, '_>) -> JsResult<'s, Shared> {
    match crate::runtime::v8_runtime::slot::<RefCell<State>>(scope) {
        Some(shared) => Ok(shared),
        None => Err(cb::not_impl(scope, "ToolAcquire state")),
    }
}

fn null<'s>(scope: &mut v8::PinScope<'s, '_>) -> Value<'s> {
    v8::null(scope).into()
}

fn boolean<'s>(scope: &mut v8::PinScope<'s, '_>, value: bool) -> Value<'s> {
    v8::Boolean::new(scope, value).into()
}

fn int<'s>(scope: &mut v8::PinScope<'s, '_>, value: i32) -> Value<'s> {
    v8::Integer::new(scope, value).into()
}

fn array<'s>(scope: &mut v8::PinScope<'s, '_>, items: &[Value<'s>]) -> Value<'s> {
    v8::Array::new_with_elements(scope, items).into()
}

fn strings<'s>(scope: &mut v8::PinScope<'s, '_>, items: &[&str]) -> Value<'s> {
    let items: Vec<Value<'s>> = items.iter().map(|item| cb::string(scope, item)).collect();
    array(scope, &items)
}

fn is_string<'s>(scope: &mut v8::PinScope<'s, '_>, value: Value<'s>, expected: &str) -> bool {
    value.is_string() && value.to_rust_string_lossy(scope) == expected
}

/// `value.toLowerCase()` as text; a value without the method earns the engine's `TypeError`.
fn lowercase<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: Value<'s>,
    label: &str,
) -> JsResult<'s, String> {
    let lowered = cb::call_method(scope, value, "toLowerCase", &[], label)?;
    cb::to_string(scope, lowered)
}
