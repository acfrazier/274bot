//! Public-row views of entity snapshots, and the action-name helpers that read them.

use super::values::*;
use crate::js_engine::Obj;
use crate::materialize::callback_v8::{self as cb, CallArgs, JsResult, Poll, Scope, Val};
use crate::materialize::entity_pages;
use crate::scene::scene_query::{EntityCategory, EntityFacts};

pub(super) fn spread_own_enumerable<'js>(
    scope: &Scope<'js>,
    source: &Obj<'js>,
    target: &Obj<'js>,
) -> JsResult<'js, ()> {
    let keys = source.own_enumerable_keys(scope)?;
    let poll = Poll::default();
    for key in keys {
        poll.check(scope)?;
        let value = source.get(scope, &key)?;
        target.create_data_property(scope, &key, value)?;
    }
    Ok(())
}

pub(super) fn entity_snap_view<'js>(scope: &Scope<'js>, row: &Val<'js>) -> JsResult<'js, Val<'js>> {
    if !cb::truthy(row) {
        return Ok(scope.null());
    }
    let source = scope.to_object(row)?;
    let view = scope.new_object()?;
    spread_own_enumerable(scope, &source, &view)?;

    let x = cb::get(scope, row, "x")?;
    let z = cb::get(scope, row, "z")?;
    let level = cb::get(scope, row, "level")?;
    let level = if level.is_null_or_undefined() {
        cb::num(scope, 0.0)
    } else {
        level
    };
    let tile = cb::object(scope, &[("x", x), ("z", z), ("level", level)])?;
    own_data(scope, &view, "tile", tile)?;

    let actions = cb::get(scope, row, "actions")?;
    let ops = if cb::truthy(&actions) {
        actions
    } else {
        scope.new_array()?.into_val()
    };
    own_data(scope, &view, "ops", ops)?;

    let distance = cb::get(scope, row, "distance")?;
    let distance = if distance.is_number() {
        cb::get(scope, row, "distance")?
    } else {
        cb::num(scope, 0.0)
    };
    own_data(scope, &view, "distance", distance)?;
    Ok(view.into_val())
}

pub(super) fn present_ops<'js>(scope: &Scope<'js>, actions: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let actions = if cb::truthy(actions) {
        actions.clone()
    } else {
        scope.new_array()?.into_val()
    };
    let predicate = scope
        .new_fn(|scope, args| present_ops_predicate(scope, &args))?
        .into_val();
    cb::call_method(scope, &actions, "filter", &[predicate], "actions.filter")
}

fn present_ops_predicate<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let action = args.get(scope, 0);
    if !cb::truthy(&action) {
        Ok(action)
    } else {
        let hidden = action.as_rust_string().is_some_and(|text| text == "hidden");
        Ok(scope.bool(!hidden))
    }
}

pub(super) fn op_index_value<'js>(
    scope: &Scope<'js>,
    actions: &Val<'js>,
    action: &Val<'js>,
) -> JsResult<'js, f64> {
    let string = string_call(scope, action.clone())?;
    let wanted = lower_case(scope, &string)?;
    let actions = if cb::truthy(actions) {
        actions.clone()
    } else {
        scope.new_array()?.into_val()
    };
    let poll = Poll::default();
    let mut index = 0.0;
    loop {
        poll.check(scope)?;
        let length = cb::get(scope, &actions, "length")?;
        let current_index = cb::num(scope, index);
        if !cb::lt(scope, current_index, length)? {
            return Ok(-1.0);
        }
        let object = scope.to_object(&actions)?;
        let candidate = object.get_index(scope, index as u32)?;
        if cb::truthy(&candidate) {
            let string = string_call(scope, candidate)?;
            let name = lower_case(scope, &string)?;
            if name.strict_equals(&wanted) {
                return Ok(index + 1.0);
            }
        }
        index += 1.0;
    }
}

pub(super) fn matches_entity_name<'js>(
    scope: &Scope<'js>,
    actual: &Val<'js>,
    configured: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if actual.is_null_or_undefined() || configured.is_null_or_undefined() {
        return Ok(scope.bool(false));
    }
    let normalized = |value: &Val<'js>| -> JsResult<'js, Val<'js>> {
        let text = string_call(scope, value.clone())?;
        let text = cb::call_method(scope, &text, "trim", &[], "trim")?;
        lower_case(scope, &text)
    };
    let actual = normalized(actual)?;
    let configured = normalized(configured)?;
    Ok(scope.bool(actual.strict_equals(&configured)))
}

pub(super) fn talk_op<'js>(scope: &Scope<'js>, actions: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let actions = if cb::truthy(actions) {
        actions.clone()
    } else {
        scope.new_array()?.into_val()
    };
    let find = cb::get(scope, &actions, "find")?;
    let predicate = scope
        .new_fn(|scope, args| talk_op_test(scope, &args.get(scope, 0)))?
        .into_val();
    let found = cb::call(scope, &find, actions, &[predicate], "actions.find")?;
    if found.is_null_or_undefined() {
        Ok(scope.null())
    } else {
        Ok(found)
    }
}

fn talk_op_test<'js>(scope: &Scope<'js>, action: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let constructor = scope.global().get(scope, "RegExp")?;
    let regex = cb::construct(
        scope,
        &constructor,
        &[cb::string(scope, "^talk"), cb::string(scope, "i")],
        "RegExp",
    )?;
    let test = cb::get(scope, &regex, "test")?;
    let text = string_call(scope, action.clone())?;
    cb::call(scope, &test, regex, &[text], "talk action test")
}

pub(super) fn entity_tile<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    tile_ctor: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let row = entity_instance_snap(scope, instance)?;
    let x = cb::get(scope, &row, "x")?;
    let row = entity_instance_snap(scope, instance)?;
    let z = cb::get(scope, &row, "z")?;
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, &row, "level")?;
    let level = if level.is_null_or_undefined() {
        cb::num(scope, 0.0)
    } else {
        level
    };
    let input = cb::object(scope, &[("x", x), ("z", z), ("level", level)])?;
    cb::call_method(scope, tile_ctor, "from", &[input], "Tile.from")
}

pub(super) fn entity_distance<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let first = entity_snap_field(scope, instance, "distance")?;
    if first.is_number() {
        entity_snap_field(scope, instance, "distance")
    } else {
        Ok(cb::num(scope, 0.0))
    }
}

pub(super) fn entity_actions<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let row = entity_instance_snap(scope, instance)?;
    let actions = cb::get(scope, &row, "actions")?;
    present_ops(scope, &actions)
}

pub(super) fn entity_targets_me<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    category: EntityCategory,
) -> JsResult<'js, Val<'js>> {
    let (kind, index, self_slot) = target_values(scope, instance, category)?;
    let player = cb::num(scope, 2.0);
    let self_slot = cb::num(scope, f64::from(self_slot));
    Ok(scope.bool(kind.strict_equals(&player) && index.strict_equals(&self_slot)))
}

pub(super) fn npc_targets_another_player<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let (kind, index, self_slot) = target_values(scope, instance, EntityCategory::Npcs)?;
    let player = cb::num(scope, 2.0);
    let self_slot = cb::num(scope, f64::from(self_slot));
    Ok(scope.bool(kind.strict_equals(&player) && !index.strict_equals(&self_slot)))
}

pub(super) fn target_values<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    category: EntityCategory,
) -> JsResult<'js, (Val<'js>, Val<'js>, i32)> {
    let row = entity_instance_snap(scope, instance)?;
    let state = entity_pages::state(scope)
        .ok_or_else(|| cb::type_error(scope, "native entity pages unavailable"))?;
    let pages = state.borrow();
    let self_slot = pages.generation.self_slot;
    let row_object = row.as_obj();
    for (index, original) in pages.rows(category).iter().enumerate() {
        let same_row = original
            .open(scope)
            .zip(row_object.as_ref())
            .is_some_and(|(original, row)| original.strict_equals(row));
        if same_row {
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
    let kind = cb::get(scope, &row, "target_kind")?;
    let player = cb::num(scope, 2.0);
    let index = if kind.strict_equals(&player) {
        let row = entity_instance_snap(scope, instance)?;
        cb::get(scope, &row, "target_index")?
    } else {
        scope.undefined()
    };
    Ok((kind, index, self_slot))
}

pub(super) fn interaction_index<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    action: &Val<'js>,
) -> JsResult<'js, f64> {
    let row = entity_instance_snap(scope, instance)?;
    let actions = cb::get(scope, &row, "actions")?;
    op_index_value(scope, &actions, action)
}
