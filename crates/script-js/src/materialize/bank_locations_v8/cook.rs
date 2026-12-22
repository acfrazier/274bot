//! Cook-location catalog for the bank roster, and its option list.
use super::cook_lookup::{find_cook_location, nearest_cook_surface, resolve_cook};
use crate::compat::cook_locations::{self, CookLocation};
use crate::materialize::callback_v8::{self, CallArgs, JsResult, Scope, Val};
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
fn cook_catalog<'js>(scope: &mut Scope<'js>, _args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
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
fn cook_location_options<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let locations = args
        .get(scope, 0)
        .as_arr()
        .ok_or_else(|| callback_v8::type_error(scope, "cook locations are not an array"))?;
    let options = scope.new_array()?;
    options.set(scope, 0, callback_v8::string(scope, "Auto"))?;
    for index in 0..locations.len() {
        let location = locations.get(scope, index)?;
        let name = callback_v8::get(scope, &location, "name")?;
        options.set(scope, index + 1, name)?;
    }
    options.set(scope, locations.len() + 1, args.get(scope, 1))?;
    Ok(options.into_val())
}
