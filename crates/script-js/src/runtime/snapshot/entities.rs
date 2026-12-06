//! The scene entity lists: each entity is a row instantiated from its category's template,
//! filled with its identity, vitals, actions, target and footprint.

use super::fields::*;
use super::rows::tile_values_object;
use crate::materialize::js_values::js_string;
use crate::scene::scene_query::EntityCategory;

pub(super) fn scene_entity_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    ents: TableVector<'a, crate::wire::SceneEntity<'a>>,
    category: EntityCategory,
    base_row: v8::Local<'s, v8::ObjectTemplate>,
    npc_network_row: v8::Local<'s, v8::ObjectTemplate>,
) -> Result<(v8::Local<'s, v8::Value>, Vec<v8::Global<v8::Object>>), String> {
    let len = ents.as_ref().map_or(0, |ents| ents.len());
    let arr = v8::Array::new(scope, len as i32);
    let mut rows = Vec::with_capacity(len);
    for (i, ent) in ents.into_iter().flat_map(|ents| ents.iter()).enumerate() {
        let ent = scene_entity_object(scope, &ent, category, base_row, npc_network_row)?;
        rows.push(v8::Global::new(scope, ent));
        push_index(scope, arr, i, ent.into())?;
    }
    Ok((arr.into(), rows))
}

fn scene_entity_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ent: &crate::wire::SceneEntity<'_>,
    category: EntityCategory,
    base_row: v8::Local<'s, v8::ObjectTemplate>,
    npc_network_row: v8::Local<'s, v8::ObjectTemplate>,
) -> Result<v8::Local<'s, v8::Object>, String> {
    // The template creates every field as an ordinary data property, so the
    // stores below update a fast-property row instead of growing a dictionary.
    let network = matches!(category, EntityCategory::Npcs) && ent.size() >= 1;
    let template = if network { npc_network_row } else { base_row };
    let o = template
        .new_instance(scope)
        .ok_or_else(|| "v8 entity row instantiate failed".to_string())?;
    entity_identity(scope, o, ent)?;
    entity_vitals(scope, o, ent)?;
    entity_actions(scope, o, ent)?;
    entity_target(scope, o, ent)?;
    entity_footprint(scope, o, ent, category, network)?;
    Ok(o)
}

fn entity_identity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    o: v8::Local<'s, v8::Object>,
    ent: &crate::wire::SceneEntity<'_>,
) -> Result<(), String> {
    set_num(scope, o, "index", ent.index() as f64)?;
    set_num(scope, o, "id", ent.id() as f64)?;
    match ent.name() {
        Some(name) => set_str(scope, o, "name", name)?,
        None => set_null(scope, o, "name")?,
    }
    set_num(scope, o, "x", ent.x() as f64)?;
    set_num(scope, o, "z", ent.z() as f64)?;
    set_num(scope, o, "level", ent.level() as f64)?;
    // ClientAdapter reader.locs() keeps the native flat fields for
    // existing consumers, while compat Loc consumers read the same
    // coordinates through the nested `tile` shape.
    let tile = tile_values_object(scope, ent.x(), ent.z(), ent.level())?;
    set(scope, o, "tile", tile)
}

fn entity_vitals<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    o: v8::Local<'s, v8::Object>,
    ent: &crate::wire::SceneEntity<'_>,
) -> Result<(), String> {
    set_num(scope, o, "distance", ent.distance() as f64)?;
    set_num(scope, o, "health", ent.health() as f64)?;
    set_num(scope, o, "max_health", ent.max_health() as f64)?;
    set_num(scope, o, "totalHealth", ent.max_health() as f64)?;
    set_bool(scope, o, "in_combat", ent.in_combat())?;
    set_bool(scope, o, "animating", ent.animating())
}

fn entity_actions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    o: v8::Local<'s, v8::Object>,
    ent: &crate::wire::SceneEntity<'_>,
) -> Result<(), String> {
    let entity_actions = ent.actions();
    let actions = v8::Array::new(
        scope,
        entity_actions.as_ref().map_or(0, |actions| actions.len()) as i32,
    );
    for (i, action) in entity_actions
        .into_iter()
        .flat_map(|actions| actions.iter())
        .enumerate()
    {
        let a = js_string(scope, action)?;
        push_index(scope, actions, i, a)?;
    }
    set(scope, o, "actions", actions.into())?;
    set_bool(scope, o, "reachable", ent.reachable())?;
    set_bool(scope, o, "reachable_adj", ent.reachable_adj())
}

fn entity_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    o: v8::Local<'s, v8::Object>,
    ent: &crate::wire::SceneEntity<'_>,
) -> Result<(), String> {
    set_num(scope, o, "combat_level", ent.combat_level() as f64)?;
    set_num(scope, o, "target_kind", ent.target_kind() as f64)?;
    set_num(scope, o, "target_index", ent.target_index() as f64)?;
    let face_entity = match ent.target_kind() {
        1 => ent.target_index(),
        2 => ent.target_index().saturating_add(32_768),
        _ => -1,
    };
    set_num(scope, o, "faceEntity", face_entity as f64)
}

fn entity_footprint<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    o: v8::Local<'s, v8::Object>,
    ent: &crate::wire::SceneEntity<'_>,
    category: EntityCategory,
    network: bool,
) -> Result<(), String> {
    // PlayerSnapshot has no network fields (ClientAdapter.ts:254-261).
    // Keep the legacy common-row values; player path heads stay native-only.
    let (public_size, public_nx, public_nz) = match category {
        EntityCategory::Players => (0, 0, 0),
        EntityCategory::Npcs | EntityCategory::Locs | EntityCategory::Ground => {
            (ent.size(), ent.nx(), ent.nz())
        }
    };
    set_num(scope, o, "size", public_size as f64)?;
    set_num(scope, o, "nx", public_nx as f64)?;
    set_num(scope, o, "nz", public_nz as f64)?;
    if network {
        // Frozen `ClientAdapter.ts:243,879`: the route-head centre is the
        // posted SW route origin plus half the NPC footprint.
        let offset = ent.size() / 2;
        set_num(
            scope,
            o,
            "network_x",
            ent.nx().saturating_add(offset) as f64,
        )?;
        set_num(
            scope,
            o,
            "network_z",
            ent.nz().saturating_add(offset) as f64,
        )?;
    }
    if matches!(category, EntityCategory::Ground) {
        let count = match ent.ground_count() {
            Some(count) => num(scope, count as f64),
            None => v8::undefined(scope).into(),
        };
        set(scope, o, "count", count)?;
    }
    Ok(())
}
