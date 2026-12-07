//! Search keys: the tile-only key and the metered resource key the budgeted
//! search indexes records by.
use std::hash::{Hash, Hasher};

use api_read::snapshot::WorldTile;

pub(in crate::router) trait SearchKey: Copy + Eq + Hash {
    fn tile(self) -> WorldTile;
    fn at(self, tile: WorldTile) -> Self;
    fn tie(self) -> u32;
    fn from_parts(tile: WorldTile, tie: u32) -> Self;
}

impl SearchKey for WorldTile {
    fn tile(self) -> WorldTile {
        self
    }
    fn at(self, tile: WorldTile) -> Self {
        tile
    }
    fn tie(self) -> u32 {
        0
    }
    fn from_parts(tile: WorldTile, _: u32) -> Self {
        tile
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::router) struct ResourceKey {
    tile: WorldTile,
    balance: u32,
}

impl Hash for ResourceKey {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        let mut bytes = [0; 16];
        bytes[..4].copy_from_slice(&self.tile.x.to_ne_bytes());
        bytes[4..8].copy_from_slice(&self.tile.z.to_ne_bytes());
        bytes[8..12].copy_from_slice(&self.tile.level.to_ne_bytes());
        bytes[12..].copy_from_slice(&self.balance.to_ne_bytes());
        state.write(&bytes);
    }
}

impl SearchKey for ResourceKey {
    fn tile(self) -> WorldTile {
        self.tile
    }
    fn at(self, tile: WorldTile) -> Self {
        Self { tile, ..self }
    }
    fn tie(self) -> u32 {
        self.balance
    }
    fn from_parts(tile: WorldTile, balance: u32) -> Self {
        Self { tile, balance }
    }
}
