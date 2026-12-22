//! Cook-location lookups: name matching, nearest surface, and resolution.
use super::cook::cook_roster;
use super::tiles::origin;
use crate::compat::cook_locations::{self};
use crate::materialize::callback_v8::{self, CallArgs, JsResult, RootVal, Scope, Throw, Val};
use crate::materialize::value_v8;
use crate::scene::bank_select;
use serde_json::json;

/// Preserve the frozen `String` conversions and caller-owned `find` method;
/// the row-matching predicate itself runs in this native callback.
pub(super) fn find_cook_location<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let constructor = string_constructor(scope)?;
    let wanted = call_string(scope, &constructor, args.get(scope, 1))?;
    let wanted = callback_v8::call_method(scope, &wanted, "trim", &[], "String(name).trim")?;
    let wanted = callback_v8::call_method(
        scope,
        &wanted,
        "toLowerCase",
        &[],
        "String(name).trim().toLowerCase",
    )?;
    let locations = args.get(scope, 0);
    let locations = if callback_v8::truthy(&locations) {
        locations
    } else {
        scope.new_array()?.into_val()
    };
    let wanted = RootVal::new(scope, wanted);
    let predicate = scope
        .new_fn(move |scope, args| cook_location_matches(scope, &args, &wanted))?
        .into_val();
    let found = callback_v8::call_method(scope, &locations, "find", &[predicate], "locs.find")?;
    Ok(if callback_v8::truthy(&found) {
        found
    } else {
        scope.null()
    })
}

fn string_constructor<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    scope.global().get(scope, "String")
}

fn call_string<'js>(
    scope: &Scope<'js>,
    constructor: &Val<'js>,
    value: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    callback_v8::call(scope, constructor, scope.undefined(), &[value], "String")
}

fn cook_location_matches<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    wanted: &RootVal,
) -> JsResult<'js, Val<'js>> {
    let location = args.get(scope, 0);
    if !callback_v8::truthy(&location) {
        return Ok(location);
    }
    let constructor = string_constructor(scope)?;
    let name = callback_v8::get(scope, &location, "name")?;
    let name = call_string(scope, &constructor, name)?;
    let name = callback_v8::call_method(
        scope,
        &name,
        "toLowerCase",
        &[],
        "String(l.name).toLowerCase",
    )?;
    Ok(scope.bool(name.strict_equals(&wanted.open(scope))))
}

pub(super) fn nearest_cook_surface<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(data) = crate::scene::selected_data::selected_data() else {
        return Ok(scope.null());
    };
    let surfaces = data
        .cook_surfaces()
        .map_err(|error| callback_v8::type_error(scope, &format!("cook surface: {error:?}")))?;
    if surfaces.is_empty() {
        return Ok(scope.null());
    }
    let origin = origin(scope, args.get(scope, 0))?;
    let max_cheb = nearest_max_cheb(scope, &args.get(scope, 1))?;
    let Some(surface) = cook_locations::nearest_surface(origin, surfaces, max_cheb) else {
        return Ok(scope.null());
    };
    let value = json!({
        "x": surface.x,
        "z": surface.z,
        "level": surface.level,
        "name": surface.name,
        "debugname": surface.debugname,
        "kind": surface.kind.as_str(),
    });
    value_v8::to_v8(scope, &value)
        .map_err(|e| callback_v8::type_error(scope, &format!("cook surface: {e}")))
}

/// An omitted search radius defaults to the surface table's own bound.
fn nearest_max_cheb<'js>(scope: &Scope<'js>, max_cheb: &Val<'js>) -> JsResult<'js, f64> {
    if max_cheb.is_undefined() {
        Ok(f64::from(api::cook_locations::max_surface_cheb().map_err(
            |error| callback_v8::type_error(scope, &format!("cook surface: {error:?}")),
        )?))
    } else {
        callback_v8::number(scope, max_cheb)
    }
}

/// Frozen `resolveCookLocation(setting, from, unlocked?)`
/// (`api/cooking/CookLocations.ts:25-49`, [`cook_locations::resolve`]).
/// `unlocked` defaults to the bank's own requirement (`:28`); a caller's
/// predicate is called with the location's index, which the shim maps to
/// its `CookLocation`. Answers that index or `null`.
pub(super) fn resolve_cook<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    match resolve_index(scope, &args)? {
        Some(index) => Ok(callback_v8::num(scope, index as f64)),
        None => Ok(scope.null()),
    }
}

fn resolve_index<'js>(
    scope: &mut Scope<'js>,
    args: &CallArgs<'js>,
) -> JsResult<'js, Option<usize>> {
    let setting = callback_v8::to_string(scope, &args.get(scope, 0))?;
    let Some(wanted) = cook_locations::wanted(&setting) else {
        return Ok(None);
    };
    let (banks, locations) = match cook_roster()
        .map_err(|error| callback_v8::type_error(scope, &format!("cook locations: {error:?}")))?
    {
        Some(roster) => roster,
        None => {
            return Err(Throw::Value(
                scope.new_error(crate::scene::selected_data::GAME_DATA_UNAVAILABLE),
            ));
        }
    };
    let predicate = args.get(scope, 2);
    let predicate = (!predicate.is_undefined())
        .then(|| callback_v8::Callback::plain(scope, predicate, "unlocked"));
    cook_locations::resolve(
        &locations,
        &banks,
        wanted,
        scope,
        |scope| origin(scope, args.get(scope, 1)),
        |scope, index| match &predicate {
            Some(predicate) => {
                let index = callback_v8::num(scope, index as f64);
                predicate.truthy(scope, &[index])
            }
            None => Ok(bank_select::bank_unlocked(&banks[locations[index].bank])),
        },
    )
}
