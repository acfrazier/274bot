//! Tile-visibility queries against the bound LOD selection.

use nav_planner::map::identity::ImageIdentity;
use nav_planner::map::spatial::{select_lod, TileKey, View, VisibleTiles, TEXTURE_CAP};

use super::gpu::TerrainSlot;

pub(super) fn vis_contains(vis: VisibleTiles, key: TileKey) -> bool {
    key.plane == vis.plane
        && key.lod == vis.lod
        && key.x >= vis.min_x
        && key.x <= vis.max_x
        && key.z >= vis.min_z
        && key.z <= vis.max_z
}

pub(super) fn prefetch_contains(vis: VisibleTiles, key: TileKey) -> bool {
    key.plane == vis.plane
        && key.lod == vis.lod
        && key.x >= vis.min_x.saturating_sub(1)
        && key.x <= vis.max_x.saturating_add(1)
        && key.z >= vis.min_z.saturating_sub(1)
        && key.z <= vis.max_z.saturating_add(1)
}

fn slot_has_key(slots: &[TerrainSlot], key: TileKey) -> bool {
    slots.iter().any(|slot| slot.key == key)
}

pub(super) fn slot_covers(slots: &[TerrainSlot], identity: ImageIdentity, key: TileKey) -> bool {
    slots
        .iter()
        .any(|slot| slot.identity == identity && slot.key == key)
}

/// Whether every visible key already has a slot for `identity`.
pub(super) fn all_visible_resolved(
    slots: &[TerrainSlot],
    identity: ImageIdentity,
    tiles: VisibleTiles,
) -> bool {
    tiles.keys().all(|key| slot_covers(slots, identity, key))
}

/// Number of terrain slots falling within the visible tile range.
pub(super) fn count_visible_slots(
    slots: &[TerrainSlot],
    identity: ImageIdentity,
    tiles: VisibleTiles,
) -> usize {
    slots
        .iter()
        .filter(|slot| slot.identity == identity && vis_contains(tiles, slot.key))
        .count()
}

pub(super) fn has_missing_visible(slots: &[TerrainSlot], vis: VisibleTiles) -> bool {
    vis.keys().any(|key| !slot_has_key(slots, key))
}

pub(super) fn select_visible(view: View) -> Option<VisibleTiles> {
    select_lod(view, TEXTURE_CAP).ok()
}
