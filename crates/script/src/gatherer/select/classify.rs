//! Placement classification: whether a loc or moving fishing spot is live,
//! depleted, hazardous, avoided, unloaded or absent in the current scene.

use super::catalog::{known_targets, npc_type_id};
use super::region::{
    is_avoided, movement_bounds, region_contains, region_loaded, region_visible, tile_loaded,
};
use super::{AvoidedTile, PlacementClass, PlacementScene};
use api::gather_methods::{GatherMethod, GatherSpot, GatherTarget, SceneRegionInput, TargetClass};
use api::selected::{EntityId, Knowledge};
use api::snapshot::{NpcView, WorldTile};

/// Classify one fixed loc placement against the scene and its content-derived
/// replacement ids. Placements outside the observed rectangle are approached,
/// not treated as absent or depleted.
pub(super) fn classify_placement(
    spot: &GatherSpot,
    method: &GatherMethod,
    scene: PlacementScene<'_>,
    avoided: &[AvoidedTile],
    now: u64,
) -> PlacementClass {
    let PlacementScene {
        world,
        locs,
        npcs,
        hazard_npcs,
    } = scene;
    if is_avoided(spot.origin, avoided, now) {
        return PlacementClass::Avoided;
    }
    if !tile_loaded(spot.origin, world) {
        return PlacementClass::Unloaded;
    }
    let Some(targets) = known_targets(method) else {
        return PlacementClass::Absent;
    };
    for loc in locs.iter().filter(|loc| loc.tile == spot.origin) {
        let Some(target) = targets.iter().find(|target| {
            matches!(target.respawn, Knowledge::Known(_))
                && matches!(target.entity, EntityId::Loc(id) if id == loc.id)
        }) else {
            continue;
        };
        return match target.class {
            TargetClass::Resource => PlacementClass::Live,
            TargetClass::Depleted => PlacementClass::Depleted,
            TargetClass::Hazard => PlacementClass::Hazard,
            TargetClass::Unclassified => PlacementClass::Absent,
        };
    }
    if has_hazard_npc(npcs, hazard_npcs, spot.origin) {
        return PlacementClass::Hazard;
    }
    PlacementClass::Absent
}

pub(super) fn classify_fishing_placement(
    spot: &GatherSpot,
    method: &GatherMethod,
    scene: PlacementScene<'_>,
    here: WorldTile,
    avoided: &[AvoidedTile],
    now: u64,
) -> PlacementClass {
    if matches!(spot.entity, EntityId::Loc(_)) {
        return classify_placement(spot, method, scene, avoided, now);
    }
    let PlacementScene {
        world,
        npcs,
        hazard_npcs,
        ..
    } = scene;
    let Some(bounds) = movement_bounds(spot) else {
        return PlacementClass::Absent;
    };
    // Live actors were considered first. An exclusion or hazard in the
    // observed part of a moving spot's envelope says nothing about the rest.
    if !region_loaded(bounds, world) || !region_visible(bounds, here) {
        return PlacementClass::Unloaded;
    }
    if avoided
        .iter()
        .any(|entry| u64::from(entry.until) > now && region_contains(bounds, entry.tile))
    {
        return PlacementClass::Avoided;
    }
    let Some(targets) = known_targets(method) else {
        return PlacementClass::Absent;
    };
    moving_npc_class(npcs, hazard_npcs, bounds, spot, targets)
}

/// The class of a moving spot from the actors inside its envelope: a depleted
/// or hazard actor first, then the live resource, else absent.
fn moving_npc_class(
    npcs: &[NpcView],
    hazard_npcs: &[i32],
    bounds: SceneRegionInput,
    spot: &GatherSpot,
    targets: &[GatherTarget],
) -> PlacementClass {
    for npc in npcs
        .iter()
        .filter(|npc| region_contains(bounds, npc.network))
    {
        if let Some(class) = depleted_or_hazard_npc(npc, targets, hazard_npcs) {
            return class;
        }
    }
    if npcs
        .iter()
        .any(|npc| npc_resource_live(npc, bounds, spot, targets))
    {
        return PlacementClass::Live;
    }
    PlacementClass::Absent
}

/// The first depleted or hazard classification a moving NPC of this type gives,
/// or `None` when the actor is neither (or has no usable type).
pub(super) fn depleted_or_hazard_npc(
    npc: &NpcView,
    targets: &[GatherTarget],
    hazard_npcs: &[i32],
) -> Option<PlacementClass> {
    let id = npc_type_id(npc)?;
    if let Some(target) = targets.iter().find(|target| {
        matches!(target.respawn, Knowledge::Known(_))
            && target.entity == EntityId::Npc(id)
            && matches!(target.class, TargetClass::Depleted | TargetClass::Hazard)
    }) {
        return Some(match target.class {
            TargetClass::Depleted => PlacementClass::Depleted,
            TargetClass::Hazard => PlacementClass::Hazard,
            TargetClass::Resource | TargetClass::Unclassified => unreachable!(),
        });
    }
    hazard_npcs.contains(&id).then_some(PlacementClass::Hazard)
}

/// Whether this actor is inside the spot's envelope and is a live resource of the spot's type.
pub(super) fn npc_resource_live(
    npc: &NpcView,
    bounds: SceneRegionInput,
    spot: &GatherSpot,
    targets: &[GatherTarget],
) -> bool {
    if !region_contains(bounds, npc.network) {
        return false;
    }
    let Some(id) = npc_type_id(npc) else {
        return false;
    };
    spot.entity == EntityId::Npc(id)
        && targets.iter().any(|target| {
            target.entity == EntityId::Npc(id)
                && target.class == TargetClass::Resource
                && matches!(target.respawn, Knowledge::Known(_))
        })
}

pub(super) fn has_hazard_npc(npcs: &[NpcView], hazard_npcs: &[i32], tile: WorldTile) -> bool {
    npcs.iter()
        .any(|npc| npc.network == tile && is_hazard_npc(npc, hazard_npcs))
}

pub(super) fn is_hazard_npc(npc: &NpcView, hazard_npcs: &[i32]) -> bool {
    npc_type_id(npc).is_some_and(|id| hazard_npcs.contains(&id))
}
