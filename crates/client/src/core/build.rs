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

use crate::config::{Cache, CornerHeights};
use crate::core::region_cache::LocWord;
use crate::core::world::LevelHeightmaps;
use crate::core::World;
use crate::dash3d::{BuildArea, CollisionMap, LocAngle, LocShape, MapFlag, TerrainOverlayShape};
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

/// The placement data `changeLocUnchecked` hands to a `World` setter: the
/// loc's typecodes, its base height and the four corner heights in the
/// order the setter takes them.
#[derive(Clone, Copy, Debug)]
pub struct Placement {
    pub y: i32,
    pub typecode: i32,
    pub typecode2: i32,
    pub h_sw: i32,
    pub h_se: i32,
    pub h_ne: i32,
    pub h_nw: i32,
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
        self.set_wall(
            level,
            x,
            z,
            p.y,
            angle1,
            angle2,
            p.typecode,
            p.typecode2,
            p.h_sw,
            p.h_se,
            p.h_ne,
            p.h_nw,
        );
    }

    fn place_decor(&mut self, level: i32, x: i32, z: i32, decor: DecorGeometry, p: &Placement) {
        self.set_decor(
            level,
            x,
            z,
            p.y,
            decor.offset.0,
            decor.offset.1,
            p.typecode,
            p.typecode2,
            decor.angle,
            decor.wshape,
            p.h_sw,
            p.h_se,
            p.h_ne,
            p.h_nw,
        );
    }

    fn place_ground_decor(&mut self, level: i32, x: i32, z: i32, p: &Placement) {
        self.set_ground_decor(
            level,
            x,
            z,
            p.y,
            p.typecode,
            p.typecode2,
            p.h_sw,
            p.h_se,
            p.h_ne,
            p.h_nw,
        );
    }

    fn place_scenery(
        &mut self,
        level: i32,
        x: i32,
        z: i32,
        footprint: SceneryFootprint,
        p: &Placement,
    ) -> bool {
        self.add_scenery(
            level,
            x,
            z,
            p.y,
            p.typecode,
            p.typecode2,
            footprint.width,
            footprint.length,
            footprint.yaw,
            p.h_sw,
            p.h_se,
            p.h_ne,
            p.h_nw,
        )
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
pub(crate) struct LocScene<'a> {
    pub(crate) cache: &'a Cache,
    pub(crate) world: &'a mut World,
    pub(crate) groundh: &'a LevelHeightmaps,
    pub(crate) mapl: &'a [Vec<Vec<u8>>],
}

/// One decoded loc for `addLoc`: its level and build-area tile, loc id,
/// shape and angle.
#[derive(Clone, Copy)]
struct LocInstance {
    level: i32,
    x: i32,
    z: i32,
    id: i32,
    shape: i32,
    angle: i32,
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

impl ClientBuild {
    /// One build-area (`BuildArea.SIZE` tiles square) of scratch arrays, as
    /// `new ClientBuild(BuildArea.SIZE, BuildArea.SIZE, ...)` in client-ts.
    pub fn new() -> Self {
        ClientBuild {
            low_mem: true,
            minusedlevel: 0,
            compute_shadows: true,
            hue_off: ((random_float() * 17.0) as i32) - 8,
            lig_off: ((random_float() * 33.0) as i32) - 16,
            floort1: FlatGrid::new(),
            floort2: FlatGrid::new(),
            floors: FlatGrid::new(),
            floorr: FlatGrid::new(),
            shadow: FlatGrid::new(),
            mapo: FlatGrid::new(),
        }
    }

    /// `loadGround(src, originX, originZ, xOffset, zOffset)` from client-ts:
    /// decode one 64x64x4 map square into `groundh` and `mapl`. `origin` is
    /// the build base (`(centreZone - 6) * 8`); `xOffset`/`zOffset` are the
    /// square's local tiles. Out-of-area tiles still consume the packet
    /// bytes.
    #[expect(
        clippy::too_many_arguments,
        reason = "TS `loadGround` argument list plus the client grids; called by map_cache and the integration tests"
    )]
    pub fn load_ground(
        &mut self,
        groundh: &mut LevelHeightmaps,
        mapl: &mut [Vec<Vec<u8>>],
        src: &[u8],
        origin_x: i32,
        origin_z: i32,
        x_offset: i32,
        z_offset: i32,
    ) {
        let decoded = visit_land(src, |cell| {
            let stx = i32::from(cell.x) + x_offset;
            let stz = i32::from(cell.z) + z_offset;
            if !(0..BuildArea::SIZE).contains(&stx) || !(0..BuildArea::SIZE).contains(&stz) {
                return;
            }
            let level = usize::from(cell.plane);
            let x = stx as usize;
            let z = stz as usize;
            mapl[level][x][z] = cell.flags;
            self.floort1[level][x][z] = cell.underlay;
            self.floort2[level][x][z] = cell.overlay;
            self.floors[level][x][z] = cell.overlay_shape;
            self.floorr[level][x][z] = cell.overlay_rotation;
            groundh[level][x][z] = match cell.explicit_height {
                Some(height) if level == 0 => -i32::from(height) * 8,
                Some(height) => groundh[level - 1][x][z] - i32::from(height) * 8,
                None if level == 0 => terrain_height(stx + origin_x, stz + origin_z),
                None => groundh[level - 1][x][z] - 240,
            };
        });
        // The legacy void API decodes one fixed grid and historically ignores
        // unused backing-buffer capacity. Exact artifact validation still uses
        // `visit_land` directly and rejects these trailing bytes.
        debug_assert!(
            decoded.is_ok()
                || matches!(decoded, Err(MapCacheError::Invalid("trailing land bytes"))),
            "prepared land record must be valid"
        );
    }

    /// Java 377 `World.method16` / `method31`: copy one rotated 8x8 source
    /// chunk onto the destination plane. Implicit heights use destination
    /// coordinates with noise origin (0,0), not the source map's world origin.
    pub(crate) fn load_ground_region(
        &mut self,
        groundh: &mut LevelHeightmaps,
        mapl: &mut [Vec<Vec<u8>>],
        collision: &mut CollisionMap,
        src: &[u8],
        chunk: RegionChunk,
    ) {
        let RegionChunk {
            level,
            destination_x,
            destination_z,
            source_level,
            source_x,
            source_z,
            rotation,
        } = chunk;
        for x in destination_x..destination_x + 8 {
            for z in destination_z..destination_z + 8 {
                if (1..BuildArea::SIZE - 1).contains(&x) && (1..BuildArea::SIZE - 1).contains(&z) {
                    collision.flags[x as usize][z as usize] &= !0x1000000;
                }
            }
        }
        let decoded = visit_land(src, |cell| {
            let source_tile_x = i32::from(cell.x);
            let source_tile_z = i32::from(cell.z);
            if i32::from(cell.plane) != source_level
                || !(source_x..source_x + 8).contains(&source_tile_x)
                || !(source_z..source_z + 8).contains(&source_tile_z)
            {
                return;
            }
            let (x, z) = Self::rotate_region_point(source_tile_x & 7, source_tile_z & 7, rotation);
            let x = x + destination_x;
            let z = z + destination_z;
            if !(0..BuildArea::SIZE).contains(&x) || !(0..BuildArea::SIZE).contains(&z) {
                return;
            }
            let x = x as usize;
            let z = z as usize;
            mapl[level][x][z] = cell.flags;
            self.floort1[level][x][z] = cell.underlay;
            self.floort2[level][x][z] = cell.overlay;
            self.floors[level][x][z] = cell.overlay_shape;
            self.floorr[level][x][z] = ((i32::from(cell.overlay_rotation) + rotation) & 3) as u8;
            groundh[level][x][z] = match cell.explicit_height {
                Some(height) if level == 0 => -i32::from(height) * 8,
                Some(height) => groundh[level - 1][x][z] - i32::from(height) * 8,
                None if level == 0 => terrain_height(x as i32, z as i32),
                None => groundh[level - 1][x][z] - 240,
            };
        });
        debug_assert!(
            decoded.is_ok()
                || matches!(decoded, Err(MapCacheError::Invalid("trailing land bytes"))),
            "prepared land record must be valid"
        );
    }

    /// Java 377 `World.method14`: clear an unavailable 8x8 chunk and copy
    /// its left/bottom seams. The corner prefers left, then bottom, then diagonal.
    pub(crate) fn clear_ground_region(groundh: &mut LevelHeightmaps, level: usize, x: i32, z: i32) {
        let x = x as usize;
        let z = z as usize;
        let heights = &mut groundh[level];
        for row in &mut heights[x..x + 8] {
            row[z..z + 8].fill(0);
        }
        if x > 0 {
            for dz in 1..8 {
                heights[x][z + dz] = heights[x - 1][z + dz];
            }
        }
        if z > 0 {
            for dx in 1..8 {
                heights[x + dx][z] = heights[x + dx][z - 1];
            }
        }
        heights[x][z] = if x > 0 && heights[x - 1][z] != 0 {
            heights[x - 1][z]
        } else if z > 0 && heights[x][z - 1] != 0 {
            heights[x][z - 1]
        } else if x > 0 && z > 0 && heights[x - 1][z - 1] != 0 {
            heights[x - 1][z - 1]
        } else {
            0
        };
    }

    /// Java 377 `WorldRegion.method461/462`.
    fn rotate_region_point(x: i32, z: i32, rotation: i32) -> (i32, i32) {
        match rotation & 3 {
            0 => (x, z),
            1 => (z, 7 - x),
            2 => (7 - x, 7 - z),
            _ => (7 - z, x),
        }
    }

    /// `finishBuild`'s ground-tile gate (Java `ClientBuild.java:972`):
    /// interior z (`1..SIZE-1`), and in low-mem the tile must not be
    /// ForceHighDetail and must resolve to `minusedlevel`. The x gate
    /// (`1..SIZE-1`) is the outer loop's, kept in `finish_build`. `pub`
    /// rather than `pub(crate)` because the `tests/client_build.rs`
    /// integration tests call it.
    pub fn ground_tile_visible(
        mapl: &[Vec<Vec<u8>>],
        level: i32,
        x: i32,
        z: i32,
        low_mem: bool,
        minusedlevel: i32,
    ) -> bool {
        (1..BuildArea::SIZE - 1).contains(&z)
            && (!low_mem
                || (mapl[level as usize][x as usize][z as usize] as i32
                    & MapFlag::FORCE_HIGH_DETAIL
                    == 0
                    && Self::get_vis_below_level(mapl, level, x, z) == minusedlevel))
    }

    /// `checkLocations(src, xOffset, zOffset)` from client-ts: decode the
    /// gsmart loc-id/pos delta stream and report whether every in-area loc's
    /// models are downloaded. Out-of-area tiles still consume the packet
    /// bytes, and `skip` state tracks per-loc model-check progress.
    pub fn check_locations(&self, cache: &Cache, src: &[u8], x_offset: i32, z_offset: i32) -> bool {
        Self::check_locations_low_mem(self.low_mem, cache, src, x_offset, z_offset)
    }

    /// `checkLocations` without a `ClientBuild` instance: only `lowMem` is
    /// read, so `checkScene`'s per-frame wait loop calls this instead of
    /// allocating a full build-area of scratch grids every frame.
    pub fn check_locations_low_mem(
        low_mem: bool,
        cache: &Cache,
        src: &[u8],
        x_offset: i32,
        z_offset: i32,
    ) -> bool {
        let mut buf = Packet::new(src.to_vec());
        let mut ready = true;
        let mut loc_id = -1;

        loop {
            let delta_id = buf.gsmart();
            if delta_id == 0 {
                break;
            }
            loc_id += delta_id;

            let mut loc_pos = 0;
            let mut skip = false;

            loop {
                let delta_pos = buf.gsmart();
                if delta_pos == 0 {
                    break;
                }

                if skip {
                    buf.g1();
                } else {
                    loc_pos += delta_pos - 1;
                    let z = loc_pos & 0x3f;
                    let x = (loc_pos >> 6) & 0x3f;
                    let shape = buf.g1() >> 2;
                    let stx = x_offset + x;
                    let stz = z_offset + z;

                    if stx > 0 && stz > 0 && stx < 103 && stz < 103 {
                        let loc = cache.loc(loc_id as usize);
                        if shape != 22 || !low_mem || loc.active || loc.forcedecor {
                            if !loc.check_model_all() {
                                ready = false;
                            }
                            skip = true;
                        }
                    }
                }
            }
        }

        ready
    }

    /// `prefetchLocations(buf, od)` from client-ts: walk the same gsmart loc
    /// stream and prefetch every referenced loc's models.
    pub fn prefetch_locations(cache: &Cache, buf: &mut Packet, od: &mut OnDemand) {
        let mut loc_id = -1;

        loop {
            let delta_id = buf.gsmart();
            if delta_id == 0 {
                return;
            }
            loc_id += delta_id;

            let loc = cache.loc(loc_id as usize);
            loc.prefetch_model_all(od);

            loop {
                let delta_pos = buf.gsmart();
                if delta_pos == 0 {
                    break;
                }
                buf.g1();
            }
        }
    }

    /// `loadLocations(src, xOffset, zOffset, world, collisions)` from
    /// client-ts (ClientBuild.ts 718-763): decode the gsmart loc-id/pos
    /// delta stream and place each in-area loc via `addLoc`. `groundh` and
    /// `mapl` are the `Client`'s scene grids the TS reads through its
    /// constructor references. `_loop_cycle` is the TS `Client.loopCycle`
    /// read by `ClientLocAnim`; loc animations start on the render side, so
    /// the build does not read it. Out-of-area tiles still consume the
    /// packet bytes.
    #[expect(
        clippy::too_many_arguments,
        reason = "TS `loadLocations` argument list plus the client grids; called by map_cache and the integration tests"
    )]
    pub fn load_locations(
        &mut self,
        cache: &Cache,
        world: &mut World,
        collisions: &mut [Arc<CollisionMap>; 4],
        groundh: &LevelHeightmaps,
        mapl: &[Vec<Vec<u8>>],
        src: &[u8],
        x_offset: i32,
        z_offset: i32,
        _loop_cycle: i32,
    ) {
        let mut scene = LocScene {
            cache,
            world,
            groundh,
            mapl,
        };
        let decoded = visit_locations(src, |placement| {
            let x = i32::from(placement.x);
            let z = i32::from(placement.z);
            let level = i32::from(placement.plane);
            let stx = x + x_offset;
            let stz = z + z_offset;
            let Ok(loc_id) = i32::try_from(placement.id) else {
                return;
            };

            if crate::render_debug_enabled() && loc_id == 1530 {
                let loc_pos = (level << 12) | (x << 6) | z;
                eprintln!(
                    "[client-loc] loc 1530 loc_pos={} x={x} z={z} x_offset={x_offset} z_offset={z_offset} stx={stx} stz={stz}",
                    loc_pos
                );
            }

            if stx > 0 && stz > 0 && stx < BuildArea::SIZE - 1 && stz < BuildArea::SIZE - 1 {
                let current_level =
                    if mapl[1][stx as usize][stz as usize] as i32 & MapFlag::LINK_BELOW != 0 {
                        level - 1
                    } else {
                        level
                    };
                let collision = if current_level >= 0 {
                    Some(Arc::make_mut(&mut collisions[current_level as usize]))
                } else {
                    None
                };
                let placed = LocInstance {
                    level,
                    x: stx,
                    z: stz,
                    id: loc_id,
                    shape: i32::from(placement.shape),
                    angle: i32::from(placement.rotation),
                };
                self.add_loc(&mut scene, collision, placed);
            }
        });
        debug_assert!(decoded.is_ok(), "prepared location record must be valid");
    }

    /// Java 377 `World.method20` and `WorldRegion.method463/464`: filter
    /// the source chunk/plane, rotate the footprint, then apply destination
    /// bridge collision and the location's combined orientation.
    pub(crate) fn load_locations_region(
        &mut self,
        scene: &mut LocScene<'_>,
        collisions: &mut [Arc<CollisionMap>; 4],
        src: &[u8],
        chunk: RegionChunk,
    ) {
        let RegionChunk {
            level,
            destination_x,
            destination_z,
            source_level,
            source_x,
            source_z,
            rotation,
        } = chunk;
        let decoded = visit_locations(src, |placement| {
            let source_tile_x = i32::from(placement.x);
            let source_tile_z = i32::from(placement.z);
            if i32::from(placement.plane) != source_level
                || !(source_x..source_x + 8).contains(&source_tile_x)
                || !(source_z..source_z + 8).contains(&source_tile_z)
            {
                return;
            }
            let Ok(id) = i32::try_from(placement.id) else {
                return;
            };
            let loc = scene.cache.loc(id as usize);
            let (width, length) = if placement.rotation & 1 == 0 {
                (loc.width, loc.length)
            } else {
                (loc.length, loc.width)
            };
            let (mut x, mut z) =
                Self::rotate_region_point(source_tile_x & 7, source_tile_z & 7, rotation);
            match rotation & 3 {
                1 => z -= width - 1,
                2 => {
                    x -= width - 1;
                    z -= length - 1;
                }
                3 => x -= length - 1,
                _ => {}
            }
            let x = x + destination_x;
            let z = z + destination_z;
            if !(1..BuildArea::SIZE - 1).contains(&x) || !(1..BuildArea::SIZE - 1).contains(&z) {
                return;
            }
            let collision_level =
                if scene.mapl[1][x as usize][z as usize] as i32 & MapFlag::LINK_BELOW != 0 {
                    level as i32 - 1
                } else {
                    level as i32
                };
            let collision = if collision_level >= 0 {
                Some(Arc::make_mut(&mut collisions[collision_level as usize]))
            } else {
                None
            };
            let placed = LocInstance {
                level: level as i32,
                x,
                z,
                id,
                shape: i32::from(placement.shape),
                angle: (i32::from(placement.rotation) + rotation) & 3,
            };
            self.add_loc(scene, collision, placed);
        });
        debug_assert!(decoded.is_ok(), "prepared location record must be valid");
    }

    /// `addLoc(...)` from client-ts (ClientBuild.ts 765-1137): place one loc
    /// into the world (wall/decor/scenery/ground-decor layers) and stamp the
    /// collision map and the `shadow`/`mapo` scratch grids. A missing model
    /// skips the visual placement exactly as the TS null-model paths do (the
    /// collision side-effects still run); never panics.
    fn add_loc(
        &mut self,
        scene: &mut LocScene<'_>,
        mut collision: Option<&mut CollisionMap>,
        placed: LocInstance,
    ) {
        let LocInstance {
            level,
            x,
            z,
            id: loc_id,
            shape,
            angle,
        } = placed;
        let (cache, groundh, mapl) = (scene.cache, scene.groundh, scene.mapl);
        let world = &mut *scene.world;
        if self.low_mem {
            if mapl[level as usize][x as usize][z as usize] as i32 & MapFlag::FORCE_HIGH_DETAIL != 0
            {
                return;
            }

            if Self::get_vis_below_level(mapl, level, x, z) != self.minusedlevel {
                return;
            }
        }

        let mut height_sw = groundh[level as usize][x as usize][z as usize];
        let mut height_se = groundh[level as usize][(x + 1) as usize][z as usize];
        let mut height_ne = groundh[level as usize][(x + 1) as usize][(z + 1) as usize];
        let mut height_nw = groundh[level as usize][x as usize][(z + 1) as usize];
        let y = (height_sw + height_se + height_ne + height_nw) >> 2;

        let loc = cache.loc(loc_id as usize);
        // Java 289 and 377 keep a dynamic source for a morphing root even
        // when the root has no models. Its selected child materialises later.
        let morph = cache.loc_has_morph(loc_id as usize);

        let mut typecode = x
            .wrapping_add(z << 7)
            .wrapping_add(loc_id << 14)
            .wrapping_add(0x40000000);
        if !loc.active {
            typecode = typecode.wrapping_add(i32::MIN);
        }

        let typecode2 = ((angle << 6) + shape).wrapping_shl(24) >> 24;

        if shape == LocShape::GROUND_DECOR {
            if !self.low_mem || loc.active || loc.forcedecor {
                // `setGroundDecor` no-ops on a missing model (TS 803-805);
                // the availability gate mirrors `getModel` without decoding.
                if morph || loc.get_model_available(LocShape::GROUND_DECOR, angle) {
                    world.set_ground_decor(
                        level, x, z, y, typecode, typecode2, height_sw, height_se, height_ne,
                        height_nw,
                    );
                }

                if loc.blockwalk && loc.active {
                    if let Some(cmap) = collision.as_mut() {
                        cmap.block_ground(x, z);
                    }
                }
            }
        } else if shape == LocShape::CENTREPIECE_STRAIGHT || shape == LocShape::CENTREPIECE_DIAGONAL
        {
            let mut yaw = 0;
            if shape == LocShape::CENTREPIECE_DIAGONAL {
                yaw += 256;
            }

            let (width, height) = if angle == LocAngle::NORTH || angle == LocAngle::SOUTH {
                (loc.length, loc.width)
            } else {
                (loc.width, loc.length)
            };

            if (morph || loc.get_model_available(10, angle))
                && world.add_scenery(
                    level, x, z, y, typecode, typecode2, width, height, yaw, height_sw, height_se,
                    height_ne, height_nw,
                )
                && self.compute_shadows
                && loc.shadow
            {
                // Task 3b: the placement model is decoded lazily by the
                // renderer, so the shadow scratch cannot read its `radius`
                // from the placed model. This radius decode is the one
                // remaining sim-side model decode (see the task-3b report);
                // it only runs for shadow-casting centrepieces.
                let radius = loc
                    .get_model(
                        cache,
                        10,
                        angle,
                        CornerHeights {
                            sw: height_sw,
                            se: height_se,
                            ne: height_ne,
                            nw: height_nw,
                        },
                        -1,
                    )
                    .map(|m| m.radius);

                if let Some(radius) = radius {
                    let mut shade = radius / 4;
                    if shade > 30 {
                        shade = 30;
                    }

                    // TS Uint8Array writes out of the 105x105 grid are
                    // silently dropped; keep that no-op semantics.
                    for dx in 0..=width {
                        for dz in 0..=height {
                            let sx = x + dx;
                            let sz = z + dz;
                            if (1..=BuildArea::SIZE).contains(&sx)
                                && (1..=BuildArea::SIZE).contains(&sz)
                                && shade
                                    > self.shadow[level as usize][sx as usize][sz as usize] as i32
                            {
                                self.shadow[level as usize][sx as usize][sz as usize] = shade as u8;
                            }
                        }
                    }
                }
            }

            if loc.blockwalk {
                if let Some(cmap) = collision.as_deref_mut() {
                    cmap.add_loc(x, z, loc.width, loc.length, angle, loc.blockrange);
                }
            }
        } else if shape >= LocShape::ROOF_STRAIGHT {
            if morph || loc.get_model_available(shape, angle) {
                world.add_scenery(
                    level, x, z, y, typecode, typecode2, 1, 1, 0, height_sw, height_se, height_ne,
                    height_nw,
                );
            }

            if (LocShape::ROOF_STRAIGHT..=LocShape::ROOF_FLAT).contains(&shape)
                && shape != LocShape::ROOF_DIAGONAL_WITH_ROOFEDGE
                && level > 0
            {
                self.mapo[level as usize][x as usize][z as usize] |= 0x924;
            }

            if loc.blockwalk {
                if let Some(cmap) = collision.as_deref_mut() {
                    cmap.add_loc(x, z, loc.width, loc.length, angle, loc.blockrange);
                }
            }
        } else if shape == LocShape::WALL_STRAIGHT {
            // `setWall` no-ops on a missing model but the wall still blocks
            // walking (TS 924-928); only the visual placement is gated.
            if morph || loc.get_model_available(LocShape::WALL_STRAIGHT, angle) {
                world.set_wall(
                    level,
                    x,
                    z,
                    y,
                    WSHAPE0[angle as usize],
                    0,
                    typecode,
                    typecode2,
                    height_sw,
                    height_se,
                    height_ne,
                    height_nw,
                );
            }

            if angle == LocAngle::WEST {
                if loc.shadow {
                    self.shadow[level as usize][x as usize][z as usize] = 50;
                    self.shadow[level as usize][x as usize][(z + 1) as usize] = 50;
                }

                if loc.occlude {
                    self.mapo[level as usize][x as usize][z as usize] |= 0x249;
                }
            } else if angle == LocAngle::NORTH {
                if loc.shadow {
                    self.shadow[level as usize][x as usize][(z + 1) as usize] = 50;
                    self.shadow[level as usize][(x + 1) as usize][(z + 1) as usize] = 50;
                }

                if loc.occlude {
                    self.mapo[level as usize][x as usize][(z + 1) as usize] |= 0x492;
                }
            } else if angle == LocAngle::EAST {
                if loc.shadow {
                    self.shadow[level as usize][(x + 1) as usize][z as usize] = 50;
                    self.shadow[level as usize][(x + 1) as usize][(z + 1) as usize] = 50;
                }

                if loc.occlude {
                    self.mapo[level as usize][(x + 1) as usize][z as usize] |= 0x249;
                }
            } else if angle == LocAngle::SOUTH {
                if loc.shadow {
                    self.shadow[level as usize][x as usize][z as usize] = 50;
                    self.shadow[level as usize][(x + 1) as usize][z as usize] = 50;
                }

                if loc.occlude {
                    self.mapo[level as usize][x as usize][z as usize] |= 0x492;
                }
            }

            if loc.blockwalk {
                if let Some(cmap) = collision.as_deref_mut() {
                    cmap.add_wall(x, z, shape, angle, loc.blockrange);
                }
            }

            if loc.wallwidth != 16 {
                world.move_decor(level, x, z, loc.wallwidth);
            }
        } else if shape == LocShape::WALL_DIAGONAL_CORNER {
            if morph || loc.get_model_available(LocShape::WALL_DIAGONAL_CORNER, angle) {
                world.set_wall(
                    level,
                    x,
                    z,
                    y,
                    WSHAPE1[angle as usize],
                    0,
                    typecode,
                    typecode2,
                    height_sw,
                    height_se,
                    height_ne,
                    height_nw,
                );
            }

            if loc.shadow {
                if angle == LocAngle::WEST {
                    self.shadow[level as usize][x as usize][(z + 1) as usize] = 50;
                } else if angle == LocAngle::NORTH {
                    self.shadow[level as usize][(x + 1) as usize][(z + 1) as usize] = 50;
                } else if angle == LocAngle::EAST {
                    self.shadow[level as usize][(x + 1) as usize][z as usize] = 50;
                } else if angle == LocAngle::SOUTH {
                    self.shadow[level as usize][x as usize][z as usize] = 50;
                }
            }

            if loc.blockwalk {
                if let Some(cmap) = collision.as_deref_mut() {
                    cmap.add_wall(x, z, shape, angle, loc.blockrange);
                }
            }
        } else if shape == LocShape::WALL_L {
            let offset = (angle + 1) & 0x3;

            // `setWall` no-ops only when both models are missing.
            if morph || loc.get_model_available(2, angle + 4) || loc.get_model_available(2, offset)
            {
                world.set_wall(
                    level,
                    x,
                    z,
                    y,
                    WSHAPE0[angle as usize],
                    WSHAPE0[offset as usize],
                    typecode,
                    typecode2,
                    height_sw,
                    height_se,
                    height_ne,
                    height_nw,
                );
            }

            if loc.occlude {
                if angle == LocAngle::WEST {
                    self.mapo[level as usize][x as usize][z as usize] |= 0x249;
                    self.mapo[level as usize][x as usize][(z + 1) as usize] |= 0x492;
                } else if angle == LocAngle::NORTH {
                    self.mapo[level as usize][x as usize][(z + 1) as usize] |= 0x492;
                    self.mapo[level as usize][(x + 1) as usize][z as usize] |= 0x249;
                } else if angle == LocAngle::EAST {
                    self.mapo[level as usize][(x + 1) as usize][z as usize] |= 0x249;
                    self.mapo[level as usize][x as usize][z as usize] |= 0x492;
                } else if angle == LocAngle::SOUTH {
                    self.mapo[level as usize][x as usize][z as usize] |= 0x492;
                    self.mapo[level as usize][x as usize][z as usize] |= 0x249;
                }
            }

            if loc.blockwalk {
                if let Some(cmap) = collision.as_deref_mut() {
                    cmap.add_wall(x, z, shape, angle, loc.blockrange);
                }
            }

            if loc.wallwidth != 16 {
                world.move_decor(level, x, z, loc.wallwidth);
            }
        } else if shape == LocShape::WALL_SQUARE_CORNER {
            if morph || loc.get_model_available(LocShape::WALL_SQUARE_CORNER, angle) {
                world.set_wall(
                    level,
                    x,
                    z,
                    y,
                    WSHAPE1[angle as usize],
                    0,
                    typecode,
                    typecode2,
                    height_sw,
                    height_se,
                    height_ne,
                    height_nw,
                );
            }

            if loc.shadow {
                if angle == LocAngle::WEST {
                    self.shadow[level as usize][x as usize][(z + 1) as usize] = 50;
                } else if angle == LocAngle::NORTH {
                    self.shadow[level as usize][(x + 1) as usize][(z + 1) as usize] = 50;
                } else if angle == LocAngle::EAST {
                    self.shadow[level as usize][(x + 1) as usize][z as usize] = 50;
                } else if angle == LocAngle::SOUTH {
                    self.shadow[level as usize][x as usize][z as usize] = 50;
                }
            }

            if loc.blockwalk {
                if let Some(cmap) = collision.as_deref_mut() {
                    cmap.add_wall(x, z, shape, angle, loc.blockrange);
                }
            }
        } else if shape == LocShape::WALL_DIAGONAL {
            if morph || loc.get_model_available(LocShape::WALL_DIAGONAL, angle) {
                world.add_scenery(
                    level, x, z, y, typecode, typecode2, 1, 1, 0, height_sw, height_se, height_ne,
                    height_nw,
                );
            }

            if loc.blockwalk {
                if let Some(cmap) = collision.as_mut() {
                    cmap.add_loc(x, z, loc.width, loc.length, angle, loc.blockrange);
                }
            }
        } else {
            if loc.hillskew {
                if angle == 1 {
                    std::mem::swap(&mut height_nw, &mut height_ne);
                    std::mem::swap(&mut height_ne, &mut height_se);
                    std::mem::swap(&mut height_se, &mut height_sw);
                } else if angle == 2 {
                    std::mem::swap(&mut height_nw, &mut height_se);
                    std::mem::swap(&mut height_ne, &mut height_sw);
                } else if angle == 3 {
                    std::mem::swap(&mut height_nw, &mut height_sw);
                    std::mem::swap(&mut height_sw, &mut height_se);
                    std::mem::swap(&mut height_se, &mut height_ne);
                }
            }

            // `setDecor` no-ops on a missing model; only the visual
            // placement is gated.
            let decor_available = morph || loc.get_model_available(4, 0);
            if shape == LocShape::WALLDECOR_STRAIGHT_NOOFFSET {
                if decor_available {
                    world.set_decor(
                        level,
                        x,
                        z,
                        y,
                        0,
                        0,
                        typecode,
                        typecode2,
                        angle * 512,
                        WSHAPE0[angle as usize],
                        height_sw,
                        height_se,
                        height_ne,
                        height_nw,
                    );
                }
            } else if shape == LocShape::WALLDECOR_STRAIGHT_OFFSET {
                let mut wallwidth = 16;
                let wall_typecode = world.wall_type(level, x, z);
                if wall_typecode > 0 {
                    wallwidth = cache
                        .loc(((wall_typecode >> 14) & 0x7fff) as usize)
                        .wallwidth;
                }

                if decor_available {
                    world.set_decor(
                        level,
                        x,
                        z,
                        y,
                        DECORXOF[angle as usize] * wallwidth,
                        DECORZOF[angle as usize] * wallwidth,
                        typecode,
                        typecode2,
                        angle * 512,
                        WSHAPE0[angle as usize],
                        height_sw,
                        height_se,
                        height_ne,
                        height_nw,
                    );
                }
            } else if shape == LocShape::WALLDECOR_DIAGONAL_OFFSET && decor_available {
                world.set_decor(
                    level, x, z, y, 0, 0, typecode, typecode2, angle, 256, height_sw, height_se,
                    height_ne, height_nw,
                );
            } else if shape == LocShape::WALLDECOR_DIAGONAL_NOOFFSET && decor_available {
                world.set_decor(
                    level, x, z, y, 0, 0, typecode, typecode2, angle, 512, height_sw, height_se,
                    height_ne, height_nw,
                );
            } else if shape == LocShape::WALLDECOR_DIAGONAL_BOTH && decor_available {
                world.set_decor(
                    level, x, z, y, 0, 0, typecode, typecode2, angle, 768, height_sw, height_se,
                    height_ne, height_nw,
                );
            }
        }
    }

    /// `changeLocAvailable(id, shape)` from client-ts (ClientBuild.ts
    /// 1160-1168): remap the shape codes the server sends to the shape the
    /// loc's model table keys on, then report whether that model is ready.
    pub fn change_loc_available(cache: &Cache, id: i32, mut shape: i32) -> bool {
        if shape == 11 {
            shape = 10;
        }
        if (5..=8).contains(&shape) {
            shape = 4;
        }
        cache.loc(id as usize).check_model(shape)
    }

    /// `changeLocUnchecked(...)` from client-ts (ClientBuild.ts
    /// 1171-1392): place one loc from a change-loc packet into the world
    /// and collision map, with no low-mem visibility gating (unlike
    /// `addLoc`). Heights come from `true_level` while the world writes use
    /// `level`; the height variables follow the TS names (`heightNW` is
    /// `[x+1][z+1]`, `heightNE` is `[x][z+1]`, the reverse of `addLoc`).
    /// `loop_cycle` stands in for the TS `Client.loopCycle`. `world` is the
    /// 3D `World` or a bot's headless loc overlay ([`LocPlacer`]).
    #[expect(
        clippy::too_many_arguments,
        reason = "TS `changeLocUnchecked` argument list plus the client grids; called by the integration tests"
    )]
    pub fn change_loc_unchecked<W: LocPlacer + ?Sized>(
        cache: &Cache,
        world: &mut W,
        mut cmap: Option<&mut CollisionMap>,
        groundh: &LevelHeightmaps,
        level: i32,
        x: i32,
        z: i32,
        loc_id: i32,
        shape: i32,
        angle: i32,
        true_level: i32,
        _loop_cycle: i32,
    ) {
        let mut height_sw = groundh[true_level as usize][x as usize][z as usize];
        let mut height_se = groundh[true_level as usize][(x + 1) as usize][z as usize];
        let mut height_nw = groundh[true_level as usize][(x + 1) as usize][(z + 1) as usize];
        let mut height_ne = groundh[true_level as usize][x as usize][(z + 1) as usize];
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

        let typecode2 = ((angle << 6) + shape).wrapping_shl(24) >> 24;
        let placement = Placement {
            y,
            typecode,
            typecode2,
            h_sw: height_sw,
            h_se: height_se,
            h_ne: height_ne,
            h_nw: height_nw,
        };

        if shape == LocShape::GROUND_DECOR {
            if morph || loc.get_model_available(LocShape::GROUND_DECOR, angle) {
                world.place_ground_decor(level, x, z, &placement);
            }

            if loc.blockwalk && loc.active {
                if let Some(cmap) = cmap.as_deref_mut() {
                    cmap.block_ground(x, z);
                }
            }
        } else if shape == LocShape::CENTREPIECE_STRAIGHT || shape == LocShape::CENTREPIECE_DIAGONAL
        {
            let mut yaw = 0;
            if shape == LocShape::CENTREPIECE_DIAGONAL {
                yaw += 256;
            }

            let (width, height) = if angle == LocAngle::NORTH || angle == LocAngle::SOUTH {
                (loc.length, loc.width)
            } else {
                (loc.width, loc.length)
            };

            if morph || loc.get_model_available(10, angle) {
                let footprint = SceneryFootprint {
                    width,
                    length: height,
                    yaw,
                };
                world.place_scenery(level, x, z, footprint, &placement);
            }

            if loc.blockwalk {
                if let Some(cmap) = cmap.as_deref_mut() {
                    cmap.add_loc(x, z, loc.width, loc.length, angle, loc.blockrange);
                }
            }
        } else if shape >= LocShape::ROOF_STRAIGHT {
            if morph || loc.get_model_available(shape, angle) {
                world.place_scenery(level, x, z, SceneryFootprint::SINGLE_TILE, &placement);
            }

            if loc.blockwalk {
                if let Some(cmap) = cmap.as_deref_mut() {
                    cmap.add_loc(x, z, loc.width, loc.length, angle, loc.blockrange);
                }
            }
        } else if shape == LocShape::WALL_STRAIGHT {
            if morph || loc.get_model_available(LocShape::WALL_STRAIGHT, angle) {
                world.place_wall(level, x, z, WSHAPE0[angle as usize], 0, &placement);
            }

            if loc.blockwalk {
                if let Some(cmap) = cmap.as_deref_mut() {
                    cmap.add_wall(x, z, shape, angle, loc.blockrange);
                }
            }
        } else if shape == LocShape::WALL_DIAGONAL_CORNER {
            if morph || loc.get_model_available(LocShape::WALL_DIAGONAL_CORNER, angle) {
                world.place_wall(level, x, z, WSHAPE1[angle as usize], 0, &placement);
            }

            if loc.blockwalk {
                if let Some(cmap) = cmap.as_deref_mut() {
                    cmap.add_wall(x, z, shape, angle, loc.blockrange);
                }
            }
        } else if shape == LocShape::WALL_L {
            let offset = (angle + 1) & 0x3;

            // `setWall` no-ops only when both models are missing.
            if morph || loc.get_model_available(2, angle + 4) || loc.get_model_available(2, offset)
            {
                world.place_wall(
                    level,
                    x,
                    z,
                    WSHAPE0[angle as usize],
                    WSHAPE0[offset as usize],
                    &placement,
                );
            }

            if loc.blockwalk {
                if let Some(cmap) = cmap.as_deref_mut() {
                    cmap.add_wall(x, z, shape, angle, loc.blockrange);
                }
            }
        } else if shape == LocShape::WALL_SQUARE_CORNER {
            if morph || loc.get_model_available(LocShape::WALL_SQUARE_CORNER, angle) {
                world.place_wall(level, x, z, WSHAPE1[angle as usize], 0, &placement);
            }

            if loc.blockwalk {
                if let Some(cmap) = cmap.as_deref_mut() {
                    cmap.add_wall(x, z, shape, angle, loc.blockrange);
                }
            }
        } else if shape == LocShape::WALL_DIAGONAL {
            if morph || loc.get_model_available(LocShape::WALL_DIAGONAL, angle) {
                world.place_scenery(level, x, z, SceneryFootprint::SINGLE_TILE, &placement);
            }

            if loc.blockwalk {
                // last `cmap` use: `as_mut` (as in `addLoc`) — a reborrow
                // would otherwise be a clippy `needless_option_as_deref`
                if let Some(cmap) = cmap.as_mut() {
                    cmap.add_loc(x, z, loc.width, loc.length, angle, loc.blockrange);
                }
            }
        } else {
            if loc.hillskew {
                if angle == 1 {
                    std::mem::swap(&mut height_nw, &mut height_ne);
                    std::mem::swap(&mut height_ne, &mut height_se);
                    std::mem::swap(&mut height_se, &mut height_sw);
                } else if angle == 2 {
                    std::mem::swap(&mut height_nw, &mut height_se);
                    std::mem::swap(&mut height_ne, &mut height_sw);
                } else if angle == 3 {
                    std::mem::swap(&mut height_nw, &mut height_sw);
                    std::mem::swap(&mut height_sw, &mut height_se);
                    std::mem::swap(&mut height_se, &mut height_ne);
                }
            }
            let placement = Placement {
                h_sw: height_sw,
                h_se: height_se,
                h_ne: height_ne,
                h_nw: height_nw,
                ..placement
            };

            // `setDecor` no-ops on a missing model; only the visual
            // placement is gated.
            let decor_available = morph || loc.get_model_available(4, 0);
            let diagonal = |wshape| DecorGeometry {
                offset: (0, 0),
                angle,
                wshape,
            };
            if shape == LocShape::WALLDECOR_STRAIGHT_NOOFFSET {
                if decor_available {
                    let decor = DecorGeometry {
                        offset: (0, 0),
                        angle: angle * 512,
                        wshape: WSHAPE0[angle as usize],
                    };
                    world.place_decor(level, x, z, decor, &placement);
                }
            } else if shape == LocShape::WALLDECOR_STRAIGHT_OFFSET {
                let mut wallwidth = 16;
                let wall_typecode = world.placed_wall_type(level, x, z);
                if wall_typecode > 0 {
                    wallwidth = cache
                        .loc(((wall_typecode >> 14) & 0x7fff) as usize)
                        .wallwidth;
                }

                if decor_available {
                    let decor = DecorGeometry {
                        offset: (
                            DECORXOF[angle as usize] * wallwidth,
                            DECORZOF[angle as usize] * wallwidth,
                        ),
                        angle: angle * 512,
                        wshape: WSHAPE0[angle as usize],
                    };
                    world.place_decor(level, x, z, decor, &placement);
                }
            } else if shape == LocShape::WALLDECOR_DIAGONAL_OFFSET && decor_available {
                world.place_decor(level, x, z, diagonal(256), &placement);
            } else if shape == LocShape::WALLDECOR_DIAGONAL_NOOFFSET && decor_available {
                world.place_decor(level, x, z, diagonal(512), &placement);
            } else if shape == LocShape::WALLDECOR_DIAGONAL_BOTH && decor_available {
                world.place_decor(level, x, z, diagonal(768), &placement);
            }
        }
    }

    /// `finishBuild(world, collision)` from client-ts (ClientBuild.ts
    /// 75-497): the ground-colour/light pass, the layer pass, `pushDown`
    /// for `LinkBelow` tiles, and the occluder pass. `cache` supplies the
    /// flo table, `texture_averages` the per-texture average brightness
    /// (TS `Pix3D.getTextureAverage`; the `Client`-side mirror the renderer
    /// refreshes, since the scene build runs on the sim loop),
    /// `groundh`/`mapl` are the `Client`'s scene grids read through the TS
    /// constructor references. Ends with the `World.shareLight` call (TS
    /// 331) so loc/wall/decor models are lit as the TS `finishBuild` does.
    pub fn finish_build(
        &mut self,
        cache: &Cache,
        texture_averages: &[i32; 50],
        world: &mut World,
        collisions: &mut [Arc<CollisionMap>; 4],
        groundh: &LevelHeightmaps,
        mapl: &[Vec<Vec<u8>>],
    ) {
        Self::apply_collision_and_push_down(world, collisions, mapl, false);

        // TS 92-104: hue/lighting jitter, clamped to the TS bounds.
        self.hue_off += ((random_float() * 5.0) as i32) - 2;
        self.hue_off = self.hue_off.clamp(-8, 8);
        self.lig_off += ((random_float() * 5.0) as i32) - 2;
        self.lig_off = self.lig_off.clamp(-16, 16);

        // TS scratch totals (ClientBuild.ts 65-71), one per finishBuild.
        let mut huetot = [0i32; BUILD_SIZE];
        let mut sattot = [0i32; BUILD_SIZE];
        let mut ligtot = [0i32; BUILD_SIZE];
        let mut comtot = [0i32; BUILD_SIZE];
        let mut tot = [0i32; BUILD_SIZE];
        let mut lightmap = vec![[0i32; BUILD_SIZE_PLUS]; BUILD_SIZE_PLUS];

        for level in 0..BuildArea::LEVELS {
            // TS 108-132: shadow -> lightmap.
            let shademap = &self.shadow[level as usize];
            const LIGHT_AMBIENT: i32 = 96;
            const LIGHT_ATTENUATION: i32 = 768;
            const LIGHT_X: i32 = -50;
            const LIGHT_Y: i32 = -10;
            const LIGHT_Z: i32 = -50;
            let light_mag =
                (f64::sqrt((LIGHT_X * LIGHT_X + LIGHT_Y * LIGHT_Y + LIGHT_Z * LIGHT_Z) as f64))
                    as i32;
            let light_magnitude = (LIGHT_ATTENUATION * light_mag) >> 8;
            for row in &mut lightmap {
                row.fill(0);
            }

            for z in 1..BuildArea::SIZE - 1 {
                for x in 1..BuildArea::SIZE - 1 {
                    let dx = groundh[level as usize][(x + 1) as usize][z as usize]
                        - groundh[level as usize][(x - 1) as usize][z as usize];
                    let dz = groundh[level as usize][x as usize][(z + 1) as usize]
                        - groundh[level as usize][x as usize][(z - 1) as usize];
                    let len = (f64::sqrt((dx * dx + 65536 + dz * dz) as f64)) as i32;
                    let normal_x = (dx << 8) / len;
                    let normal_y = 65536 / len;
                    let normal_z = (dz << 8) / len;
                    let light = LIGHT_AMBIENT
                        + ((LIGHT_X * normal_x + LIGHT_Y * normal_y + LIGHT_Z * normal_z)
                            / light_magnitude);
                    let shade = (shademap[(x - 1) as usize][z as usize] >> 2) as i32
                        + (shademap[(x + 1) as usize][z as usize] >> 3) as i32
                        + (shademap[x as usize][(z - 1) as usize] >> 2) as i32
                        + (shademap[x as usize][(z + 1) as usize] >> 3) as i32
                        + (shademap[x as usize][z as usize] >> 1) as i32;
                    lightmap[x as usize][z as usize] = light - shade;
                }
            }

            // TS 138-143: zero the running floor-type totals per level.
            huetot.fill(0);
            sattot.fill(0);
            ligtot.fill(0);
            comtot.fill(0);
            tot.fill(0);

            // TS 145-322: the 10x10 blend window over floort1, setting the
            // ground squares. The `| 0` truncations are plain i32 division
            // (truncation toward zero, same as JS); `blendCom`/`blendTot`
            // are nonzero whenever t1 > 0 because the tile itself is inside
            // its own window.
            for x0 in -5..BuildArea::SIZE + 5 {
                for z0 in 0..BuildArea::SIZE {
                    let x1 = x0 + 5;
                    if (0..BuildArea::SIZE).contains(&x1) {
                        let t1 = self.floort1[level as usize][x1 as usize][z0 as usize] as i32;
                        if t1 > 0 {
                            let flo = cache.flo((t1 - 1) as usize);
                            huetot[z0 as usize] += flo.underlay_hue;
                            sattot[z0 as usize] += flo.saturation;
                            ligtot[z0 as usize] += flo.lightness;
                            comtot[z0 as usize] += flo.chroma;
                            tot[z0 as usize] += 1;
                        }
                    }

                    let x2 = x0 - 5;
                    if (0..BuildArea::SIZE).contains(&x2) {
                        let t1 = self.floort1[level as usize][x2 as usize][z0 as usize] as i32;
                        if t1 > 0 {
                            let flo = cache.flo((t1 - 1) as usize);
                            huetot[z0 as usize] -= flo.underlay_hue;
                            sattot[z0 as usize] -= flo.saturation;
                            ligtot[z0 as usize] -= flo.lightness;
                            comtot[z0 as usize] -= flo.chroma;
                            tot[z0 as usize] -= 1;
                        }
                    }
                }

                if (1..BuildArea::SIZE - 1).contains(&x0) {
                    let mut blend_hue = 0;
                    let mut blend_sat = 0;
                    let mut blend_lig = 0;
                    let mut blend_com = 0;
                    let mut blend_tot = 0;

                    for z0 in -5..BuildArea::SIZE + 5 {
                        let dz1 = z0 + 5;
                        if (0..BuildArea::SIZE).contains(&dz1) {
                            blend_hue += huetot[dz1 as usize];
                            blend_sat += sattot[dz1 as usize];
                            blend_lig += ligtot[dz1 as usize];
                            blend_com += comtot[dz1 as usize];
                            blend_tot += tot[dz1 as usize];
                        }

                        let dz2 = z0 - 5;
                        if (0..BuildArea::SIZE).contains(&dz2) {
                            blend_hue -= huetot[dz2 as usize];
                            blend_sat -= sattot[dz2 as usize];
                            blend_lig -= ligtot[dz2 as usize];
                            blend_com -= comtot[dz2 as usize];
                            blend_tot -= tot[dz2 as usize];
                        }

                        // TS short-circuits left to right: the mapl reads
                        // below only run for interior z0 (TS 200-205).
                        if Self::ground_tile_visible(
                            mapl,
                            level,
                            x0,
                            z0,
                            self.low_mem,
                            self.minusedlevel,
                        ) {
                            let t1 = self.floort1[level as usize][x0 as usize][z0 as usize] as i32;
                            let t2 = self.floort2[level as usize][x0 as usize][z0 as usize] as i32;

                            if t1 > 0 || t2 > 0 {
                                let height_sw = groundh[level as usize][x0 as usize][z0 as usize];
                                let height_se =
                                    groundh[level as usize][(x0 + 1) as usize][z0 as usize];
                                let height_ne =
                                    groundh[level as usize][(x0 + 1) as usize][(z0 + 1) as usize];
                                let height_nw =
                                    groundh[level as usize][x0 as usize][(z0 + 1) as usize];

                                let light_sw = lightmap[x0 as usize][z0 as usize];
                                let light_se = lightmap[(x0 + 1) as usize][z0 as usize];
                                let light_ne = lightmap[(x0 + 1) as usize][(z0 + 1) as usize];
                                let light_nw = lightmap[x0 as usize][(z0 + 1) as usize];

                                let mut t1_colour = -1;
                                let mut t1_rand_colour = -1;

                                if t1 > 0 {
                                    let hue = (blend_hue * 256) / blend_com;
                                    let sat = blend_sat / blend_tot;
                                    let lig = blend_lig / blend_tot;
                                    t1_colour = Self::get_table(hue, sat, lig);

                                    let random_hue = (hue + self.hue_off) & 0xff;
                                    let random_lig = (lig + self.lig_off).clamp(0, 255);
                                    t1_rand_colour = Self::get_table(random_hue, sat, random_lig);
                                }

                                if level > 0 {
                                    let mut occludes = t1 != 0
                                        || self.floors[level as usize][x0 as usize][z0 as usize]
                                            == TerrainOverlayShape::PLAIN as u8;

                                    if t2 > 0 && !cache.flo((t2 - 1) as usize).occlude {
                                        occludes = false;
                                    }

                                    // occludes && flat
                                    if occludes
                                        && height_sw == height_se
                                        && height_sw == height_ne
                                        && height_sw == height_nw
                                    {
                                        self.mapo[level as usize][x0 as usize][z0 as usize] |=
                                            0x924;
                                    }
                                }

                                let mut underlay = 0;
                                if t1_colour != -1 {
                                    underlay = Pix3D::colour_table()
                                        [Self::get_ucol(t1_rand_colour, 96) as usize];
                                }

                                if t2 == 0 {
                                    world.set_ground(
                                        level,
                                        x0,
                                        z0,
                                        TerrainOverlayShape::PLAIN,
                                        LocAngle::WEST,
                                        -1,
                                        height_sw,
                                        height_se,
                                        height_ne,
                                        height_nw,
                                        Self::get_ucol(t1_colour, light_sw),
                                        Self::get_ucol(t1_colour, light_se),
                                        Self::get_ucol(t1_colour, light_ne),
                                        Self::get_ucol(t1_colour, light_nw),
                                        Colour::BLACK,
                                        Colour::BLACK,
                                        Colour::BLACK,
                                        Colour::BLACK,
                                        underlay,
                                        Colour::BLACK,
                                    );
                                } else {
                                    let shape = self.floors[level as usize][x0 as usize]
                                        [z0 as usize]
                                        as i32
                                        + 1;
                                    let rotation = self.floorr[level as usize][x0 as usize]
                                        [z0 as usize]
                                        as i32;
                                    let flo = cache.flo((t2 - 1) as usize);

                                    let mut texture = flo.texture;
                                    let t2_colour;
                                    let overlay;
                                    if texture >= 0 {
                                        overlay = texture_averages
                                            .get(texture as usize)
                                            .copied()
                                            .unwrap_or(0);
                                        t2_colour = -1;
                                    } else if flo.colour == Colour::MAGENTA {
                                        overlay = 0;
                                        t2_colour = -2;
                                        texture = -1;
                                    } else {
                                        t2_colour =
                                            Self::get_table(flo.hue, flo.saturation, flo.lightness);
                                        overlay = Pix3D::colour_table()
                                            [Self::get_ocol(flo.overlay_hsl, 96) as usize];
                                    }

                                    world.set_ground(
                                        level,
                                        x0,
                                        z0,
                                        shape,
                                        rotation,
                                        texture,
                                        height_sw,
                                        height_se,
                                        height_ne,
                                        height_nw,
                                        Self::get_ucol(t1_colour, light_sw),
                                        Self::get_ucol(t1_colour, light_se),
                                        Self::get_ucol(t1_colour, light_ne),
                                        Self::get_ucol(t1_colour, light_nw),
                                        Self::get_ocol(t2_colour, light_sw),
                                        Self::get_ocol(t2_colour, light_se),
                                        Self::get_ocol(t2_colour, light_ne),
                                        Self::get_ocol(t2_colour, light_nw),
                                        underlay,
                                        overlay,
                                    );
                                }
                            }
                        }
                    }
                }
            }

            // TS 325-329: per-tile draw layer.
            for stz in 1..BuildArea::SIZE - 1 {
                for stx in 1..BuildArea::SIZE - 1 {
                    world.set_layer(
                        level,
                        stx,
                        stz,
                        Self::get_vis_below_level(mapl, level, stx, stz),
                    );
                }
            }
        }

        // TS 331: `world?.shareLight(64, 768, -50, -10, -50)`. Task 3b:
        // the models live on the render side now, so `finishBuild` only
        // flags the pass; the renderer runs it over its lazily-decoded
        // models on the first frame after the build. A headless client
        // leaves the flag pending and never decodes a model.
        world.share_light_pending = true;

        // Task 5 rule 6: the overlay meshes were only built when headed
        // (`World.overlay_mesh`); the renderer materializes them from the
        // tile stamps on its first frame after the build. A headless
        // client leaves the flag pending and never pays the mesh.
        world.overlay_pending = true;

        Self::push_down_link_below(world, mapl);

        // TS 341-497: the occluder pass. `wall0`/`wall1`/`floor` are the
        // per-top-level occlusion bits (shifted 3 per level); runs of >= 8
        // (walls) or >= 4 (floors) tiles become `World.setOcclude` boxes.
        let mut wall0 = 0x1; // set by walls with rotation 0 or 2
        let mut wall1 = 0x2; // set by walls with rotation 1 or 3
        let mut floor = 0x4; // set by floors which are flat

        for top_level in 0..BuildArea::LEVELS {
            if top_level > 0 {
                wall0 <<= 3;
                wall1 <<= 3;
                floor <<= 3;
            }

            for level in 0..=top_level {
                for tile_z in 0..=BuildArea::SIZE {
                    for tile_x in 0..=BuildArea::SIZE {
                        if self.mapo[level as usize][tile_x as usize][tile_z as usize] & wall0 != 0
                        {
                            let mut min_tile_z = tile_z;
                            let mut max_tile_z = tile_z;
                            let mut min_level = level;
                            let mut max_level = level;

                            while min_tile_z > 0
                                && self.mapo[level as usize][tile_x as usize]
                                    [(min_tile_z - 1) as usize]
                                    & wall0
                                    != 0
                            {
                                min_tile_z -= 1;
                            }

                            while max_tile_z < BuildArea::SIZE
                                && self.mapo[level as usize][tile_x as usize]
                                    [(max_tile_z + 1) as usize]
                                    & wall0
                                    != 0
                            {
                                max_tile_z += 1;
                            }

                            while min_level > 0 {
                                let mut blocked = false;
                                for z in min_tile_z..=max_tile_z {
                                    if self.mapo[(min_level - 1) as usize][tile_x as usize]
                                        [z as usize]
                                        & wall0
                                        == 0
                                    {
                                        blocked = true;
                                        break;
                                    }
                                }
                                if blocked {
                                    break;
                                }
                                min_level -= 1;
                            }

                            while max_level < top_level {
                                let mut blocked = false;
                                for z in min_tile_z..=max_tile_z {
                                    if self.mapo[(max_level + 1) as usize][tile_x as usize]
                                        [z as usize]
                                        & wall0
                                        == 0
                                    {
                                        blocked = true;
                                        break;
                                    }
                                }
                                if blocked {
                                    break;
                                }
                                max_level += 1;
                            }

                            let area = (max_level + 1 - min_level) * (max_tile_z + 1 - min_tile_z);
                            if area >= 8 {
                                let min_y = groundh[max_level as usize][tile_x as usize]
                                    [min_tile_z as usize]
                                    - 240;
                                let max_x = groundh[min_level as usize][tile_x as usize]
                                    [min_tile_z as usize];

                                world.set_occlude(
                                    top_level,
                                    1,
                                    tile_x * 128,
                                    min_y,
                                    min_tile_z * 128,
                                    tile_x * 128,
                                    max_x,
                                    max_tile_z * 128 + 128,
                                );

                                for l in min_level..=max_level {
                                    for z in min_tile_z..=max_tile_z {
                                        self.mapo[l as usize][tile_x as usize][z as usize] &=
                                            !wall0;
                                    }
                                }
                            }
                        }

                        if self.mapo[level as usize][tile_x as usize][tile_z as usize] & wall1 != 0
                        {
                            let mut min_tile_x = tile_x;
                            let mut max_tile_x = tile_x;
                            let mut min_level = level;
                            let mut max_level = level;

                            while min_tile_x > 0
                                && self.mapo[level as usize][(min_tile_x - 1) as usize]
                                    [tile_z as usize]
                                    & wall1
                                    != 0
                            {
                                min_tile_x -= 1;
                            }

                            while max_tile_x < BuildArea::SIZE
                                && self.mapo[level as usize][(max_tile_x + 1) as usize]
                                    [tile_z as usize]
                                    & wall1
                                    != 0
                            {
                                max_tile_x += 1;
                            }

                            while min_level > 0 {
                                let mut blocked = false;
                                for x in min_tile_x..=max_tile_x {
                                    if self.mapo[(min_level - 1) as usize][x as usize]
                                        [tile_z as usize]
                                        & wall1
                                        == 0
                                    {
                                        blocked = true;
                                        break;
                                    }
                                }
                                if blocked {
                                    break;
                                }
                                min_level -= 1;
                            }

                            while max_level < top_level {
                                let mut blocked = false;
                                for x in min_tile_x..=max_tile_x {
                                    if self.mapo[(max_level + 1) as usize][x as usize]
                                        [tile_z as usize]
                                        & wall1
                                        == 0
                                    {
                                        blocked = true;
                                        break;
                                    }
                                }
                                if blocked {
                                    break;
                                }
                                max_level += 1;
                            }

                            let area = (max_level + 1 - min_level) * (max_tile_x + 1 - min_tile_x);

                            if area >= 8 {
                                let min_y = groundh[max_level as usize][min_tile_x as usize]
                                    [tile_z as usize]
                                    - 240;
                                let max_y = groundh[min_level as usize][min_tile_x as usize]
                                    [tile_z as usize];

                                world.set_occlude(
                                    top_level,
                                    2,
                                    min_tile_x * 128,
                                    min_y,
                                    tile_z * 128,
                                    max_tile_x * 128 + 128,
                                    max_y,
                                    tile_z * 128,
                                );

                                for l in min_level..=max_level {
                                    for x in min_tile_x..=max_tile_x {
                                        self.mapo[l as usize][x as usize][tile_z as usize] &=
                                            !wall1;
                                    }
                                }
                            }
                        }

                        if self.mapo[level as usize][tile_x as usize][tile_z as usize] & floor != 0
                        {
                            let mut min_tile_x = tile_x;
                            let mut max_tile_x = tile_x;
                            let mut min_tile_z = tile_z;
                            let mut max_tile_z = tile_z;

                            while min_tile_z > 0
                                && self.mapo[level as usize][tile_x as usize]
                                    [(min_tile_z - 1) as usize]
                                    & floor
                                    != 0
                            {
                                min_tile_z -= 1;
                            }

                            while max_tile_z < BuildArea::SIZE
                                && self.mapo[level as usize][tile_x as usize]
                                    [(max_tile_z + 1) as usize]
                                    & floor
                                    != 0
                            {
                                max_tile_z += 1;
                            }

                            while min_tile_x > 0 {
                                let mut blocked = false;
                                for z in min_tile_z..=max_tile_z {
                                    if self.mapo[level as usize][(min_tile_x - 1) as usize]
                                        [z as usize]
                                        & floor
                                        == 0
                                    {
                                        blocked = true;
                                        break;
                                    }
                                }
                                if blocked {
                                    break;
                                }
                                min_tile_x -= 1;
                            }

                            while max_tile_x < BuildArea::SIZE {
                                let mut blocked = false;
                                for z in min_tile_z..=max_tile_z {
                                    if self.mapo[level as usize][(max_tile_x + 1) as usize]
                                        [z as usize]
                                        & floor
                                        == 0
                                    {
                                        blocked = true;
                                        break;
                                    }
                                }
                                if blocked {
                                    break;
                                }
                                max_tile_x += 1;
                            }

                            if (max_tile_x + 1 - min_tile_x) * (max_tile_z + 1 - min_tile_z) >= 4 {
                                let y = groundh[level as usize][min_tile_x as usize]
                                    [min_tile_z as usize];

                                world.set_occlude(
                                    top_level,
                                    4,
                                    min_tile_x * 128,
                                    y,
                                    min_tile_z * 128,
                                    max_tile_x * 128 + 128,
                                    y,
                                    max_tile_z * 128 + 128,
                                );

                                for x in min_tile_x..=max_tile_x {
                                    for z in min_tile_z..=max_tile_z {
                                        self.mapo[level as usize][x as usize][z as usize] &= !floor;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Headless finish path: applies `MapFlag::BLOCK` collision bits and
    /// `LinkBelow` `push_down` (everything `SharedRegionBase::extract` and
    /// headless gameplay consume), skipping the lightmap, 10x10 ground-colour
    /// blend, and occluder passes for a `World` that will be discarded.
    pub fn finish_build_headless(
        world: &mut World,
        collisions: &mut [Arc<CollisionMap>; 4],
        mapl: &[Vec<Vec<u8>>],
    ) {
        Self::apply_collision_and_push_down(world, collisions, mapl, true);
    }

    fn apply_collision_and_push_down(
        world: &mut World,
        collisions: &mut [Arc<CollisionMap>; 4],
        mapl: &[Vec<Vec<u8>>],
        push_down_now: bool,
    ) {
        // TS 76-90: `MapFlag.Block` tiles block their LinkBelow-corrected
        // level's collision grid.
        for level in 0..BuildArea::LEVELS {
            for x in 0..BuildArea::SIZE {
                for z in 0..BuildArea::SIZE {
                    if mapl[level as usize][x as usize][z as usize] as i32 & MapFlag::BLOCK != 0 {
                        let mut true_level = level;
                        if mapl[1][x as usize][z as usize] as i32 & MapFlag::LINK_BELOW != 0 {
                            true_level -= 1;
                        }
                        if true_level >= 0 {
                            Arc::make_mut(&mut collisions[true_level as usize]).block_ground(x, z);
                        }
                    }
                }
            }
        }
        if push_down_now {
            Self::push_down_link_below(world, mapl);
        }
    }

    fn push_down_link_below(world: &mut World, mapl: &[Vec<Vec<u8>>]) {
        // TS 333-339: `LinkBelow` tiles are pushed down a level.
        for x in 0..BuildArea::SIZE {
            for z in 0..BuildArea::SIZE {
                if mapl[1][x as usize][z as usize] as i32 & MapFlag::LINK_BELOW != 0 {
                    world.push_down(x, z);
                }
            }
        }
    }

    /// `fadeAdjacent(startZ, startX, endZ, endX)` from client-ts
    /// (ClientBuild.ts 543-565): smooth the level-0 seam around a map
    /// square with no ground data — the border tiles inherit their
    /// neighbour's height and the square's shadow is pinned at 127.
    pub fn fade_adjacent(
        &mut self,
        groundh: &mut LevelHeightmaps,
        start_z: i32,
        start_x: i32,
        end_z: i32,
        end_x: i32,
    ) {
        for z in start_z..=start_z + end_z {
            for x in start_x..=start_x + end_x {
                if (0..BuildArea::SIZE).contains(&x) && (0..BuildArea::SIZE).contains(&z) {
                    self.shadow[0][x as usize][z as usize] = 127;

                    if start_x == x && x > 0 {
                        groundh[0][x as usize][z as usize] =
                            groundh[0][(x - 1) as usize][z as usize];
                    }

                    if start_x + end_x == x && x < BuildArea::SIZE - 1 {
                        groundh[0][x as usize][z as usize] =
                            groundh[0][(x + 1) as usize][z as usize];
                    }

                    if start_z == z && z > 0 {
                        groundh[0][x as usize][z as usize] =
                            groundh[0][x as usize][(z - 1) as usize];
                    }

                    if start_z + end_z == z && z < BuildArea::SIZE - 1 {
                        groundh[0][x as usize][z as usize] =
                            groundh[0][x as usize][(z + 1) as usize];
                    }
                }
            }
        }
    }

    /// `getTable(hue, saturation, lightness)` from client-ts
    /// (ClientBuild.ts 1145-1158): the HSL-packed colour-table index.
    fn get_table(hue: i32, mut saturation: i32, lightness: i32) -> i32 {
        if lightness > 179 {
            saturation /= 2;
        }
        if lightness > 192 {
            saturation /= 2;
        }
        if lightness > 217 {
            saturation /= 2;
        }
        if lightness > 243 {
            saturation /= 2;
        }
        ((hue / 4) << 10) + ((saturation / 32) << 7) + (lightness / 2)
    }

    /// `getUCol(hsl, lightness)` from client-ts (ClientBuild.ts 1397-1408):
    /// replace the low 7 lightness bits of an HSL colour, with the -1
    /// "no colour" sentinel and the 2..126 clamp.
    fn get_ucol(hsl: i32, mut lightness: i32) -> i32 {
        if hsl == -1 {
            return 12345678;
        }

        lightness = (lightness * (hsl & 0x7f)) / 128;
        lightness = lightness.clamp(2, 126);

        (hsl & 0xff80) + lightness
    }

    /// `getOCol(hsl, scalar)` from client-ts (ClientBuild.ts 1412-1431):
    /// the overlay-colour variant of `getUCol`, with the -2 magenta
    /// sentinel and the -1 "scalar as grey" case.
    fn get_ocol(hsl: i32, mut scalar: i32) -> i32 {
        if hsl == -2 {
            return 12345678;
        }

        if hsl == -1 {
            scalar = scalar.clamp(0, 127);
            return 127 - scalar;
        }

        scalar = (scalar * (hsl & 0x7f)) / 128;
        scalar = scalar.clamp(2, 126);

        (hsl & 0xff80) + scalar
    }

    /// `getVisBelowLevel(level, stx, stz)` from client-ts (ClientBuild.ts
    /// 1137-1142): which level's collision a loc belongs to.
    fn get_vis_below_level(mapl: &[Vec<Vec<u8>>], level: i32, stx: i32, stz: i32) -> i32 {
        if mapl[level as usize][stx as usize][stz as usize] as i32 & MapFlag::VIS_BELOW == 0 {
            return if level <= 0
                || mapl[1][stx as usize][stz as usize] as i32 & MapFlag::LINK_BELOW == 0
            {
                level
            } else {
                level - 1
            };
        }

        0
    }
}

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
