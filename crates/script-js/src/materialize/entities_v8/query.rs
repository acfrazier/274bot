//! Caller-supplied `EntityQuery` builders, predicates and match walks.

use super::native::*;
use super::values::*;
use super::views::*;
use crate::materialize::callback_v8::{self as cb, Flow, ForOf, JsResult};

pub(super) fn query_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
    names: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let map = cb::get(scope, names, "map")?;
    let mapper = v8::Function::new(scope, normalize_query_name)
        .ok_or_else(|| cb::type_error(scope, "could not create query name mapper"))?;
    let wanted = cb::call(scope, map, names, &[mapper.into()], "query names.map")?;
    let data = data_object(scope, "wanted", wanted)?;
    let predicate = build_filter(
        scope,
        query_name_predicate,
        1,
        data,
        "could not create name filter",
    )?;
    push_filter(scope, query, "snapFilters", predicate)
}

pub(super) fn normalize_query_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let trimmed = cb::call_method(scope, args.get(0), "trim", &[], "name.trim")?;
        lower_case(scope, trimmed)
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn query_name_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let view = args.get(0);
        let name = cb::get(scope, view, "name")?;
        if name.is_null() {
            return Ok(boolean(scope, false));
        }
        let name = cb::get(scope, view, "name")?;
        let name = string_call(scope, name)?;
        let name = cb::call_method(scope, name, "trim", &[], "name.trim")?;
        let name = lower_case(scope, name)?;
        let wanted = cb::get(scope, args.data(), "wanted")?;
        cb::call_method(scope, wanted, "includes", &[name], "wanted.includes")
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn query_action<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
    action: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let string = string_call(scope, action)?;
    let wanted = lower_case(scope, string)?;
    let data = data_object(scope, "wanted", wanted)?;
    let predicate = build_filter(
        scope,
        query_action_predicate,
        2,
        data,
        "could not create action filter",
    )?;
    push_filter(scope, query, "snapFilters", predicate)
}

pub(super) fn query_action_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let view = args.get(0);
        let ops = cb::get(scope, view, "ops")?;
        let ops = if cb::truthy(scope, ops) {
            ops
        } else {
            v8::Array::new(scope, 0).into()
        };
        let some = cb::get(scope, ops, "some")?;
        let wanted = cb::get(scope, args.data(), "wanted")?;
        let data = data_object(scope, "wanted", wanted)?;
        let predicate = build_callback(
            scope,
            query_action_matches,
            data,
            "could not create action predicate",
        )?;
        cb::call(scope, some, ops, &[predicate], "entity ops.some")
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn query_action_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = query_action_test(scope, &args);
    cb::finish(scope, rv, result);
}

pub(super) fn query_action_test<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let action = args.get(0);
    if action.is_null_or_undefined() {
        return Ok(boolean(scope, false));
    }
    let hidden = js_text(scope, "hidden");
    if action.strict_equals(hidden.into()) {
        return Ok(boolean(scope, false));
    }
    let string = string_call(scope, action)?;
    let action = lower_case(scope, string)?;
    let wanted = cb::get(scope, args.data(), "wanted")?;
    Ok(boolean(scope, action.strict_equals(wanted)))
}

pub(super) fn query_within<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
    distance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let data = data_object(scope, "distance", distance)?;
    let predicate = build_filter(
        scope,
        query_within_predicate,
        3,
        data,
        "could not create distance filter",
    )?;
    push_filter(scope, query, "snapFilters", predicate)
}

pub(super) fn query_within_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let distance = cb::get(scope, args.get(0), "distance")?;
        let limit = cb::get(scope, args.data(), "distance")?;
        let within = cb::le(scope, distance, limit)?;
        Ok(boolean(scope, within))
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn query_within_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
    origin: v8::Local<'s, v8::Value>,
    distance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let radius = math_radius(scope, distance)?;
    let data = cb::object(scope, &[("origin", origin), ("radius", radius)])?;
    let predicate = build_filter(
        scope,
        query_within_of_predicate,
        4,
        data,
        "could not create local distance filter",
    )?;
    push_filter(scope, query, "snapFilters", predicate)
}

pub(super) fn query_within_of_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let tile = cb::get(scope, args.get(0), "tile")?;
        let data = args.data();
        let origin = cb::get(scope, data, "origin")?;
        let radius = cb::get(scope, data, "radius")?;
        let distance = planar_distance(scope, tile, origin)?;
        let within = cb::le(scope, distance, radius)?;
        Ok(boolean(scope, within))
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn math_radius<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    distance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = global(scope);
    let math_for_max = cb::get(scope, global.into(), "Math")?;
    let max = cb::get(scope, math_for_max, "max")?;
    let math_for_floor = cb::get(scope, global.into(), "Math")?;
    let floor = cb::get(scope, math_for_floor, "floor")?;
    let floor_value = cb::call(scope, floor, math_for_floor, &[distance], "Math.floor")?;
    let zero = cb::num(scope, 0.0);
    cb::call(scope, max, math_for_max, &[zero, floor_value], "Math.max")
}

pub(super) fn planar_distance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile: v8::Local<'s, v8::Value>,
    origin: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if !cb::truthy(scope, tile) || !cb::truthy(scope, origin) {
        return Ok(cb::num(scope, f64::INFINITY));
    }
    let global = global(scope);
    let distance = cb::get(scope, global.into(), "__rs2b0t_distance")?;
    let planar = boolean(scope, true);
    cb::call(
        scope,
        distance,
        global.into(),
        &[tile, origin, planar],
        "__rs2b0t_distance",
    )
}

pub(super) fn query_inside<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
    area: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let data = data_object(scope, "area", area)?;
    let predicate = build_filter(
        scope,
        query_inside_predicate,
        5,
        data,
        "could not create area filter",
    )?;
    push_filter(scope, query, "snapFilters", predicate)
}

pub(super) fn query_inside_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let view = args.get(0);
        let tile = cb::get(scope, view, "tile")?;
        let area = cb::get(scope, args.data(), "area")?;
        let x = cb::get(scope, tile, "x")?;
        let min_x = cb::get(scope, area, "minX")?;
        if !cb::ge(scope, x, min_x)? {
            return Ok(boolean(scope, false));
        }
        let x = cb::get(scope, tile, "x")?;
        let max_x = cb::get(scope, area, "maxX")?;
        if !cb::le(scope, x, max_x)? {
            return Ok(boolean(scope, false));
        }
        let z = cb::get(scope, tile, "z")?;
        let min_z = cb::get(scope, area, "minZ")?;
        if !cb::ge(scope, z, min_z)? {
            return Ok(boolean(scope, false));
        }
        let z = cb::get(scope, tile, "z")?;
        let max_z = cb::get(scope, area, "maxZ")?;
        let inside = cb::le(scope, z, max_z)?;
        Ok(boolean(scope, inside))
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn push_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
    key: &str,
    predicate: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let filters = cb::get(scope, query, key)?;
    cb::call_method(scope, filters, "push", &[predicate], "filter array.push")?;
    Ok(query)
}

pub(super) fn filter_array_passes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
    key: &str,
    view: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    let first = cb::get(scope, query, key)?;
    let length = cb::get(scope, first, "length")?;
    let zero = cb::num(scope, 0.0);
    if !cb::gt(scope, length, zero)? {
        return Ok(true);
    }
    let filters = cb::get(scope, query, key)?;
    let every = cb::get(scope, filters, "every")?;
    let data = data_object(scope, "view", view)?;
    let predicate = build_callback(
        scope,
        invoke_filter,
        data,
        "could not create filter callback",
    )?;
    let label = if key == "snapFilters" {
        "this.snapFilters.every"
    } else {
        "this.entityFilters.every"
    };
    let result = cb::call(scope, every, filters, &[predicate], label)?;
    Ok(cb::truthy(scope, result))
}

pub(super) fn invoke_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let view = cb::get(scope, args.data(), "view")?;
        let receiver = undefined(scope);
        cb::call(scope, args.get(0), receiver, &[view], "f")
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn query_for_each_match<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
    seen: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if let Some(collection) = private_data(scope, query, QUERY_CATEGORY)? {
        return native_query_for_each_match(scope, query, collection, seen);
    }
    let snapshots = cb::call_method(scope, query, "supplySnaps", &[], "this.supplySnaps")?;
    let snapshots = ForOf::open(scope, snapshots, "this.supplySnaps()")?;
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = match_entity_iteration(scope, &snapshots, query, seen);
        match cb::iteration(scope, flow)? {
            Flow::Continue(_) => {}
            Flow::Break(_) => break,
        }
    }
    Ok(undefined(scope))
}

pub(super) fn match_entity_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshots: &ForOf<'s>,
    query: v8::Local<'s, v8::Value>,
    seen: v8::Local<'s, v8::Value>,
) -> JsResult<'s, Flow<'s>> {
    let Some(raw) = snapshots.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let body = (|| -> JsResult<'s, Flow<'s>> {
        let view = entity_snap_view(scope, raw)?;
        if view.is_null() {
            return Ok(Flow::Continue(None));
        }
        if !filter_array_passes(scope, query, "snapFilters", view)? {
            return Ok(Flow::Continue(None));
        }
        let entity = cb::call_method(scope, query, "wrap", &[raw], "this.wrap")?;
        if !filter_array_passes(scope, query, "entityFilters", entity)? {
            return Ok(Flow::Continue(None));
        }
        let receiver = undefined(scope);
        let result = cb::call(scope, seen, receiver, &[entity], "seen")?;
        if cb::truthy(scope, result) {
            snapshots.close(scope)?;
            Ok(Flow::Break(None))
        } else {
            Ok(Flow::Continue(None))
        }
    })();
    snapshots.body(scope, body)
}

pub(super) fn query_results<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let output: v8::Local<v8::Value> = v8::Array::new(scope, 0).into();
    let data = data_object(scope, "output", output)?;
    let callback = build_callback(
        scope,
        collect_result,
        data,
        "could not create query collector",
    )?;
    cb::call_method(
        scope,
        query,
        "forEachMatch",
        &[callback],
        "this.forEachMatch",
    )?;
    Ok(output)
}

pub(super) fn collect_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let output = cb::get(scope, args.data(), "output")?;
        cb::call_method(scope, output, "push", &[args.get(0)], "out.push")?;
        Ok(boolean(scope, false))
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn query_nearest<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let empty = null(scope);
    let data = data_object(scope, "best", empty)?;
    let native = private_data(scope, query, QUERY_CATEGORY)?.is_some();
    let native = boolean(scope, native);
    set_data(scope, data, "native", native)?;
    let callback = build_callback(
        scope,
        rank_nearest,
        data,
        "could not create nearest callback",
    )?;
    cb::call_method(
        scope,
        query,
        "forEachMatch",
        &[callback],
        "this.forEachMatch",
    )?;
    cb::get(scope, data, "best")
}

pub(super) fn rank_nearest<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let data = args.data();
        let entity = args.get(0);
        let native = cb::get(scope, data, "native")?.is_true();
        if native && !native_rankable(scope, entity)? {
            return Ok(boolean(scope, false));
        }
        let best = cb::get(scope, data, "best")?;
        if !cb::truthy(scope, best) {
            set_data(scope, data, "best", entity)?;
        } else {
            let distance = ranking_distance(scope, entity, native, "e.distance")?;
            let best_distance = ranking_distance(scope, best, native, "best.distance")?;
            if cb::lt(scope, distance, best_distance)? {
                set_data(scope, data, "best", entity)?;
            }
        }
        Ok(boolean(scope, false))
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn query_first<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let empty = null(scope);
    let data = data_object(scope, "hit", empty)?;
    let callback = build_callback(
        scope,
        capture_first,
        data,
        "could not create first callback",
    )?;
    cb::call_method(
        scope,
        query,
        "forEachMatch",
        &[callback],
        "this.forEachMatch",
    )?;
    cb::get(scope, data, "hit")
}

pub(super) fn capture_first<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let data = args.data();
        set_data(scope, data, "hit", args.get(0))?;
        Ok(boolean(scope, true))
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn query_exists<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let first = cb::call_method(scope, query, "first", &[], "this.first")?;
    Ok(boolean(scope, !first.is_null()))
}

pub(super) fn query_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let zero = cb::num(scope, 0.0);
    let data = data_object(scope, "count", zero)?;
    let callback = build_callback(scope, count_result, data, "could not create count callback")?;
    cb::call_method(
        scope,
        query,
        "forEachMatch",
        &[callback],
        "this.forEachMatch",
    )?;
    cb::get(scope, data, "count")
}

pub(super) fn count_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let data = args.data();
        let count = cb::get(scope, data, "count")?;
        let count = cb::number(scope, count)? + 1.0;
        let count = cb::num(scope, count);
        set_data(scope, data, "count", count)?;
        Ok(boolean(scope, false))
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn query_nearest_prefer_local<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
    prefer_radius: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let radius = math_radius(scope, prefer_radius)?;
    let native = private_data(scope, query, QUERY_CATEGORY)?.is_some();
    let all = cb::call_method(scope, query, "results", &[], "this.results")?;
    let length = cb::get(scope, all, "length")?;
    let zero = cb::num(scope, 0.0);
    if length.strict_equals(zero) {
        return Ok(null(scope));
    }

    let mut pool = all;
    let zero = cb::num(scope, 0.0);
    if cb::gt(scope, radius, zero)? {
        let filter = cb::get(scope, all, "filter")?;
        let data = data_object(scope, "radius", radius)?;
        let native = boolean(scope, native);
        set_data(scope, data, "native", native)?;
        let predicate = build_callback(
            scope,
            local_distance_predicate,
            data,
            "could not create local result filter",
        )?;
        let local = cb::call(scope, filter, all, &[predicate], "all.filter")?;
        let local_length = cb::get(scope, local, "length")?;
        let zero = cb::num(scope, 0.0);
        if cb::gt(scope, local_length, zero)? {
            pool = local;
        }
    }
    rank_result_pool(scope, pool, native)
}

pub(super) fn local_distance_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let entity = args.get(0);
        let native = cb::get(scope, args.data(), "native")?.is_true();
        if native && !native_rankable(scope, entity)? {
            return Ok(boolean(scope, false));
        }
        let distance = ranking_distance(scope, entity, native, "e.distance")?;
        let radius = cb::get(scope, args.data(), "radius")?;
        let within = cb::le(scope, distance, radius)?;
        Ok(boolean(scope, within))
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn rank_result_pool<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pool: v8::Local<'s, v8::Value>,
    native: bool,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let pool = ForOf::open(scope, pool, "pool")?;
    let mut best = null(scope);
    loop {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = rank_pool_iteration(scope, &pool, best, native);
        match cb::iteration(scope, flow)? {
            Flow::Continue(Some(next)) => best = next,
            Flow::Continue(None) => {}
            Flow::Break(Some(next)) => {
                best = next;
                break;
            }
            Flow::Break(None) => break,
        }
    }
    Ok(best)
}

pub(super) fn rank_pool_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pool: &ForOf<'s>,
    best: v8::Local<'s, v8::Value>,
    native: bool,
) -> JsResult<'s, Flow<'s>> {
    let Some(entity) = pool.step(scope)? else {
        return Ok(Flow::Break(Some(best)));
    };
    let body = (|| -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
        if native && !native_rankable(scope, entity)? {
            return Ok(None);
        }
        if !cb::truthy(scope, best) {
            return Ok(Some(entity));
        }
        let distance = ranking_distance(scope, entity, native, "e.distance")?;
        let best_distance = ranking_distance(scope, best, native, "best.distance")?;
        if cb::lt(scope, distance, best_distance)? {
            Ok(Some(entity))
        } else {
            Ok(None)
        }
    })();
    match pool.body(scope, body)? {
        Some(next) => Ok(Flow::Continue(Some(next))),
        None => Ok(Flow::Continue(Some(best))),
    }
}
