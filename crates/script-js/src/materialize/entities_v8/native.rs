//! Native fact-backed entity collections, ranking and filters.

use super::query::*;
use super::values::*;
use super::views::*;
use crate::materialize::callback_v8::{self as cb, Flow, JsResult, Poll};
use crate::materialize::entity_pages::{self, EntityPages};
use crate::scene::scene_query::{EntityCategory, EntityFacts};

pub(super) fn category<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, EntityCategory> {
    if value.is_int32() {
        match value.int32_value(scope) {
            Some(0) => return Ok(EntityCategory::Npcs),
            Some(1) => return Ok(EntityCategory::Players),
            Some(2) => return Ok(EntityCategory::Locs),
            Some(3) => return Ok(EntityCategory::Ground),
            _ => {}
        }
    }
    Err(cb::type_error(scope, "invalid entity collection"))
}

pub(super) fn production_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    collection: v8::Local<'s, v8::Value>,
    query_constructor: v8::Local<'s, v8::Value>,
    wrapper_constructor: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    category(scope, collection)?;
    let supplier = build_callback(
        scope,
        supply_native_rows,
        collection,
        "could not create native entity supplier",
    )?;
    let data = data_object(scope, "constructor", wrapper_constructor)?;
    let wrapper = v8::Function::builder(wrap_entity_row)
        .data(data)
        .length(1)
        .build(scope)
        .ok_or_else(|| cb::type_error(scope, "could not create native entity wrapper"))?;
    let query = cb::construct(
        scope,
        query_constructor,
        &[supplier, wrapper.into()],
        "EntityQuery",
    )?;
    set_private_data(scope, query, QUERY_CATEGORY, collection)?;
    Ok(query)
}

pub(super) fn supply_native_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = native_rows(scope, args.data(), None);
    cb::finish(scope, rv, result);
}

pub(super) fn native_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    collection: v8::Local<'s, v8::Value>,
    constructor: Option<v8::Local<'s, v8::Value>>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let category = category(scope, collection)?;
    let state = entity_pages::state(scope)
        .ok_or_else(|| cb::type_error(scope, "native entity pages unavailable"))?;
    let pages = state.borrow();
    let output = v8::Array::new(scope, 0);
    let walk = NativeWalk {
        poll: Poll::default(),
        pages: &pages,
        category,
    };
    for (index, original) in pages.rows(category).iter().enumerate() {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = native_row_step(scope, &walk, index, original, constructor, output);
        cb::iteration(scope, flow)?;
    }
    Ok(output.into())
}

pub(super) fn native_row_step<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    walk: &NativeWalk<'_>,
    index: usize,
    original: &v8::Global<v8::Object>,
    constructor: Option<v8::Local<'s, v8::Value>>,
    output: v8::Local<'s, v8::Array>,
) -> JsResult<'s, Flow<'s>> {
    walk.poll.check(scope)?;
    let Some(facts) = walk.pages.generation.facts(walk.category, index) else {
        return Ok(Flow::Continue(None));
    };
    let row = v8::Local::new(scope, original);
    let value = if let Some(constructor) = constructor {
        let wrapper = cb::construct(scope, constructor, &[row.into()], "entity constructor")?;
        set_native_rank_distance(scope, wrapper, facts, walk.pages.generation.here)?;
        wrapper
    } else {
        row.into()
    };
    cb::catching(scope, |s| output.set_index(s, index as u32, value))?;
    Ok(Flow::Continue(None))
}

/// The pages, category and poll budget one native collection walk shares across its rows.
pub(super) struct NativeWalk<'a> {
    poll: Poll,
    pages: &'a EntityPages,
    category: EntityCategory,
}

pub(super) fn native_match_step<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    walk: &NativeWalk<'_>,
    search: &NativeQuery<'s>,
    index: usize,
    original: &v8::Global<v8::Object>,
) -> JsResult<'s, Flow<'s>> {
    walk.poll.check(scope)?;
    let Some(facts) = walk.pages.generation.facts(walk.category, index) else {
        return Ok(Flow::Continue(None));
    };
    let raw: v8::Local<v8::Value> = v8::Local::new(scope, original).into();
    native_match_row(scope, search, index, raw, facts, walk.pages.generation.here)
}

pub(super) fn native_match_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    search: &NativeQuery<'s>,
    index: usize,
    raw: v8::Local<'s, v8::Value>,
    facts: EntityFacts<'_>,
    here: Option<crate::scene::observed::Tile>,
) -> JsResult<'s, Flow<'s>> {
    if !native_filter_array_passes(scope, search.query, raw, search.collection, index)? {
        return Ok(Flow::Continue(None));
    }
    let entity = cb::call_method(scope, search.query, "wrap", &[raw], "this.wrap")?;
    set_native_rank_distance(scope, entity, facts, here)?;
    if !filter_array_passes(scope, search.query, "entityFilters", entity)? {
        return Ok(Flow::Continue(None));
    }
    seen_flow(scope, search.seen, entity)
}

/// Hand one match to the caller's `seen` callback; a truthy answer stops the walk.
pub(super) fn seen_flow<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    seen: v8::Local<'s, v8::Value>,
    entity: v8::Local<'s, v8::Value>,
) -> JsResult<'s, Flow<'s>> {
    let receiver = undefined(scope);
    let result = cb::call(scope, seen, receiver, &[entity], "seen")?;
    if cb::truthy(scope, result) {
        Ok(Flow::Break(None))
    } else {
        Ok(Flow::Continue(None))
    }
}

/// The query, collection and caller callback one native match walk serves.
#[derive(Clone, Copy)]
pub(super) struct NativeQuery<'s> {
    query: v8::Local<'s, v8::Value>,
    collection: v8::Local<'s, v8::Value>,
    seen: v8::Local<'s, v8::Value>,
}

pub(super) fn wrap_entity_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let constructor = cb::get(scope, args.data(), "constructor")?;
        cb::construct(scope, constructor, &[args.get(0)], "entity constructor")
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn entities_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    collection: v8::Local<'s, v8::Value>,
    constructor: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    native_rows(scope, collection, Some(constructor))
}

pub(super) fn ranking_distance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entity: v8::Local<'s, v8::Value>,
    native: bool,
    label: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if native {
        if let Some(distance) = private_data(scope, entity, RANK_DISTANCE)? {
            return Ok(distance);
        }
        return Ok(cb::num(scope, f64::INFINITY));
    }
    cb::call_method(scope, entity, "distance", &[], label)
}

pub(super) fn set_native_rank_distance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entity: v8::Local<'s, v8::Value>,
    facts: EntityFacts<'_>,
    origin: Option<crate::scene::observed::Tile>,
) -> JsResult<'s, ()> {
    let distance = match facts.native_distance(origin) {
        Some(distance) => cb::num(scope, f64::from(distance)),
        None => cb::num(scope, f64::INFINITY),
    };
    set_private_data(scope, entity, RANK_DISTANCE, distance)
}

pub(super) fn native_rankable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entity: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    let Some(distance) = private_data(scope, entity, RANK_DISTANCE)? else {
        return Ok(false);
    };
    if !distance.is_number() {
        return Ok(false);
    }
    Ok(cb::number(scope, distance)?.is_finite())
}

pub(super) fn native_rankable_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let rankable = native_rankable(scope, args.get(0))?;
        Ok(boolean(scope, rankable))
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn distance_compare<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let left = ranking_distance(scope, args.get(0), true, "a.distance")?;
        let right = ranking_distance(scope, args.get(1), true, "b.distance")?;
        cb::sub(scope, left, right)
    })();
    cb::finish(scope, rv, result);
}

pub(super) fn npcs_nearest<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    npcs: v8::Local<'s, v8::Value>,
    count: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let all = cb::call_method(scope, npcs, "all", &[], "Npcs.all")?;
    let filter = cb::get(scope, all, "filter")?;
    let rankable = v8::Function::new(scope, native_rankable_predicate)
        .ok_or_else(|| cb::type_error(scope, "could not create native rankable filter"))?;
    let all = cb::call(scope, filter, all, &[rankable.into()], "entities.filter")?;
    let sort = cb::get(scope, all, "sort")?;
    let comparator = v8::Function::new(scope, distance_compare)
        .ok_or_else(|| cb::type_error(scope, "could not create entity distance comparator"))?;
    let sorted = cb::call(scope, sort, all, &[comparator.into()], "entities.sort")?;
    let slice = cb::get(scope, sorted, "slice")?;
    let zero = cb::num(scope, 0.0);
    cb::call(scope, slice, sorted, &[zero, count], "entities.slice")
}

pub(super) fn native_filter_array_passes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
    original: v8::Local<'s, v8::Value>,
    collection: v8::Local<'s, v8::Value>,
    index: usize,
) -> JsResult<'s, bool> {
    let first = cb::get(scope, query, "snapFilters")?;
    let length = cb::get(scope, first, "length")?;
    let zero = cb::num(scope, 0.0);
    if !cb::gt(scope, length, zero)? {
        return Ok(true);
    }
    let filters = cb::get(scope, query, "snapFilters")?;
    let every = cb::get(scope, filters, "every")?;
    let index = cb::num(scope, index as f64);
    let data = cb::object(
        scope,
        &[
            ("original", original),
            ("collection", collection),
            ("index", index),
        ],
    )?;
    let predicate = build_callback(
        scope,
        invoke_native_filter,
        data,
        "could not create native filter callback",
    )?;
    let result = cb::call(
        scope,
        every,
        filters,
        &[predicate],
        "this.snapFilters.every",
    )?;
    Ok(cb::truthy(scope, result))
}

pub(super) fn invoke_native_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = native_filter_invoke(scope, &args);
    cb::finish(scope, rv, result);
}

pub(super) fn native_filter_invoke<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let predicate = args.get(0);
    let data = args.data();
    if let Some(filter) = private_data(scope, predicate, FILTER_DATA)? {
        return native_filter_row(scope, data, filter);
    }
    let mut view = cb::get(scope, data, "view")?;
    if view.is_undefined() {
        let original = cb::get(scope, data, "original")?;
        view = entity_snap_view(scope, original)?;
        set_data(scope, data, "view", view)?;
    }
    let receiver = undefined(scope);
    cb::call(scope, predicate, receiver, &[view], "f")
}

pub(super) fn native_filter_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
    filter: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let collection = cb::get(scope, data, "collection")?;
    let category = category(scope, collection)?;
    let index = cb::get(scope, data, "index")?;
    let index = index
        .uint32_value(scope)
        .ok_or_else(|| cb::type_error(scope, "invalid native entity index"))?
        as usize;
    let state = entity_pages::state(scope)
        .ok_or_else(|| cb::type_error(scope, "native entity pages unavailable"))?;
    let pages = state.borrow();
    let facts = pages
        .generation
        .facts(category, index)
        .ok_or_else(|| cb::type_error(scope, "native entity facts unavailable"))?;
    native_filter_matches(scope, filter, facts, pages.generation.here)
}

pub(super) fn native_filter_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    filter: v8::Local<'s, v8::Value>,
    facts: EntityFacts<'_>,
    origin: Option<crate::scene::observed::Tile>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let kind = cb::get(scope, filter, "kind")?;
    match kind.int32_value(scope) {
        Some(1) => native_name_matches(scope, filter, facts),
        Some(2) => native_action_matches(scope, filter, facts),
        Some(3) => native_distance_matches(scope, filter, facts, origin),
        Some(4) => native_planar_matches(scope, filter, facts),
        Some(5) => native_area_matches(scope, filter, facts),
        _ => Err(cb::type_error(scope, "invalid native entity filter")),
    }
}

pub(super) fn native_name_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    filter: v8::Local<'s, v8::Value>,
    facts: EntityFacts<'_>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some(name) = facts.name() else {
        return Ok(boolean(scope, false));
    };
    let wanted = cb::get(scope, filter, "wanted")?;
    if name.is_ascii() {
        if let Ok(arr) = v8::Local::<v8::Array>::try_from(wanted) {
            let trimmed = name.trim();
            let len = arr.length();
            let mut all_ascii_strings = true;
            for i in 0..len {
                let Some(item) = arr.get_index(scope, i) else {
                    all_ascii_strings = false;
                    break;
                };
                if let Ok(s) = v8::Local::<v8::String>::try_from(item) {
                    let candidate = s.to_rust_string_lossy(scope);
                    if !candidate.is_ascii() {
                        all_ascii_strings = false;
                        break;
                    }
                    if trimmed.eq_ignore_ascii_case(&candidate) {
                        return Ok(boolean(scope, true));
                    }
                } else {
                    all_ascii_strings = false;
                    break;
                }
            }
            if all_ascii_strings {
                return Ok(boolean(scope, false));
            }
        }
    }
    let name = cb::string(scope, name);
    let name = string_call(scope, name)?;
    let name = cb::call_method(scope, name, "trim", &[], "name.trim")?;
    let name = lower_case(scope, name)?;
    cb::call_method(scope, wanted, "includes", &[name], "wanted.includes")
}

pub(super) fn native_action_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    filter: v8::Local<'s, v8::Value>,
    facts: EntityFacts<'_>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let wanted = cb::get(scope, filter, "wanted")?;
    if let Ok(wanted_str) = v8::Local::<v8::String>::try_from(wanted) {
        let wanted_rust = wanted_str.to_rust_string_lossy(scope);
        if wanted_rust.is_ascii() && facts.actions().iter().all(|action| action.is_ascii()) {
            let matched = facts
                .actions()
                .iter()
                .any(|action| &**action != "hidden" && action.eq_ignore_ascii_case(&wanted_rust));
            return Ok(boolean(scope, matched));
        }
    }
    for action in facts.actions() {
        if &**action == "hidden" {
            continue;
        }
        let action = cb::string(scope, action);
        let action = string_call(scope, action)?;
        let action = lower_case(scope, action)?;
        if action.strict_equals(wanted) {
            return Ok(boolean(scope, true));
        }
    }
    Ok(boolean(scope, false))
}

pub(super) fn native_distance_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    filter: v8::Local<'s, v8::Value>,
    facts: EntityFacts<'_>,
    origin: Option<crate::scene::observed::Tile>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let limit = cb::get(scope, filter, "distance")?;
    let dist_f = match facts.native_distance(origin) {
        Some(distance) => f64::from(distance),
        None => f64::INFINITY,
    };
    if let Ok(limit_num) = v8::Local::<v8::Number>::try_from(limit) {
        return Ok(boolean(scope, dist_f <= limit_num.value()));
    }
    let distance = cb::num(scope, dist_f);
    let within = cb::le(scope, distance, limit)?;
    Ok(boolean(scope, within))
}

pub(super) fn native_planar_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    filter: v8::Local<'s, v8::Value>,
    facts: EntityFacts<'_>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let origin = cb::get(scope, filter, "origin")?;
    let radius = cb::get(scope, filter, "radius")?;
    let distance = match facts.native_tile() {
        Some(tile) if cb::truthy(scope, origin) => {
            crate::materialize::distance::planar_from_posted(scope, tile, origin)?
        }
        _ => cb::num(scope, f64::INFINITY),
    };
    if let (Ok(d_num), Ok(r_num)) = (
        v8::Local::<v8::Number>::try_from(distance),
        v8::Local::<v8::Number>::try_from(radius),
    ) {
        return Ok(boolean(scope, d_num.value() <= r_num.value()));
    }
    let within = cb::le(scope, distance, radius)?;
    Ok(boolean(scope, within))
}

pub(super) fn native_area_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    filter: v8::Local<'s, v8::Value>,
    facts: EntityFacts<'_>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some(tile) = facts.native_tile() else {
        return Ok(boolean(scope, false));
    };
    let area = cb::get(scope, filter, "area")?;
    let x_f = f64::from(tile.x);
    let min_x = cb::get(scope, area, "minX")?;
    let ge_min_x = if let Ok(n) = v8::Local::<v8::Number>::try_from(min_x) {
        x_f >= n.value()
    } else {
        let x = cb::num(scope, x_f);
        cb::ge(scope, x, min_x)?
    };
    if !ge_min_x {
        return Ok(boolean(scope, false));
    }
    let max_x = cb::get(scope, area, "maxX")?;
    let le_max_x = if let Ok(n) = v8::Local::<v8::Number>::try_from(max_x) {
        x_f <= n.value()
    } else {
        let x = cb::num(scope, x_f);
        cb::le(scope, x, max_x)?
    };
    if !le_max_x {
        return Ok(boolean(scope, false));
    }
    let z_f = f64::from(tile.z);
    let min_z = cb::get(scope, area, "minZ")?;
    let ge_min_z = if let Ok(n) = v8::Local::<v8::Number>::try_from(min_z) {
        z_f >= n.value()
    } else {
        let z = cb::num(scope, z_f);
        cb::ge(scope, z, min_z)?
    };
    if !ge_min_z {
        return Ok(boolean(scope, false));
    }
    let max_z = cb::get(scope, area, "maxZ")?;
    let inside = if let Ok(n) = v8::Local::<v8::Number>::try_from(max_z) {
        z_f <= n.value()
    } else {
        let z = cb::num(scope, z_f);
        cb::le(scope, z, max_z)?
    };
    Ok(boolean(scope, inside))
}

pub(super) fn native_query_for_each_match<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
    collection: v8::Local<'s, v8::Value>,
    seen: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let category = category(scope, collection)?;
    let state = entity_pages::state(scope)
        .ok_or_else(|| cb::type_error(scope, "native entity pages unavailable"))?;
    let pages = state.borrow();
    let walk = NativeWalk {
        poll: Poll::default(),
        pages: &pages,
        category,
    };
    let search = NativeQuery {
        query,
        collection,
        seen,
    };
    for (index, original) in pages.rows(category).iter().enumerate() {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = native_match_step(scope, &walk, &search, index, original);
        if let Flow::Break(_) = cb::iteration(scope, flow)? {
            break;
        }
    }
    Ok(undefined(scope))
}
