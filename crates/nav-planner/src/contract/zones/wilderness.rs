//! Wilderness membership and multi-combat views.

use api_read::snapshot::WorldTile;

use crate::transport::WildernessRules;

/// Wilderness membership and level. No public Vec/grid/index fields.
#[derive(Clone, Copy, Debug)]
pub struct WildernessView<'a> {
    rules: &'a WildernessRules,
}

impl<'a> WildernessView<'a> {
    pub(crate) fn new(rules: &'a WildernessRules) -> Self {
        Self { rules }
    }

    /// Borrowed wilderness rules of the selected pack.
    ///
    /// Added for PvP V0 (PVP-DESIGN-1026 §3.2): the combat tables copy the
    /// rules once per process instead of baking a second wilderness table.
    /// Content: `areas/area_wilderness/configs/wilderness_zones.dbrow`,
    /// formula `areas/area_wilderness/scripts/wilderness_levels.rs2:4-16`.
    pub fn rules(self) -> &'a WildernessRules {
        self.rules
    }

    /// Inclusive `inzone` membership.
    pub fn contains(self, tile: WorldTile) -> bool {
        self.rules.contains(tile)
    }

    /// Content `~wilderness_level(coord)`: 0 outside every zone.
    pub fn level(self, tile: WorldTile) -> i32 {
        self.rules.level(tile)
    }
}

/// Multi-combat map cells of the selected pack (`maps/multiway.csv`).
///
/// Content `map_multiway(coord)` reads the engine's 8x8 zone map
/// (`GameMap.ts:102-105`). A pack built without that file has an empty key
/// list; the view then reports every tile as not known to be single-way, so
/// an absent table never grants a single-way claim. No public key storage.
#[derive(Clone, Copy, Debug)]
pub struct MultiwayView<'a> {
    keys: &'a [u32],
}

impl<'a> MultiwayView<'a> {
    pub(crate) fn new(keys: &'a [u32]) -> Self {
        Self { keys }
    }

    /// A view with no table: [`Self::single_way_around`] is always false.
    pub const fn none() -> Self {
        Self { keys: &[] }
    }

    /// True when the pack carries a multiway table.
    pub fn known(self) -> bool {
        !self.keys.is_empty()
    }

    /// True when every 8x8 map cell within `margin` tiles of `tile` is known
    /// to be outside the multiway table. An absent table, an unpackable tile
    /// or a negative coordinate is false (never a single-way claim).
    pub fn single_way_around(self, tile: WorldTile, margin: u8) -> bool {
        if !self.known() || tile.x < 0 || tile.z < 0 || !(0..4).contains(&tile.level) {
            return false;
        }
        let margin = i32::from(margin);
        let x0 = ((tile.x - margin).max(0)) >> 3;
        let x1 = (tile.x + margin) >> 3;
        let z0 = ((tile.z - margin).max(0)) >> 3;
        let z1 = (tile.z + margin) >> 3;
        for cell_x in x0..=x1 {
            for cell_z in z0..=z1 {
                let origin = WorldTile {
                    x: cell_x << 3,
                    z: cell_z << 3,
                    level: tile.level,
                };
                let Ok(key) = crate::pack::pack_tile_key(origin) else {
                    return false;
                };
                if self.keys.binary_search(&key).is_ok() {
                    return false;
                }
            }
        }
        true
    }
}
