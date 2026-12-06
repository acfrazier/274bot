//! Native V8 ownership for entity wrappers and `EntityQuery`.
//!
//! The shim keeps the public classes, aliases, proxies and raw `snap` fields.
//! Production collections select from paired native facts and original DTOs.
//! Caller-supplied queries and wrapper getters retain their public-row contract.
//! Actions still use the existing queue and selected-facts helpers.

mod interact;
mod native;
mod npc;
mod query;
mod values;
mod views;

use self::interact::*;
use self::native::*;
use self::npc::*;
use self::query::*;
use self::values::*;
use self::views::*;
use crate::materialize::callback_v8::{self as cb, JsResult};
use crate::materialize::entity_pages;
use crate::runtime::v8_runtime::Runtime;
use crate::scene::scene_query::EntityCategory;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    entity_pages::install(runtime)?;
    cb::install(runtime, "__rs2b0t_entities_v8", entities_callback)
}

pub(super) fn entities_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = dispatch(scope, &args);
    cb::finish(scope, rv, result);
}

pub(super) fn dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let operation = args.get(0);
    if !operation.is_int32() {
        return Err(cb::type_error(scope, "invalid entity operation"));
    }
    let argv: Argv<'s> = [
        args.get(1),
        args.get(2),
        args.get(3),
        args.get(4),
        args.get(5),
    ];
    match operation.int32_value(scope) {
        Some(op @ 0..=8) => snap_ops(scope, op, &argv),
        Some(op @ 9..=17) => query_ops(scope, op, &argv),
        Some(op @ 18..=26) => entity_ops(scope, op, &argv),
        Some(op @ 27..=35) => npc_ops(scope, op, &argv),
        Some(op @ 36..=44) => loc_ops(scope, op, &argv),
        Some(op @ 45..=53) => player_ops(scope, op, &argv),
        Some(op @ 54..=59) => ground_ops(scope, op, &argv),
        _ => Err(cb::not_impl(scope, "entity binding")),
    }
}

/// The five arguments after the operation code: `argv[k]` is `args.get(k + 1)`.
type Argv<'s> = [v8::Local<'s, v8::Value>; 5];

pub(super) fn snap_ops<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: i32,
    a: &Argv<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        0 => entity_snap_view(scope, a[0]),
        1 => present_ops(scope, a[0]),
        2 => {
            let index = op_index_value(scope, a[0], a[1])?;
            Ok(cb::num(scope, index))
        }
        3 => matches_entity_name(scope, a[0], a[1]),
        4 => talk_op(scope, a[0]),
        5 => entities_all(scope, a[0], a[1]),
        6 => npcs_nearest(scope, a[0], a[1]),
        7 => query_name(scope, a[0], a[1]),
        8 => query_action(scope, a[0], a[1]),
        _ => Err(cb::not_impl(scope, "entity binding")),
    }
}

pub(super) fn query_ops<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: i32,
    a: &Argv<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        9 => query_within(scope, a[0], a[1]),
        10 => query_within_of(scope, a[0], a[1], a[2]),
        11 => query_inside(scope, a[0], a[1]),
        12 => push_filter(scope, a[0], "entityFilters", a[1]),
        13 => query_for_each_match(scope, a[0], a[1]),
        14 => query_results(scope, a[0]),
        15 => query_nearest(scope, a[0]),
        16 => query_first(scope, a[0]),
        17 => query_exists(scope, a[0]),
        _ => Err(cb::not_impl(scope, "entity binding")),
    }
}

pub(super) fn entity_ops<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: i32,
    a: &Argv<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        18 => query_count(scope, a[0]),
        19 => query_nearest_prefer_local(scope, a[0], a[1]),
        20 => entity_name(scope, a[0]),
        21 => entity_snap_field(scope, a[0], "id"),
        22 => entity_snap_field(scope, a[0], "index"),
        23 => entity_boolean_field(scope, a[0], "in_combat"),
        24 => entity_snap_field(scope, a[0], "health"),
        25 => npc_level(scope, a[0]),
        26 => npc_size(scope, a[0]),
        _ => Err(cb::not_impl(scope, "entity binding")),
    }
}

pub(super) fn npc_ops<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: i32,
    a: &Argv<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        27 => npc_network_origin(scope, a[0], a[1]),
        28 => npc_network_tile(scope, a[0], a[1]),
        29 => entity_targets_me(scope, a[0], EntityCategory::Npcs),
        30 => npc_targets_another_player(scope, a[0]),
        31 => entity_tile(scope, a[0], a[1]),
        32 => entity_distance(scope, a[0]),
        33 => entity_actions(scope, a[0]),
        34 => npc_valid(scope, a[0]),
        35 => npc_interact(scope, a[0], a[1], a[2]),
        _ => Err(cb::not_impl(scope, "entity binding")),
    }
}

pub(super) fn loc_ops<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: i32,
    a: &Argv<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        36 => entity_name(scope, a[0]),
        37 => entity_snap_field(scope, a[0], "id"),
        38 => entity_tile(scope, a[0], a[1]),
        39 => entity_distance(scope, a[0]),
        40 => entity_actions(scope, a[0]),
        41 => loc_interact(scope, a[0], a[1], a[2]),
        42 => entity_name(scope, a[0]),
        43 => entity_snap_field(scope, a[0], "index"),
        44 => entity_boolean_field(scope, a[0], "in_combat"),
        _ => Err(cb::not_impl(scope, "entity binding")),
    }
}

pub(super) fn player_ops<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: i32,
    a: &Argv<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        45 => player_combat_level(scope, a[0]),
        46 => entity_targets_me(scope, a[0], EntityCategory::Players),
        47 => entity_tile(scope, a[0], a[1]),
        48 => entity_distance(scope, a[0]),
        49 => entity_actions(scope, a[0]),
        50 => player_interact(scope, a[0], a[1], a[2]),
        51 => entity_name(scope, a[0]),
        52 => entity_snap_field(scope, a[0], "id"),
        53 => ground_item_count(scope, a[0]),
        _ => Err(cb::not_impl(scope, "entity binding")),
    }
}

pub(super) fn ground_ops<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: i32,
    a: &Argv<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        54 => entity_tile(scope, a[0], a[1]),
        55 => entity_distance(scope, a[0]),
        56 => entity_actions(scope, a[0]),
        57 => ground_item_interact(scope, a[0], a[1], a[2]),
        58 => production_query(scope, a[0], a[1], a[2]),
        59 => input_take_obj(scope, a[0], a[1], a[2], a[3], a[4]),
        _ => Err(cb::not_impl(scope, "entity binding")),
    }
}
