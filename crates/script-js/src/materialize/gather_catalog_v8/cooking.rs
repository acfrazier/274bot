//! Cooking surfaces: the cooking range each camp cooks at, and the nearest
//! surface a plan resolves to.

use super::*;

/// Frozen `cookSurfaceForFishCamp` (`cookingRanges.ts:169-181`): the camp's curated surface for the role, as the
/// one cached object, or `null`.
pub(super) fn cook_surface_for_camp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    camp: Value<'s>,
    role: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let name = plan_key(scope, camp)?;
    let role = role_of(scope, role);
    let index = match name {
        Some(name) => facts(scope, cook::fish_camp_cook_surface_index(&name, role))?,
        None => None,
    };
    match index {
        Some(index) => surface_by_index(scope, index),
        None => Ok(v8::null(scope).into()),
    }
}

/// Frozen `resolveFishCampCookSurface` (`cookingRanges.ts:184-197`): the curated surface when the camp name is
/// truthy and has one, else the nearest selected `Range`.
pub(super) fn resolve_cook_surface<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    camp: Value<'s>,
    spot: Value<'s>,
    max_cheb: Value<'s>,
    role: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    if cb::truthy(scope, camp) {
        let curated = cook_surface_for_camp(scope, camp, role)?;
        if !curated.is_null() {
            return Ok(curated);
        }
    }
    nearest_cooking_range(scope, spot, max_cheb)
}

/// Frozen `nearestCookingRange` (`cookingRanges.ts:50-71`) over the selected `Range` placements: the nearest on
/// the origin's plane within `maxCheb` (first wins a tie), as a fresh surface object.
pub(super) fn nearest_cooking_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    origin: Value<'s>,
    max_cheb: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let level = origin_level(scope, origin)?;
    let max_cheb = cb::number(scope, max_cheb)?;
    let Some(data) = crate::scene::selected_data::selected_data() else {
        return Ok(v8::null(scope).into());
    };
    let cook_surfaces = facts(scope, data.cook_surfaces())?;
    let found = cook_pairing::nearest_range(cook_surfaces, max_cheb, |surface| {
        plane_distance(scope, origin, level, surface.tile())
    })?;
    let Some((surface, distance)) = found else {
        return Ok(v8::null(scope).into());
    };
    let shown = {
        let value = cb::num(scope, distance);
        cb::to_string(scope, value)?
    };
    let values = [
        tile(
            scope,
            WorldTile {
                x: surface.x,
                z: surface.z - 1,
                level: surface.level,
            },
        )?,
        tile(scope, surface.tile())?,
        cb::string(scope, "Range"),
        cb::string(scope, "range"),
        cb::string(scope, &format!("Range @ {},{}", surface.x, surface.z)),
        cb::string(scope, &format!("cheb {shown} from origin")),
    ];
    object(
        scope,
        &["stand", "loc", "locName", "kind", "label", "notes"],
        &values,
    )
}

/// The origin's level, or `0` when it has none.
fn origin_level<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    origin: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    let level = cb::get(scope, origin, "level")?;
    Ok(if level.is_null_or_undefined() {
        int(scope, 0)
    } else {
        level
    })
}

/// The Chebyshev distance from the origin to a range on its plane; `None` on another plane.
fn plane_distance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    origin: Value<'s>,
    level: Value<'s>,
    at: WorldTile,
) -> JsResult<'s, Option<f64>> {
    let plane = int(scope, at.level);
    if !level.strict_equals(plane) {
        return Ok(None);
    }
    let origin_x = cb::get(scope, origin, "x")?;
    let loc_x = int(scope, at.x);
    let dx = cb::sub(scope, origin_x, loc_x)?;
    let origin_z = cb::get(scope, origin, "z")?;
    let loc_z = int(scope, at.z);
    let dz = cb::sub(scope, origin_z, loc_z)?;
    let dx = cb::number(scope, dx)?.abs();
    let dz = cb::number(scope, dz)?.abs();
    Ok(Some(js_max(dx, dz)))
}
