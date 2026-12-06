//! Bank open-route selection and the frozen bank distance.
use super::tiles::origin;
use crate::materialize::callback_v8::{self, JsResult};
use crate::materialize::value_v8;
use crate::runtime::v8_runtime::Runtime;
use crate::scene::bank_select::FromTile;
use api::snapshot::WorldTile;
use serde::Deserialize;

const NEARBY_BANK_RADIUS: f64 = 14.0;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenRouteInput {
    #[serde(default)]
    bank_open: Option<bool>,
    #[serde(default)]
    here: Option<FromTile>,
    #[serde(default)]
    stand: Option<FromTile>,
    #[serde(default)]
    nearby_booth_dist: Option<f64>,
    #[serde(default)]
    nearest: Option<OpenRouteBank>,
    #[serde(default)]
    prefer_nearby: Option<bool>,
    #[serde(default)]
    nearby_radius: Option<f64>,
}

#[derive(Deserialize)]
struct OpenRouteBank {
    tile: FromTile,
}

pub(super) fn install(runtime: &mut Runtime) -> Result<(), String> {
    callback_v8::install(runtime, "__rs2b0t_bank_distance", bank_distance)?;
    callback_v8::install(
        runtime,
        "__rs2b0t_resolve_bank_open_route",
        resolve_bank_open_route,
    )
}

/// Frozen `bankDistance` and pure `resolveBankOpenRoute` share Euclidean x/z
/// distance, independent of plane.
fn bank_distance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = bank_distance_result(scope, args);
    callback_v8::finish(scope, rv, result);
}

fn bank_distance_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let from = origin(scope, args.get(0))?;
    let bank = origin(scope, args.get(1))?;
    Ok(v8::Number::new(scope, bank_distance_value(&from, &bank)).into())
}

fn bank_distance_value(from: &WorldTile, bank: &WorldTile) -> f64 {
    let dx = f64::from(bank.x) - f64::from(from.x);
    let dz = f64::from(bank.z) - f64::from(from.z);
    script::gather_locations::distance_delta(dx, dz)
}

fn from_tile(tile: &FromTile) -> WorldTile {
    WorldTile {
        x: tile.x,
        z: tile.z,
        level: tile.level,
    }
}

fn resolve_bank_open_route<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = open_route_value(scope, args.get(0));
    callback_v8::finish(scope, rv, result);
}

fn open_route_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    input: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if input.is_string() && input.to_rust_string_lossy(scope) == "nearbyRadius" {
        return Ok(v8::Number::new(scope, NEARBY_BANK_RADIUS).into());
    }
    let input = value_v8::from_v8::<OpenRouteInput>(scope, input)
        .map_err(|e| callback_v8::type_error(scope, &format!("bank route input: {e}")))?;
    value_v8::to_v8(scope, &select_open_route(&input))
        .map_err(|e| callback_v8::type_error(scope, &format!("bank route result: {e}")))
}

fn select_open_route(input: &OpenRouteInput) -> &'static str {
    if input.bank_open.unwrap_or(false) {
        return "already-open";
    }
    let prefer_nearby = input.prefer_nearby != Some(false);
    let radius = input.nearby_radius.unwrap_or(NEARBY_BANK_RADIUS);
    if prefer_nearby
        && input
            .nearby_booth_dist
            .is_some_and(|distance| distance <= radius)
    {
        return "scene-booth";
    }
    if prefer_nearby && local_bank_is_near(input, radius) {
        return "local-bank";
    }
    if input.stand.is_some() {
        "preset-stand"
    } else {
        "nearest-fallback"
    }
}

/// The local bank is within reach, and the preset stand (if any) is farther.
fn local_bank_is_near(input: &OpenRouteInput, radius: f64) -> bool {
    let (Some(here), Some(nearest)) = (input.here.as_ref(), input.nearest.as_ref()) else {
        return false;
    };
    let here = from_tile(here);
    if bank_distance_value(&here, &from_tile(&nearest.tile)) > radius {
        return false;
    }
    match input.stand.as_ref() {
        Some(stand) => bank_distance_value(&here, &from_tile(stand)) > radius,
        None => true,
    }
}
