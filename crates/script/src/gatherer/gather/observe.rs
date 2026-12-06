//! Classifying the observed world against a planned gather target.

use super::super::select::TargetPlan;
use api::gather_methods::{known_rows, GatherCatalog, GatherMethod, TargetClass};
use api::selected::{EntityId, Knowledge};
use api::snapshot::{LocView, NpcView, SnapshotView, WorldTile};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::gatherer) enum TargetObservation {
    Active,
    Depleted,
    Hazard,
    Gone,
}

impl TargetObservation {
    pub(super) fn end(self) -> super::GatherEnd {
        match self {
            Self::Active => unreachable!("active targets do not end a gather run"),
            Self::Depleted => super::GatherEnd::Depleted,
            Self::Hazard => super::GatherEnd::Hazard,
            Self::Gone => super::GatherEnd::TargetGone,
        }
    }
}

pub(in crate::gatherer) fn observe_target(
    snapshot: SnapshotView<'_>,
    catalog: &GatherCatalog,
    target: &TargetPlan,
) -> Option<TargetObservation> {
    let locs = snapshot.locs()?;
    let npcs = snapshot.npcs()?;
    let method = catalog.methods().get(usize::from(target.method_index))?;
    Some(classify_target(
        target,
        method,
        locs.value,
        npcs.value,
        catalog.hazard_npcs(),
    ))
}

fn classify_target(
    target: &TargetPlan,
    method: &GatherMethod,
    locs: &[LocView],
    npcs: &[NpcView],
    hazard_npcs: &[i32],
) -> TargetObservation {
    if target_present(target, locs, npcs) {
        return TargetObservation::Active;
    }
    if let Some(observation) = depleted_or_hazard_at(target, method, locs, npcs) {
        return observation;
    }
    if has_hazard_npc(npcs, hazard_npcs, target.tile) {
        TargetObservation::Hazard
    } else {
        TargetObservation::Gone
    }
}

/// Whether the planned loc, object or NPC instance is still where it was selected.
fn target_present(target: &TargetPlan, locs: &[LocView], npcs: &[NpcView]) -> bool {
    match target.entity {
        EntityId::Loc(id) | EntityId::Obj(id) => locs
            .iter()
            .any(|loc| loc.tile == target.tile && loc.id == id),
        EntityId::Npc(type_id) => {
            target.npc_index >= 0
                && npcs.iter().any(|npc| {
                    npc.index == target.npc_index as usize
                        && npc_type(npc) == Some(type_id)
                        && npc.network == target.tile
                })
        }
    }
}

/// The first depleted or hazard placement classification at the target's tile.
fn depleted_or_hazard_at(
    target: &TargetPlan,
    method: &GatherMethod,
    locs: &[LocView],
    npcs: &[NpcView],
) -> Option<TargetObservation> {
    match target.entity {
        EntityId::Loc(_) | EntityId::Obj(_) => locs
            .iter()
            .filter(|loc| loc.tile == target.tile)
            .find_map(|loc| placement_observation(method, EntityId::Loc(loc.id))),
        EntityId::Npc(_) => npcs
            .iter()
            .filter(|npc| npc.network == target.tile)
            .filter_map(npc_type)
            .find_map(|id| placement_observation(method, EntityId::Npc(id))),
    }
}

fn placement_observation(method: &GatherMethod, entity: EntityId) -> Option<TargetObservation> {
    match target_class(method, entity)? {
        TargetClass::Depleted => Some(TargetObservation::Depleted),
        TargetClass::Hazard => Some(TargetObservation::Hazard),
        TargetClass::Resource | TargetClass::Unclassified => None,
    }
}

pub(super) fn target_class(method: &GatherMethod, entity: EntityId) -> Option<TargetClass> {
    known_rows(&method.targets)
        .iter()
        .find(|target| target.entity == entity && matches!(target.respawn, Knowledge::Known(_)))
        .map(|target| target.class)
}

fn npc_type(npc: &NpcView) -> Option<i32> {
    npc.r#type.and_then(|id| i32::try_from(id).ok())
}

fn has_hazard_npc(npcs: &[NpcView], hazard_npcs: &[i32], tile: WorldTile) -> bool {
    npcs.iter()
        .any(|npc| npc.network == tile && is_hazard_type(npc, hazard_npcs))
}

fn is_hazard_type(npc: &NpcView, hazard_npcs: &[i32]) -> bool {
    npc_type(npc).is_some_and(|id| hazard_npcs.contains(&id))
}
