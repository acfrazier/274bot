//! Typed marshalling for v1 `PartnerTrade.js`: one native call per export
//! (`__rs2b0t_partner_trade(name, …args)`), deciding in `crate::economy::trade::partner`.

use super::callback_v8 as cb;
use crate::economy::trade::partner::{self as pt, MuleMode, OfferSlot, ReceiverOfferDecision};
use crate::js_engine::{CallArgs, FnVal, JsResult, Obj, Scope, Val};
use crate::runtime::v8_runtime::Runtime;
use crate::trade_screen::{ScreenKind, StableClosedPoll};
mod offers;
mod poll;
mod values;
use self::offers::*;
use self::poll::*;
use self::values::*;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_partner_trade", partner_trade_callback)
}

fn partner_trade_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let export = js_string(scope, &args.get(scope, 0))?;
    match export.as_str() {
        "muleGathererHandoffActive"
        | "muleReceiverActive"
        | "muleCookerActive"
        | "muleSupplierActive"
        | "muleNonGathererActive" => mule_active(scope, &args, &export),
        "stableClosedPoll"
        | "namesMatch"
        | "isConfiguredPartner"
        | "countOfferByName"
        | "countOfferMatching"
        | "decideReceiverOfferScreen"
        | "decideGiverOfferScreen" => offer_export(scope, &args, &export),
        _ => constant_export(scope, &args, &export),
    }
}

/// The parse and constant exports.
fn constant_export<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    export: &str,
) -> JsResult<'js, Val<'js>> {
    match export {
        "DEFAULT_TRADE_RANGE" => Ok(scope.int(pt::DEFAULT_TRADE_RANGE)),
        "MULE_MODE_OPTIONS" => {
            let labels = pt::MULE_MODE_OPTIONS.map(str::to_string);
            string_array_value(scope, &labels)
        }
        "parsePartnerList" => {
            let raw = js_string(scope, &args.get(scope, 1))?;
            string_array_value(scope, &pt::parse_partner_list(&raw))
        }
        "parseTradePartnerHeader" => {
            let header = js_string(scope, &args.get(scope, 1))?;
            match pt::parse_trade_partner_header(&header) {
                Some(name) => scope.string(&name),
                None => Ok(scope.null()),
            }
        }
        "tradeScreenState" => {
            let (screen, _) = observed_trade_screen_and_tick();
            scope.string(screen.label())
        }
        "parseMuleMode" => {
            let raw = js_string(scope, &args.get(scope, 1))?;
            scope.string(pt::parse_mule_mode(&raw).as_str())
        }
        _ => Err(cb::not_impl(scope, &format!("PartnerTrade.{export}"))),
    }
}

/// The name, offer-slot and offer-screen exports.
fn offer_export<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    export: &str,
) -> JsResult<'js, Val<'js>> {
    match export {
        "stableClosedPoll" => stable_closed_poll(scope, args.get(scope, 1), args.get(scope, 2)),
        "namesMatch" | "isConfiguredPartner" => name_export(scope, args, export),
        "countOfferByName" => count_offer_by_name(scope, args),
        "countOfferMatching" => {
            count_offer_matching(scope, &args.get(scope, 1), &args.get(scope, 2))
        }
        "decideReceiverOfferScreen" => receiver_decision(scope, &args.get(scope, 1)),
        "decideGiverOfferScreen" => {
            let slots = number(scope, &args.get(scope, 1))?;
            scope.string(pt::decide_giver_offer_screen(slots))
        }
        _ => Err(cb::not_impl(scope, &format!("PartnerTrade.{export}"))),
    }
}

/// The name exports: `namesMatch` and `isConfiguredPartner`.
fn name_export<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    export: &str,
) -> JsResult<'js, Val<'js>> {
    if export == "namesMatch" {
        let a = js_string(scope, &args.get(scope, 1))?;
        let b = js_string(scope, &args.get(scope, 2))?;
        return Ok(scope.bool(pt::names_match(&a, &b)));
    }
    let name = optional_string(scope, &args.get(scope, 1))?;
    let partners = string_array(scope, &args.get(scope, 2))?;
    Ok(scope.bool(pt::is_configured_partner(name.as_deref(), &partners)))
}

/// The offer-slot count of one item name.
fn count_offer_by_name<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let items = offer_slots(scope, &args.get(scope, 1))?;
    let item_name = js_string(scope, &args.get(scope, 2))?;
    Ok(scope.num(pt::count_offer_by_name(&items, &item_name)))
}

/// The mule-role activity predicates.
fn mule_active<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    export: &str,
) -> JsResult<'js, Val<'js>> {
    let mode = mule_mode(&args.get(scope, 1));
    let partners = array_len(&args.get(scope, 2));
    let power_mode = cb::truthy(&args.get(scope, 3));
    let active = match export {
        "muleGathererHandoffActive" => pt::mule_gatherer_handoff_active(mode, partners, power_mode),
        "muleReceiverActive" => pt::mule_receiver_active(mode, partners),
        "muleCookerActive" => pt::mule_cooker_active(mode, partners),
        "muleSupplierActive" => pt::mule_supplier_active(mode, partners, power_mode),
        _ => pt::mule_non_gatherer_active(mode, partners),
    };
    Ok(scope.bool(active))
}
