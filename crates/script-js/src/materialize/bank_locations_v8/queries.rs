//! Bank catalog and nearest-bank queries over the scene's bank roster.
use super::tiles::{bank_approach, bank_materialize, origin};
use super::values::{bank_array, bank_value_v8};
use crate::materialize::callback_v8::{self, CallArgs, JsResult, Scope, Val};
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

fn catalog<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    bank_array(scope, &args.get(scope, 0), bank_select::banks())
}

fn unlocked<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    #[derive(Deserialize)]
    struct Identity {
        name: String,
        x: i32,
        z: i32,
        #[serde(default)]
        level: i32,
    }
    let bank = value_v8::from_v8::<Identity>(scope, args.get(scope, 0))
        .map_err(|e| callback_v8::type_error(scope, &format!("bank identity: {e}")))?;
    Ok(scope.bool(bank_select::unlocked(
        &bank.name,
        WorldTile {
            x: bank.x,
            z: bank.z,
            level: bank.level,
        },
    )))
}

fn locked_at<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let tile = origin(scope, args.get(scope, 0))?;
    bank_value_v8(
        scope,
        &args.get(scope, 1),
        bank_select::locked_bank_at(tile),
    )
}

fn nearest<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let from = origin(scope, args.get(scope, 0))?;
    bank_value_v8(scope, &args.get(scope, 1), bank_select::nearest(from))
}

fn ranked<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let from = origin(scope, args.get(scope, 0))?;
    bank_array(scope, &args.get(scope, 1), bank_select::ranked(from))
}

fn usable<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let from = origin(scope, args.get(scope, 0))?;
    let predicate = callback_v8::Callback::plain(scope, args.get(scope, 1), "usable");
    let tile_constructor = args.get(scope, 2);
    match usable_bank(scope, from, &predicate, &tile_constructor)? {
        Some(bank) => bank_value_v8(
            scope,
            &tile_constructor,
            script::native_bank::bank_value(&bank),
        ),
        None => Ok(scope.null()),
    }
}

/// The nearest bank by air distance that the caller's predicate accepts.
/// Ties keep the earlier bank in roster order.
fn usable_bank<'js>(
    scope: &Scope<'js>,
    from: WorldTile,
    predicate: &callback_v8::Callback<'js>,
    tile_constructor: &Val<'js>,
) -> JsResult<'js, Option<api::named_banks::NamedBank>> {
    let mut best = None;
    let mut distance = i64::MAX;
    for bank in bank_select::banks() {
        let candidate = bank_value_v8(
            scope,
            tile_constructor,
            script::native_bank::bank_value(&bank),
        )?;
        if predicate.truthy(scope, &[candidate])? {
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
