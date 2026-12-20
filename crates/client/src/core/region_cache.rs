//! Process-wide shared scene base for one built region, plus the per-bot
//! loc overlay that records what changed since that build.
//!
//! A headless bot needs only the simulation result of `mapBuild`: heights,
//! map flags, the four collision planes and which loc occupies each tile
//! layer. Those are a pure function of the map squares, the loc table and
//! the low-memory build level, so every bot in the same region shares one
//! immutable [`SharedRegionBase`]. Bots never mutate it: collision planes
//! are copy-on-write `Arc`s and loc changes land in the bot's own
//! [`LocOverlay`], which holds only the tiles whose loc state differs from
//! the base.
//!
//! The base is extracted from a full [`World`] build, so its tile state is
//! exactly what the world held after `finish_build`. The overlay replays
//! the same `World` operations (`del_*`, `set_*`, `add_scenery`) on a
//! per-tile copy, including the five-sprite limit and the sprite level that
//! `del_sprite` reads, so queries answer as the world would.

use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use crate::config::Cache;
use crate::core::build::{DecorGeometry, LocPlacer, Placement, SceneryFootprint};
use crate::core::world::LevelHeightmaps;
use crate::core::World;
use crate::dash3d::{BuildArea, CollisionMap};
use crate::io::ClientRevision;

const SIZE: usize = BuildArea::SIZE as usize;
const LEVELS: usize = BuildArea::LEVELS as usize;
/// Strong recently-used regions kept after their last bot leaves, so a bot
/// that walks back into a region reuses it.
const RECENT_REGIONS: usize = 12;
/// `World::set_sprite` refuses a tile that already holds this many sprites.
const MAX_TILE_SPRITES: usize = 5;

/// Map flags `mapl[level][x][z]` as `Client` stores them.
pub type MapFlags = Vec<Vec<Vec<u8>>>;

/// One wall, wall-decoration or ground-decoration occupant: its typecode and
/// the low byte of `typecode2` (`(angle << 6) | shape`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocWord {
    pub typecode: i32,
    pub info: u8,
}

/// One scene sprite reference on a tile, as `World` sprites carry it. A
/// multi-tile sprite is referenced from every tile it spans; `level` is the
/// sprite's own level, which `World::del_sprite` walks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SceneSprite {
    pub typecode: i32,
    pub info: u8,
    pub level: i8,
    pub min_x: u8,
    pub min_z: u8,
    pub max_x: u8,
    pub max_z: u8,
}

impl SceneSprite {
    /// `get_scene`'s match: a loc sprite whose footprint starts on the tile.
    fn anchored_at(&self, x: i32, z: i32) -> bool {
        (self.typecode >> 29) & 0x3 == 2 && i32::from(self.min_x) == x && i32::from(self.min_z) == z
    }

    fn word(&self) -> LocWord {
        LocWord {
            typecode: self.typecode,
            info: self.info,
        }
    }
}

/// The complete loc state of one primary tile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TileLocs {
    pub wall: Option<LocWord>,
    pub decor: Option<LocWord>,
    pub ground_decor: Option<LocWord>,
    /// Sprite references in the tile's slot order.
    pub sprites: Vec<SceneSprite>,
}

/// Storage slots, ordered as the snapshot sweep reads a tile.
mod slot {
    pub const WALL: u8 = 0;
    pub const SPRITE: u8 = 1;
    pub const GROUND_DECOR: u8 = 2;
    pub const WALL_DECOR: u8 = 3;
}

/// One static loc slot of a tile. For wall, wall-decoration and
/// ground-decoration slots `value` is the typecode; for sprite slots it is
/// the index into [`SharedRegionBase`]'s sprite table.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackedStaticLoc {
    pub x: u8,
    pub z: u8,
    /// Bits 0..2: post-`push_down` level. Bits 2..4: storage slot.
    pub level_layer: u8,
    pub info: u8,
    pub value: i32,
}

impl PackedStaticLoc {
    fn level(&self) -> usize {
        usize::from(self.level_layer & 0x3)
    }

    fn slot(&self) -> u8 {
        (self.level_layer >> 2) & 0x3
    }

    fn sort_key(&self) -> u32 {
        ((self.level() as u32) << 18)
            | (u32::from(self.x) << 10)
            | (u32::from(self.z) << 2)
            | u32::from(self.slot())
    }
}

/// Everything that determines a region build's simulation result.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RegionKey {
    /// `Arc::as_ptr` of the loc table; the base also keeps a `Weak` to it so
    /// a reused address never matches a dead table.
    pub cache_identity: usize,
    pub revision: ClientRevision,
    pub centre_zone_x: i32,
    pub centre_zone_z: i32,
    /// `lowmem` after the underground-pass override.
    pub effective_lowmem: bool,
    /// `minusedlevel` in low memory, otherwise 0.
    pub build_level: u8,
    /// Digest of the map-square ids and their land/loc bytes.
    pub data_digest: u64,
}

impl RegionKey {
    /// Digest of the requested squares and their parked bytes.
    pub fn digest(
        index: &[i32],
        ground_file: &[i32],
        location_file: &[i32],
        ground: &[Option<Vec<u8>>],
        location: &[Option<Vec<u8>>],
    ) -> u64 {
        let mut hasher = std::hash::DefaultHasher::new();
        index.hash(&mut hasher);
        ground_file.hash(&mut hasher);
        location_file.hash(&mut hasher);
        ground.hash(&mut hasher);
        location.hash(&mut hasher);
        hasher.finish()
    }
}

/// Inputs extracted from a just-built world into a [`SharedRegionBase`].
pub(crate) struct RegionExtractSpec<'a> {
    pub key: Option<RegionKey>,
    pub params: (bool, i32),
    pub cache: &'a Arc<Cache>,
    pub world: &'a World,
    pub collision: [Arc<CollisionMap>; 4],
    pub groundh: LevelHeightmaps,
    pub mapl: MapFlags,
}

/// The immutable simulation result of one region build.
pub struct SharedRegionBase {
    key: Option<RegionKey>,
    /// `(effective_lowmem, build_level)` of the build this came from; `None`
    /// for the pre-build and logout states, which have no squares.
    params: Option<(bool, i32)>,
    cache: Weak<Cache>,
    /// Heights `[4][105][105]` after the load and fade passes.
    pub groundh: Arc<LevelHeightmaps>,
    /// Map flags `[4][104][104]`.
    pub mapl: Arc<MapFlags>,
    /// Collision planes after the loc and `MapFlag::BLOCK` passes.
    pub base_collision: [Arc<CollisionMap>; 4],
    static_locs: Box<[PackedStaticLoc]>,
    /// `row_offsets[level * 104 + x]..row_offsets[level * 104 + x + 1]`
    /// slices the entries of column `(level, x)`.
    row_offsets: Box<[u32; LEVELS * SIZE + 1]>,
    sprites: Box<[SceneSprite]>,
}

fn in_area(level: i32, x: i32, z: i32) -> bool {
    (0..LEVELS as i32).contains(&level)
        && (0..SIZE as i32).contains(&x)
        && (0..SIZE as i32).contains(&z)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_static_loc_is_eight_bytes() {
        assert_eq!(std::mem::size_of::<PackedStaticLoc>(), 8);
        assert_eq!(std::mem::size_of::<SceneSprite>(), 12);
    }
}

mod base;
mod overlay;
mod registry;
mod sink;
mod sweep;

pub use overlay::{LocOverlay, TileView};
pub(crate) use registry::{lookup_region, publish_region};
pub use sink::OverlaySink;
pub use sweep::for_each_loc_on_level;
