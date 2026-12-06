//! Typed V8 marshalling for v1 `PartnerTrade.js`: one native call per export
//! (`__rs2b0t_partner_trade(name, …args)`), deciding in `script::economy::trade::partner`.

use crate::runtime::v8_runtime::Runtime;
use script::economy::trade::partner::{self as pt, MuleMode, OfferSlot, ReceiverOfferDecision};
use script::trade_screen::{ScreenKind, StableClosedPoll};
const PENDING: &str = "__pending__";
mod offers;
mod poll;
mod values;
use self::offers::*;
use self::poll::*;
use self::values::*;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let global = scope.get_current_context().global(scope);
    let name = v8::String::new(scope, "__rs2b0t_partner_trade")
        .ok_or_else(|| "partner trade name".to_string())?;
    let callback_data = predicate_callback_data(scope)?;
    let func = v8::FunctionTemplate::builder(partner_trade_callback)
        .data(callback_data.into())
        .build(scope)
        .get_function(scope)
        .ok_or_else(|| "partner trade fn".to_string())?;
    global
        .set(scope, name.into(), func.into())
        .ok_or_else(|| "partner trade set".to_string())?;
    Ok(())
}

/// The `stableClosedPoll` predicate and its `bind`, kept as the callback data.
fn predicate_callback_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Object>, String> {
    let predicate = v8::FunctionTemplate::new(scope, stable_closed_poll_callback)
        .get_function(scope)
        .ok_or_else(|| "stableClosedPoll predicate template".to_string())?;
    let bind_name =
        v8::String::new(scope, "bind").ok_or_else(|| "stableClosedPoll bind name".to_string())?;
    let bind = predicate
        .get(scope, bind_name.into())
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
        .ok_or_else(|| "stableClosedPoll bind function".to_string())?;
    let callback_data = v8::Object::new(scope);
    set_key(scope, callback_data, "predicate", predicate.into());
    set_key(scope, callback_data, "bind", bind.into());
    Ok(callback_data)
}

fn partner_trade_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match run(scope, &args) {
        Ok(value) => rv.set(value),
        Err(err) if err == PENDING => {}
        Err(err) => throw_error(scope, &err),
    }
}

fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let export = args.get(0).to_rust_string_lossy(scope);
    match export.as_str() {
        "muleGathererHandoffActive"
        | "muleReceiverActive"
        | "muleCookerActive"
        | "muleSupplierActive"
        | "muleNonGathererActive" => mule_active(scope, args, &export),
        "stableClosedPoll"
        | "namesMatch"
        | "isConfiguredPartner"
        | "countOfferByName"
        | "countOfferMatching"
        | "decideReceiverOfferScreen"
        | "decideGiverOfferScreen" => offer_export(scope, args, &export),
        _ => constant_export(scope, args, &export),
    }
}

/// The parse and constant exports.
fn constant_export<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    export: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let value: v8::Local<v8::Value> = match export {
        "DEFAULT_TRADE_RANGE" => v8::Integer::new(scope, pt::DEFAULT_TRADE_RANGE).into(),
        "MULE_MODE_OPTIONS" => {
            let labels = pt::MULE_MODE_OPTIONS.map(str::to_string);
            string_array_value(scope, &labels)?
        }
        "parsePartnerList" => {
            let raw = js_string(scope, args.get(1))?;
            string_array_value(scope, &pt::parse_partner_list(&raw))?
        }
        "parseTradePartnerHeader" => {
            let header = js_string(scope, args.get(1))?;
            match pt::parse_trade_partner_header(&header) {
                Some(name) => v8_str(scope, &name)?,
                None => v8::null(scope).into(),
            }
        }
        "tradeScreenState" => {
            let (screen, _) = observed_trade_screen_and_tick();
            v8_str(scope, screen.label())?
        }
        "parseMuleMode" => {
            let raw = js_string(scope, args.get(1))?;
            v8_str(scope, pt::parse_mule_mode(&raw).as_str())?
        }
        _ => return Err(format!("not impl: PartnerTrade.{export}")),
    };
    Ok(value)
}

/// The name, offer-slot and offer-screen exports.
fn offer_export<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    export: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let value = match export {
        "stableClosedPoll" => stable_closed_poll(scope, args.data(), args.get(1), args.get(2))?,
        "namesMatch" | "isConfiguredPartner" => name_export(scope, args, export)?,
        "countOfferByName" => count_offer_by_name(scope, args)?,
        "countOfferMatching" => count_offer_matching(scope, args.get(1), args.get(2))?,
        "decideReceiverOfferScreen" => receiver_decision(scope, args.get(1))?,
        "decideGiverOfferScreen" => {
            let slots = number(scope, args.get(1));
            v8_str(scope, pt::decide_giver_offer_screen(slots))?
        }
        _ => return Err(format!("not impl: PartnerTrade.{export}")),
    };
    Ok(value)
}

/// The name exports: `namesMatch` and `isConfiguredPartner`.
fn name_export<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    export: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if export == "namesMatch" {
        let a = js_string(scope, args.get(1))?;
        let b = js_string(scope, args.get(2))?;
        return Ok(v8::Boolean::new(scope, pt::names_match(&a, &b)).into());
    }
    let name = optional_string(scope, args.get(1))?;
    let partners = string_array(scope, args.get(2))?;
    Ok(v8::Boolean::new(scope, pt::is_configured_partner(name.as_deref(), &partners)).into())
}

/// The offer-slot count of one item name.
fn count_offer_by_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let items = offer_slots(scope, args.get(1))?;
    let item_name = js_string(scope, args.get(2))?;
    Ok(v8::Number::new(scope, pt::count_offer_by_name(&items, &item_name)).into())
}

/// The mule-role activity predicates.
fn mule_active<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    export: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let mode = mule_mode(scope, args.get(1));
    let partners = array_len(args.get(2));
    let power_mode = args.get(3).boolean_value(scope);
    let active = match export {
        "muleGathererHandoffActive" => pt::mule_gatherer_handoff_active(mode, partners, power_mode),
        "muleReceiverActive" => pt::mule_receiver_active(mode, partners),
        "muleCookerActive" => pt::mule_cooker_active(mode, partners),
        "muleSupplierActive" => pt::mule_supplier_active(mode, partners, power_mode),
        _ => pt::mule_non_gatherer_active(mode, partners),
    };
    Ok(v8::Boolean::new(scope, active).into())
}
