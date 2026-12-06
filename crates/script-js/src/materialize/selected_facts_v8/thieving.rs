//! Thieving and mining facts: the pickpocket spot, thieving readiness and the
//! rock tables the mining exports read.

use super::*;

pub(super) fn tile_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_constructor: v8::Local<'s, v8::Value>,
    tile: WorldTile,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let constructor = v8::Local::<v8::Function>::try_from(tile_constructor)
        .map_err(|_| "selected facts Tile constructor".to_string())?;
    let args = [
        v8::Integer::new(scope, tile.x).into(),
        v8::Integer::new(scope, tile.z).into(),
        v8::Integer::new(scope, tile.level).into(),
    ];
    constructor
        .new_instance(scope, &args)
        .map(Into::into)
        .ok_or_else(|| PENDING.to_string())
}

pub(super) fn pickpocket_spot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let target = js_to_string(scope, target)?;
    let Some(spot) = script::content::pickpocket_spot(&target) else {
        return Ok(v8::null(scope).into());
    };
    let row = v8::Object::new(scope);
    let name = v8_str(scope, spot.name)?;
    set_key(scope, row, "name", name);
    set_i32(scope, row, "x", spot.x);
    set_i32(scope, row, "z", spot.z);
    set_i32(scope, row, "level", spot.level);
    set_i32(scope, row, "leash", spot.leash);
    Ok(row.into())
}

/// Frozen `requiredThieving(target)`: the selected pickpocket level of the
/// NPC named `target`, and the frozen `?? 1` for a name no pickpocket row
/// lists. `undefined` without selected data.
pub(super) fn required_thieving<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let target = js_to_string(scope, target)?;
    let Some(data) = selected_data::selected_data() else {
        return Ok(v8::undefined(scope).into());
    };
    let level = data.required_thieving(&target).unwrap_or(1);
    Ok(v8::Integer::new(scope, level).into())
}

/// Frozen `Npc.interact` admission is kept on the host: only a known
/// insufficient effective Thieving level refuses the queued NPC op.
pub(super) fn thieving_ready<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    npc_id: v8::Local<v8::Value>,
    action: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let action = js_to_string(scope, action)?;
    if !action.eq_ignore_ascii_case(script::native::thieving_core::PICKPOCKET)
        && !action.eq_ignore_ascii_case(script::native::thieving_core::STEAL_FROM)
    {
        return Ok(v8::Boolean::new(scope, true).into());
    }
    let Some(npc_id) = js_i32(scope, npc_id)? else {
        return Ok(v8::Boolean::new(scope, true).into());
    };
    let Some(data) = selected_data::selected_data() else {
        return Ok(v8::Boolean::new(scope, true).into());
    };
    let required = data.required_thieving_npc(npc_id).unwrap_or(1);
    let effective = crate::scene::observed::with(|scene| {
        let stats = scene.latest().stats()?;
        let stat = stats.thieving?;
        Some(stat.effective)
    });
    let ready = !matches!(
        script::native::thieving_core::level_ready(effective, required),
        Some(false)
    );
    Ok(v8::Boolean::new(scope, ready).into())
}

/// Frozen `GAS_ROCK_IDS`: this isolate's one ordinary, mutable `Set`, built once at module evaluation from the
/// selected core's `mining_hazards` slice (the gathering family's gas rocks, carried by the pinned core so the
/// family is never decoded or held for it). `undefined` without the slice, which the shim turns into its
/// fail-closed `not impl`.
pub(super) fn gas_rock_ids<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(data) = selected_data::selected_data() else {
        return Ok(v8::undefined(scope).into());
    };
    let Ok(ids) = api::gather_methods::gas_rock_ids(data.as_ref(), data.mining_hazards()) else {
        return Ok(v8::undefined(scope).into());
    };
    let set = v8::Set::new(scope);
    for id in ids {
        let id = v8::Integer::new(scope, id);
        set.add(scope, id.into())
            .ok_or_else(|| "selected facts gas rock set".to_string())?;
    }
    Ok(set.into())
}

pub(super) fn mining_rock_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let data = v8::Object::new(scope);
    let rock_types = v8::Object::new(scope);
    for (name, ids) in api::gather_methods::ROCK_TYPE_IDS.iter() {
        let ids = int_array(scope, ids)?;
        set_key(scope, rock_types, name, ids);
    }
    let quest_rock_types = v8::Object::new(scope);
    for (name, ids) in api::gather_methods::QUEST_ROCK_TYPE_IDS.iter() {
        let ids = int_array(scope, ids)?;
        set_key(scope, quest_rock_types, name, ids);
    }
    let options = static_string_array(scope, api::gather_methods::rock_type_order())?;
    let order = static_string_array(scope, api::gather_methods::rock_type_order())?;
    set_key(scope, data, "rockOptions", options);
    set_key(scope, data, "rockTypes", rock_types.into());
    set_key(scope, data, "questRockTypes", quest_rock_types.into());
    set_key(scope, data, "rockTierOrder", order);
    let broken_pickaxe = v8_str(scope, api::gather_methods::BROKEN_PICKAXE)?;
    set_i32(
        scope,
        data,
        "gasRockTicks",
        api::gather_methods::GAS_ROCK_TICKS,
    );
    set_key(scope, data, "brokenPickaxe", broken_pickaxe);
    Ok(data.into())
}

pub(super) fn selected_rock_tier_by_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let tier = js_i32(scope, id)?
        .map(api::gather_methods::rock_tier_by_id)
        .unwrap_or(-1);
    Ok(v8::Integer::new(scope, tier).into())
}

pub(super) fn selected_resolve_rock_ids<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    names: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let names = v8::Local::<v8::Array>::try_from(names)
        .map_err(|_| "resolveRockIds names must be an array".to_string())?;
    let set = v8::Set::new(scope);
    for index in 0..names.length() {
        let name = names
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        if !name.is_string() {
            return Err("resolveRockIds names must contain strings".into());
        }
        let name = name
            .to_string(scope)
            .ok_or_else(|| PENDING.to_string())?
            .to_rust_string_lossy(scope);
        if let Some(ids) = api::gather_methods::rock_ids_for_name(&name) {
            for id in ids {
                let id = v8::Integer::new(scope, *id);
                set.add(scope, id.into())
                    .ok_or_else(|| "selected facts resolved rock ids".to_string())?;
            }
        }
    }
    Ok(set.into())
}

pub(super) fn hostile_attacker_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let names = script::content::HOSTILE_ATTACKER_NAMES;
    let array = v8::Array::new(scope, i32::try_from(names.len()).unwrap_or(i32::MAX));
    for (index, name) in names.iter().enumerate() {
        let name = v8_str(scope, name)?;
        array
            .set_index(scope, index as u32, name)
            .ok_or_else(|| "selected facts hostile names array".to_string())?;
    }
    Ok(array.into())
}
