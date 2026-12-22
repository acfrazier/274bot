//! Native fact-backed entity collections, ranking and filters.

use super::query::*;
use super::values::*;
use super::views::*;
use crate::js_engine::{Arr, RootObj};
use crate::materialize::callback_v8::{self as cb, CallArgs, JsResult, Poll, Scope, Val};
use crate::materialize::entity_pages::{self, EntityPages};
use crate::scene::scene_query::{EntityCategory, EntityFacts};

pub(super) fn category<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, EntityCategory> {
    match value
        .as_small_integer()
        .and_then(|category| i32::try_from(category).ok())
    {
        Some(0) => Ok(EntityCategory::Npcs),
        Some(1) => Ok(EntityCategory::Players),
        Some(2) => Ok(EntityCategory::Locs),
        Some(3) => Ok(EntityCategory::Ground),
        _ => Err(cb::type_error(scope, "invalid entity collection")),
    }
}

pub(super) fn production_query<'js>(
    scope: &Scope<'js>,
    collection: &Val<'js>,
    query_constructor: &Val<'js>,
    wrapper_constructor: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    category(scope, collection)?;
    let supplier = build_callback(scope, supply_native_rows, collection)?;
    let data = data_object(scope, "constructor", wrapper_constructor.clone())?;
    let wrapper = build_callback(scope, wrap_entity_row, &data)?;
    let query = cb::construct(
        scope,
        query_constructor,
        &[supplier, wrapper],
        "EntityQuery",
    )?;
    set_private_data(scope, &query, QUERY_CATEGORY, collection.clone())?;
    Ok(query)
}

fn supply_native_rows<'js>(
    scope: &Scope<'js>,
    _args: &CallArgs<'js>,
    collection: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    native_rows(scope, collection, None)
}

fn native_rows<'js>(
    scope: &Scope<'js>,
    collection: &Val<'js>,
    constructor: Option<&Val<'js>>,
) -> JsResult<'js, Val<'js>> {
    let category = category(scope, collection)?;
    let state = entity_pages::state(scope)
        .ok_or_else(|| cb::type_error(scope, "native entity pages unavailable"))?;
    let pages = state.borrow();
    let output = scope.new_array()?;
    let walk = NativeWalk {
        poll: Poll::default(),
        pages: &pages,
        category,
    };
    for (index, original) in pages.rows(category).iter().enumerate() {
        native_row_step(scope, &walk, index, original, constructor, &output)?;
    }
    Ok(output.into_val())
}

/// The row object a page root keeps alive.
fn page_row<'js>(scope: &Scope<'js>, original: &RootObj) -> JsResult<'js, Val<'js>> {
    original
        .open(scope)
        .map(|row| row.into_val())
        .ok_or_else(|| cb::type_error(scope, "native entity row is unavailable"))
}

fn native_row_step<'js>(
    scope: &Scope<'js>,
    walk: &NativeWalk<'_>,
    index: usize,
    original: &RootObj,
    constructor: Option<&Val<'js>>,
    output: &Arr<'js>,
) -> JsResult<'js, ()> {
    walk.poll.check(scope)?;
    let Some(facts) = walk.pages.generation.facts(walk.category, index) else {
        return Ok(());
    };
    let row = page_row(scope, original)?;
    let value = if let Some(constructor) = constructor {
        let wrapper = cb::construct(scope, constructor, &[row], "entity constructor")?;
        set_native_rank_distance(scope, &wrapper, facts, walk.pages.generation.here)?;
        wrapper
    } else {
        row
    };
    output.set(scope, index, value)
}

/// The pages, category and poll budget one native collection walk shares across its rows.
pub(super) struct NativeWalk<'a> {
    poll: Poll,
    pages: &'a EntityPages,
    category: EntityCategory,
}

/// One native row of a match walk: `true` once the caller's `seen` asks to stop.
fn native_match_step<'js>(
    scope: &Scope<'js>,
    walk: &NativeWalk<'_>,
    search: &NativeQuery<'_, 'js>,
    index: usize,
    original: &RootObj,
) -> JsResult<'js, bool> {
    walk.poll.check(scope)?;
    let Some(facts) = walk.pages.generation.facts(walk.category, index) else {
        return Ok(false);
    };
    let raw = page_row(scope, original)?;
    native_match_row(scope, search, index, raw, facts, walk.pages.generation.here)
}

fn native_match_row<'js>(
    scope: &Scope<'js>,
    search: &NativeQuery<'_, 'js>,
    index: usize,
    raw: Val<'js>,
    facts: EntityFacts<'_>,
    here: Option<crate::scene::observed::Tile>,
) -> JsResult<'js, bool> {
    if !native_filter_array_passes(scope, search.query, &raw, search.collection, index)? {
        return Ok(false);
    }
    let entity = cb::call_method(scope, search.query, "wrap", &[raw], "this.wrap")?;
    set_native_rank_distance(scope, &entity, facts, here)?;
    if !filter_array_passes(scope, search.query, "entityFilters", &entity)? {
        return Ok(false);
    }
    seen_stops(scope, search.seen, entity)
}

/// Hand one match to the caller's `seen` callback; a truthy answer stops the walk.
fn seen_stops<'js>(scope: &Scope<'js>, seen: &Val<'js>, entity: Val<'js>) -> JsResult<'js, bool> {
    let result = cb::call(scope, seen, scope.undefined(), &[entity], "seen")?;
    Ok(cb::truthy(&result))
}

/// The query, collection and caller callback one native match walk serves.
struct NativeQuery<'a, 'js> {
    query: &'a Val<'js>,
    collection: &'a Val<'js>,
    seen: &'a Val<'js>,
}

fn wrap_entity_row<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let constructor = cb::get(scope, data, "constructor")?;
    cb::construct(
        scope,
        &constructor,
        &[args.get(scope, 0)],
        "entity constructor",
    )
}

pub(super) fn entities_all<'js>(
    scope: &Scope<'js>,
    collection: &Val<'js>,
    constructor: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    native_rows(scope, collection, Some(constructor))
}

pub(super) fn ranking_distance<'js>(
    scope: &Scope<'js>,
    entity: &Val<'js>,
    native: bool,
    label: &str,
) -> JsResult<'js, Val<'js>> {
    if native {
        if let Some(distance) = private_data(scope, entity, RANK_DISTANCE)? {
            return Ok(distance);
        }
        return Ok(cb::num(scope, f64::INFINITY));
    }
    cb::call_method(scope, entity, "distance", &[], label)
}

fn set_native_rank_distance<'js>(
    scope: &Scope<'js>,
    entity: &Val<'js>,
    facts: EntityFacts<'_>,
    origin: Option<crate::scene::observed::Tile>,
) -> JsResult<'js, ()> {
    let distance = match facts.native_distance(origin) {
        Some(distance) => cb::num(scope, f64::from(distance)),
        None => cb::num(scope, f64::INFINITY),
    };
    set_private_data(scope, entity, RANK_DISTANCE, distance)
}

pub(super) fn native_rankable<'js>(scope: &Scope<'js>, entity: &Val<'js>) -> JsResult<'js, bool> {
    let Some(distance) = private_data(scope, entity, RANK_DISTANCE)? else {
        return Ok(false);
    };
    if !distance.is_number() {
        return Ok(false);
    }
    Ok(cb::number(scope, &distance)?.is_finite())
}

pub(super) fn npcs_nearest<'js>(
    scope: &Scope<'js>,
    npcs: &Val<'js>,
    count: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let all = cb::call_method(scope, npcs, "all", &[], "Npcs.all")?;
    let filter = cb::get(scope, &all, "filter")?;
    let rankable = scope
        .new_fn(|scope, args| {
            let rankable = native_rankable(scope, &args.get(scope, 0))?;
            Ok(scope.bool(rankable))
        })?
        .into_val();
    let all = cb::call(scope, &filter, all, &[rankable], "entities.filter")?;
    let sort = cb::get(scope, &all, "sort")?;
    let comparator = scope
        .new_fn(|scope, args| {
            let left = ranking_distance(scope, &args.get(scope, 0), true, "a.distance")?;
            let right = ranking_distance(scope, &args.get(scope, 1), true, "b.distance")?;
            cb::sub(scope, left, right)
        })?
        .into_val();
    let sorted = cb::call(scope, &sort, all, &[comparator], "entities.sort")?;
    let slice = cb::get(scope, &sorted, "slice")?;
    let zero = cb::num(scope, 0.0);
    cb::call(
        scope,
        &slice,
        sorted,
        &[zero, count.clone()],
        "entities.slice",
    )
}

fn native_filter_array_passes<'js>(
    scope: &Scope<'js>,
    query: &Val<'js>,
    original: &Val<'js>,
    collection: &Val<'js>,
    index: usize,
) -> JsResult<'js, bool> {
    let first = cb::get(scope, query, "snapFilters")?;
    let length = cb::get(scope, &first, "length")?;
    let zero = cb::num(scope, 0.0);
    if !cb::gt(scope, length, zero)? {
        return Ok(true);
    }
    let filters = cb::get(scope, query, "snapFilters")?;
    let every = cb::get(scope, &filters, "every")?;
    let index = cb::num(scope, index as f64);
    let data = cb::object(
        scope,
        &[
            ("original", original.clone()),
            ("collection", collection.clone()),
            ("index", index),
        ],
    )?;
    let predicate = build_callback(scope, invoke_native_filter, &data)?;
    let result = cb::call(
        scope,
        &every,
        filters,
        &[predicate],
        "this.snapFilters.every",
    )?;
    Ok(cb::truthy(&result))
}

fn invoke_native_filter<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let predicate = args.get(scope, 0);
    if let Some(filter) = private_data(scope, &predicate, FILTER_DATA)? {
        return native_filter_row(scope, data, &filter);
    }
    let mut view = cb::get(scope, data, "view")?;
    if view.is_undefined() {
        let original = cb::get(scope, data, "original")?;
        view = entity_snap_view(scope, &original)?;
        set_data(scope, data, "view", view.clone())?;
    }
    cb::call(scope, &predicate, scope.undefined(), &[view], "f")
}

fn native_filter_row<'js>(
    scope: &Scope<'js>,
    data: &Val<'js>,
    filter: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let collection = cb::get(scope, data, "collection")?;
    let category = category(scope, &collection)?;
    let index = cb::get(scope, data, "index")?
        .as_f64()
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

fn native_filter_matches<'js>(
    scope: &Scope<'js>,
    filter: &Val<'js>,
    facts: EntityFacts<'_>,
    origin: Option<crate::scene::observed::Tile>,
) -> JsResult<'js, Val<'js>> {
    let kind = cb::get(scope, filter, "kind")?;
    match kind
        .as_small_integer()
        .and_then(|kind| i32::try_from(kind).ok())
    {
        Some(1) => native_name_matches(scope, filter, facts),
        Some(2) => native_action_matches(scope, filter, facts),
        Some(3) => native_distance_matches(scope, filter, facts, origin),
        Some(4) => native_planar_matches(scope, filter, facts),
        Some(5) => native_area_matches(scope, filter, facts),
        _ => Err(cb::type_error(scope, "invalid native entity filter")),
    }
}

/// `Some(verdict)` when every wanted name is an ASCII string, so the answer needs no JS.
fn ascii_name_verdict<'js>(scope: &Scope<'js>, wanted: &Arr<'js>, name: &str) -> Option<bool> {
    let trimmed = name.trim();
    for i in 0..wanted.len() {
        let item = wanted.get(scope, i).ok()?;
        let candidate = item
            .as_rust_string()
            .filter(|candidate| candidate.is_ascii())?;
        if trimmed.eq_ignore_ascii_case(&candidate) {
            return Some(true);
        }
    }
    Some(false)
}

fn native_name_matches<'js>(
    scope: &Scope<'js>,
    filter: &Val<'js>,
    facts: EntityFacts<'_>,
) -> JsResult<'js, Val<'js>> {
    let Some(name) = facts.name() else {
        return Ok(scope.bool(false));
    };
    let wanted = cb::get(scope, filter, "wanted")?;
    if name.is_ascii() {
        if let Some(verdict) = wanted
            .as_arr()
            .and_then(|wanted| ascii_name_verdict(scope, &wanted, name))
        {
            return Ok(scope.bool(verdict));
        }
    }
    let name = cb::string(scope, name);
    let name = string_call(scope, name)?;
    let name = cb::call_method(scope, &name, "trim", &[], "name.trim")?;
    let name = lower_case(scope, &name)?;
    cb::call_method(scope, &wanted, "includes", &[name], "wanted.includes")
}

fn native_action_matches<'js>(
    scope: &Scope<'js>,
    filter: &Val<'js>,
    facts: EntityFacts<'_>,
) -> JsResult<'js, Val<'js>> {
    let wanted = cb::get(scope, filter, "wanted")?;
    if let Some(wanted_rust) = wanted.as_rust_string() {
        if wanted_rust.is_ascii() && facts.actions().iter().all(|action| action.is_ascii()) {
            let matched = facts
                .actions()
                .iter()
                .any(|action| &**action != "hidden" && action.eq_ignore_ascii_case(&wanted_rust));
            return Ok(scope.bool(matched));
        }
    }
    for action in facts.actions() {
        if &**action == "hidden" {
            continue;
        }
        let action = cb::string(scope, action);
        let action = string_call(scope, action)?;
        let action = lower_case(scope, &action)?;
        if action.strict_equals(&wanted) {
            return Ok(scope.bool(true));
        }
    }
    Ok(scope.bool(false))
}

fn native_distance_matches<'js>(
    scope: &Scope<'js>,
    filter: &Val<'js>,
    facts: EntityFacts<'_>,
    origin: Option<crate::scene::observed::Tile>,
) -> JsResult<'js, Val<'js>> {
    let limit = cb::get(scope, filter, "distance")?;
    let dist_f = match facts.native_distance(origin) {
        Some(distance) => f64::from(distance),
        None => f64::INFINITY,
    };
    if let Some(limit_num) = limit.as_f64() {
        return Ok(scope.bool(dist_f <= limit_num));
    }
    let distance = cb::num(scope, dist_f);
    let within = cb::le(scope, distance, limit)?;
    Ok(scope.bool(within))
}

fn native_planar_matches<'js>(
    scope: &Scope<'js>,
    filter: &Val<'js>,
    facts: EntityFacts<'_>,
) -> JsResult<'js, Val<'js>> {
    let origin = cb::get(scope, filter, "origin")?;
    let radius = cb::get(scope, filter, "radius")?;
    let distance = match facts.native_tile() {
        Some(tile) if cb::truthy(&origin) => {
            crate::materialize::distance::planar_from_posted(scope, tile, &origin)?
        }
        _ => cb::num(scope, f64::INFINITY),
    };
    if let (Some(d_num), Some(r_num)) = (distance.as_f64(), radius.as_f64()) {
        return Ok(scope.bool(d_num <= r_num));
    }
    let within = cb::le(scope, distance, radius)?;
    Ok(scope.bool(within))
}

/// `coordinate >= bound` / `<= bound`, with a native compare when `bound` is a number.
fn bound_holds<'js>(
    scope: &Scope<'js>,
    coordinate: f64,
    bound: Val<'js>,
    native: fn(f64, f64) -> bool,
    js: fn(&Scope<'js>, Val<'js>, Val<'js>) -> JsResult<'js, bool>,
) -> JsResult<'js, bool> {
    match bound.as_f64() {
        Some(number) => Ok(native(coordinate, number)),
        None => js(scope, cb::num(scope, coordinate), bound),
    }
}

fn native_area_matches<'js>(
    scope: &Scope<'js>,
    filter: &Val<'js>,
    facts: EntityFacts<'_>,
) -> JsResult<'js, Val<'js>> {
    let Some(tile) = facts.native_tile() else {
        return Ok(scope.bool(false));
    };
    let area = cb::get(scope, filter, "area")?;
    let (x, z) = (f64::from(tile.x), f64::from(tile.z));
    let ge: fn(f64, f64) -> bool = |a, b| a >= b;
    let le: fn(f64, f64) -> bool = |a, b| a <= b;
    let min_x = cb::get(scope, &area, "minX")?;
    if !bound_holds(scope, x, min_x, ge, cb::ge)? {
        return Ok(scope.bool(false));
    }
    let max_x = cb::get(scope, &area, "maxX")?;
    if !bound_holds(scope, x, max_x, le, cb::le)? {
        return Ok(scope.bool(false));
    }
    let min_z = cb::get(scope, &area, "minZ")?;
    if !bound_holds(scope, z, min_z, ge, cb::ge)? {
        return Ok(scope.bool(false));
    }
    let max_z = cb::get(scope, &area, "maxZ")?;
    let inside = bound_holds(scope, z, max_z, le, cb::le)?;
    Ok(scope.bool(inside))
}

pub(super) fn native_query_for_each_match<'js>(
    scope: &Scope<'js>,
    query: &Val<'js>,
    collection: &Val<'js>,
    seen: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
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
        if native_match_step(scope, &walk, &search, index, original)? {
            break;
        }
    }
    Ok(scope.undefined())
}
