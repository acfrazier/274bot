//! Port of `~/experiments/Server/webclient/src/client/ClientBuild.ts` — the
//! map-build scratch arrays and the ground decode (`loadGround`, plus the
//! perlin-noise terrain fallback it calls). The scene build
//! (`loadLocations`/`addLoc`) is ported here too, as is `finishBuild`
//! (the light/occlusion passes) and `fadeAdjacent`. `loadLocations` writes
//! into the `World`/`CollisionMap`s of the owning `Client`, and `addLoc`
//! records the per-tile shadow/occlusion bits `finishBuild` consumes.
//!
//! `loadGround` writes the client's `groundh` and `mapl` directly (the TS
//! passes its `Client.groundh`/`Client.mapl` references into the
//! constructor); the per-build floor arrays live on this struct as in TS,
//! and so do the `shadow`/`mapo` scratch grids (`finishBuild` reads them).
use std::sync::Arc;

use crate::config::{Cache, CornerHeights, LocType};
use crate::core::region_cache::LocWord;
use crate::core::world::LevelHeightmaps;
use crate::core::World;
use crate::dash3d::{
    BuildArea, CollisionMap, GroundStamp, LocAngle, LocShape, MapFlag, OccludeBounds,
    TerrainOverlayShape,
};
use crate::graphics::{Colour, Pix3D};
use crate::io::{OnDemand, Packet};
use crate::map_cache::{terrain_height, visit_land, visit_locations, MapCacheError};

/// `ClientBuild.WSHAPE0` from client-ts.
const WSHAPE0: [i32; 4] = [1, 2, 4, 8];
/// `ClientBuild.WSHAPE1` from client-ts.
const WSHAPE1: [i32; 4] = [16, 32, 64, 128];
/// `ClientBuild.DECORXOF` from client-ts.
const DECORXOF: [i32; 4] = [1, 0, -1, 0];
/// `ClientBuild.DECORZOF` from client-ts.
const DECORZOF: [i32; 4] = [0, -1, 0, 1];

/// Stand-in for JS `Math.random()` (returns `[0, 1)`), seeded from the
/// clock like the other client random stand-ins; `finishBuild`'s
/// hue/lighting jitter is not reproducible in TS either.
pub(crate) fn random_float() -> f64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    ((nanos >> 20) % 1_000_000) as f64 / 1_000_000.0
}

/// The placement data `addLoc`/`changeLocUnchecked` hand to a `World`
/// setter: the loc's base height, its typecodes and the four corner
/// heights its model is fetched with.
#[derive(Clone, Copy, Debug)]
pub struct Placement {
    pub y: i32,
    pub typecode: i32,
    pub typecode2: i32,
    pub heights: CornerHeights,
}

impl Placement {
    pub fn word(&self) -> LocWord {
        LocWord {
            typecode: self.typecode,
            info: self.typecode2 as u8,
        }
    }
}

/// How `World::set_decor` hangs a wall decoration: its offset from the
/// tile centre, its angle and the wall-shape mask it sits on.
#[derive(Clone, Copy, Debug)]
pub struct DecorGeometry {
    pub offset: (i32, i32),
    pub angle: i32,
    pub wshape: i32,
}

/// The tiles `World::add_scenery` spans from its origin tile, and its yaw.
#[derive(Clone, Copy, Debug)]
pub struct SceneryFootprint {
    pub width: i32,
    pub length: i32,
    pub yaw: i32,
}

impl SceneryFootprint {
    /// One tile, unrotated: roofs, ground-level scenery shapes and
    /// diagonal walls.
    pub const SINGLE_TILE: Self = Self {
        width: 1,
        length: 1,
        yaw: 0,
    };
}

/// Where `changeLocUnchecked` places a loc: the 3D [`World`], or a headless
/// bot's loc overlay over its shared region base.
pub trait LocPlacer {
    /// `World::wall_type`, read for the offset wall-decoration width.
    fn placed_wall_type(&self, level: i32, x: i32, z: i32) -> i32;
    /// `World::set_wall`.
    fn place_wall(&mut self, level: i32, x: i32, z: i32, angle1: i32, angle2: i32, p: &Placement);
    /// `World::set_decor`.
    fn place_decor(&mut self, level: i32, x: i32, z: i32, decor: DecorGeometry, p: &Placement);
    /// `World::set_ground_decor`.
    fn place_ground_decor(&mut self, level: i32, x: i32, z: i32, p: &Placement);
    /// `World::add_scenery`; false when the footprint is out of the area or
    /// a tile already holds five sprites.
    fn place_scenery(
        &mut self,
        level: i32,
        x: i32,
        z: i32,
        footprint: SceneryFootprint,
        p: &Placement,
    ) -> bool;
}

impl LocPlacer for World {
    fn placed_wall_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.wall_type(level, x, z)
    }

    fn place_wall(&mut self, level: i32, x: i32, z: i32, angle1: i32, angle2: i32, p: &Placement) {
        self.set_wall(level, x, z, angle1, angle2, p);
    }

    fn place_decor(&mut self, level: i32, x: i32, z: i32, decor: DecorGeometry, p: &Placement) {
        self.set_decor(level, x, z, decor, p);
    }

    fn place_ground_decor(&mut self, level: i32, x: i32, z: i32, p: &Placement) {
        self.set_ground_decor(level, x, z, p);
    }

    fn place_scenery(
        &mut self,
        level: i32,
        x: i32,
        z: i32,
        footprint: SceneryFootprint,
        p: &Placement,
    ) -> bool {
        self.add_scenery(level, x, z, footprint, p)
    }
}

const BUILD_LEVELS: usize = BuildArea::LEVELS as usize;
const BUILD_SIZE: usize = BuildArea::SIZE as usize;
const BUILD_SIZE_PLUS: usize = (BuildArea::SIZE + 1) as usize;

/// Contiguous 3D scratch grid `[LEVELS][SIDE][SIDE]` backed by a single heap
/// allocation instead of `LEVELS * SIDE * SIDE` nested `Vec`s.
pub struct FlatGrid<T, const SIDE: usize> {
    data: Box<[T]>,
}

impl<T: Copy + Default, const SIDE: usize> FlatGrid<T, SIDE> {
    fn new() -> Self {
        Self {
            data: vec![T::default(); BUILD_LEVELS * SIDE * SIDE].into_boxed_slice(),
        }
    }

    #[inline(always)]
    fn plane(&self, level: usize) -> &[[T; SIDE]; SIDE] {
        let start = level * SIDE * SIDE;
        let slice = &self.data[start..start + SIDE * SIDE];
        let (chunks, remainder) = slice.as_chunks::<SIDE>();
        debug_assert!(remainder.is_empty());
        chunks.try_into().expect("plane matches SIDE x SIDE")
    }

    #[inline(always)]
    fn plane_mut(&mut self, level: usize) -> &mut [[T; SIDE]; SIDE] {
        let start = level * SIDE * SIDE;
        let slice = &mut self.data[start..start + SIDE * SIDE];
        let (chunks, remainder) = slice.as_chunks_mut::<SIDE>();
        debug_assert!(remainder.is_empty());
        chunks.try_into().expect("plane matches SIDE x SIDE")
    }
}

impl<T: Copy + Default, const SIDE: usize> std::ops::Index<usize> for FlatGrid<T, SIDE> {
    type Output = [[T; SIDE]; SIDE];

    #[inline(always)]
    fn index(&self, level: usize) -> &Self::Output {
        self.plane(level)
    }
}

impl<T: Copy + Default, const SIDE: usize> std::ops::IndexMut<usize> for FlatGrid<T, SIDE> {
    #[inline(always)]
    fn index_mut(&mut self, level: usize) -> &mut Self::Output {
        self.plane_mut(level)
    }
}

/// One rotated 8x8 chunk copy of a Java 377 instance rebuild: the source
/// plane and chunk origin inside its map square, the destination plane and
/// build-area tile, and the quarter-turn rotation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RegionChunk {
    pub(crate) level: usize,
    pub(crate) destination_x: i32,
    pub(crate) destination_z: i32,
    pub(crate) source_level: i32,
    pub(crate) source_x: i32,
    pub(crate) source_z: i32,
    pub(crate) rotation: i32,
}

/// The scene `addLoc` places locs into: the loc table, the 3D world, and the
/// client's heights and map flags (the TS reads the last two through the
/// `ClientBuild` constructor references).
pub struct LocScene<'a> {
    pub cache: &'a Cache,
    pub world: &'a mut World,
    pub groundh: &'a LevelHeightmaps,
    pub mapl: &'a [Vec<Vec<u8>>],
}

/// One decoded loc for `addLoc`/`changeLocUnchecked`: its level and
/// build-area tile, loc id, shape and angle.
#[derive(Clone, Copy, Debug)]
pub struct LocInstance {
    pub level: i32,
    pub x: i32,
    pub z: i32,
    pub id: i32,
    pub shape: i32,
    pub angle: i32,
}

/// Placement parameters for [`ClientBuild::change_loc_unchecked`].
#[derive(Clone, Copy, Debug)]
pub struct LocChangeSpec {
    pub placed: LocInstance,
    pub true_level: i32,
    pub loop_cycle: i32,
}

#[derive(Clone, Copy)]
pub(super) struct PreparedLoc {
    instance: LocInstance,
    placement: Placement,
    heights: CornerHeights,
    morph: bool,
}

impl PreparedLoc {
    fn new_add(cache: &Cache, instance: LocInstance, groundh: &LevelHeightmaps) -> Self {
        let LocInstance {
            level,
            x,
            z,
            id: loc_id,
            shape,
            angle,
        } = instance;
        let height_sw = groundh[level as usize][x as usize][z as usize];
        let height_se = groundh[level as usize][(x + 1) as usize][z as usize];
        let height_ne = groundh[level as usize][(x + 1) as usize][(z + 1) as usize];
        let height_nw = groundh[level as usize][x as usize][(z + 1) as usize];
        let y = (height_sw + height_se + height_ne + height_nw) >> 2;
        let loc = cache.loc(loc_id as usize);
        let morph = cache.loc_has_morph(loc_id as usize);
        let mut typecode = x
            .wrapping_add(z << 7)
            .wrapping_add(loc_id << 14)
            .wrapping_add(0x40000000);
        if !loc.active {
            typecode = typecode.wrapping_add(i32::MIN);
        }
        let heights = CornerHeights {
            sw: height_sw,
            se: height_se,
            ne: height_ne,
            nw: height_nw,
        };
        let placement = Placement {
            y,
            typecode,
            typecode2: ((angle << 6) + shape).wrapping_shl(24) >> 24,
            heights,
        };
        PreparedLoc {
            instance,
            placement,
            heights,
            morph,
        }
    }

    fn new_change(
        cache: &Cache,
        instance: LocInstance,
        groundh: &LevelHeightmaps,
        true_level: i32,
    ) -> Self {
        let LocInstance {
            x,
            z,
            id: loc_id,
            shape,
            angle,
            ..
        } = instance;
        let height_sw = groundh[true_level as usize][x as usize][z as usize];
        let height_se = groundh[true_level as usize][(x + 1) as usize][z as usize];
        let height_nw = groundh[true_level as usize][(x + 1) as usize][(z + 1) as usize];
        let height_ne = groundh[true_level as usize][x as usize][(z + 1) as usize];
        let y = (height_sw + height_se + height_nw + height_ne) >> 2;
        let loc = cache.loc(loc_id as usize);
        let morph = cache.loc_has_morph(loc_id as usize);
        let mut typecode = x
            .wrapping_add(z << 7)
            .wrapping_add(loc_id << 14)
            .wrapping_add(0x40000000);
        if !loc.active {
            typecode = typecode.wrapping_add(i32::MIN);
        }
        let heights = CornerHeights {
            sw: height_sw,
            se: height_se,
            ne: height_ne,
            nw: height_nw,
        };
        let placement = Placement {
            y,
            typecode,
            typecode2: ((angle << 6) + shape).wrapping_shl(24) >> 24,
            heights,
        };
        PreparedLoc {
            instance,
            placement,
            heights,
            morph,
        }
    }

    fn loc<'a>(&self, cache: &'a Cache) -> &'a LocType {
        cache.loc(self.instance.id as usize)
    }

    fn available(&self, cache: &Cache, shape: i32, angle: i32) -> bool {
        self.morph || self.loc(cache).get_model_available(shape, angle)
    }

    fn footprint(&self, cache: &Cache) -> SceneryFootprint {
        let loc = self.loc(cache);
        let angle = self.instance.angle;
        let yaw = if self.instance.shape == LocShape::CENTREPIECE_DIAGONAL {
            256
        } else {
            0
        };
        let (width, length) = if angle == LocAngle::NORTH || angle == LocAngle::SOUTH {
            (loc.length, loc.width)
        } else {
            (loc.width, loc.length)
        };
        SceneryFootprint { width, length, yaw }
    }

    fn apply_hillskew(&mut self, loc: &LocType) {
        if loc.hillskew {
            skew_heights(&mut self.heights, self.instance.angle);
            self.placement.heights = self.heights;
        }
    }
}

fn skew_heights(heights: &mut CornerHeights, angle: i32) {
    match angle {
        1 => {
            std::mem::swap(&mut heights.nw, &mut heights.ne);
            std::mem::swap(&mut heights.ne, &mut heights.se);
            std::mem::swap(&mut heights.se, &mut heights.sw);
        }
        2 => {
            std::mem::swap(&mut heights.nw, &mut heights.se);
            std::mem::swap(&mut heights.ne, &mut heights.sw);
        }
        3 => {
            std::mem::swap(&mut heights.nw, &mut heights.sw);
            std::mem::swap(&mut heights.sw, &mut heights.se);
            std::mem::swap(&mut heights.se, &mut heights.ne);
        }
        _ => {}
    }
}

pub(super) fn add_loc_collision(
    collision: &mut Option<&mut CollisionMap>,
    instance: LocInstance,
    loc: &LocType,
) {
    if loc.blockwalk {
        if let Some(cmap) = collision.as_deref_mut() {
            cmap.add_loc(
                instance.x,
                instance.z,
                loc.width,
                loc.length,
                instance.angle,
                loc.blockrange,
            );
        }
    }
}

pub(super) fn add_wall_collision(
    collision: &mut Option<&mut CollisionMap>,
    instance: LocInstance,
    loc: &LocType,
) {
    if loc.blockwalk {
        if let Some(cmap) = collision.as_deref_mut() {
            cmap.add_wall(
                instance.x,
                instance.z,
                instance.shape,
                instance.angle,
                loc.blockrange,
            );
        }
    }
}

pub struct ClientBuild {
    /// `ClientBuild.lowMem` Java/TS static default is `true` until
    /// `setHighMem`/`setLowMem`. Live `client-play` is highmem
    /// (`ClientConfig.lowmem = false`); `map_build` copies that here before
    /// `addLoc` / `finishBuild`.
    pub low_mem: bool,
    /// `ClientBuild.minusedlevel` from client-ts; consumed by `addLoc`.
    pub minusedlevel: i32,
    /// Whether `add_loc` should decode centrepiece models to stamp shadow
    /// radii into `self.shadow`. Only consumed by `finish_build` (headed);
    /// headless builds set this to `false` and skip the model decode.
    pub compute_shadows: bool,
    /// `ClientBuild.hueOff` from client-ts (a TS static, instance here);
    /// `finishBuild` random-walks and clamps it to the TS bounds.
    pub hue_off: i32,
    /// `ClientBuild.ligOff` from client-ts (a TS static, instance here).
    pub lig_off: i32,
    /// `floort1[level][x][z]` / `floort2[level][x][z]` floor type ids.
    floort1: FlatGrid<u8, BUILD_SIZE>,
    floort2: FlatGrid<u8, BUILD_SIZE>,
    /// `floors[level][x][z]` overlay shape, `floorr[level][x][z]` rotation.
    floors: FlatGrid<u8, BUILD_SIZE>,
    floorr: FlatGrid<u8, BUILD_SIZE>,
    /// `this.shadow[level][x][z]` shade values written by `addLoc`, sized
    /// `[LEVELS][SIZE + 1][SIZE + 1]`; `finishBuild` reads them and
    /// `fadeAdjacent` pins the level-0 seam.
    pub shadow: FlatGrid<u8, BUILD_SIZE_PLUS>,
    /// `this.mapo[level][x][z]` map-occlusion bits written by `addLoc`;
    /// `finishBuild` consumes them in the occluder pass.
    pub mapo: FlatGrid<i32, BUILD_SIZE_PLUS>,
}

impl Default for ClientBuild {
    fn default() -> Self {
        ClientBuild::new()
    }
}

mod change;
mod finish;
mod finish_ground;
mod finish_occluder;
mod ground;
mod loc_add;
mod locations;
mod util;

#[cfg(test)]
mod region_tests {
    use super::*;

    fn heights() -> LevelHeightmaps {
        vec![vec![vec![0; 105]; 105]; 4]
    }

    fn oracle_land() -> Vec<u8> {
        let mut bytes = Vec::new();
        for plane in 0..4 {
            for x in 0..64 {
                for z in 0..64 {
                    let selected = (plane, x, z) == (2, 2, 5);
                    if selected {
                        bytes.extend_from_slice(&[7, 3, 50, 82]);
                    }
                    bytes.extend_from_slice(&[1, if selected { 7 } else { 10 }]);
                }
            }
        }
        bytes
    }

    #[test]
    fn region_terrain_matches_executed_java_floor_rotations_and_destination_noise() {
        let mut build = ClientBuild::new();
        let mut groundh = heights();
        let mut mapl = vec![vec![vec![0; 104]; 104]; 4];
        let mut collision = CollisionMap::new();
        for row in &mut collision.flags {
            row.fill(0x1000000);
        }
        let land = oracle_land();
        // Original Java World.method16 + WorldRegion, CLIENT-377-RUNTIME-1112.
        for (rotation, (x, z, floor_rotation)) in
            [(18, 29, 1), (29, 29, 2), (37, 26, 3), (42, 26, 0)]
                .into_iter()
                .enumerate()
        {
            build.load_ground_region(
                &mut groundh,
                &mut mapl,
                &mut collision,
                &land,
                RegionChunk {
                    level: 0,
                    destination_x: 16 + rotation as i32 * 8,
                    destination_z: 24,
                    source_level: 2,
                    source_x: 0,
                    source_z: 0,
                    rotation: rotation as i32,
                },
            );
            assert_eq!(groundh[0][x][z], -56);
            assert_eq!(mapl[0][x][z], 1);
            assert_eq!(build.floort1[0][x][z], 1);
            assert_eq!(build.floort2[0][x][z], 3);
            assert_eq!(build.floors[0][x][z], 1);
            assert_eq!(build.floorr[0][x][z], floor_rotation);
            assert_eq!(collision.flags[x][z] & 0x1000000, 0);
        }
        assert_eq!(collision.flags[8][8] & 0x1000000, 0x1000000);
        let implicit = vec![0; 4 * 64 * 64];
        let implicit_chunk = |level| RegionChunk {
            level,
            destination_x: 64,
            destination_z: 64,
            source_level: 2,
            source_x: 0,
            source_z: 0,
            rotation: 0,
        };
        build.load_ground_region(
            &mut groundh,
            &mut mapl,
            &mut collision,
            &implicit,
            implicit_chunk(0),
        );
        assert_eq!(groundh[0][66][69], -296);
        build.load_ground_region(
            &mut groundh,
            &mut mapl,
            &mut collision,
            &implicit,
            implicit_chunk(1),
        );
        assert_eq!(groundh[1][66][69], -536);
    }

    #[test]
    fn region_terrain_selects_the_source_chunk_before_rotating_low_bits() {
        let mut land = Vec::new();
        for plane in 0..4 {
            for x in 0..64 {
                for z in 0..64 {
                    land.extend_from_slice(&[1, if (plane, x, z) == (2, 18, 29) { 9 } else { 10 }]);
                }
            }
        }
        let mut build = ClientBuild::new();
        let mut groundh = heights();
        let mut mapl = vec![vec![vec![0; 104]; 104]; 4];
        build.load_ground_region(
            &mut groundh,
            &mut mapl,
            &mut CollisionMap::new(),
            &land,
            RegionChunk {
                level: 0,
                destination_x: 16,
                destination_z: 24,
                source_level: 2,
                source_x: 16,
                source_z: 24,
                rotation: 0,
            },
        );
        assert_eq!(groundh[0][18][29], -72);
        assert_eq!(groundh[0][19][29], -80);
        assert_eq!(groundh[2][18][29], 0);
    }

    #[test]
    fn missing_region_clear_matches_java_edges_and_corner_precedence() {
        let mut groundh = heights();
        groundh[1][7][8] = -120;
        groundh[1][8][7] = -160;
        groundh[1][7][7] = -200;
        groundh[1][7][9] = -81;
        groundh[1][9][7] = -82;
        groundh[1][9][9] = -999;
        ClientBuild::clear_ground_region(&mut groundh, 1, 8, 8);
        assert_eq!(groundh[1][8][8], -120);
        assert_eq!(groundh[1][9][9], 0);
        assert_eq!(groundh[1][8][9], -81);
        assert_eq!(groundh[1][9][8], -82);
        groundh[1][7][8] = 0;
        ClientBuild::clear_ground_region(&mut groundh, 1, 8, 8);
        assert_eq!(groundh[1][8][8], -160);
        groundh[1][8][7] = 0;
        ClientBuild::clear_ground_region(&mut groundh, 1, 8, 8);
        assert_eq!(groundh[1][8][8], -200);
    }
}
