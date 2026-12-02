//! Native V8 ownership for entity wrappers and `EntityQuery`.
//!
//! The shim keeps the public classes, aliases, proxies and raw `snap` fields.
//! Production collections select from paired native facts and original DTOs.
//! Caller-supplied queries and wrapper getters retain their public-row contract.
//! Actions still use the existing queue and selected-facts helpers.

use super::callback_v8::{self as cb, Flow, ForOf, JsResult, Poll};
use super::entity_pages;
use crate::runtime::v8_runtime::Runtime;
use crate::scene::scene_query::{EntityCategory, EntityFacts};

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    entity_pages::install(runtime)?;
    cb::install(runtime, "__rs2b0t_entities_v8", entities_callback)
}

fn entities_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = dispatch(scope, &args);
    cb::finish(scope, rv, result);
}

fn dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let operation = args.get(0);
    if !operation.is_int32() {
        return Err(cb::type_error(scope, "invalid entity operation"));
    }
    match operation.int32_value(scope) {
        Some(0) => entity_snap_view(scope, args.get(1)),
        Some(1) => present_ops(scope, args.get(1)),
        Some(2) => {
            let index = op_index_value(scope, args.get(1), args.get(2))?;
            Ok(cb::num(scope, index))
        }
        Some(3) => matches_entity_name(scope, args.get(1), args.get(2)),
        Some(4) => talk_op(scope, args.get(1)),
        Some(5) => entities_all(scope, args.get(1), args.get(2)),
        Some(6) => npcs_nearest(scope, args.get(1), args.get(2)),
        Some(7) => query_name(scope, args.get(1), args.get(2)),
        Some(8) => query_action(scope, args.get(1), args.get(2)),
        Some(9) => query_within(scope, args.get(1), args.get(2)),
        Some(10) => query_within_of(scope, args.get(1), args.get(2), args.get(3)),
        Some(11) => query_inside(scope, args.get(1), args.get(2)),
        Some(12) => push_filter(scope, args.get(1), "entityFilters", args.get(2)),
        Some(13) => query_for_each_match(scope, args.get(1), args.get(2)),
        Some(14) => query_results(scope, args.get(1)),
        Some(15) => query_nearest(scope, args.get(1)),
        Some(16) => query_first(scope, args.get(1)),
        Some(17) => query_exists(scope, args.get(1)),
        Some(18) => query_count(scope, args.get(1)),
        Some(19) => query_nearest_prefer_local(scope, args.get(1), args.get(2)),
        Some(20) => entity_name(scope, args.get(1)),
        Some(21) => entity_snap_field(scope, args.get(1), "id"),
        Some(22) => entity_snap_field(scope, args.get(1), "index"),
        Some(23) => entity_boolean_field(scope, args.get(1), "in_combat"),
        Some(24) => entity_snap_field(scope, args.get(1), "health"),
        Some(25) => npc_level(scope, args.get(1)),
        Some(26) => npc_size(scope, args.get(1)),
        Some(27) => npc_network_origin(scope, args.get(1), args.get(2)),
        Some(28) => npc_network_tile(scope, args.get(1), args.get(2)),
        Some(29) => entity_targets_me(scope, args.get(1), EntityCategory::Npcs),
        Some(30) => npc_targets_another_player(scope, args.get(1)),
        Some(31) => entity_tile(scope, args.get(1), args.get(2)),
        Some(32) => entity_distance(scope, args.get(1)),
        Some(33) => entity_actions(scope, args.get(1)),
        Some(34) => npc_valid(scope, args.get(1)),
        Some(35) => npc_interact(scope, args.get(1), args.get(2), args.get(3)),
        Some(36) => entity_name(scope, args.get(1)),
        Some(37) => entity_snap_field(scope, args.get(1), "id"),
        Some(38) => entity_tile(scope, args.get(1), args.get(2)),
        Some(39) => entity_distance(scope, args.get(1)),
        Some(40) => entity_actions(scope, args.get(1)),
        Some(41) => loc_interact(scope, args.get(1), args.get(2), args.get(3)),
        Some(42) => entity_name(scope, args.get(1)),
        Some(43) => entity_snap_field(scope, args.get(1), "index"),
        Some(44) => entity_boolean_field(scope, args.get(1), "in_combat"),
        Some(45) => player_combat_level(scope, args.get(1)),
        Some(46) => entity_targets_me(scope, args.get(1), EntityCategory::Players),
        Some(47) => entity_tile(scope, args.get(1), args.get(2)),
        Some(48) => entity_distance(scope, args.get(1)),
        Some(49) => entity_actions(scope, args.get(1)),
        Some(50) => player_interact(scope, args.get(1), args.get(2), args.get(3)),
        Some(51) => entity_name(scope, args.get(1)),
        Some(52) => entity_snap_field(scope, args.get(1), "id"),
        Some(53) => ground_item_count(scope, args.get(1)),
        Some(54) => entity_tile(scope, args.get(1), args.get(2)),
        Some(55) => entity_distance(scope, args.get(1)),
        Some(56) => entity_actions(scope, args.get(1)),
        Some(57) => ground_item_interact(scope, args.get(1), args.get(2), args.get(3)),
        Some(58) => production_query(scope, args.get(1), args.get(2), args.get(3)),
        Some(59) => input_take_obj(
            scope,
            args.get(1),
            args.get(2),
            args.get(3),
            args.get(4),
            args.get(5),
        ),
        _ => Err(cb::not_impl(scope, "entity binding")),
    }
}

fn boolean<'s>(scope: &mut v8::PinScope<'s, '_>, value: bool) -> v8::Local<'s, v8::Value> {
    v8::Boolean::new(scope, value).into()
}

fn null<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
    v8::null(scope).into()
}

fn undefined<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
    v8::undefined(scope).into()
}

fn global<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    scope.get_current_context().global(scope)
}

fn string_call<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = global(scope);
    let constructor = cb::get(scope, global.into(), "String")?;
    let receiver = undefined(scope);
    cb::call(scope, constructor, receiver, &[value], "String")
}

fn lower_case<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    cb::call_method(scope, value, "toLowerCase", &[], "toLowerCase")
}

fn own_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    key: &str,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    let key = v8::String::new(scope, key).unwrap_or_else(|| v8::String::empty(scope));
    let set = cb::catching(scope, |s| object.create_data_property(s, key.into(), value))?;
    if set {
        Ok(())
    } else {
        Err(cb::type_error(scope, "could not create entity property"))
    }
}

fn data_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    key: &str,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    cb::object(scope, &[(key, value)])
}

fn build_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
    data: v8::Local<'s, v8::Value>,
    message: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some(callback) = v8::Function::builder(callback).data(data).build(scope) else {
        return Err(cb::type_error(scope, message));
    };
    Ok(callback.into())
}

const QUERY_CATEGORY: &str = "rs2b0t.entity-query.category";
const FILTER_DATA: &str = "rs2b0t.entity-query.filter";
const RANK_DISTANCE: &str = "rs2b0t.entity-query.distance";

fn private_key<'s>(scope: &mut v8::PinScope<'s, '_>, name: &str) -> v8::Local<'s, v8::Private> {
    let name = v8::String::new(scope, name).unwrap_or_else(|| v8::String::empty(scope));
    v8::Private::for_api(scope, Some(name))
}

fn private_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    name: &str,
) -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        return Ok(None);
    };
    let key = private_key(scope, name);
    let value = cb::catching(scope, |s| object.get_private(s, key))?;
    Ok((!value.is_undefined()).then_some(value))
}

fn set_private_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    name: &str,
    data: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        return Ok(());
    };
    let key = private_key(scope, name);
    if cb::catching(scope, |s| object.set_private(s, key, data))? {
        Ok(())
    } else {
        Err(cb::type_error(
            scope,
            "could not retain entity query metadata",
        ))
    }
}

fn category<'s>(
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

fn production_query<'s>(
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

fn supply_native_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = native_rows(scope, args.data(), None);
    cb::finish(scope, rv, result);
}

fn native_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    collection: v8::Local<'s, v8::Value>,
    constructor: Option<v8::Local<'s, v8::Value>>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let category = category(scope, collection)?;
    let state = entity_pages::state(scope)
        .ok_or_else(|| cb::type_error(scope, "native entity pages unavailable"))?;
    let pages = state.borrow();
    let output = v8::Array::new(scope, 0);
    let poll = Poll::default();
    for (index, original) in pages.rows(category).iter().enumerate() {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = (|| -> JsResult<'_, Flow<'_>> {
            poll.check(scope)?;
            let Some(facts) = pages.generation.facts(category, index) else {
                return Ok(Flow::Continue(None));
            };
            let row = v8::Local::new(scope, original);
            let value = if let Some(constructor) = constructor {
                let wrapper =
                    cb::construct(scope, constructor, &[row.into()], "entity constructor")?;
                set_native_rank_distance(scope, wrapper, facts, pages.generation.here)?;
                wrapper
            } else {
                row.into()
            };
            cb::catching(scope, |s| output.set_index(s, index as u32, value))?;
            Ok(Flow::Continue(None))
        })();
        cb::iteration(scope, flow)?;
    }
    Ok(output.into())
}

fn build_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
    kind: i32,
    data: v8::Local<'s, v8::Value>,
    message: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let kind = cb::num(scope, f64::from(kind));
    set_data(scope, data, "kind", kind)?;
    let predicate = build_callback(scope, callback, data, message)?;
    set_private_data(scope, predicate, FILTER_DATA, data)?;
    Ok(predicate)
}

fn ranking_distance<'s>(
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

fn set_native_rank_distance<'s>(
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

fn native_rankable<'s>(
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

fn native_rankable_predicate<'s>(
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

fn object_with_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> JsResult<'s, v8::Local<'s, v8::Array>> {
    let mut options = v8::GetPropertyNamesArgsBuilder::new();
    options
        .mode(v8::KeyCollectionMode::OwnOnly)
        .property_filter(v8::PropertyFilter::ALL_PROPERTIES)
        .index_filter(v8::IndexFilter::IncludeIndices)
        .key_conversion(v8::KeyConversionMode::ConvertToString);
    cb::catching(scope, |s| object.get_own_property_names(s, options.build()))
}

fn entity_snap_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if !cb::truthy(scope, row) {
        return Ok(null(scope));
    }
    let source = row
        .to_object(scope)
        .ok_or_else(|| cb::type_error(scope, "Cannot convert undefined or null to object"))?;
    let view = v8::Object::new(scope);
    spread_own_enumerable(scope, source, view)?;

    let x = cb::get(scope, row, "x")?;
    let z = cb::get(scope, row, "z")?;
    let level = cb::get(scope, row, "level")?;
    let level = if level.is_null_or_undefined() {
        cb::num(scope, 0.0)
    } else {
        level
    };
    let tile = cb::object(scope, &[("x", x), ("z", z), ("level", level)])?;
    own_data(scope, view, "tile", tile)?;

    let actions = cb::get(scope, row, "actions")?;
    let ops = if cb::truthy(scope, actions) {
        actions
    } else {
        v8::Array::new(scope, 0).into()
    };
    own_data(scope, view, "ops", ops)?;

    let distance = cb::get(scope, row, "distance")?;
    let distance = if distance.is_number() {
        cb::get(scope, row, "distance")?
    } else {
        cb::num(scope, 0.0)
    };
    own_data(scope, view, "distance", distance)?;
    Ok(view.into())
}

fn spread_own_enumerable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    target: v8::Local<'s, v8::Object>,
) -> JsResult<'s, ()> {
    let keys = object_with_keys(scope, source)?;
    let poll = Poll::default();
    for index in 0..keys.length() {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = spread_property(scope, source, target, keys, index, &poll);
        if let Flow::Break(_) = cb::iteration(scope, flow)? {
            break;
        }
    }
    Ok(())
}

fn spread_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    target: v8::Local<'s, v8::Object>,
    keys: v8::Local<'s, v8::Array>,
    index: u32,
    poll: &Poll,
) -> JsResult<'s, Flow<'s>> {
    poll.check(scope)?;
    let key = cb::get_index(scope, keys.into(), index)?;
    let key_name = v8::Local::<v8::Name>::try_from(key)
        .map_err(|_| cb::type_error(scope, "entity spread key is not a property name"))?;
    let descriptor = cb::catching(scope, |s| source.get_own_property_descriptor(s, key_name))?;
    if descriptor.is_null_or_undefined() {
        return Ok(Flow::Continue(None));
    }
    let enumerable = cb::get(scope, descriptor, "enumerable")?;
    if !cb::truthy(scope, enumerable) {
        return Ok(Flow::Continue(None));
    }
    let value = cb::catching(scope, |s| source.get(s, key))?;
    let created = cb::catching(scope, |s| target.create_data_property(s, key_name, value))?;
    if !created {
        return Err(cb::type_error(scope, "could not copy entity property"));
    }
    Ok(Flow::Continue(None))
}

fn present_ops<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    actions: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let actions = if cb::truthy(scope, actions) {
        actions
    } else {
        v8::Array::new(scope, 0).into()
    };
    let predicate = v8::Function::new(scope, present_ops_predicate)
        .ok_or_else(|| cb::type_error(scope, "could not create action filter"))?;
    cb::call_method(
        scope,
        actions,
        "filter",
        &[predicate.into()],
        "actions.filter",
    )
}

fn present_ops_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let action = args.get(0);
    if !cb::truthy(scope, action) {
        rv.set(action);
    } else {
        let hidden = v8::String::new(scope, "hidden").unwrap_or_else(|| v8::String::empty(scope));
        rv.set(boolean(scope, !action.strict_equals(hidden.into())));
    }
}

fn op_index_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    actions: v8::Local<'s, v8::Value>,
    action: v8::Local<'s, v8::Value>,
) -> JsResult<'s, f64> {
    let string = string_call(scope, action)?;
    let wanted = lower_case(scope, string)?;
    let actions = if cb::truthy(scope, actions) {
        actions
    } else {
        v8::Array::new(scope, 0).into()
    };
    let poll = Poll::default();
    let mut index = 0.0;
    loop {
        poll.check(scope)?;
        let length = cb::get(scope, actions, "length")?;
        let current_index = cb::num(scope, index);
        if !cb::lt(scope, current_index, length)? {
            return Ok(-1.0);
        }
        let object = actions
            .to_object(scope)
            .ok_or_else(|| cb::type_error(scope, "Cannot convert undefined or null to object"))?;
        let action_at_index = cb::num(scope, index);
        let candidate = cb::catching(scope, |s| object.get(s, action_at_index))?;
        if cb::truthy(scope, candidate) {
            let string = string_call(scope, candidate)?;
            let name = lower_case(scope, string)?;
            if name.strict_equals(wanted) {
                return Ok(index + 1.0);
            }
        }
        index += 1.0;
    }
}

fn matches_entity_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    actual: v8::Local<'s, v8::Value>,
    configured: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if actual.is_null_or_undefined() || configured.is_null_or_undefined() {
        return Ok(boolean(scope, false));
    }
    let actual = string_call(scope, actual)?;
    let actual = cb::call_method(scope, actual, "trim", &[], "trim")?;
    let actual = lower_case(scope, actual)?;
    let configured = string_call(scope, configured)?;
    let configured = cb::call_method(scope, configured, "trim", &[], "trim")?;
    let configured = lower_case(scope, configured)?;
    Ok(boolean(scope, actual.strict_equals(configured)))
}

fn talk_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    actions: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let actions = if cb::truthy(scope, actions) {
        actions
    } else {
        v8::Array::new(scope, 0).into()
    };
    let find = cb::get(scope, actions, "find")?;
    let predicate = v8::Function::new(scope, talk_op_predicate)
        .ok_or_else(|| cb::type_error(scope, "could not create talk action predicate"))?;
    let found = cb::call(scope, find, actions, &[predicate.into()], "actions.find")?;
    if found.is_null_or_undefined() {
        Ok(null(scope))
    } else {
        Ok(found)
    }
}

fn talk_op_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let source = v8::String::new(scope, "^talk").unwrap_or_else(|| v8::String::empty(scope));
        let Some(regex) = v8::RegExp::new(scope, source, v8::RegExpCreationFlags::IGNORE_CASE)
        else {
            return Err(cb::type_error(
                scope,
                "could not create talk action regular expression",
            ));
        };
        let test = cb::get(scope, regex.into(), "test")?;
        let text = string_call(scope, args.get(0))?;
        cb::call(scope, test, regex.into(), &[text], "talk action test")
    })();
    cb::finish(scope, rv, result);
}

fn entities_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    collection: v8::Local<'s, v8::Value>,
    constructor: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    native_rows(scope, collection, Some(constructor))
}

fn wrap_entity_row<'s>(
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

fn npcs_nearest<'s>(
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

fn distance_compare<'s>(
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

fn query_name<'s>(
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

fn normalize_query_name<'s>(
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

fn query_name_predicate<'s>(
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

fn query_action<'s>(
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

fn query_action_predicate<'s>(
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

fn query_action_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let action = args.get(0);
        if action.is_null_or_undefined() {
            return Ok(boolean(scope, false));
        }
        let hidden = v8::String::new(scope, "hidden").unwrap_or_else(|| v8::String::empty(scope));
        if action.strict_equals(hidden.into()) {
            return Ok(boolean(scope, false));
        }
        let string = string_call(scope, action)?;
        let action = lower_case(scope, string)?;
        let wanted = cb::get(scope, args.data(), "wanted")?;
        Ok(boolean(scope, action.strict_equals(wanted)))
    })();
    cb::finish(scope, rv, result);
}

fn query_within<'s>(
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

fn query_within_predicate<'s>(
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

fn math_radius<'s>(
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

fn query_within_of<'s>(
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

fn query_within_of_predicate<'s>(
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

fn planar_distance<'s>(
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

fn query_inside<'s>(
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

fn query_inside_predicate<'s>(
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

fn push_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
    key: &str,
    predicate: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let filters = cb::get(scope, query, key)?;
    cb::call_method(scope, filters, "push", &[predicate], "filter array.push")?;
    Ok(query)
}

fn filter_array_passes<'s>(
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

fn invoke_filter<'s>(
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

fn query_for_each_match<'s>(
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

fn native_query_for_each_match<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
    collection: v8::Local<'s, v8::Value>,
    seen: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let category = category(scope, collection)?;
    let state = entity_pages::state(scope)
        .ok_or_else(|| cb::type_error(scope, "native entity pages unavailable"))?;
    let pages = state.borrow();
    let poll = Poll::default();
    for (index, original) in pages.rows(category).iter().enumerate() {
        v8::escapable_handle_scope!(let scope, scope);
        let flow = (|| -> JsResult<'_, Flow<'_>> {
            poll.check(scope)?;
            let Some(facts) = pages.generation.facts(category, index) else {
                return Ok(Flow::Continue(None));
            };
            let raw = v8::Local::new(scope, original).into();
            if !native_filter_array_passes(scope, query, raw, collection, index)? {
                return Ok(Flow::Continue(None));
            }
            let entity = cb::call_method(scope, query, "wrap", &[raw], "this.wrap")?;
            set_native_rank_distance(scope, entity, facts, pages.generation.here)?;
            if !filter_array_passes(scope, query, "entityFilters", entity)? {
                return Ok(Flow::Continue(None));
            }
            let receiver = undefined(scope);
            let result = cb::call(scope, seen, receiver, &[entity], "seen")?;
            if cb::truthy(scope, result) {
                Ok(Flow::Break(None))
            } else {
                Ok(Flow::Continue(None))
            }
        })();
        if let Flow::Break(_) = cb::iteration(scope, flow)? {
            break;
        }
    }
    Ok(undefined(scope))
}

fn native_filter_array_passes<'s>(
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

fn invoke_native_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| -> JsResult<'s, v8::Local<'s, v8::Value>> {
        let predicate = args.get(0);
        let data = args.data();
        if let Some(filter) = private_data(scope, predicate, FILTER_DATA)? {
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
            return native_filter_matches(scope, filter, facts, pages.generation.here);
        }
        // Explicit caller filters retain their normalized public-row argument.
        // Built-in filters never construct or read that echoed view.
        let mut view = cb::get(scope, data, "view")?;
        if view.is_undefined() {
            let original = cb::get(scope, data, "original")?;
            view = entity_snap_view(scope, original)?;
            set_data(scope, data, "view", view)?;
        }
        let receiver = undefined(scope);
        cb::call(scope, predicate, receiver, &[view], "f")
    })();
    cb::finish(scope, rv, result);
}

fn native_filter_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    filter: v8::Local<'s, v8::Value>,
    facts: EntityFacts<'_>,
    origin: Option<crate::scene::observed::Tile>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let kind = cb::get(scope, filter, "kind")?;
    match kind.int32_value(scope) {
        Some(1) => {
            let Some(name) = facts.name() else {
                return Ok(boolean(scope, false));
            };
            let name = cb::string(scope, name);
            let name = string_call(scope, name)?;
            let name = cb::call_method(scope, name, "trim", &[], "name.trim")?;
            let name = lower_case(scope, name)?;
            let wanted = cb::get(scope, filter, "wanted")?;
            cb::call_method(scope, wanted, "includes", &[name], "wanted.includes")
        }
        Some(2) => {
            let wanted = cb::get(scope, filter, "wanted")?;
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
        Some(3) => {
            let distance = match facts.native_distance(origin) {
                Some(distance) => cb::num(scope, f64::from(distance)),
                None => cb::num(scope, f64::INFINITY),
            };
            let limit = cb::get(scope, filter, "distance")?;
            let within = cb::le(scope, distance, limit)?;
            Ok(boolean(scope, within))
        }
        Some(4) => {
            let origin = cb::get(scope, filter, "origin")?;
            let radius = cb::get(scope, filter, "radius")?;
            let distance = match facts.native_tile() {
                Some(tile) if cb::truthy(scope, origin) => {
                    super::distance::planar_from_posted(scope, tile, origin)?
                }
                _ => cb::num(scope, f64::INFINITY),
            };
            let within = cb::le(scope, distance, radius)?;
            Ok(boolean(scope, within))
        }
        Some(5) => {
            let Some(tile) = facts.native_tile() else {
                return Ok(boolean(scope, false));
            };
            let area = cb::get(scope, filter, "area")?;
            let x = cb::num(scope, f64::from(tile.x));
            let min_x = cb::get(scope, area, "minX")?;
            if !cb::ge(scope, x, min_x)? {
                return Ok(boolean(scope, false));
            }
            let max_x = cb::get(scope, area, "maxX")?;
            if !cb::le(scope, x, max_x)? {
                return Ok(boolean(scope, false));
            }
            let z = cb::num(scope, f64::from(tile.z));
            let min_z = cb::get(scope, area, "minZ")?;
            if !cb::ge(scope, z, min_z)? {
                return Ok(boolean(scope, false));
            }
            let max_z = cb::get(scope, area, "maxZ")?;
            let inside = cb::le(scope, z, max_z)?;
            Ok(boolean(scope, inside))
        }
        _ => Err(cb::type_error(scope, "invalid native entity filter")),
    }
}

fn match_entity_iteration<'s>(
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

fn query_results<'s>(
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

fn collect_result<'s>(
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

fn query_nearest<'s>(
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

fn set_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
    key: &str,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    let object = data
        .to_object(scope)
        .ok_or_else(|| cb::type_error(scope, "invalid query callback state"))?;
    let key = cb::string(scope, key);
    if cb::catching(scope, |s| object.set(s, key, value))? {
        Ok(())
    } else {
        Err(cb::type_error(
            scope,
            "could not update query callback state",
        ))
    }
}
fn rank_nearest<'s>(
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

fn query_first<'s>(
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

fn capture_first<'s>(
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

fn query_exists<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let first = cb::call_method(scope, query, "first", &[], "this.first")?;
    Ok(boolean(scope, !first.is_null()))
}

fn query_count<'s>(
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

fn count_result<'s>(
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

fn query_nearest_prefer_local<'s>(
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

fn local_distance_predicate<'s>(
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

fn rank_result_pool<'s>(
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

fn rank_pool_iteration<'s>(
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

fn entity_instance_snap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    cb::get(scope, instance, "snap")
}

fn entity_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    let name = cb::get(scope, row, "name")?;
    if name.is_null_or_undefined() {
        Ok(null(scope))
    } else {
        Ok(name)
    }
}

fn entity_snap_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    key: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    cb::get(scope, row, key)
}

fn entity_boolean_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    key: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let value = entity_snap_field(scope, instance, key)?;
    Ok(boolean(scope, value.is_true()))
}

fn number_is_integer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = global(scope);
    let number = cb::get(scope, global.into(), "Number")?;
    let is_integer = cb::get(scope, number, "isInteger")?;
    cb::call(scope, is_integer, number, &[value], "Number.isInteger")
}

fn snap_number_is_integer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    key: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = global(scope);
    let number = cb::get(scope, global.into(), "Number")?;
    let is_integer = cb::get(scope, number, "isInteger")?;
    let row = entity_instance_snap(scope, instance)?;
    let value = cb::get(scope, row, key)?;
    cb::call(scope, is_integer, number, &[value], "Number.isInteger")
}

fn npc_level<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, row, "combat_level")?;
    if !level.is_number() {
        return Err(cb::not_impl(scope, "Npc.level"));
    }
    entity_snap_field(scope, instance, "combat_level")
}

fn npc_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let first = entity_snap_field(scope, instance, "size")?;
    if !first.is_number() {
        return Err(cb::not_impl(scope, "Npc.size"));
    }
    let integer = snap_number_is_integer(scope, instance, "size")?;
    if !cb::truthy(scope, integer) {
        return Err(cb::not_impl(scope, "Npc.size"));
    }
    let size = entity_snap_field(scope, instance, "size")?;
    let one = cb::num(scope, 1.0);
    if cb::lt(scope, size, one)? {
        return Err(cb::not_impl(scope, "Npc.size"));
    }
    entity_snap_field(scope, instance, "size")
}

fn npc_network_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    tile_ctor: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let first_size = entity_snap_field(scope, instance, "size")?;
    if !first_size.is_number() {
        return Err(cb::not_impl(scope, "Npc.networkOrigin"));
    }
    let integer = snap_number_is_integer(scope, instance, "size")?;
    if !cb::truthy(scope, integer) {
        return Err(cb::not_impl(scope, "Npc.networkOrigin"));
    }
    let size = entity_snap_field(scope, instance, "size")?;
    let one = cb::num(scope, 1.0);
    if cb::lt(scope, size, one)? {
        return Err(cb::not_impl(scope, "Npc.networkOrigin"));
    }
    let nx_integer = snap_number_is_integer(scope, instance, "nx")?;
    if !cb::truthy(scope, nx_integer) {
        return Err(cb::not_impl(scope, "Npc.networkOrigin"));
    }
    let nz_integer = snap_number_is_integer(scope, instance, "nz")?;
    if !cb::truthy(scope, nz_integer) {
        return Err(cb::not_impl(scope, "Npc.networkOrigin"));
    }
    let row = entity_instance_snap(scope, instance)?;
    let x = cb::get(scope, row, "nx")?;
    let row = entity_instance_snap(scope, instance)?;
    let z = cb::get(scope, row, "nz")?;
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, row, "level")?;
    let level = if level.is_null_or_undefined() {
        cb::num(scope, 0.0)
    } else {
        level
    };
    let input = cb::object(scope, &[("x", x), ("z", z), ("level", level)])?;
    cb::call_method(scope, tile_ctor, "from", &[input], "Tile.from")
}

fn npc_network_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    tile_ctor: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    let network_x = cb::get(scope, row, "network_x")?;
    let x = if network_x.is_null_or_undefined() {
        let row = entity_instance_snap(scope, instance)?;
        cb::get(scope, row, "x")?
    } else {
        network_x
    };
    let row = entity_instance_snap(scope, instance)?;
    let network_z = cb::get(scope, row, "network_z")?;
    let z = if network_z.is_null_or_undefined() {
        let row = entity_instance_snap(scope, instance)?;
        cb::get(scope, row, "z")?
    } else {
        network_z
    };
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, row, "level")?;
    let level = if level.is_null_or_undefined() {
        cb::num(scope, 0.0)
    } else {
        level
    };
    let input = cb::object(scope, &[("x", x), ("z", z), ("level", level)])?;
    cb::call_method(scope, tile_ctor, "from", &[input], "Tile.from")
}

fn target_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    category: EntityCategory,
) -> JsResult<'s, (v8::Local<'s, v8::Value>, v8::Local<'s, v8::Value>, i32)> {
    let row = entity_instance_snap(scope, instance)?;
    let state = entity_pages::state(scope)
        .ok_or_else(|| cb::type_error(scope, "native entity pages unavailable"))?;
    let pages = state.borrow();
    let self_slot = pages.generation.self_slot;
    for (index, original) in pages.rows(category).iter().enumerate() {
        if row.strict_equals(v8::Local::new(scope, original).into()) {
            if let Some((kind, index)) = pages
                .generation
                .facts(category, index)
                .and_then(EntityFacts::target)
            {
                let kind = cb::num(scope, f64::from(kind));
                let index = cb::num(scope, f64::from(index));
                return Ok((kind, index, self_slot));
            }
        }
    }
    // A wrapper explicitly constructed from caller data keeps that argument.
    // Only the current local-player identity comes from the native generation.
    let kind = cb::get(scope, row, "target_kind")?;
    let player = cb::num(scope, 2.0);
    let index = if kind.strict_equals(player) {
        let row = entity_instance_snap(scope, instance)?;
        cb::get(scope, row, "target_index")?
    } else {
        undefined(scope)
    };
    Ok((kind, index, self_slot))
}

fn entity_targets_me<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    category: EntityCategory,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let (kind, index, self_slot) = target_values(scope, instance, category)?;
    let player = cb::num(scope, 2.0);
    let self_slot = cb::num(scope, f64::from(self_slot));
    Ok(boolean(
        scope,
        kind.strict_equals(player) && index.strict_equals(self_slot),
    ))
}

fn npc_targets_another_player<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let (kind, index, self_slot) = target_values(scope, instance, EntityCategory::Npcs)?;
    let player = cb::num(scope, 2.0);
    let self_slot = cb::num(scope, f64::from(self_slot));
    Ok(boolean(
        scope,
        kind.strict_equals(player) && !index.strict_equals(self_slot),
    ))
}

fn entity_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    tile_ctor: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    let x = cb::get(scope, row, "x")?;
    let row = entity_instance_snap(scope, instance)?;
    let z = cb::get(scope, row, "z")?;
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, row, "level")?;
    let level = if level.is_null_or_undefined() {
        cb::num(scope, 0.0)
    } else {
        level
    };
    let input = cb::object(scope, &[("x", x), ("z", z), ("level", level)])?;
    cb::call_method(scope, tile_ctor, "from", &[input], "Tile.from")
}

fn entity_distance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let first = entity_snap_field(scope, instance, "distance")?;
    if first.is_number() {
        entity_snap_field(scope, instance, "distance")
    } else {
        Ok(cb::num(scope, 0.0))
    }
}

fn entity_actions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    let actions = cb::get(scope, row, "actions")?;
    present_ops(scope, actions)
}

fn player_combat_level<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, row, "combat_level")?;
    if level.is_number() {
        let integer = number_is_integer(scope, level)?;
        if cb::truthy(scope, integer) {
            return Ok(level);
        }
    }
    Ok(cb::num(scope, 0.0))
}

fn ground_item_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let first = entity_snap_field(scope, instance, "count")?;
    if first.is_number() {
        entity_snap_field(scope, instance, "count")
    } else {
        Ok(cb::num(scope, 1.0))
    }
}

fn npc_valid<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let state = entity_pages::state(scope)
        .ok_or_else(|| cb::type_error(scope, "native entity pages unavailable"))?;
    let pages = state.borrow();
    let Some(npcs) = pages.generation.npcs.as_ref() else {
        return Ok(boolean(scope, false));
    };
    if npcs.is_empty() {
        return Ok(boolean(scope, false));
    }
    let own_row = entity_instance_snap(scope, instance)?;
    if pages.npcs.iter().enumerate().any(|(index, original)| {
        index < npcs.len() && own_row.strict_equals(v8::Local::new(scope, original).into())
    }) {
        return Ok(boolean(scope, true));
    }
    for (index, npc) in npcs.iter().enumerate() {
        let own_row = if index == 0 {
            own_row
        } else {
            entity_instance_snap(scope, instance)?
        };
        let own_index = cb::get(scope, own_row, "index")?;
        let native_index = cb::num(scope, f64::from(npc.index));
        if !native_index.strict_equals(own_index) {
            continue;
        }
        let name = match npc.name.as_deref() {
            Some(name) => cb::string(scope, name),
            None => null(scope),
        };
        let own_row = entity_instance_snap(scope, instance)?;
        let own_name = cb::get(scope, own_row, "name")?;
        if name.strict_equals(own_name) {
            return Ok(boolean(scope, true));
        }
    }
    Ok(boolean(scope, false))
}

fn interaction_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    action: v8::Local<'s, v8::Value>,
) -> JsResult<'s, f64> {
    let row = entity_instance_snap(scope, instance)?;
    let actions = cb::get(scope, row, "actions")?;
    op_index_value(scope, actions, action)
}

fn queue_interaction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    queue: v8::Local<'s, v8::Value>,
    request: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let receiver = undefined(scope);
    cb::call(scope, queue, receiver, &[request], "queue")
}

fn npc_interact<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    action: v8::Local<'s, v8::Value>,
    queue: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let slot = interaction_index(scope, instance, action)?;
    if slot == -1.0 {
        return Ok(boolean(scope, false));
    }
    let verb = string_call(scope, action)?;
    let global = global(scope);
    let selected = cb::get(scope, global.into(), "__rs2b0t_selected_facts")?;
    let row = entity_instance_snap(scope, instance)?;
    let id = cb::get(scope, row, "id")?;
    let key = v8::String::new(scope, "thieving-ready").unwrap_or_else(|| v8::String::empty(scope));
    let allowed = cb::call(
        scope,
        selected,
        global.into(),
        &[key.into(), id, verb],
        "globalThis.__rs2b0t_selected_facts",
    )?;
    if !cb::truthy(scope, allowed) {
        return Ok(boolean(scope, false));
    }
    let row = entity_instance_snap(scope, instance)?;
    let name = cb::get(scope, row, "name")?;
    let name = if name.is_null_or_undefined() {
        v8::String::new(scope, "")
            .unwrap_or_else(|| v8::String::empty(scope))
            .into()
    } else {
        name
    };
    let row = entity_instance_snap(scope, instance)?;
    let index = cb::get(scope, row, "index")?;
    let op = cb::string(scope, "npc");
    let request = cb::object(
        scope,
        &[
            ("op", op),
            ("name", name),
            ("action", verb),
            ("index", index),
        ],
    )?;
    queue_interaction(scope, queue, request)?;
    Ok(boolean(scope, true))
}

fn loc_interact<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    action: v8::Local<'s, v8::Value>,
    queue: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if interaction_index(scope, instance, action)? == -1.0 {
        return Ok(boolean(scope, false));
    }
    let row = entity_instance_snap(scope, instance)?;
    let x = cb::get(scope, row, "x")?;
    let row = entity_instance_snap(scope, instance)?;
    let z = cb::get(scope, row, "z")?;
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, row, "level")?;
    let level = if level.is_null_or_undefined() {
        cb::num(scope, 0.0)
    } else {
        level
    };
    let verb = string_call(scope, action)?;
    let op = cb::string(scope, "loc");
    let request = cb::object(
        scope,
        &[
            ("op", op),
            ("x", x),
            ("z", z),
            ("level", level),
            ("action", verb),
        ],
    )?;
    let global = global(scope);
    let number = cb::get(scope, global.into(), "Number")?;
    let is_integer = cb::get(scope, number, "isInteger")?;
    let row = entity_instance_snap(scope, instance)?;
    let id = cb::get(scope, row, "id")?;
    let integer = cb::call(scope, is_integer, number, &[id], "Number.isInteger")?;
    if cb::truthy(scope, integer) {
        let key = cb::string(scope, "id");
        cb::assign(scope, request, key, id)?;
    }
    queue_interaction(scope, queue, request)?;
    Ok(boolean(scope, true))
}

fn player_interact<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    action: v8::Local<'s, v8::Value>,
    queue: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if interaction_index(scope, instance, action)? == -1.0 {
        return Ok(boolean(scope, false));
    }
    let row = entity_instance_snap(scope, instance)?;
    let name = cb::get(scope, row, "name")?;
    let name = if name.is_null_or_undefined() {
        v8::String::new(scope, "")
            .unwrap_or_else(|| v8::String::empty(scope))
            .into()
    } else {
        name
    };
    let verb = string_call(scope, action)?;
    let op = cb::string(scope, "player");
    let request = cb::object(scope, &[("op", op), ("name", name), ("action", verb)])?;
    queue_interaction(scope, queue, request)?;
    Ok(boolean(scope, true))
}

fn ground_item_interact<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    action: v8::Local<'s, v8::Value>,
    queue: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if interaction_index(scope, instance, action)? == -1.0 {
        return Ok(boolean(scope, false));
    }
    let row = entity_instance_snap(scope, instance)?;
    let x = cb::get(scope, row, "x")?;
    let z = cb::get(scope, row, "z")?;
    let id = cb::get(scope, row, "id")?;
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, row, "level")?;
    let level = if level.is_null_or_undefined() {
        cb::num(scope, 0.0)
    } else {
        level
    };
    let row = entity_instance_snap(scope, instance)?;
    let name = cb::get(scope, row, "name")?;
    let name = if name.is_null_or_undefined() {
        null(scope)
    } else {
        name
    };
    let verb = string_call(scope, action)?;
    let op = cb::string(scope, "obj");
    let request = cb::object(
        scope,
        &[
            ("op", op),
            ("x", x),
            ("z", z),
            ("level", level),
            ("name", name),
            ("action", verb),
            ("id", id),
        ],
    )?;
    queue_interaction(scope, queue, request)?;
    Ok(boolean(scope, true))
}

fn input_take_obj<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    lx: v8::Local<'s, v8::Value>,
    lz: v8::Local<'s, v8::Value>,
    id: v8::Local<'s, v8::Value>,
    op: v8::Local<'s, v8::Value>,
    queue: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if !lx.is_number() || !lz.is_number() {
        return Ok(boolean(scope, false));
    }
    let (Some(lx), Some(lz), Some(id), Some(op)) = (
        lx.number_value(scope),
        lz.number_value(scope),
        id.number_value(scope),
        op.number_value(scope),
    ) else {
        return Ok(boolean(scope, false));
    };
    if ![lx, lz, id, op]
        .into_iter()
        .all(|value| value.is_finite() && value.fract() == 0.0)
        || op <= 0.0
    {
        return Ok(boolean(scope, false));
    }
    let (Some(lx), Some(lz), Some(id), Some(slot)) = (
        i32::try_from(lx as i64).ok(),
        i32::try_from(lz as i64).ok(),
        i32::try_from(id as i64).ok(),
        usize::try_from(op as i64).ok(),
    ) else {
        return Ok(boolean(scope, false));
    };
    let Some(state) = entity_pages::state(scope) else {
        return Ok(boolean(scope, false));
    };
    let current_level =
        crate::scene::observed::with(|scene| scene.latest().here().map(|tile| tile.level));
    let selected = current_level.and_then(|level| {
        let pages = state.borrow();
        pages.generation.ground.as_deref().and_then(|rows| {
            let row = rows
                .iter()
                .find(|row| row.id == id && row.x == lx && row.z == lz && row.level == level)?;
            let action = row.actions.get(slot - 1)?;
            if action.is_empty() || action.eq_ignore_ascii_case("hidden") {
                return None;
            }
            let name = match row.name.as_deref() {
                Some(name) => cb::string(scope, name),
                None => null(scope),
            };
            Some((
                cb::num(scope, f64::from(row.id)),
                cb::num(scope, f64::from(row.x)),
                cb::num(scope, f64::from(row.z)),
                cb::num(scope, f64::from(row.level)),
                name,
                cb::string(scope, action),
            ))
        })
    });
    let Some((id, x, z, level, name, action)) = selected else {
        return Ok(boolean(scope, false));
    };
    let op = cb::string(scope, "obj");
    let request = cb::object(
        scope,
        &[
            ("op", op),
            ("x", x),
            ("z", z),
            ("level", level),
            ("name", name),
            ("action", action),
            ("id", id),
        ],
    )?;
    queue_interaction(scope, queue, request)?;
    Ok(boolean(scope, true))
}
