//! Thieving and mining facts: the pickpocket spot, thieving readiness and the
//! rock tables the mining exports read.

use super::*;

pub(super) fn tile_instance<'js>(
    scope: &Scope<'js>,
    tile_constructor: &Val<'js>,
    tile: WorldTile,
) -> JsResult<'js, Val<'js>> {
    let constructor = tile_constructor
        .as_fn()
        .ok_or_else(|| fail(scope, "selected facts Tile constructor"))?;
    let args = [scope.int(tile.x), scope.int(tile.z), scope.int(tile.level)];
    constructor.construct(scope, &args)
}

pub(super) fn pickpocket_spot<'js>(
    scope: &Scope<'js>,
    target: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let target = js_to_string(scope, target)?;
    let Some(spot) = crate::content::pickpocket_spot(&target) else {
        return Ok(scope.null());
    };
    let row = scope.new_object()?;
    set_key(scope, &row, "name", scope.string(spot.name)?)?;
    set_i32(scope, &row, "x", spot.x)?;
    set_i32(scope, &row, "z", spot.z)?;
    set_i32(scope, &row, "level", spot.level)?;
    set_i32(scope, &row, "leash", spot.leash)?;
    Ok(row.into_val())
}

/// Frozen `requiredThieving(target)`: the selected pickpocket level of the
/// NPC named `target`, and the frozen `?? 1` for a name no pickpocket row
/// lists. `undefined` without selected data.
pub(super) fn required_thieving<'js>(
    scope: &Scope<'js>,
    target: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let target = js_to_string(scope, target)?;
    let Some(data) = selected_data::selected_data() else {
        return Ok(scope.undefined());
    };
    let level = data.required_thieving(&target).unwrap_or(1);
    Ok(scope.int(level))
}

/// Frozen `Npc.interact` admission is kept on the host: only a known
/// insufficient effective Thieving level refuses the queued NPC op.
pub(super) fn thieving_ready<'js>(
    scope: &Scope<'js>,
    npc_id: &Val<'js>,
    action: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let action = js_to_string(scope, action)?;
    if !action.eq_ignore_ascii_case(crate::thieving_core::PICKPOCKET)
        && !action.eq_ignore_ascii_case(crate::thieving_core::STEAL_FROM)
    {
        return Ok(scope.bool(true));
    }
    let Some(npc_id) = js_i32(npc_id) else {
        return Ok(scope.bool(true));
    };
    let Some(data) = selected_data::selected_data() else {
        return Ok(scope.bool(true));
    };
    let required = data.required_thieving_npc(npc_id).unwrap_or(1);
    let effective = crate::scene::observed::with(|scene| {
        let stats = scene.latest().stats()?;
        let stat = stats.thieving?;
        Some(stat.effective)
    });
    let ready = !matches!(
        crate::thieving_core::level_ready(effective, required),
        Some(false)
    );
    Ok(scope.bool(ready))
}

/// Frozen `GAS_ROCK_IDS`: this isolate's one ordinary, mutable `Set`, built once at module evaluation from the
/// selected core's `mining_hazards` slice (the gathering family's gas rocks, carried by the pinned core so the
/// family is never decoded or held for it). `undefined` without the slice, which the shim turns into its
/// fail-closed `not impl`.
pub(super) fn gas_rock_ids<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let Some(data) = selected_data::selected_data() else {
        return Ok(scope.undefined());
    };
    let Ok(ids) = api::gather_methods::gas_rock_ids(data.as_ref(), data.mining_hazards()) else {
        return Ok(scope.undefined());
    };
    int_set(scope, ids.into_iter())
}

pub(super) fn mining_rock_data<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let data = scope.new_object()?;
    let rock_types = scope.new_object()?;
    for (name, ids) in api::gather_methods::ROCK_TYPE_IDS.iter() {
        set_key(scope, &rock_types, name, int_array(scope, ids)?)?;
    }
    let quest_rock_types = scope.new_object()?;
    for (name, ids) in api::gather_methods::QUEST_ROCK_TYPE_IDS.iter() {
        set_key(scope, &quest_rock_types, name, int_array(scope, ids)?)?;
    }
    let options = static_string_array(scope, api::gather_methods::rock_type_order())?;
    let order = static_string_array(scope, api::gather_methods::rock_type_order())?;
    set_key(scope, &data, "rockOptions", options)?;
    set_key(scope, &data, "rockTypes", rock_types.into_val())?;
    set_key(scope, &data, "questRockTypes", quest_rock_types.into_val())?;
    set_key(scope, &data, "rockTierOrder", order)?;
    set_i32(
        scope,
        &data,
        "gasRockTicks",
        api::gather_methods::GAS_ROCK_TICKS,
    )?;
    set_key(
        scope,
        &data,
        "brokenPickaxe",
        scope.string(api::gather_methods::BROKEN_PICKAXE)?,
    )?;
    Ok(data.into_val())
}

pub(super) fn selected_rock_tier_by_id<'js>(
    scope: &Scope<'js>,
    id: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let tier = js_i32(id)
        .map(api::gather_methods::rock_tier_by_id)
        .unwrap_or(-1);
    Ok(scope.int(tier))
}

pub(super) fn selected_resolve_rock_ids<'js>(
    scope: &Scope<'js>,
    names: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let names = names
        .as_arr()
        .ok_or_else(|| fail(scope, "resolveRockIds names must be an array"))?;
    let mut resolved = Vec::new();
    for index in 0..names.len() {
        let name = names.get(scope, index)?;
        if !name.is_string() {
            return Err(fail(scope, "resolveRockIds names must contain strings"));
        }
        let name = js_to_string(scope, &name)?;
        if let Some(ids) = api::gather_methods::rock_ids_for_name(&name) {
            resolved.extend(ids.iter().copied());
        }
    }
    int_set(scope, resolved.into_iter())
}

pub(super) fn hostile_attacker_names<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let array = scope.new_array()?;
    for (index, name) in crate::content::HOSTILE_ATTACKER_NAMES.iter().enumerate() {
        array.set(scope, index, scope.string(name)?)?;
    }
    Ok(array.into_val())
}
