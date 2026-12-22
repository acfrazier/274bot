//! Entity reads: hostile attackers, the ENT tables, machines, and the
//! entities standing on a tile.

use super::super::{json_i32, json_tile};
use super::{int32, payload, reply, text, Args};
use crate::js_engine::{JsResult, Scope, Val};
use serde_json::Value;

pub(super) fn is_hostile_attacker<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let attacker = payload(scope, args.get(scope, 0))?;
    let (Some(distance), Some(max_distance)) = (
        json_i32(attacker.get("distance")),
        json_i32(attacker.get("maxDistance")),
    ) else {
        return Ok(scope.bool(false));
    };
    let actions: Vec<&str> = attacker
        .get("actions")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let flag = |key: &str| attacker.get(key).and_then(Value::as_bool).unwrap_or(false);
    Ok(scope.bool(crate::content::is_hostile_attacker(
        attacker.get("name").and_then(Value::as_str),
        crate::content::AttackerState {
            in_combat: flag("inCombat"),
            targets_another_player: flag("targetsAnotherPlayer"),
        },
        distance,
        &actions,
        max_distance,
    )))
}

pub(super) fn ent_npc_ids<'js>(scope: &mut Scope<'js>, _: Args<'js>) -> JsResult<'js, Val<'js>> {
    reply(scope, &api::ent::ENT_NPC_IDS)
}

pub(super) fn machine_live<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let family = text(scope, &args, 0);
    Ok(scope.bool(crate::machine::live(&family)))
}

pub(super) fn ent_life_ticks<'js>(scope: &mut Scope<'js>, _: Args<'js>) -> JsResult<'js, Val<'js>> {
    reply(scope, &api::ent::ENT_LIFE_TICKS)
}

pub(super) fn is_ent_npc_id<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    Ok(scope.bool(int32(&args.get(scope, 0)).is_some_and(api::ent::is_ent_npc_id)))
}

pub(super) fn ent_npc_on_tile<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let npcs = payload(scope, args.get(scope, 0))?;
    let tile = payload(scope, args.get(scope, 1))?;
    let npcs = npcs
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| Some((json_i32(row.get("id"))?, json_tile(row.get("tile"))?)));
    Ok(scope
        .bool(json_tile(Some(&tile)).is_some_and(|tile| crate::ent::ent_npc_on_tile(npcs, tile))))
}
