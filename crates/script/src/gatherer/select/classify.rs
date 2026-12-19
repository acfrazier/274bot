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
use std::collections::{HashMap, HashSet};

/// One-pass scene index built once per `Scan` so each fixed placement lookup
/// is O(1) instead of rescanning all `locs` and `npcs` per spot.
pub(super) struct SceneIndex {
    locs_by_tile: HashMap<WorldTile, Vec<i32>>,
    hazard_tiles: HashSet<WorldTile>,
}

impl SceneIndex {
    pub(super) fn build(scene: PlacementScene<'_>) -> Self {
        let mut locs_by_tile: HashMap<WorldTile, Vec<i32>> = HashMap::new();
        for loc in scene.locs {
            locs_by_tile.entry(loc.tile).or_default().push(loc.id);
        }
        let mut hazard_tiles = HashSet::new();
        if !scene.hazard_npcs.is_empty() {
            for npc in scene.npcs {
                if is_hazard_npc(npc, scene.hazard_npcs) {
                    hazard_tiles.insert(npc.network);
                }
            }
        }
        Self {
            locs_by_tile,
            hazard_tiles,
        }
    }
}

fn classify_loc_ids(loc_ids: &[i32], targets: &[GatherTarget]) -> Option<PlacementClass> {
    for &loc_id in loc_ids {
        let Some(target) = targets.iter().find(|target| {
            matches!(target.respawn, Knowledge::Known(_))
                && matches!(target.entity, EntityId::Loc(id) if id == loc_id)
        }) else {
            continue;
        };
        return Some(match target.class {
            TargetClass::Resource => PlacementClass::Live,
            TargetClass::Depleted => PlacementClass::Depleted,
            TargetClass::Hazard => PlacementClass::Hazard,
            TargetClass::Unclassified => PlacementClass::Absent,
        });
    }
    None
}

/// Classify one fixed loc placement against a pre-indexed scene.
pub(super) fn classify_placement_indexed(
    spot: &GatherSpot,
    method: &GatherMethod,
    scene: PlacementScene<'_>,
    index: &SceneIndex,
    avoided: &[AvoidedTile],
    now: u64,
) -> PlacementClass {
    if is_avoided(spot.origin, avoided, now) {
        return PlacementClass::Avoided;
    }
    if !tile_loaded(spot.origin, scene.world) {
        return PlacementClass::Unloaded;
    }
    let Some(targets) = known_targets(method) else {
        return PlacementClass::Absent;
    };
    if let Some(loc_ids) = index.locs_by_tile.get(&spot.origin) {
        if let Some(class) = classify_loc_ids(loc_ids, targets) {
            return class;
        }
    }
    if index.hazard_tiles.contains(&spot.origin) {
        return PlacementClass::Hazard;
    }
    PlacementClass::Absent
}

pub(super) struct FishingClassifyCtx<'a> {
    pub(super) scene: PlacementScene<'a>,
    pub(super) index: &'a SceneIndex,
    pub(super) here: WorldTile,
    pub(super) avoided: &'a [AvoidedTile],
    pub(super) now: u64,
}

pub(super) fn classify_fishing_placement(
    spot: &GatherSpot,
    method: &GatherMethod,
    ctx: FishingClassifyCtx<'_>,
) -> PlacementClass {
    let FishingClassifyCtx {
        scene,
        index,
        here,
        avoided,
        now,
    } = ctx;
    if matches!(spot.entity, EntityId::Loc(_)) {
        return classify_placement_indexed(spot, method, scene, index, avoided, now);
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

pub(super) fn is_hazard_npc(npc: &NpcView, hazard_npcs: &[i32]) -> bool {
    npc_type_id(npc).is_some_and(|id| hazard_npcs.contains(&id))
}
