//! Public-row views of entity snapshots, and the action-name helpers that read them.

use super::values::*;
use crate::materialize::callback_v8::{self as cb, Flow, JsResult, Poll};
use crate::materialize::entity_pages;
use crate::scene::scene_query::{EntityCategory, EntityFacts};

pub(super) fn object_with_keys<'s>(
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

pub(super) fn spread_own_enumerable<'s>(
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

pub(super) fn spread_property<'s>(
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

pub(super) fn entity_snap_view<'s>(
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

pub(super) fn present_ops<'s>(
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

pub(super) fn present_ops_predicate<'s>(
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

pub(super) fn op_index_value<'s>(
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

pub(super) fn matches_entity_name<'s>(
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

pub(super) fn talk_op<'s>(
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

pub(super) fn talk_op_predicate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = talk_op_test(scope, args.get(0));
    cb::finish(scope, rv, result);
}

pub(super) fn talk_op_test<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    action: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let source = js_text(scope, "^talk");
    let Some(regex) = v8::RegExp::new(scope, source, v8::RegExpCreationFlags::IGNORE_CASE) else {
        return Err(cb::type_error(
            scope,
            "could not create talk action regular expression",
        ));
    };
    let test = cb::get(scope, regex.into(), "test")?;
    let text = string_call(scope, action)?;
    cb::call(scope, test, regex.into(), &[text], "talk action test")
}

pub(super) fn entity_tile<'s>(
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

pub(super) fn entity_distance<'s>(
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

pub(super) fn entity_actions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let row = entity_instance_snap(scope, instance)?;
    let actions = cb::get(scope, row, "actions")?;
    present_ops(scope, actions)
}

pub(super) fn entity_targets_me<'s>(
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

pub(super) fn npc_targets_another_player<'s>(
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

pub(super) fn target_values<'s>(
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

pub(super) fn interaction_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Value>,
    action: v8::Local<'s, v8::Value>,
) -> JsResult<'s, f64> {
    let row = entity_instance_snap(scope, instance)?;
    let actions = cb::get(scope, row, "actions")?;
    op_index_value(scope, actions, action)
}
