//! Entity reads: hostile attackers, the ENT tables, machines, and the
//! entities standing on a tile.

use super::super::{json_i32, json_tile};
use super::{int32, payload, reply, text, Args};
use serde_json::Value;

pub(super) fn is_hostile_attacker<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(attacker) = payload(scope, args.get(0)) else {
        return;
    };
    let (Some(distance), Some(max_distance)) = (
        json_i32(attacker.get("distance")),
        json_i32(attacker.get("maxDistance")),
    ) else {
        rv.set_bool(false);
        return;
    };
    let actions: Vec<&str> = attacker
        .get("actions")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let flag = |key: &str| attacker.get(key).and_then(Value::as_bool).unwrap_or(false);
    rv.set_bool(script::content::is_hostile_attacker(
        attacker.get("name").and_then(Value::as_str),
        script::content::AttackerState {
            in_combat: flag("inCombat"),
            targets_another_player: flag("targetsAnotherPlayer"),
        },
        distance,
        &actions,
        max_distance,
    ));
}

pub(super) fn ent_npc_ids<'s>(scope: &mut v8::PinScope<'s, '_>, _: Args<'s>, rv: v8::ReturnValue) {
    reply(scope, rv, &api::ent::ENT_NPC_IDS);
}

pub(super) fn machine_live<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let family = text(scope, &args, 0);
    rv.set_bool(crate::machine::live(&family));
}

pub(super) fn ent_life_ticks<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _: Args<'s>,
    rv: v8::ReturnValue,
) {
    reply(scope, rv, &api::ent::ENT_LIFE_TICKS);
}

pub(super) fn is_ent_npc_id<'s>(
    _: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(int32(args.get(0)).is_some_and(api::ent::is_ent_npc_id));
}

pub(super) fn ent_npc_on_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let (Some(npcs), Some(tile)) = (payload(scope, args.get(0)), payload(scope, args.get(1)))
    else {
        return;
    };
    let npcs = npcs
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| Some((json_i32(row.get("id"))?, json_tile(row.get("tile"))?)));
    rv.set_bool(
        json_tile(Some(&tile)).is_some_and(|tile| script::ent::ent_npc_on_tile(npcs, tile)),
    );
}
