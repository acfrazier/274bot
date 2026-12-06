use nav_planner::tile::Tile;

/// One pending map destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkSelection {
    requested: Tile,
    target: Option<Tile>,
    poi_index: Option<usize>,
}

impl WalkSelection {
    pub(super) fn from_host(selection: host_play::walk_map::Selection) -> Self {
        Self {
            requested: selection.requested,
            target: selection.target,
            poi_index: selection.poi,
        }
    }

    /// Exact tile selected by the operator.
    pub fn requested(self) -> Tile {
        self.requested
    }

    /// Walkable snapped tile, or `None` when the requested tile is blocked.
    pub fn walk_target(self) -> Option<Tile> {
        self.target
    }

    /// Catalogue row that originated this selection, if any.
    pub fn poi_index(self) -> Option<usize> {
        self.poi_index
    }

    /// The selected destination for a walk receipt, using the requested tile
    /// when a blocked selection will be refused by confirmation.
    pub fn reported_destination(self) -> Tile {
        self.target.unwrap_or(self.requested)
    }
}
