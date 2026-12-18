//! Shared world tile coordinates for script page views.

/// A world tile in page coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Tile {
    pub x: i32,
    pub z: i32,
    pub level: i32,
}

impl Tile {
    pub fn new(x: i32, z: i32, level: i32) -> Self {
        Self { x, z, level }
    }

    pub fn equals(self, other: Tile) -> bool {
        self.x == other.x && self.z == other.z && self.level == other.level
    }

    /// Convert to a host [`api::snapshot::WorldTile`].
    pub fn world(self) -> api::snapshot::WorldTile {
        api::snapshot::WorldTile {
            x: self.x,
            z: self.z,
            level: self.level,
        }
    }
}

impl From<api::snapshot::WorldTile> for Tile {
    fn from(tile: api::snapshot::WorldTile) -> Self {
        Self::new(tile.x, tile.z, tile.level)
    }
}

/// Decode an actor's posted south-west path head when `size > 0`.
pub fn network_tile(nx: i32, nz: i32, level: i32, size: i32) -> Option<Tile> {
    (size > 0).then_some(Tile {
        x: nx,
        z: nz,
        level,
    })
}
