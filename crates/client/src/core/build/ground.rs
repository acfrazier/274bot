use super::*;

struct LocationCheck<'a> {
    buf: Packet,
    cache: &'a Cache,
    low_mem: bool,
    x_offset: i32,
    z_offset: i32,
    ready: bool,
    loc_id: i32,
}

impl<'a> LocationCheck<'a> {
    fn new(
        cache: &'a Cache,
        src: &[u8],
        low_mem: bool,
        x_offset: i32,
        z_offset: i32,
    ) -> LocationCheck<'a> {
        LocationCheck {
            buf: Packet::new(src.to_vec()),
            cache,
            low_mem,
            x_offset,
            z_offset,
            ready: true,
            loc_id: -1,
        }
    }

    fn next_id(&mut self) -> bool {
        let delta_id = self.buf.gsmart();
        if delta_id == 0 {
            return false;
        }
        self.loc_id += delta_id;
        true
    }

    fn next_position(&mut self, loc_pos: &mut i32, skip: &mut bool) -> bool {
        let delta_pos = self.buf.gsmart();
        if delta_pos == 0 {
            return false;
        }
        if *skip {
            self.buf.g1();
            return true;
        }
        *loc_pos += delta_pos - 1;
        let z = *loc_pos & 0x3f;
        let x = (*loc_pos >> 6) & 0x3f;
        let shape = self.buf.g1() >> 2;
        let stx = self.x_offset + x;
        let stz = self.z_offset + z;
        if stx > 0 && stz > 0 && stx < 103 && stz < 103 {
            let loc = self.cache.loc(self.loc_id as usize);
            if shape != 22 || !self.low_mem || loc.active || loc.forcedecor {
                if !loc.check_model_all() {
                    self.ready = false;
                }
                *skip = true;
            }
        }
        true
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
    /// the `(x, z)` build base (`(centreZone - 6) * 8`); `xOffset`/`zOffset`
    /// are the square's local tiles. Out-of-area tiles still consume the
    /// packet bytes.
    pub fn load_ground(
        &mut self,
        groundh: &mut LevelHeightmaps,
        mapl: &mut [Vec<Vec<u8>>],
        src: &[u8],
        origin: (i32, i32),
        x_offset: i32,
        z_offset: i32,
    ) {
        let (origin_x, origin_z) = origin;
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
    pub(super) fn rotate_region_point(x: i32, z: i32, rotation: i32) -> (i32, i32) {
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
        let mut check = LocationCheck::new(cache, src, low_mem, x_offset, z_offset);
        while check.next_id() {
            let mut loc_pos = 0;
            let mut skip = false;
            while check.next_position(&mut loc_pos, &mut skip) {}
        }
        check.ready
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
    /// delta stream and place each in-area loc via `addLoc`. `scene.groundh`
    /// and `scene.mapl` are the `Client`'s scene grids the TS reads through
    /// its constructor references. `_loop_cycle` is the TS
    /// `Client.loopCycle` read by `ClientLocAnim`; loc animations start on
    /// the render side, so the build does not read it. Out-of-area tiles
    /// still consume the packet bytes.
    pub fn load_locations(
        &mut self,
        scene: &mut LocScene<'_>,
        collisions: &mut [Arc<CollisionMap>; 4],
        src: &[u8],
        x_offset: i32,
        z_offset: i32,
        _loop_cycle: i32,
    ) {
        let mapl = scene.mapl;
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
                self.add_loc(scene, collision, placed);
            }
        });
        debug_assert!(decoded.is_ok(), "prepared location record must be valid");
    }
}
