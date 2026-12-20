//! Map build: produces or reuses a `SharedRegionBase` (heights, map flags,
//! collision, static locs) shared through the process-wide region cache.
//! `map_build` keeps a 3D world only when wanted; the simulation reads the
//! base plus the client's loc overlay.
use std::borrow::Cow;
use std::hash::{Hash as _, Hasher as _};

use super::types::*;
use super::*;
use crate::core::build::LocScene;
use crate::core::region_cache::{lookup_region, publish_region, RegionExtractSpec, RegionKey};

/// Parameters for creating the 3D world of a scene build.
struct BuildWorldParams {
    terrain_h: LevelHeightmaps,
    base_level: i32,
    overlay_mesh: bool,
}

impl Client {
    /// `lowmem` after the Lumbridge-caves override (TS 5163-5171).
    pub(super) fn effective_build_lowmem(&self) -> bool {
        self.config.lowmem
            && !self
                .map_build_index
                .iter()
                .any(|&index| index >> 8 == 33 && (71..=73).contains(&(index & 0xff)))
    }

    /// The cache key of the requested build, or `None` when the result
    /// depends on state outside the squares: an instance (377 opcode 53)
    /// or a missing land square, whose tiles keep the previous build's
    /// heights and flags.
    fn region_key(&self, effective_lowmem: bool) -> Option<RegionKey> {
        if self.has_instance_region_377()
            || self.map_build_ground_data.is_empty()
            || self.map_build_ground_data.iter().any(Option::is_none)
        {
            return None;
        }
        Some(RegionKey {
            cache_identity: Arc::as_ptr(&self.cache) as usize,
            revision: self.revision,
            centre_zone_x: self.map_build_centre_zone_x,
            centre_zone_z: self.map_build_centre_zone_z,
            effective_lowmem,
            build_level: if effective_lowmem {
                self.minusedlevel as u8
            } else {
                0
            },
            data_digest: Self::map_data_digest(
                &self.map_build_index,
                &self.map_build_ground_file,
                &self.map_build_location_file,
                &self.map_build_ground_data,
                &self.map_build_location_data,
            ),
        })
    }

    fn map_data_digest(
        index: &[i32],
        ground_file: &[i32],
        location_file: &[i32],
        ground: &[Option<Arc<Vec<u8>>>],
        location: &[Option<Arc<Vec<u8>>>],
    ) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        index.hash(&mut hasher);
        ground_file.hash(&mut hasher);
        location_file.hash(&mut hasher);
        ground.hash(&mut hasher);
        location.hash(&mut hasher);
        hasher.finish()
    }
    fn map_archive(&self) -> Option<&Arc<crate::unpack::PreparedMapArchive>> {
        self.session_profile.as_ref()?.map_archive()
    }

    fn read_archive_square(
        archive: &crate::unpack::PreparedMapArchive,
        revision: ClientRevision,
        is_location: bool,
        file: i32,
    ) -> Option<Arc<Vec<u8>>> {
        if file == -1 {
            return None;
        }
        archive
            .read(file)
            .ok()
            .flatten()
            .map(|bytes| intern_map_square_bytes(revision, is_location, file, bytes))
    }

    fn read_map_files(&self, files: &[i32], is_location: bool) -> Vec<Option<Arc<Vec<u8>>>> {
        let Some(archive) = self.map_archive() else {
            return vec![None; files.len()];
        };
        files
            .iter()
            .map(|&file| Self::read_archive_square(archive, self.revision, is_location, file))
            .collect()
    }

    /// The parked map squares, or a fresh read of the same records from the
    /// prepared map archive after `map_build` released them.
    pub(super) fn square_data(&self) -> SquareData<'_> {
        if !self.map_build_data_dropped {
            return SquareData {
                ground: Cow::Borrowed(&self.map_build_ground_data),
                location: Cow::Borrowed(&self.map_build_location_data),
            };
        }
        let ground = self.read_map_files(&self.map_build_ground_file, false);
        let location = self.read_map_files(&self.map_build_location_file, true);
        SquareData {
            ground: Cow::Owned(ground),
            location: Cow::Owned(location),
        }
    }

    /// Put back the squares `map_build` released before a same-zone rebuild
    /// (a low-memory level change) reads them. A record the archive cannot
    /// serve is requested from the update server instead.
    pub(in crate::client::client) fn restore_released_squares(&mut self) {
        if !self.map_build_data_dropped {
            return;
        }
        let data = self.square_data();
        let (ground, location) = (data.ground.into_owned(), data.location.into_owned());
        self.map_build_data_dropped = false;
        if let Some(od) = self.on_demand.as_mut() {
            for (files, data) in [
                (&self.map_build_ground_file, &ground),
                (&self.map_build_location_file, &location),
            ] {
                for (&file, square) in files.iter().zip(data) {
                    if file != -1 && square.is_none() {
                        od.request(3, file);
                    }
                }
            }
        }
        self.map_build_ground_data = ground;
        self.map_build_location_data = location;
    }

    /// Forget a release: the rebuild that follows requested new squares.
    pub(in crate::client::client) fn reset_released_squares(&mut self) {
        self.map_build_data_dropped = false;
    }

    /// Release the parked squares when the prepared map archive can serve
    /// every record again; a client without the archive keeps them.
    fn release_parked_squares(&mut self) {
        if self.has_instance_region_377() {
            return;
        }
        let Some(archive) = self.map_archive() else {
            return;
        };
        let servable = self
            .map_build_ground_file
            .iter()
            .chain(&self.map_build_location_file)
            .all(|&file| file == -1 || archive.contains(file));
        if !servable {
            return;
        }
        self.map_build_ground_data = Vec::new();
        self.map_build_location_data = Vec::new();
        self.map_build_data_dropped = true;
    }

    /// `true` when `check_scene` has squares to wait on or build from.
    pub(in crate::client::client) fn map_squares_known(&self) -> bool {
        self.map_build_data_dropped
            || !(self.map_build_ground_data.is_empty() || self.map_build_location_data.is_empty())
    }

    /// Load the ground pass for a normal (non-instance) build.
    fn load_ground_squares(
        &self,
        build: &mut ClientBuild,
        data: &SquareData<'_>,
        groundh: &mut LevelHeightmaps,
        mapl: &mut MapFlags,
    ) {
        for (i, square) in data.ground.iter().enumerate() {
            let x = (self.map_build_index[i] >> 8) * 64 - self.map_build_base_x;
            let z = (self.map_build_index[i] & 0xff) * 64 - self.map_build_base_z;
            if let Some(square) = square {
                build.load_ground(
                    groundh,
                    mapl,
                    square,
                    (
                        (self.map_build_centre_zone_x - 6) * 8,
                        (self.map_build_centre_zone_z - 6) * 8,
                    ),
                    x,
                    z,
                );
            }
        }
        // missing land squares fade into the neighbouring heights, but
        // only outside the deep underground (TS 5187-5193).
        for (i, square) in data.ground.iter().enumerate() {
            let x = (self.map_build_index[i] >> 8) * 64 - self.map_build_base_x;
            let z = (self.map_build_index[i] & 0xff) * 64 - self.map_build_base_z;
            if square.is_none() && self.map_build_centre_zone_z < 800 {
                build.fade_adjacent(groundh, z, x, 64, 64);
            }
        }
    }

    /// Load the location pass for a normal (non-instance) build.
    fn load_location_squares(
        &self,
        build: &mut ClientBuild,
        data: &SquareData<'_>,
        world: &mut World,
        collision: &mut [Arc<CollisionMap>; 4],
        terrain_h: &LevelHeightmaps,
        terrain_m: &MapFlags,
    ) {
        for (i, square) in data.location.iter().enumerate() {
            if let Some(square) = square {
                let x = (self.map_build_index[i] >> 8) * 64 - self.map_build_base_x;
                let z = (self.map_build_index[i] & 0xff) * 64 - self.map_build_base_z;
                build.load_locations(
                    &mut LocScene {
                        cache: &self.cache,
                        world,
                        groundh: terrain_h,
                        mapl: terrain_m,
                    },
                    collision,
                    square,
                    x,
                    z,
                    self.loop_cycle,
                );
            }
        }
    }

    /// Resolve the terrain sources for the loc pass: the base region's
    /// heights/flags when hydrating, otherwise the freshly loaded ones.
    fn terrain_sources<'a>(
        &'a self,
        terrain: Option<&'a SharedRegionBase>,
        groundh: &'a LevelHeightmaps,
        mapl: &'a MapFlags,
    ) -> (&'a LevelHeightmaps, &'a MapFlags) {
        match terrain {
            Some(base) => (&*base.groundh, &*base.mapl),
            None => (groundh, mapl),
        }
    }

    /// Resolve the initial heights and flags for a scene build: `start`
    /// seeds them, otherwise the terrain base or the client's current ones.
    fn build_terrain_start(
        &self,
        start: Option<(LevelHeightmaps, MapFlags)>,
        terrain: Option<&SharedRegionBase>,
    ) -> (LevelHeightmaps, MapFlags) {
        match (start, terrain) {
            (Some(start), _) => start,
            (None, Some(base)) => ((*base.groundh).clone(), (*base.mapl).clone()),
            (None, None) => ((*self.groundh).clone(), (*self.mapl).clone()),
        }
    }

    /// Clear map flags for revision 377 (Java Client.java:3518-3524).
    fn clear_map_flags_377(mapl: &mut MapFlags) {
        for level in mapl.iter_mut() {
            for row in level.iter_mut() {
                row.fill(0);
            }
        }
    }

    /// Load the ground pass for one scene build.
    fn load_ground_pass(
        &self,
        build: &mut ClientBuild,
        data: &SquareData<'_>,
        groundh: &mut LevelHeightmaps,
        mapl: &mut MapFlags,
        collision: &mut [Arc<CollisionMap>; 4],
    ) {
        if self.has_instance_region_377() {
            self.load_region_ground_377(build, &data.ground, groundh, mapl, collision);
        } else if !data.ground.is_empty() {
            self.load_ground_squares(build, data, groundh, mapl);
        }
    }

    /// Load the location pass for one scene build.
    fn load_location_pass(
        &self,
        build: &mut ClientBuild,
        data: &SquareData<'_>,
        world: &mut World,
        collision: &mut [Arc<CollisionMap>; 4],
        terrain_h: &LevelHeightmaps,
        terrain_m: &MapFlags,
    ) {
        if self.has_instance_region_377() {
            self.load_region_locations_377(
                build,
                &data.location,
                world,
                collision,
                terrain_h,
                terrain_m,
            );
        } else {
            self.load_location_squares(build, data, world, collision, terrain_h, terrain_m);
        }
    }

    /// Create the 3D world for a scene build.
    fn create_build_world(params: BuildWorldParams) -> Box<World> {
        // Java hands `World` the one `groundh` array Client writes.
        let mut world = Box::new(World::new(
            params.terrain_h,
            BuildArea::SIZE,
            BuildArea::LEVELS,
            BuildArea::SIZE,
        ));
        world.reset_map();
        world.overlay_mesh = params.overlay_mesh;
        world.fill_base_level(params.base_level);
        world
    }

    /// Finish a scene build: compute shadows when a full world is retained,
    /// otherwise run the headless finish.
    fn finish_scene_build(
        &self,
        build: &mut ClientBuild,
        full_world: bool,
        world: &mut World,
        collision: &mut [Arc<CollisionMap>; 4],
        terrain_h: &LevelHeightmaps,
        terrain_m: &MapFlags,
    ) {
        if full_world {
            build.finish_build(
                &self.cache,
                &self.tex_average,
                world,
                collision,
                terrain_h,
                terrain_m,
            );
        } else {
            ClientBuild::finish_build_headless(world, collision, terrain_m);
        }
    }

    /// One scene build into owned state. `start` seeds the heights and
    /// flags (the previous build's, as Java's shared arrays keep tiles of a
    /// missing square). With `terrain` the loc pass reads that base's final
    /// heights and flags instead of the freshly loaded ones (hydration).
    pub(super) fn build_scene(
        &self,
        data: &SquareData<'_>,
        (effective_lowmem, build_level): (bool, i32),
        start: Option<(LevelHeightmaps, MapFlags)>,
        terrain: Option<&SharedRegionBase>,
        mode: SceneBuildMode,
    ) -> SceneBuild {
        let (full_world, overlay_mesh) = match mode {
            SceneBuildMode::HeadlessDiscard => (false, false),
            SceneBuildMode::Retain { overlay_mesh } => (true, overlay_mesh),
        };
        let (mut groundh, mut mapl) = self.build_terrain_start(start, terrain);
        let mut collision: [Arc<CollisionMap>; 4] =
            std::array::from_fn(|_| Arc::new(CollisionMap::new()));
        if self.revision.spec().clears_map_flags_on_build {
            Self::clear_map_flags_377(&mut mapl);
        }

        let mut build = ClientBuild::new();
        build.low_mem = effective_lowmem;
        build.minusedlevel = build_level;
        build.compute_shadows = full_world;

        self.load_ground_pass(&mut build, data, &mut groundh, &mut mapl, &mut collision);

        let (terrain_h, terrain_m) = self.terrain_sources(terrain, &groundh, &mapl);
        let world_params = BuildWorldParams {
            terrain_h: terrain_h.clone(),
            base_level: if effective_lowmem { build_level } else { 0 },
            overlay_mesh,
        };
        let mut world = Self::create_build_world(world_params);

        self.load_location_pass(
            &mut build,
            data,
            &mut world,
            &mut collision,
            terrain_h,
            terrain_m,
        );

        self.finish_scene_build(
            &mut build,
            full_world,
            &mut world,
            &mut collision,
            terrain_h,
            terrain_m,
        );
        SceneBuild {
            world,
            collision,
            groundh,
            mapl,
        }
    }

    /// `mapBuild` from client-ts (5141): build (or reuse) the region,
    /// install its shared heights, flags and collision, keep a 3D world
    /// only when wanted, then place ground objects, re-apply permanent loc
    /// changes and prefetch the edge map files.
    pub(in crate::client::client) fn map_build(&mut self) {
        self.minimap_level = -1;
        self.spotanims.clear();
        self.projectiles.clear();

        self.send_build_keepalive();

        let effective_lowmem = self.effective_build_lowmem();
        let params = (
            effective_lowmem,
            if effective_lowmem {
                self.minusedlevel
            } else {
                0
            },
        );
        let key = self.region_key(effective_lowmem);
        let cached = key.as_ref().and_then(|key| lookup_region(key, &self.cache));
        let (base, world) = match cached {
            Some(base) => {
                let world = self.world_resident().then(|| {
                    let data = self.square_data();
                    self.build_scene(
                        &data,
                        params,
                        None,
                        Some(&base),
                        SceneBuildMode::Retain {
                            overlay_mesh: self.draw,
                        },
                    )
                    .world
                });
                (base, world)
            }
            None => self.build_and_publish(key, params),
        };
        self.install_region(base);
        self.world = world;

        // The scene is now re-stamped with this build's locs. The snapshot's
        // loc family is gated on `gens.scene`, which the server bumps on the
        // map-build packet — that can land before this local re-stamp runs.
        // Bump it again so any snapshot read after this tick rebuilds the
        // loc list from the fresh scene, never the previous build's locs.
        self.gens.scene += 1;

        self.out.p1_enc(self.client_opcode(ClientProt::NO_TIMEOUT));

        for (x, z) in self.ground_obj.tiles_on_level(self.minusedlevel) {
            self.show_object(x, z);
        }

        self.loc_change_post_build();
        self.build_minusedlevel = self.minusedlevel;

        self.unload_unused_lowmem_models();

        if let Some(od) = self.on_demand.as_mut() {
            od.clear_prefetches();
        }

        self.prefetch_edge_map_files();

        self.release_parked_squares();
    }

    /// Send the NO_TIMEOUT keepalive packets that precede a map build.
    fn send_build_keepalive(&mut self) {
        if self.has_instance_region_377() || !self.map_build_ground_data.is_empty() {
            self.out.p1_enc(self.client_opcode(ClientProt::NO_TIMEOUT));
        }
        if self.has_instance_region_377() || !self.map_build_location_data.is_empty() {
            self.out.p1_enc(self.client_opcode(ClientProt::NO_TIMEOUT));
        }
        self.out.p1_enc(self.client_opcode(ClientProt::NO_TIMEOUT));
    }

    /// Build a fresh region (cache miss), extract the shared base, publish
    /// it, and return it with the world when one is resident.
    fn build_and_publish(
        &mut self,
        key: Option<RegionKey>,
        params: (bool, i32),
    ) -> (Arc<SharedRegionBase>, Option<Box<World>>) {
        let built = {
            let data = self.square_data();
            let start = ((*self.groundh).clone(), (*self.mapl).clone());
            let mode = if self.world_resident() {
                SceneBuildMode::Retain {
                    overlay_mesh: self.draw,
                }
            } else {
                SceneBuildMode::HeadlessDiscard
            };
            self.build_scene(&data, params, Some(start), None, mode)
        };
        let base = Arc::new(SharedRegionBase::extract(RegionExtractSpec {
            key,
            params,
            cache: &self.cache,
            world: &built.world,
            collision: built.collision,
            groundh: built.groundh,
            mapl: built.mapl,
        }));
        publish_region(&base);
        (base, self.world_resident().then_some(built.world))
    }

    /// Compute the edge-of-build-area map file window to prefetch.
    fn edge_prefetch_window(&self) -> (i32, i32, i32, i32) {
        let mut left = ((self.map_build_centre_zone_x - 6) / 8) - 1;
        let mut right = ((self.map_build_centre_zone_x + 6) / 8) + 1;
        let mut bottom = ((self.map_build_centre_zone_z - 6) / 8) - 1;
        let mut top = ((self.map_build_centre_zone_z + 6) / 8) + 1;

        if self.within_tutorial_island {
            left = 49;
            right = 50;
            bottom = 49;
            top = 50;
        }
        (left, right, bottom, top)
    }

    /// TS 5264-5290: prefetch the map files one zone beyond the build
    /// area's edge (the tutorial island pins a fixed 2x2 window).
    fn prefetch_edge_map_files(&mut self) {
        let (left, right, bottom, top) = self.edge_prefetch_window();
        let Some(od) = self.on_demand.as_mut() else {
            return;
        };
        for x in left..=right {
            for z in bottom..=top {
                if left == x || right == x || bottom == z || top == z {
                    Self::prefetch_edge_tile(od, x, z);
                }
            }
        }
    }

    /// Prefetch the land and location map files for one edge tile.
    fn prefetch_edge_tile(od: &mut OnDemand, x: i32, z: i32) {
        let land = od.get_map_file(x, z, 0);
        if land != -1 {
            od.prefetch(3, land);
        }
        let loc = od.get_map_file(x, z, 1);
        if loc != -1 {
            od.prefetch(3, loc);
        }
    }

    pub(super) fn install_region(&mut self, base: Arc<SharedRegionBase>) {
        self.collision = base.base_collision.clone();
        self.groundh = base.groundh.clone();
        self.mapl = base.mapl.clone();
        self.region = base;
        self.loc_overlay.clear();
        self.region_build_generation = self.region_build_generation.wrapping_add(1);
    }

    /// Logout: no locs and open collision, keeping the heights and flags a
    /// later build of a missing square inherits.
    pub(in crate::client::client) fn clear_scene_locs(&mut self) {
        if let Some(world) = self.world.as_deref_mut() {
            world.reset_map();
        }
        let terrain = SharedRegionBase::with_terrain(self.groundh.clone(), self.mapl.clone());
        self.install_region(Arc::new(terrain));
    }
}
