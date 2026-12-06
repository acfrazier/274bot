//! Cook-location lookups: name matching, nearest surface, and resolution.
use super::cook::cook_roster;
use super::tiles::origin;
use crate::compat::cook_locations::{self};
use crate::materialize::callback_v8::{self, JsResult};
use crate::materialize::value_v8;
use crate::scene::bank_select;
use serde_json::json;

/// Preserve the frozen `String` conversions and caller-owned `find` method;
/// the row-matching predicate itself runs in this native callback.
pub(super) fn find_cook_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = find_cook_value(scope, args);
    callback_v8::finish(scope, rv, result);
}

fn find_cook_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let constructor = string_constructor(scope)?;
    let wanted = call_string(scope, constructor, args.get(1))?;
    let wanted = callback_v8::call_method(scope, wanted, "trim", &[], "String(name).trim")?;
    let wanted = callback_v8::call_method(
        scope,
        wanted,
        "toLowerCase",
        &[],
        "String(name).trim().toLowerCase",
    )?;
    let locations = args.get(0);
    let locations = if callback_v8::truthy(scope, locations) {
        locations
    } else {
        v8::Array::new(scope, 0).into()
    };
    let predicate = v8::Function::builder(cook_location_matches)
        .data(wanted)
        .build(scope)
        .ok_or_else(|| callback_v8::type_error(scope, "could not create cook location matcher"))?;
    let found =
        callback_v8::call_method(scope, locations, "find", &[predicate.into()], "locs.find")?;
    Ok(if callback_v8::truthy(scope, found) {
        found
    } else {
        v8::null(scope).into()
    })
}

fn string_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    callback_v8::get(scope, global.into(), "String")
}

fn call_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    constructor: v8::Local<'s, v8::Value>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let undefined = v8::undefined(scope).into();
    callback_v8::call(scope, constructor, undefined, &[value], "String")
}

fn cook_location_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = matches_value(scope, args);
    callback_v8::finish(scope, rv, result);
}

fn matches_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let location = args.get(0);
    if !callback_v8::truthy(scope, location) {
        return Ok(location);
    }
    let constructor = string_constructor(scope)?;
    let name = callback_v8::get(scope, location, "name")?;
    let name = call_string(scope, constructor, name)?;
    let name = callback_v8::call_method(
        scope,
        name,
        "toLowerCase",
        &[],
        "String(l.name).toLowerCase",
    )?;
    Ok(v8::Boolean::new(scope, name.strict_equals(args.data())).into())
}

pub(super) fn nearest_cook_surface<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = nearest_surface_value(scope, args);
    callback_v8::finish(scope, rv, result);
}

fn nearest_surface_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some(data) = crate::scene::selected_data::selected_data() else {
        return Ok(v8::null(scope).into());
    };
    let surfaces = data
        .cook_surfaces()
        .map_err(|error| callback_v8::type_error(scope, &format!("cook surface: {error:?}")))?;
    if surfaces.is_empty() {
        return Ok(v8::null(scope).into());
    }
    let origin = origin(scope, args.get(0))?;
    let max_cheb = nearest_max_cheb(scope, args.get(1))?;
    let Some(surface) = cook_locations::nearest_surface(origin, surfaces, max_cheb) else {
        return Ok(v8::null(scope).into());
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
fn nearest_max_cheb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    max_cheb: v8::Local<'s, v8::Value>,
) -> JsResult<'s, f64> {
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
pub(super) fn resolve_cook<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = resolve_value(scope, args);
    callback_v8::finish(scope, rv, result);
}

fn resolve_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match resolve_index(scope, args)? {
        Some(index) => Ok(callback_v8::num(scope, index as f64)),
        None => Ok(v8::null(scope).into()),
    }
}

fn resolve_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, Option<usize>> {
    let setting = callback_v8::to_string(scope, args.get(0))?;
    let Some(wanted) = cook_locations::wanted(&setting) else {
        return Ok(None);
    };
    let (banks, locations) = match cook_roster()
        .map_err(|error| callback_v8::type_error(scope, &format!("cook locations: {error:?}")))?
    {
        Some(roster) => roster,
        None => {
            let message =
                v8::String::new(scope, crate::scene::selected_data::GAME_DATA_UNAVAILABLE)
                    .unwrap_or_else(|| v8::String::empty(scope));
            return Err(callback_v8::Throw::Value(v8::Exception::error(
                scope, message,
            )));
        }
    };
    let predicate = args.get(2);
    let predicate = (!predicate.is_undefined())
        .then(|| callback_v8::Callback::plain(scope, predicate, "unlocked"));
    cook_locations::resolve(
        &locations,
        &banks,
        wanted,
        scope,
        |scope| origin(scope, args.get(1)),
        |scope, index| match &predicate {
            Some(predicate) => {
                let index = callback_v8::num(scope, index as f64);
                predicate.truthy(scope, &[index])
            }
            None => Ok(bank_select::bank_unlocked(&banks[locations[index].bank])),
        },
    )
}
