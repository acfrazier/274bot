//! Cook-location catalog for the bank roster, and its option list.
use super::cook_lookup::{find_cook_location, nearest_cook_surface, resolve_cook};
use crate::compat::cook_locations::{self, CookLocation};
use crate::materialize::callback_v8::{self, JsResult};
use crate::materialize::value_v8;
use crate::runtime::v8_runtime::Runtime;
use crate::scene::bank_select;
use api::snapshot::WorldTile;
use serde_json::json;

type CookRoster = (Vec<api::named_banks::NamedBank>, Vec<CookLocation>);

pub(super) fn install(runtime: &mut Runtime) -> Result<(), String> {
    callback_v8::install(runtime, "__rs2b0t_cook_locations", cook_catalog)?;
    callback_v8::install(
        runtime,
        "__rs2b0t_cook_location_options",
        cook_location_options,
    )?;
    callback_v8::install(runtime, "__rs2b0t_find_cook_location", find_cook_location)?;
    callback_v8::install(
        runtime,
        "__rs2b0t_nearest_cook_surface",
        nearest_cook_surface,
    )?;
    callback_v8::install(runtime, "__rs2b0t_resolve_cook_location", resolve_cook)
}

/// The bank roster paired with its cook surfaces; `Ok(None)` without selected
/// game data, and a fact error when local cook data is unavailable.
pub(super) fn cook_roster() -> Result<Option<CookRoster>, api::selected::FactError> {
    let Some(data) = crate::scene::selected_data::selected_data() else {
        return Ok(None);
    };
    let banks = bank_select::banks();
    let locations = cook_locations::build(&banks, data.cook_surfaces()?)?;
    Ok(Some((banks, locations)))
}

/// Frozen `COOK_LOCATIONS` (`api/cooking/CookLocations.ts:12`): one row per
/// roster bank, `bank` its index in `BANK_LOCATIONS`. Without selected game
/// data the table stays empty, and `resolveCookLocation` reports missing data.
fn cook_catalog<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = cook_catalog_value(scope);
    callback_v8::finish(scope, rv, result);
}

fn cook_catalog_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some((_, locations)) = cook_roster()
        .map_err(|error| callback_v8::type_error(scope, &format!("cook locations: {error:?}")))?
    else {
        return value_v8::to_v8(scope, &Vec::<serde_json::Value>::new())
            .map_err(|e| callback_v8::type_error(scope, &format!("cook locations: {e}")));
    };
    let obstacles = api::cook_locations::default_obstacles()
        .map_err(|error| callback_v8::type_error(scope, &format!("cook locations: {error:?}")))?;
    let rows: Vec<_> = locations
        .iter()
        .map(|location| {
            json!({
                "bank": location.bank,
                "name": location.name,
                "surface": cook_surface_json(location),
                "obstacles": obstacles,
                "verified": location.verified,
            })
        })
        .collect();
    value_v8::to_v8(scope, &rows)
        .map_err(|e| callback_v8::type_error(scope, &format!("cook locations: {e}")))
}

fn tile_json(tile: WorldTile) -> serde_json::Value {
    json!({"x": tile.x, "z": tile.z, "level": tile.level})
}

/// The surface plan of one location, or `null` when it has none.
fn cook_surface_json(location: &CookLocation) -> Option<serde_json::Value> {
    location.surface.as_ref().map(|plan| {
        let mut surface = json!({
            "stand": tile_json(plan.stand),
            "locName": plan.loc_name,
            "kind": plan.kind.as_str(),
            "loc": tile_json(plan.loc),
            "arriveRadius": plan.arrive_radius,
            "label": plan.label,
        });
        if let Some(approach) = plan.approach {
            surface["approach"] = tile_json(approach);
        }
        surface
    })
}

/// Native projection of `['Auto', ...locations.map(l => l.name), custom]`.
fn cook_location_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = options_value(scope, args);
    callback_v8::finish(scope, rv, result);
}

fn options_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let locations = v8::Local::<v8::Array>::try_from(args.get(0))
        .map_err(|_| callback_v8::type_error(scope, "cook locations are not an array"))?;
    let options = v8::Array::new(scope, 0);
    let auto = callback_v8::string(scope, "Auto");
    set_array_data(scope, options, 0, auto)?;
    for index in 0..locations.length() {
        let location = callback_v8::get_index(scope, locations.into(), index)?;
        let name = callback_v8::get(scope, location, "name")?;
        set_array_data(scope, options, index + 1, name)?;
    }
    let custom = args.get(1);
    set_array_data(scope, options, locations.length() + 1, custom)?;
    Ok(options.into())
}

fn set_array_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    array: v8::Local<'s, v8::Array>,
    index: u32,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    let key = v8::Integer::new_from_unsigned(scope, index)
        .to_string(scope)
        .ok_or_else(|| callback_v8::type_error(scope, "cook location option index"))?;
    let created = callback_v8::catching(scope, |scope| {
        array.create_data_property(scope, key.cast(), value)
    })?;
    if created {
        Ok(())
    } else {
        Err(callback_v8::type_error(
            scope,
            "could not create cook location option",
        ))
    }
}
