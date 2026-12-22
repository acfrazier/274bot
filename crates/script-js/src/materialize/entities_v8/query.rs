//! Caller-supplied `EntityQuery` builders, predicates and match walks.

use super::native::*;
use super::values::*;
use super::views::*;
use crate::materialize::callback_v8::{self as cb, CallArgs, ForOf, JsResult, Scope, Val};

pub(super) fn query_name<'js>(
    scope: &Scope<'js>,
    query: &Val<'js>,
    names: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let map = cb::get(scope, names, "map")?;
    let mapper = scope
        .new_fn(|scope, args| normalize_query_name(scope, &args))?
        .into_val();
    let wanted = cb::call(scope, &map, names.clone(), &[mapper], "query names.map")?;
    let data = data_object(scope, "wanted", wanted)?;
    let predicate = build_filter(scope, query_name_predicate, 1, &data)?;
    push_filter(scope, query, "snapFilters", predicate)
}

fn normalize_query_name<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let trimmed = cb::call_method(scope, &args.get(scope, 0), "trim", &[], "name.trim")?;
    lower_case(scope, &trimmed)
}

fn query_name_predicate<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let view = args.get(scope, 0);
    let name = cb::get(scope, &view, "name")?;
    if name.is_null() {
        return Ok(scope.bool(false));
    }
    let name = cb::get(scope, &view, "name")?;
    let name = string_call(scope, name)?;
    let name = cb::call_method(scope, &name, "trim", &[], "name.trim")?;
    let name = lower_case(scope, &name)?;
    let wanted = cb::get(scope, data, "wanted")?;
    cb::call_method(scope, &wanted, "includes", &[name], "wanted.includes")
}

pub(super) fn query_action<'js>(
    scope: &Scope<'js>,
    query: &Val<'js>,
    action: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let string = string_call(scope, action.clone())?;
    let wanted = lower_case(scope, &string)?;
    let data = data_object(scope, "wanted", wanted)?;
    let predicate = build_filter(scope, query_action_predicate, 2, &data)?;
    push_filter(scope, query, "snapFilters", predicate)
}

fn query_action_predicate<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let view = args.get(scope, 0);
    let ops = cb::get(scope, &view, "ops")?;
    let ops = if cb::truthy(&ops) {
        ops
    } else {
        scope.new_array()?.into_val()
    };
    let some = cb::get(scope, &ops, "some")?;
    let wanted = cb::get(scope, data, "wanted")?;
    let data = data_object(scope, "wanted", wanted)?;
    let predicate = build_callback(scope, query_action_matches, &data)?;
    cb::call(scope, &some, ops, &[predicate], "entity ops.some")
}

fn query_action_matches<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let action = args.get(scope, 0);
    if action.is_null_or_undefined() {
        return Ok(scope.bool(false));
    }
    if action.as_rust_string().is_some_and(|text| text == "hidden") {
        return Ok(scope.bool(false));
    }
    let string = string_call(scope, action)?;
    let action = lower_case(scope, &string)?;
    let wanted = cb::get(scope, data, "wanted")?;
    Ok(scope.bool(action.strict_equals(&wanted)))
}

pub(super) fn query_within<'js>(
    scope: &Scope<'js>,
    query: &Val<'js>,
    distance: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let data = data_object(scope, "distance", distance.clone())?;
    let predicate = build_filter(scope, query_within_predicate, 3, &data)?;
    push_filter(scope, query, "snapFilters", predicate)
}

fn query_within_predicate<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let distance = cb::get(scope, &args.get(scope, 0), "distance")?;
    let limit = cb::get(scope, data, "distance")?;
    let within = cb::le(scope, distance, limit)?;
    Ok(scope.bool(within))
}

pub(super) fn query_within_of<'js>(
    scope: &Scope<'js>,
    query: &Val<'js>,
    origin: &Val<'js>,
    distance: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let radius = math_radius(scope, distance)?;
    let data = cb::object(scope, &[("origin", origin.clone()), ("radius", radius)])?;
    let predicate = build_filter(scope, query_within_of_predicate, 4, &data)?;
    push_filter(scope, query, "snapFilters", predicate)
}

fn query_within_of_predicate<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let tile = cb::get(scope, &args.get(scope, 0), "tile")?;
    let origin = cb::get(scope, data, "origin")?;
    let radius = cb::get(scope, data, "radius")?;
    let distance = planar_distance(scope, &tile, &origin)?;
    let within = cb::le(scope, distance, radius)?;
    Ok(scope.bool(within))
}

pub(super) fn math_radius<'js>(scope: &Scope<'js>, distance: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let global = scope.global();
    let math_for_max = global.get(scope, "Math")?;
    let max = cb::get(scope, &math_for_max, "max")?;
    let math_for_floor = global.get(scope, "Math")?;
    let floor = cb::get(scope, &math_for_floor, "floor")?;
    let floor_value = cb::call(
        scope,
        &floor,
        math_for_floor,
        std::slice::from_ref(distance),
        "Math.floor",
    )?;
    let zero = cb::num(scope, 0.0);
    cb::call(scope, &max, math_for_max, &[zero, floor_value], "Math.max")
}

fn planar_distance<'js>(
    scope: &Scope<'js>,
    tile: &Val<'js>,
    origin: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if !cb::truthy(tile) || !cb::truthy(origin) {
        return Ok(cb::num(scope, f64::INFINITY));
    }
    let global = scope.global();
    let distance = global.get(scope, "__rs2b0t_distance")?;
    cb::call(
        scope,
        &distance,
        global.into_val(),
        &[tile.clone(), origin.clone(), scope.bool(true)],
        "__rs2b0t_distance",
    )
}

pub(super) fn query_inside<'js>(
    scope: &Scope<'js>,
    query: &Val<'js>,
    area: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let data = data_object(scope, "area", area.clone())?;
    let predicate = build_filter(scope, query_inside_predicate, 5, &data)?;
    push_filter(scope, query, "snapFilters", predicate)
}

fn query_inside_predicate<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let view = args.get(scope, 0);
    let tile = cb::get(scope, &view, "tile")?;
    let area = cb::get(scope, data, "area")?;
    let x = cb::get(scope, &tile, "x")?;
    let min_x = cb::get(scope, &area, "minX")?;
    if !cb::ge(scope, x, min_x)? {
        return Ok(scope.bool(false));
    }
    let x = cb::get(scope, &tile, "x")?;
    let max_x = cb::get(scope, &area, "maxX")?;
    if !cb::le(scope, x, max_x)? {
        return Ok(scope.bool(false));
    }
    let z = cb::get(scope, &tile, "z")?;
    let min_z = cb::get(scope, &area, "minZ")?;
    if !cb::ge(scope, z, min_z)? {
        return Ok(scope.bool(false));
    }
    let z = cb::get(scope, &tile, "z")?;
    let max_z = cb::get(scope, &area, "maxZ")?;
    let inside = cb::le(scope, z, max_z)?;
    Ok(scope.bool(inside))
}

pub(super) fn push_filter<'js>(
    scope: &Scope<'js>,
    query: &Val<'js>,
    key: &str,
    predicate: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let filters = cb::get(scope, query, key)?;
    cb::call_method(scope, &filters, "push", &[predicate], "filter array.push")?;
    Ok(query.clone())
}

pub(super) fn filter_array_passes<'js>(
    scope: &Scope<'js>,
    query: &Val<'js>,
    key: &str,
    view: &Val<'js>,
) -> JsResult<'js, bool> {
    let first = cb::get(scope, query, key)?;
    let length = cb::get(scope, &first, "length")?;
    let zero = cb::num(scope, 0.0);
    if !cb::gt(scope, length, zero)? {
        return Ok(true);
    }
    let filters = cb::get(scope, query, key)?;
    let every = cb::get(scope, &filters, "every")?;
    let data = data_object(scope, "view", view.clone())?;
    let predicate = build_callback(scope, invoke_filter, &data)?;
    let label = if key == "snapFilters" {
        "this.snapFilters.every"
    } else {
        "this.entityFilters.every"
    };
    let result = cb::call(scope, &every, filters, &[predicate], label)?;
    Ok(cb::truthy(&result))
}

fn invoke_filter<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let view = cb::get(scope, data, "view")?;
    cb::call(scope, &args.get(scope, 0), scope.undefined(), &[view], "f")
}

pub(super) fn query_for_each_match<'js>(
    scope: &Scope<'js>,
    query: &Val<'js>,
    seen: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if let Some(collection) = private_data(scope, query, QUERY_CATEGORY)? {
        return native_query_for_each_match(scope, query, &collection, seen);
    }
    let snapshots = cb::call_method(scope, query, "supplySnaps", &[], "this.supplySnaps")?;
    let snapshots = ForOf::open(scope, snapshots, "this.supplySnaps()")?;
    while let Some(raw) = snapshots.step(scope)? {
        let body = match_entity(scope, &snapshots, query, &raw, seen);
        if snapshots.body(scope, body)? {
            break;
        }
    }
    Ok(scope.undefined())
}

/// One supplied snapshot: `true` once the caller's `seen` asks to stop.
fn match_entity<'js>(
    scope: &Scope<'js>,
    snapshots: &ForOf<'js>,
    query: &Val<'js>,
    raw: &Val<'js>,
    seen: &Val<'js>,
) -> JsResult<'js, bool> {
    let view = entity_snap_view(scope, raw)?;
    if view.is_null() {
        return Ok(false);
    }
    if !filter_array_passes(scope, query, "snapFilters", &view)? {
        return Ok(false);
    }
    let entity = cb::call_method(scope, query, "wrap", std::slice::from_ref(raw), "this.wrap")?;
    if !filter_array_passes(scope, query, "entityFilters", &entity)? {
        return Ok(false);
    }
    let result = cb::call(scope, seen, scope.undefined(), &[entity], "seen")?;
    if cb::truthy(&result) {
        snapshots.close(scope)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

pub(super) fn query_results<'js>(scope: &Scope<'js>, query: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let output = scope.new_array()?.into_val();
    let data = data_object(scope, "output", output.clone())?;
    let callback = build_callback(scope, collect_result, &data)?;
    cb::call_method(
        scope,
        query,
        "forEachMatch",
        &[callback],
        "this.forEachMatch",
    )?;
    Ok(output)
}

fn collect_result<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let output = cb::get(scope, data, "output")?;
    cb::call_method(scope, &output, "push", &[args.get(scope, 0)], "out.push")?;
    Ok(scope.bool(false))
}

pub(super) fn query_nearest<'js>(scope: &Scope<'js>, query: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let data = data_object(scope, "best", scope.null())?;
    let native = private_data(scope, query, QUERY_CATEGORY)?.is_some();
    set_data(scope, &data, "native", scope.bool(native))?;
    let callback = build_callback(scope, rank_nearest, &data)?;
    cb::call_method(
        scope,
        query,
        "forEachMatch",
        &[callback],
        "this.forEachMatch",
    )?;
    cb::get(scope, &data, "best")
}

fn rank_nearest<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let entity = args.get(scope, 0);
    let native = cb::get(scope, data, "native")?.is_true();
    if native && !native_rankable(scope, &entity)? {
        return Ok(scope.bool(false));
    }
    let best = cb::get(scope, data, "best")?;
    if !cb::truthy(&best) {
        set_data(scope, data, "best", entity)?;
    } else {
        let distance = ranking_distance(scope, &entity, native, "e.distance")?;
        let best_distance = ranking_distance(scope, &best, native, "best.distance")?;
        if cb::lt(scope, distance, best_distance)? {
            set_data(scope, data, "best", entity)?;
        }
    }
    Ok(scope.bool(false))
}

pub(super) fn query_first<'js>(scope: &Scope<'js>, query: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let data = data_object(scope, "hit", scope.null())?;
    let callback = build_callback(scope, capture_first, &data)?;
    cb::call_method(
        scope,
        query,
        "forEachMatch",
        &[callback],
        "this.forEachMatch",
    )?;
    cb::get(scope, &data, "hit")
}

fn capture_first<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    set_data(scope, data, "hit", args.get(scope, 0))?;
    Ok(scope.bool(true))
}

pub(super) fn query_exists<'js>(scope: &Scope<'js>, query: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let first = cb::call_method(scope, query, "first", &[], "this.first")?;
    Ok(scope.bool(!first.is_null()))
}

pub(super) fn query_count<'js>(scope: &Scope<'js>, query: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let data = data_object(scope, "count", cb::num(scope, 0.0))?;
    let callback = build_callback(scope, count_result, &data)?;
    cb::call_method(
        scope,
        query,
        "forEachMatch",
        &[callback],
        "this.forEachMatch",
    )?;
    cb::get(scope, &data, "count")
}

fn count_result<'js>(
    scope: &Scope<'js>,
    _args: &CallArgs<'js>,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let count = cb::get(scope, data, "count")?;
    let count = cb::number(scope, &count)? + 1.0;
    set_data(scope, data, "count", cb::num(scope, count))?;
    Ok(scope.bool(false))
}

pub(super) fn query_nearest_prefer_local<'js>(
    scope: &Scope<'js>,
    query: &Val<'js>,
    prefer_radius: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let radius = math_radius(scope, prefer_radius)?;
    let native = private_data(scope, query, QUERY_CATEGORY)?.is_some();
    let all = cb::call_method(scope, query, "results", &[], "this.results")?;
    let length = cb::get(scope, &all, "length")?;
    let zero = cb::num(scope, 0.0);
    if length.strict_equals(&zero) {
        return Ok(scope.null());
    }

    let mut pool = all.clone();
    let zero = cb::num(scope, 0.0);
    if cb::gt(scope, radius.clone(), zero)? {
        let filter = cb::get(scope, &all, "filter")?;
        let data = data_object(scope, "radius", radius)?;
        set_data(scope, &data, "native", scope.bool(native))?;
        let predicate = build_callback(scope, local_distance_predicate, &data)?;
        let local = cb::call(scope, &filter, all, &[predicate], "all.filter")?;
        let local_length = cb::get(scope, &local, "length")?;
        let zero = cb::num(scope, 0.0);
        if cb::gt(scope, local_length, zero)? {
            pool = local;
        }
    }
    rank_result_pool(scope, pool, native)
}

fn local_distance_predicate<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let entity = args.get(scope, 0);
    let native = cb::get(scope, data, "native")?.is_true();
    if native && !native_rankable(scope, &entity)? {
        return Ok(scope.bool(false));
    }
    let distance = ranking_distance(scope, &entity, native, "e.distance")?;
    let radius = cb::get(scope, data, "radius")?;
    let within = cb::le(scope, distance, radius)?;
    Ok(scope.bool(within))
}

fn rank_result_pool<'js>(
    scope: &Scope<'js>,
    pool: Val<'js>,
    native: bool,
) -> JsResult<'js, Val<'js>> {
    let pool = ForOf::open(scope, pool, "pool")?;
    let mut best = scope.null();
    while let Some(entity) = pool.step(scope)? {
        let body = rank_pool_candidate(scope, &entity, &best, native);
        if let Some(next) = pool.body(scope, body)? {
            best = next;
        }
    }
    Ok(best)
}

/// `Some(entity)` when it ranks ahead of `best`.
fn rank_pool_candidate<'js>(
    scope: &Scope<'js>,
    entity: &Val<'js>,
    best: &Val<'js>,
    native: bool,
) -> JsResult<'js, Option<Val<'js>>> {
    if native && !native_rankable(scope, entity)? {
        return Ok(None);
    }
    if !cb::truthy(best) {
        return Ok(Some(entity.clone()));
    }
    let distance = ranking_distance(scope, entity, native, "e.distance")?;
    let best_distance = ranking_distance(scope, best, native, "best.distance")?;
    if cb::lt(scope, distance, best_distance)? {
        Ok(Some(entity.clone()))
    } else {
        Ok(None)
    }
}
