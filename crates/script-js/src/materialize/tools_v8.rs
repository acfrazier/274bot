//! `Tools` (frozen `bot/api/acquisition/Tools.ts`) as one native call per
//! export: `__rs2b0t_tools(op, ...args)`.
//!
//! Callback-bearing operations walk the frozen loops in Rust and invoke the
//! script's own callbacks in order. Native candidate lists and gates come from
//! [`crate::gather_tools`]; JS tier arrays are projections of native facts.

use super::callback_v8::{self as cb, get, not_impl, number, Callback, ForOf, JsResult, Poll};
use crate::js_engine::{Arr, CallArgs, Scope, Val};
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

fn tools<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let op = args.get(scope, 0);
    let op = cb::to_string(scope, &op)?;
    match op.as_str() {
        "toolTiers" | "toolKeepNames" | "hasAllTools" | "bestAxe" | "bestPickaxe"
        | "bestFromTiers" | "toolAttackLevel" | "toolsNeedingEquip" => {
            tiers_op(scope, &args, op.as_str())
        }
        "exactTool" | "canWieldTool" | "hasToolReq" | "toolRestockPlan" => {
            equip_op(scope, &args, op.as_str())
        }
        _ => kit_op(scope, &args, op.as_str()),
    }
}

/// The tier reads and the equip list, by operation name.
fn tiers_op<'js>(
    scope: &mut Scope<'js>,
    args: &CallArgs<'js>,
    op: &str,
) -> JsResult<'js, Val<'js>> {
    let a1 = args.get(scope, 1);
    let a2 = args.get(scope, 2);
    let a3 = args.get(scope, 3);
    match op {
        "toolTiers" => tool_tiers(scope, &a1),
        "toolKeepNames" => tool_keep_names(scope, a1),
        "hasAllTools" => has_all(scope, a1, a2, a3),
        "bestAxe" => best(scope, ToolKind::Axe, a1, a2),
        "bestPickaxe" => best(scope, ToolKind::Pickaxe, a1, a2),
        "bestFromTiers" => best_from_tiers(scope, a1, a2, a3),
        "toolAttackLevel" => tool_attack_level(scope, &a1),
        "toolsNeedingEquip" => {
            let a4 = args.get(scope, 4);
            tools_needing_equip(scope, a1, a2, a3, a4)
        }
        _ => Err(not_impl(scope, "Tools")),
    }
}

/// The wield and requirement checks, and the restock plan, by operation name.
fn equip_op<'js>(
    scope: &mut Scope<'js>,
    args: &CallArgs<'js>,
    op: &str,
) -> JsResult<'js, Val<'js>> {
    let a1 = args.get(scope, 1);
    let a2 = args.get(scope, 2);
    match op {
        "exactTool" => exact_tool(scope, a1, &a2),
        "canWieldTool" => can_wield(scope, &a1, a2),
        "hasToolReq" => has_tool_req_op(scope, args),
        "toolRestockPlan" => {
            let a3 = args.get(scope, 3);
            let a4 = args.get(scope, 4);
            restock_plan(scope, a1, a2, a3, a4)
        }
        _ => Err(not_impl(scope, "Tools")),
    }
}

/// `hasToolReq`: one requirement row against the skill level and the counts.
fn has_tool_req_op<'js>(scope: &mut Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let req = args.get(scope, 1);
    let skill_level = args.get(scope, 2);
    let count = args.get(scope, 3);
    let skill_level = Callback::plain(scope, skill_level, "skillLevel");
    let count = Callback::plain(scope, count, "count");
    let ok = has_tool_req(scope, &req, &skill_level, &count)?;
    Ok(scope.bool(ok))
}

/// The kit labels, bank and held-name lists, by operation name.
fn kit_op<'js>(scope: &mut Scope<'js>, args: &CallArgs<'js>, op: &str) -> JsResult<'js, Val<'js>> {
    let a1 = args.get(scope, 1);
    let a2 = args.get(scope, 2);
    let a3 = args.get(scope, 3);
    match op {
        "missingToolLabels" => missing_labels(scope, a1, a2, a3),
        "toolKitLabel" => tool_kit_label(scope, a1, a2, a3),
        "bankHasBetterGatherTool" => {
            let a4 = args.get(scope, 4);
            bank_has_better_tool(scope, a1, a2, a3, a4)
        }
        "bestHeldToolNames" => best_held_names(scope, a1, a2, a3),
        "surplusHeldToolNames" => surplus_held_names(scope, a1, a2, a3),
        _ => Err(not_impl(scope, "Tools")),
    }
}

fn nullable<'js>(scope: &mut Scope<'js>, name: Option<&'static str>) -> Val<'js> {
    match name {
        Some(name) => cb::string(scope, name),
        None => scope.null(),
    }
}

/// `array[array.length] = value` on a native-built array.
fn push<'js>(scope: &mut Scope<'js>, array: &Arr<'js>, value: Val<'js>) -> JsResult<'js, ()> {
    array.set(scope, array.len(), value)
}
