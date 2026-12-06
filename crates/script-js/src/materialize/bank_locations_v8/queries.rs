//! Bank catalog and nearest-bank queries over the scene's bank roster.
use super::tiles::{bank_approach, bank_materialize, origin};
use super::values::{bank_array, bank_value_v8};
use crate::materialize::callback_v8::{self, JsResult};
use crate::materialize::value_v8;
use crate::runtime::v8_runtime::Runtime;
use crate::scene::bank_select;
use api::snapshot::WorldTile;
use serde::Deserialize;

pub(super) fn install(runtime: &mut Runtime) -> Result<(), String> {
    callback_v8::install(runtime, "__rs2b0t_bank_locations", catalog)?;
    callback_v8::install(runtime, "__rs2b0t_bank_unlocked", unlocked)?;
    callback_v8::install(runtime, "__rs2b0t_locked_bank_at", locked_at)?;
    callback_v8::install(runtime, "__rs2b0t_nearest_bank", nearest)?;
    callback_v8::install(runtime, "__rs2b0t_nearest_banks", ranked)?;
    callback_v8::install(runtime, "__rs2b0t_nearest_usable_bank", usable)?;
    callback_v8::install(runtime, "__rs2b0t_bank_materialize", bank_materialize)?;
    callback_v8::install(runtime, "__rs2b0t_bank_approach", bank_approach)
}

fn catalog<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = bank_array(scope, args.get(0), bank_select::banks());
    callback_v8::finish(scope, rv, result);
}

fn unlocked<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = unlocked_value(scope, args);
    callback_v8::finish(scope, rv, result);
}

fn unlocked_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    #[derive(Deserialize)]
    struct Identity {
        name: String,
        x: i32,
        z: i32,
        #[serde(default)]
        level: i32,
    }
    let bank = value_v8::from_v8::<Identity>(scope, args.get(0))
        .map_err(|e| callback_v8::type_error(scope, &format!("bank identity: {e}")))?;
    Ok(v8::Boolean::new(
        scope,
        bank_select::unlocked(
            &bank.name,
            WorldTile {
                x: bank.x,
                z: bank.z,
                level: bank.level,
            },
        ),
    )
    .into())
}

fn locked_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let tile = origin(scope, args.get(0))?;
        bank_value_v8(scope, args.get(1), bank_select::locked_bank_at(tile))
    })();
    callback_v8::finish(scope, rv, result);
}

fn nearest<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let from = origin(scope, args.get(0))?;
        bank_value_v8(scope, args.get(1), bank_select::nearest(from))
    })();
    callback_v8::finish(scope, rv, result);
}

fn ranked<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let from = origin(scope, args.get(0))?;
        bank_array(scope, args.get(1), bank_select::ranked(from))
    })();
    callback_v8::finish(scope, rv, result);
}

fn usable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = usable_value(scope, args);
    callback_v8::finish(scope, rv, result);
}

fn usable_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let from = origin(scope, args.get(0))?;
    let predicate = callback_v8::Callback::plain(scope, args.get(1), "usable");
    let tile_constructor = args.get(2);
    match usable_bank(scope, from, &predicate, tile_constructor)? {
        Some(bank) => bank_value_v8(
            scope,
            tile_constructor,
            script::native_bank::bank_value(&bank),
        ),
        None => Ok(v8::null(scope).into()),
    }
}

/// The nearest bank by air distance that the caller's predicate accepts.
/// Ties keep the earlier bank in roster order.
fn usable_bank<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    from: WorldTile,
    predicate: &callback_v8::Callback<'s>,
    tile_constructor: v8::Local<'s, v8::Value>,
) -> JsResult<'s, Option<api::named_banks::NamedBank>> {
    let mut best = None;
    let mut distance = i64::MAX;
    for bank in bank_select::banks() {
        let candidate = bank_value_v8(
            scope,
            tile_constructor,
            script::native_bank::bank_value(&bank),
        )?;
        let accepted = predicate.call(scope, &[candidate])?;
        if accepted.boolean_value(scope) {
            let candidate_distance =
                script::native_bank::air_distance_squared(from, bank.air_tile());
            if candidate_distance < distance {
                distance = candidate_distance;
                best = Some(bank);
            }
        }
    }
    Ok(best)
}
