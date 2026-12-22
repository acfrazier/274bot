//! The scene entity lists: each entity is a row instantiated from its category's template,
//! filled with its identity, vitals, actions, target and footprint.

use super::fields::*;
use super::rows::tile_values_object;
use crate::js_engine::{Obj, RootObj, Scope, Val};
use crate::materialize::js_values::js_string;
use crate::scene::scene_query::EntityCategory;

pub(super) fn scene_entity_array<'js, 'a>(
    scope: &Scope<'js>,
    ents: TableVector<'a, crate::wire::SceneEntity<'a>>,
    category: EntityCategory,
) -> Result<(Val<'js>, Vec<RootObj>), String> {
    let len = ents.as_ref().map_or(0, |ents| ents.len());
    let arr = scope
        .new_array()
        .map_err(|_| "js array allocation failed".to_string())?;
    let mut rows = Vec::with_capacity(len);
    for (i, ent) in ents.into_iter().flat_map(|ents| ents.iter()).enumerate() {
        let ent = scene_entity_object(scope, &ent, category)?;
        rows.push(RootObj::new(scope, ent.clone()));
        push_index(scope, &arr, i, ent.into_val())?;
    }
    Ok((arr.into_val(), rows))
}

fn scene_entity_object<'js>(
    scope: &Scope<'js>,
    ent: &crate::wire::SceneEntity<'_>,
    category: EntityCategory,
) -> Result<Obj<'js>, String> {
    let network = matches!(category, EntityCategory::Npcs) && ent.size() >= 1;
    let o = scope
        .new_object()
        .map_err(|_| "js entity row instantiate failed".to_string())?;
    entity_identity(scope, &o, ent)?;
    entity_vitals(scope, &o, ent)?;
    entity_actions(scope, &o, ent)?;
    entity_target(scope, &o, ent)?;
    entity_footprint(scope, &o, ent, category, network)?;
    Ok(o)
}

fn own<'js>(scope: &Scope<'js>, o: &Obj<'js>, key: &str, value: Val<'js>) -> Result<(), String> {
    o.create_data_property(scope, key, value)
        .map_err(|_| format!("js object set failed for {key:?}"))
}

fn own_num<'js>(scope: &Scope<'js>, o: &Obj<'js>, key: &str, value: f64) -> Result<(), String> {
    own(scope, o, key, num(scope, value))
}

fn own_bool<'js>(scope: &Scope<'js>, o: &Obj<'js>, key: &str, value: bool) -> Result<(), String> {
    own(scope, o, key, scope.bool(value))
}

fn own_str<'js>(scope: &Scope<'js>, o: &Obj<'js>, key: &str, value: &str) -> Result<(), String> {
    own(scope, o, key, js_string(scope, value)?)
}

fn entity_identity<'js>(
    scope: &Scope<'js>,
    o: &Obj<'js>,
    ent: &crate::wire::SceneEntity<'_>,
) -> Result<(), String> {
    own_num(scope, o, "index", ent.index() as f64)?;
    own_num(scope, o, "id", ent.id() as f64)?;
    match ent.name() {
        Some(name) => own_str(scope, o, "name", name)?,
        None => own(scope, o, "name", scope.null())?,
    }
    own_num(scope, o, "x", ent.x() as f64)?;
    own_num(scope, o, "z", ent.z() as f64)?;
    own_num(scope, o, "level", ent.level() as f64)?;
    let tile = tile_values_object(scope, ent.x(), ent.z(), ent.level())?;
    own(scope, o, "tile", tile)
}

fn entity_vitals<'js>(
    scope: &Scope<'js>,
    o: &Obj<'js>,
    ent: &crate::wire::SceneEntity<'_>,
) -> Result<(), String> {
    own_num(scope, o, "distance", ent.distance() as f64)?;
    own_num(scope, o, "health", ent.health() as f64)?;
    own_num(scope, o, "max_health", ent.max_health() as f64)?;
    own_num(scope, o, "totalHealth", ent.max_health() as f64)?;
    own_bool(scope, o, "in_combat", ent.in_combat())?;
    own_bool(scope, o, "animating", ent.animating())
}

fn entity_actions<'js>(
    scope: &Scope<'js>,
    o: &Obj<'js>,
    ent: &crate::wire::SceneEntity<'_>,
) -> Result<(), String> {
    let entity_actions = ent.actions();
    let actions = scope
        .new_array()
        .map_err(|_| "js array allocation failed".to_string())?;
    for (i, action) in entity_actions
        .into_iter()
        .flat_map(|actions| actions.iter())
        .enumerate()
    {
        let a = js_string(scope, action)?;
        push_index(scope, &actions, i, a)?;
    }
    let actions_val = actions.into_val();
    own(scope, o, "actions", actions_val.clone())?;
    own(scope, o, "ops", actions_val)?;
    own_bool(scope, o, "reachable", ent.reachable())?;
    own_bool(scope, o, "reachable_adj", ent.reachable_adj())
}

fn entity_target<'js>(
    scope: &Scope<'js>,
    o: &Obj<'js>,
    ent: &crate::wire::SceneEntity<'_>,
) -> Result<(), String> {
    own_num(scope, o, "combat_level", ent.combat_level() as f64)?;
    own_num(scope, o, "target_kind", ent.target_kind() as f64)?;
    own_num(scope, o, "target_index", ent.target_index() as f64)?;
    let face_entity = match ent.target_kind() {
        1 => ent.target_index(),
        2 => ent.target_index().saturating_add(32_768),
        _ => -1,
    };
    own_num(scope, o, "faceEntity", face_entity as f64)
}

fn entity_footprint<'js>(
    scope: &Scope<'js>,
    o: &Obj<'js>,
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
    own_num(scope, o, "size", public_size as f64)?;
    own_num(scope, o, "nx", public_nx as f64)?;
    own_num(scope, o, "nz", public_nz as f64)?;
    if network {
        let offset = ent.size() / 2;
        own_num(
            scope,
            o,
            "network_x",
            ent.nx().saturating_add(offset) as f64,
        )?;
        own_num(
            scope,
            o,
            "network_z",
            ent.nz().saturating_add(offset) as f64,
        )?;
    }
    if matches!(category, EntityCategory::Ground) {
        let count = match ent.ground_count() {
            Some(count) => num(scope, count as f64),
            None => scope.undefined(),
        };
        own(scope, o, "count", count)?;
    }
    Ok(())
}
