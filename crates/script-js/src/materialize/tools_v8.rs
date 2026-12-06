//! `Tools` (frozen `bot/api/acquisition/Tools.ts`) as one native call per
//! export: `__rs2b0t_tools(op, ...args)`.
//!
//! Callback-bearing operations walk the frozen loops in Rust and invoke the
//! script's own callbacks in order. Native candidate lists and gates come from
//! [`crate::gather_tools`]; JS tier arrays are projections of native facts.

use super::callback_v8::{
    self as cb, get, not_impl, number, Callback, Flow, ForOf, JsResult, Poll,
};
use crate::runtime::v8_runtime::Runtime;
use script::gather_tools::{self, ToolKind};
mod equip;
mod held;
mod kit;
mod requirements;
mod restock;
mod tiers;
use self::equip::*;
use self::held::*;
use self::kit::*;
use self::requirements::*;
use self::restock::*;
use self::tiers::*;
pub(super) use self::tiers::{best_from_tiers_with, TierAvailability};

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_tools", tools)
}

fn tools<'s>(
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
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let op = args.get(0).to_rust_string_lossy(scope);
    match op.as_str() {
        "toolTiers" | "toolKeepNames" | "hasAllTools" | "bestAxe" | "bestPickaxe"
        | "bestFromTiers" | "toolAttackLevel" | "toolsNeedingEquip" => {
            tiers_op(scope, args, op.as_str())
        }
        "exactTool" | "canWieldTool" | "hasToolReq" | "toolRestockPlan" => {
            equip_op(scope, args, op.as_str())
        }
        _ => kit_op(scope, args, op.as_str()),
    }
}

/// The tier reads and the equip list, by operation name.
fn tiers_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        "toolTiers" => tool_tiers(scope, args.get(1)),
        "toolKeepNames" => tool_keep_names(scope, args.get(1)),
        "hasAllTools" => has_all(scope, args.get(1), args.get(2), args.get(3)),
        "bestAxe" => best(scope, ToolKind::Axe, args.get(1), args.get(2)),
        "bestPickaxe" => best(scope, ToolKind::Pickaxe, args.get(1), args.get(2)),
        "bestFromTiers" => best_from_tiers(scope, args.get(1), args.get(2), args.get(3)),
        "toolAttackLevel" => tool_attack_level(scope, args.get(1)),
        "toolsNeedingEquip" => {
            tools_needing_equip(scope, args.get(1), args.get(2), args.get(3), args.get(4))
        }
        _ => Err(not_impl(scope, "Tools")),
    }
}

/// The wield and requirement checks, and the restock plan, by operation name.
fn equip_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        "exactTool" => exact_tool(scope, args.get(1), args.get(2)),
        "canWieldTool" => can_wield(scope, args.get(1), args.get(2)),
        "hasToolReq" => has_tool_req_op(scope, args),
        "toolRestockPlan" => {
            restock_plan(scope, args.get(1), args.get(2), args.get(3), args.get(4))
        }
        _ => Err(not_impl(scope, "Tools")),
    }
}

/// `hasToolReq`: one requirement row against the skill level and the counts.
fn has_tool_req_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let skill_level = Callback::plain(scope, args.get(2), "skillLevel");
    let count = Callback::plain(scope, args.get(3), "count");
    let ok = has_tool_req(scope, args.get(1), skill_level, count)?;
    Ok(v8::Boolean::new(scope, ok).into())
}

/// The kit labels, bank and held-name lists, by operation name.
fn kit_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    op: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        "missingToolLabels" => missing_labels(scope, args.get(1), args.get(2), args.get(3)),
        "toolKitLabel" => tool_kit_label(scope, args.get(1), args.get(2), args.get(3)),
        "bankHasBetterGatherTool" => {
            bank_has_better_tool(scope, args.get(1), args.get(2), args.get(3), args.get(4))
        }
        "bestHeldToolNames" => best_held_names(scope, args.get(1), args.get(2), args.get(3)),
        "surplusHeldToolNames" => surplus_held_names(scope, args.get(1), args.get(2), args.get(3)),
        _ => Err(not_impl(scope, "Tools")),
    }
}

fn nullable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: Option<&'static str>,
) -> v8::Local<'s, v8::Value> {
    match name {
        Some(name) => cb::string(scope, name),
        None => v8::null(scope).into(),
    }
}
