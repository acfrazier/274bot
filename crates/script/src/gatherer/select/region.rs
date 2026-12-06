//! Placement geometry, arrival and avoid-window helpers shared by the selection passes.

use super::{AvoidedTile, NPC_VIEW_RADIUS, RESOURCE_APPROACH_RADIUS};
use crate::gatherer::area::WorkArea;
use api::gather_methods::{GatherSkill, GatherSpot, SceneRegionInput};
use api::selected::{EntityId, Knowledge};
use api::snapshot::{SnapshotView, WorldStateView, WorldTile};

pub(super) fn region_visible(bounds: SceneRegionInput, here: WorldTile) -> bool {
    bounds.level == here.level
        && [bounds.min_x, bounds.max_x]
            .into_iter()
            .all(|x| x.abs_diff(here.x) <= NPC_VIEW_RADIUS)
        && [bounds.min_z, bounds.max_z]
            .into_iter()
            .all(|z| z.abs_diff(here.z) <= NPC_VIEW_RADIUS)
}

pub(crate) fn resource_arrived(
    snapshot: Option<SnapshotView<'_>>,
    entity: EntityId,
    target: WorldTile,
) -> bool {
    let Some(snapshot) = snapshot else {
        return false;
    };
    let Some(player) = snapshot.local_player() else {
        return false;
    };
    crate::reach_rules::arrived(
        snapshot,
        player.value.player.network,
        target,
        i32::from(RESOURCE_APPROACH_RADIUS),
        match entity {
            EntityId::Loc(id) => Some(id),
            _ => None,
        },
    )
}

pub(super) fn has_area_arrival(
    collision: Option<nav_planner::contract::CollisionView<'_>>,
    stand: WorldTile,
) -> bool {
    collision.is_none_or(|view| view.area_has_goal(stand, RESOURCE_APPROACH_RADIUS))
}

pub(super) fn movement_bounds(spot: &GatherSpot) -> Option<SceneRegionInput> {
    match &spot.movement {
        Knowledge::Known(Some(region)) => Some(*region),
        Knowledge::Known(None) => Some(SceneRegionInput {
            min_x: spot.origin.x,
            min_z: spot.origin.z,
            max_x: spot.origin.x,
            max_z: spot.origin.z,
            level: spot.origin.level,
        }),
        Knowledge::Partial { .. } | Knowledge::Unknown(_) => None,
    }
}

pub(super) fn fishing_spot_eligible(spot: &GatherSpot, area: WorkArea) -> bool {
    movement_bounds(spot).is_some_and(|bounds| regions_intersect(bounds, area.region()))
}

pub(super) fn regions_intersect(a: SceneRegionInput, b: SceneRegionInput) -> bool {
    a.level == b.level
        && a.min_x <= b.max_x
        && b.min_x <= a.max_x
        && a.min_z <= b.max_z
        && b.min_z <= a.max_z
}

pub(super) fn region_contains(region: SceneRegionInput, tile: WorldTile) -> bool {
    region.level == tile.level
        && (region.min_x..=region.max_x).contains(&tile.x)
        && (region.min_z..=region.max_z).contains(&tile.z)
}

pub(super) fn region_loaded(region: SceneRegionInput, world: &WorldStateView) -> bool {
    region.level == world.level
        && region.min_x >= world.map_base_x
        && region.max_x < world.map_base_x.saturating_add(104)
        && region.min_z >= world.map_base_z
        && region.max_z < world.map_base_z.saturating_add(104)
}

pub(crate) fn tile_loaded(tile: WorldTile, world: &WorldStateView) -> bool {
    tile.level == world.level
        && tile.x >= world.map_base_x
        && tile.x < world.map_base_x.saturating_add(104)
        && tile.z >= world.map_base_z
        && tile.z < world.map_base_z.saturating_add(104)
}

pub(super) fn is_avoided(tile: WorldTile, avoided: &[AvoidedTile], now: u64) -> bool {
    avoided
        .iter()
        .any(|entry| u64::from(entry.until) > now && entry.tile == tile)
}

pub(super) fn avoid_until(spot: &GatherSpot, skill: GatherSkill, avoided: &[AvoidedTile]) -> u64 {
    avoided
        .iter()
        .filter(|entry| entry.until > 0 && avoid_applies(spot, skill, entry.tile))
        .map(|entry| u64::from(entry.until))
        .max()
        .unwrap_or(0)
}

/// Whether an avoid window at `tile` covers this spot: its whole envelope for a
/// moving fishing spot, its origin otherwise.
fn avoid_applies(spot: &GatherSpot, skill: GatherSkill, tile: WorldTile) -> bool {
    if skill == GatherSkill::Fishing {
        movement_bounds(spot).is_some_and(|bounds| region_contains(bounds, tile))
    } else {
        tile == spot.origin
    }
}

pub(super) fn distance(a: WorldTile, b: WorldTile) -> i64 {
    if a.level != b.level {
        return i64::MAX;
    }
    i64::from((a.x - b.x).abs().max((a.z - b.z).abs()))
}
