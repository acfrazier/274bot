//! Scene residency: the map build, the loc queries the simulation asks,
//! and the demand-driven 3D `World`.
//!
//! `map_build` produces a [`SharedRegionBase`] (heights, map flags,
//! collision and static locs) that every bot in the region shares through
//! the process-wide region cache. A client keeps a 3D [`World`] only while
//! `render_world_wanted` is set; the simulation (pathing, loc changes, loc
//! menus, snapshots) reads the base plus the client's [`LocOverlay`], so a
//! headless bot carries no tile graph at all. `hydrate_world` rebuilds the
//! world on demand and replays the overlay and ground objects onto it.
use std::borrow::Cow;
use std::collections::HashSet;

use super::*;
use crate::core::build::{LocInstance, LocScene};
use crate::core::region_cache::{
    for_each_loc_on_level, lookup_region, publish_region, LocWord, OverlaySink, RegionKey,
    SceneSprite, TileLocs, TileView,
};
use crate::dash3d::ObjStack;

#[derive(Clone, Copy)]
enum SceneBuildMode {
    HeadlessDiscard,
    Retain { overlay_mesh: bool },
}

/// The object stacks lying on scene tiles (`groundObj` in client-ts),
/// stored only for occupied tiles.
#[derive(Default)]
pub struct GroundObjects {
    cells: HashMap<(u8, u8, u8), LinkList<ClientObj>>,
}

fn ground_key(level: i32, x: i32, z: i32) -> Option<(u8, u8, u8)> {
    ((0..BuildArea::LEVELS).contains(&level)
        && (0..BuildArea::SIZE).contains(&x)
        && (0..BuildArea::SIZE).contains(&z))
    .then_some((level as u8, x as u8, z as u8))
}

impl GroundObjects {
    pub fn get(&self, level: i32, x: i32, z: i32) -> Option<&LinkList<ClientObj>> {
        self.cells.get(&ground_key(level, x, z)?)
    }

    pub fn get_mut(&mut self, level: i32, x: i32, z: i32) -> Option<&mut LinkList<ClientObj>> {
        self.cells.get_mut(&ground_key(level, x, z)?)
    }

    /// The stack on a tile, created empty when absent. Panics outside the
    /// build area, like the grid it replaces.
    pub fn get_or_insert(&mut self, level: i32, x: i32, z: i32) -> &mut LinkList<ClientObj> {
        let key = ground_key(level, x, z).expect("ground object tile is in the build area");
        self.cells.entry(key).or_default()
    }

    pub fn take(&mut self, level: i32, x: i32, z: i32) -> Option<LinkList<ClientObj>> {
        self.cells.remove(&ground_key(level, x, z)?)
    }

    /// Replace a tile's stack; `None` clears it.
    pub fn set(&mut self, level: i32, x: i32, z: i32, cell: Option<LinkList<ClientObj>>) {
        let Some(key) = ground_key(level, x, z) else {
            return;
        };
        match cell {
            Some(list) => {
                self.cells.insert(key, list);
            }
            None => {
                self.cells.remove(&key);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    pub fn len(&self) -> usize {
        self.cells.len()
    }

    pub fn clear(&mut self) {
        self.cells = HashMap::new();
    }

    /// Occupied tiles as `((level, x, z), stack)`, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = ((i32, i32, i32), &LinkList<ClientObj>)> {
        self.cells
            .iter()
            .map(|(&(l, x, z), list)| ((i32::from(l), i32::from(x), i32::from(z)), list))
    }

    /// Occupied `(x, z)` tiles of one level, sorted.
    pub fn tiles_on_level(&self, level: i32) -> Vec<(i32, i32)> {
        let mut tiles: Vec<(i32, i32)> = self
            .cells
            .keys()
            .filter(|(l, _, _)| i32::from(*l) == level)
            .map(|&(_, x, z)| (i32::from(x), i32::from(z)))
            .collect();
        tiles.sort_unstable();
        tiles
    }
}

/// One value a host derives from a client (for example the loc rows every
/// snapshot of one bot publishes) and shares between all readers of that
/// client, so several views of one client hold one copy. The client never
/// reads it; it drops with the client.
#[derive(Default)]
pub struct DerivedSlot(Mutex<Option<Arc<dyn std::any::Any + Send + Sync>>>);

impl DerivedSlot {
    /// The stored value, when it has type `T`.
    pub fn get<T: std::any::Any + Send + Sync>(&self) -> Option<Arc<T>> {
        let value = self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()?;
        value.downcast().ok()
    }

    /// Replace the stored value.
    pub fn set<T: std::any::Any + Send + Sync>(&self, value: Arc<T>) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(value);
    }
}

/// Synchronous `tryMove` BFS scratch (`dirMap`, `distMap`, `routeX`,
/// `routeZ`), lent from a small process-wide pool so idle bots own none.
pub(super) struct TryMoveScratch {
    pub(super) dir_map: Vec<i32>,
    pub(super) dist_map: Vec<i32>,
    pub(super) route_x: Vec<i32>,
    pub(super) route_z: Vec<i32>,
}

/// Scratch buffers kept for reuse; more concurrent callers allocate and
/// free their own.
const TRY_MOVE_POOL: usize = 4;
static TRY_MOVE_SCRATCH: Mutex<Vec<TryMoveScratch>> = Mutex::new(Vec::new());

pub(super) struct TryMoveLease(Option<TryMoveScratch>);

impl TryMoveScratch {
    pub(super) fn acquire() -> TryMoveLease {
        let pooled = TRY_MOVE_SCRATCH
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop();
        TryMoveLease(Some(pooled.unwrap_or_else(|| TryMoveScratch {
            dir_map: vec![0; BUILD_AREA_TILES],
            dist_map: vec![0; BUILD_AREA_TILES],
            route_x: vec![0; ROUTE_BUFFER],
            route_z: vec![0; ROUTE_BUFFER],
        })))
    }
}

impl std::ops::Deref for TryMoveLease {
    type Target = TryMoveScratch;
    fn deref(&self) -> &TryMoveScratch {
        self.0.as_ref().expect("lease holds scratch until drop")
    }
}

impl std::ops::DerefMut for TryMoveLease {
    fn deref_mut(&mut self) -> &mut TryMoveScratch {
        self.0.as_mut().expect("lease holds scratch until drop")
    }
}

impl Drop for TryMoveLease {
    fn drop(&mut self) {
        let Some(scratch) = self.0.take() else {
            return;
        };
        let mut pool = TRY_MOVE_SCRATCH.lock().unwrap_or_else(|p| p.into_inner());
        if pool.len() < TRY_MOVE_POOL {
            pool.push(scratch);
        }
    }
}

/// The tile and layer a loc change addresses: the `level`/`layer`/`x`/`z`
/// arguments of client-ts `locChangeCreate` and `locChangeUnchecked`.
#[derive(Clone, Copy)]
pub(super) struct LocSlot {
    pub(super) level: i32,
    pub(super) layer: i32,
    pub(super) x: i32,
    pub(super) z: i32,
}

impl LocSlot {
    /// The slot a queued loc change addresses.
    pub(super) fn of(loc: &LocChange) -> Self {
        Self {
            level: loc.level,
            layer: loc.layer,
            x: loc.x,
            z: loc.z,
        }
    }
}

/// The owned output of one scene build.
struct SceneBuild {
    world: Box<World>,
    collision: [Arc<CollisionMap>; 4],
    groundh: LevelHeightmaps,
    mapl: MapFlags,
}

/// The map squares one build reads.
struct SquareData<'a> {
    ground: Cow<'a, [Option<Vec<u8>>]>,
    location: Cow<'a, [Option<Vec<u8>>]>,
}

/// The `(id, shape, angle)` a placed loc word encodes.
fn loc_parts(word: LocWord) -> (i32, i32, i32) {
    let info = i32::from(word.info);
    ((word.typecode >> 14) & 0x7fff, info & 0x1f, info >> 6)
}

impl Client {
    // ---- residency control -------------------------------------------

    /// Whether this client keeps a 3D `World` (see
    /// [`Self::set_render_world_wanted`]).
    pub fn render_world_wanted(&self) -> bool {
        self.render_world_wanted
    }

    /// Demand or release the 3D `World`. Releasing drops it at once; the
    /// simulation keeps running from the shared region and this client's
    /// loc overlay. Demanding it while the scene is built hydrates it now,
    /// so a renderer attached this frame paints the current scene; before
    /// the first build an empty world stands in until `map_build`.
    pub fn set_render_world_wanted(&mut self, wanted: bool) {
        self.render_world_wanted = wanted;
        if !wanted {
            self.world = None;
        } else if self.world.is_none() {
            self.hydrate_world();
        }
    }

    /// A renderer is about to read the 3D world: hydrate it when absent. It
    /// stays while `draw` is on (map builds keep it) or while wanted.
    pub fn ensure_render_world(&mut self) {
        if self.world.is_none() {
            self.hydrate_world();
        }
    }

    /// Whether `map_build` keeps a 3D world: wanted, or a head is drawing.
    fn world_resident(&self) -> bool {
        self.render_world_wanted || self.draw
    }

    pub fn world(&self) -> Option<&World> {
        self.world.as_deref()
    }

    pub fn world_mut(&mut self) -> Option<&mut World> {
        self.world.as_deref_mut()
    }

    /// Rebuild the 3D `World` from the installed region: the map squares
    /// (re-read from the prepared map archive when the parked bytes were
    /// released), then the loc changes and ground objects since the build.
    pub fn hydrate_world(&mut self) {
        let base = self.region.clone();
        let Some(params) = base.build_params().filter(|_| self.scene_state == 2) else {
            let mut world = Box::new(World::new(
                (*self.groundh).clone(),
                BuildArea::SIZE,
                BuildArea::LEVELS,
                BuildArea::SIZE,
            ));
            world.overlay_mesh = self.draw;
            self.world = Some(world);
            return;
        };
        let mut world = {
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
        };
        self.replay_overlay(&mut world);
        self.world = Some(world);
        for (x, z) in self.ground_obj.tiles_on_level(self.minusedlevel) {
            self.show_object(x, z);
        }
        self.minimap_level = -1;
    }

    // ---- region accessors --------------------------------------------

    /// The shared simulation result of the last build.
    pub fn region(&self) -> &Arc<SharedRegionBase> {
        &self.region
    }

    /// Tiles whose locs changed since the last build.
    pub fn loc_overlay(&self) -> &LocOverlay {
        &self.loc_overlay
    }

    /// Bumped by every applied loc change.
    pub fn loc_generation(&self) -> u64 {
        self.loc_generation
    }

    /// Bumped whenever a build (or logout) installs new scene state.
    pub fn region_build_generation(&self) -> u64 {
        self.region_build_generation
    }

    /// Writable collision plane; copies the plane when it is shared.
    pub fn collision_mut(&mut self, level: usize) -> &mut CollisionMap {
        Arc::make_mut(&mut self.collision[level])
    }

    /// Writable heights; copies them when shared.
    pub fn groundh_mut(&mut self) -> &mut LevelHeightmaps {
        Arc::make_mut(&mut self.groundh)
    }

    /// Writable map flags; copies them when shared.
    pub fn mapl_mut(&mut self) -> &mut MapFlags {
        Arc::make_mut(&mut self.mapl)
    }

    fn tile_view(&self, level: i32, x: i32, z: i32) -> TileView<'_> {
        TileView::new(&self.region, &self.loc_overlay, level, x, z)
    }

    // ---- loc queries ---------------------------------------------------

    /// `World.wallType`: the wall typecode on a tile, or 0.
    pub fn wall_type(&self, level: i32, x: i32, z: i32) -> i32 {
        match self.world.as_deref() {
            Some(world) => world.wall_type(level, x, z),
            None => self.tile_view(level, x, z).wall().map_or(0, |w| w.typecode),
        }
    }

    /// `World.decorType`.
    pub fn decor_type(&self, level: i32, x: i32, z: i32) -> i32 {
        match self.world.as_deref() {
            Some(world) => world.decor_type(level, x, z),
            None => self
                .tile_view(level, x, z)
                .decor()
                .map_or(0, |w| w.typecode),
        }
    }

    /// `World.sceneType`: the first scenery sprite anchored on the tile.
    pub fn scene_type(&self, level: i32, x: i32, z: i32) -> i32 {
        match self.world.as_deref() {
            Some(world) => world.scene_type(level, x, z),
            None => self
                .tile_view(level, x, z)
                .scene()
                .map_or(0, |w| w.typecode),
        }
    }

    /// `World.gdType`.
    pub fn gd_type(&self, level: i32, x: i32, z: i32) -> i32 {
        match self.world.as_deref() {
            Some(world) => world.gd_type(level, x, z),
            None => self
                .tile_view(level, x, z)
                .ground_decor()
                .map_or(0, |w| w.typecode),
        }
    }

    /// `World.typeCode2`: the `(angle << 6) | shape` byte of the layer
    /// carrying `typecode` on a tile, or -1.
    pub fn type_code2(&self, level: i32, x: i32, z: i32, typecode: i32) -> i32 {
        match self.world.as_deref() {
            Some(world) => world.type_code2(level, x, z, typecode),
            None => self.tile_view(level, x, z).type_code2(typecode),
        }
    }

    /// The typecode and info byte on one tile layer (`LocLayer` constant).
    pub fn loc_word(&self, level: i32, x: i32, z: i32, layer: i32) -> Option<LocWord> {
        let word = |typecode: i32, typecode2: i32| LocWord {
            typecode,
            info: typecode2 as u8,
        };
        if let Some(world) = self.world.as_deref() {
            return match layer {
                LocLayer::WALL => world
                    .get_wall(level, x, z)
                    .map(|w| word(w.typecode, w.typecode2)),
                LocLayer::WALL_DECOR => world
                    .get_decor(level, x, z)
                    .map(|w| word(w.typecode, w.typecode2)),
                LocLayer::GROUND => world
                    .get_scene(level, x, z)
                    .map(|w| word(w.typecode, w.typecode2)),
                _ => world
                    .get_gd(level, x, z)
                    .map(|w| word(w.typecode, w.typecode2)),
            };
        }
        let view = self.tile_view(level, x, z);
        match layer {
            LocLayer::WALL => view.wall(),
            LocLayer::WALL_DECOR => view.decor(),
            LocLayer::GROUND => view.scene(),
            _ => view.ground_decor(),
        }
    }

    /// The scenery sprite `scene_type` reads, with its footprint.
    pub fn scene_sprite(&self, level: i32, x: i32, z: i32) -> Option<SceneSprite> {
        if let Some(world) = self.world.as_deref() {
            return world.get_scene(level, x, z).map(|s| SceneSprite {
                typecode: s.typecode,
                info: s.typecode2 as u8,
                level: s.level as i8,
                min_x: s.min_tile_x as u8,
                min_z: s.min_tile_z as u8,
                max_x: s.max_tile_x as u8,
                max_z: s.max_tile_z as u8,
            });
        }
        self.tile_view(level, x, z).scene_sprite()
    }

    /// Every occupied loc layer of `level` in sweep order (x, z, then wall,
    /// scenery, ground decoration, wall decoration): `f(x, z, layer, word)`.
    pub fn for_each_loc_on_level(&self, level: i32, mut f: impl FnMut(i32, i32, i32, LocWord)) {
        if self.world.is_none() {
            for_each_loc_on_level(&self.region, &self.loc_overlay, level, f);
            return;
        }
        if !(0..BuildArea::LEVELS).contains(&level) {
            return;
        }
        for x in 0..BuildArea::SIZE {
            for z in 0..BuildArea::SIZE {
                for layer in [
                    LocLayer::WALL,
                    LocLayer::GROUND,
                    LocLayer::GROUND_DECOR,
                    LocLayer::WALL_DECOR,
                ] {
                    if let Some(word) = self.loc_word(level, x, z, layer) {
                        f(x, z, layer, word);
                    }
                }
            }
        }
    }

    fn layer_type(&self, level: i32, x: i32, z: i32, layer: i32) -> i32 {
        match layer {
            LocLayer::WALL => self.wall_type(level, x, z),
            // TS `decorType(level, z, x)` swaps its parameter names but
            // indexes `squares[level][x][z]`; call with tile x, z.
            LocLayer::WALL_DECOR => self.decor_type(level, x, z),
            LocLayer::GROUND => self.scene_type(level, x, z),
            LocLayer::GROUND_DECOR => self.gd_type(level, x, z),
            _ => 0,
        }
    }

    // ---- map build -----------------------------------------------------

    /// `lowmem` after the Lumbridge-caves override (TS 5163-5171).
    fn effective_build_lowmem(&self) -> bool {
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
        if self.map_build_region_377.is_some()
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
            data_digest: RegionKey::digest(
                &self.map_build_index,
                &self.map_build_ground_file,
                &self.map_build_location_file,
                &self.map_build_ground_data,
                &self.map_build_location_data,
            ),
        })
    }

    fn map_archive(&self) -> Option<&Arc<crate::unpack::PreparedMapArchive>> {
        self.session_profile.as_ref()?.map_archive()
    }

    /// The parked map squares, or a fresh read of the same records from the
    /// prepared map archive after `map_build` released them.
    fn square_data(&self) -> SquareData<'_> {
        if !self.map_build_data_dropped {
            return SquareData {
                ground: Cow::Borrowed(&self.map_build_ground_data),
                location: Cow::Borrowed(&self.map_build_location_data),
            };
        }
        let read = |files: &[i32]| -> Vec<Option<Vec<u8>>> {
            files
                .iter()
                .map(|&file| {
                    if file == -1 {
                        return None;
                    }
                    self.map_archive()?.read(file).ok().flatten()
                })
                .collect()
        };
        SquareData {
            ground: Cow::Owned(read(&self.map_build_ground_file)),
            location: Cow::Owned(read(&self.map_build_location_file)),
        }
    }

    /// Put back the squares `map_build` released before a same-zone rebuild
    /// (a low-memory level change) reads them. A record the archive cannot
    /// serve is requested from the update server instead.
    pub(super) fn restore_released_squares(&mut self) {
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
    pub(super) fn reset_released_squares(&mut self) {
        self.map_build_data_dropped = false;
    }

    /// Release the parked squares when the prepared map archive can serve
    /// every record again; a client without the archive keeps them.
    fn release_parked_squares(&mut self) {
        if self.map_build_region_377.is_some() {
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
    pub(super) fn map_squares_known(&self) -> bool {
        self.map_build_data_dropped
            || !(self.map_build_ground_data.is_empty() || self.map_build_location_data.is_empty())
    }

    /// One scene build into owned state. `start` seeds the heights and
    /// flags (the previous build's, as Java's shared arrays keep tiles of a
    /// missing square). With `terrain` the loc pass reads that base's final
    /// heights and flags instead of the freshly loaded ones (hydration).
    fn build_scene(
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
        let (mut groundh, mut mapl) = match (start, terrain) {
            (Some(start), _) => start,
            (None, Some(base)) => ((*base.groundh).clone(), (*base.mapl).clone()),
            (None, None) => ((*self.groundh).clone(), (*self.mapl).clone()),
        };
        let mut collision: [Arc<CollisionMap>; 4] =
            std::array::from_fn(|_| Arc::new(CollisionMap::new()));
        if self.revision.is_377() {
            // Java 377 Client.java:3518-3524, also when leaving an instance.
            for level in mapl.iter_mut() {
                for row in level.iter_mut() {
                    row.fill(0);
                }
            }
        }

        let mut build = ClientBuild::new();
        build.low_mem = effective_lowmem;
        build.minusedlevel = build_level;
        build.compute_shadows = full_world;

        if self.map_build_region_377.is_some() {
            self.load_region_ground_377(
                &mut build,
                &data.ground,
                &mut groundh,
                &mut mapl,
                &mut collision,
            );
        } else if !data.ground.is_empty() {
            for (i, square) in data.ground.iter().enumerate() {
                let x = (self.map_build_index[i] >> 8) * 64 - self.map_build_base_x;
                let z = (self.map_build_index[i] & 0xff) * 64 - self.map_build_base_z;
                if let Some(square) = square {
                    build.load_ground(
                        &mut groundh,
                        &mut mapl,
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
                    build.fade_adjacent(&mut groundh, z, x, 64, 64);
                }
            }
        }

        let (terrain_h, terrain_m) = match terrain {
            Some(base) => (&*base.groundh, &*base.mapl),
            None => (&groundh, &mapl),
        };
        // Java hands `World` the one `groundh` array Client writes.
        let mut world = Box::new(World::new(
            terrain_h.clone(),
            BuildArea::SIZE,
            BuildArea::LEVELS,
            BuildArea::SIZE,
        ));
        world.reset_map();
        world.overlay_mesh = overlay_mesh;
        world.fill_base_level(if effective_lowmem { build_level } else { 0 });

        if self.map_build_region_377.is_some() {
            self.load_region_locations_377(
                &mut build,
                &data.location,
                &mut world,
                &mut collision,
                terrain_h,
                terrain_m,
            );
        } else {
            for (i, square) in data.location.iter().enumerate() {
                if let Some(square) = square {
                    let x = (self.map_build_index[i] >> 8) * 64 - self.map_build_base_x;
                    let z = (self.map_build_index[i] & 0xff) * 64 - self.map_build_base_z;
                    build.load_locations(
                        &mut LocScene {
                            cache: &self.cache,
                            world: &mut world,
                            groundh: terrain_h,
                            mapl: terrain_m,
                        },
                        &mut collision,
                        square,
                        x,
                        z,
                        self.loop_cycle,
                    );
                }
            }
        }

        if full_world {
            build.finish_build(
                &self.cache,
                &self.tex_average,
                &mut world,
                &mut collision,
                terrain_h,
                terrain_m,
            );
        } else {
            ClientBuild::finish_build_headless(&mut world, &mut collision, terrain_m);
        }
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
    pub(super) fn map_build(&mut self) {
        self.minimap_level = -1;
        self.spotanims.clear();
        self.projectiles.clear();

        if self.map_build_region_377.is_some() || !self.map_build_ground_data.is_empty() {
            self.out.p1_enc(self.client_opcode(ClientProt::NO_TIMEOUT));
        }
        if self.map_build_region_377.is_some() || !self.map_build_location_data.is_empty() {
            self.out.p1_enc(self.client_opcode(ClientProt::NO_TIMEOUT));
        }
        self.out.p1_enc(self.client_opcode(ClientProt::NO_TIMEOUT));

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
            None => {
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
                let base = Arc::new(SharedRegionBase::extract(
                    key,
                    params,
                    &self.cache,
                    &built.world,
                    built.collision,
                    built.groundh,
                    built.mapl,
                ));
                publish_region(&base);
                (base, self.world_resident().then_some(built.world))
            }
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

        // TS 5264-5290: prefetch the map files one zone beyond the build
        // area's edge (the tutorial island pins a fixed 2x2 window). The
        // TS `| 0` truncations are identity on i32 here.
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

        if let Some(od) = self.on_demand.as_mut() {
            for x in left..=right {
                for z in bottom..=top {
                    if left == x || right == x || bottom == z || top == z {
                        let land = od.get_map_file(x, z, 0);
                        if land != -1 {
                            od.prefetch(3, land);
                        }
                        let loc = od.get_map_file(x, z, 1);
                        if loc != -1 {
                            od.prefetch(3, loc);
                        }
                    }
                }
            }
        }

        self.release_parked_squares();
    }

    fn install_region(&mut self, base: Arc<SharedRegionBase>) {
        self.collision = base.base_collision.clone();
        self.groundh = base.groundh.clone();
        self.mapl = base.mapl.clone();
        self.region = base;
        self.loc_overlay.clear();
        self.region_build_generation = self.region_build_generation.wrapping_add(1);
    }

    /// Logout: no locs and open collision, keeping the heights and flags a
    /// later build of a missing square inherits.
    pub(super) fn clear_scene_locs(&mut self) {
        if let Some(world) = self.world.as_deref_mut() {
            world.reset_map();
        }
        let terrain = SharedRegionBase::with_terrain(self.groundh.clone(), self.mapl.clone());
        self.install_region(Arc::new(terrain));
    }

    /// Re-apply the loc overlay onto a freshly built world: walls and
    /// ground decoration, removed sprites, added sprites, then wall
    /// decoration (whose offset reads the wall).
    fn replay_overlay(&self, world: &mut World) {
        if self.loc_overlay.is_empty() {
            return;
        }
        let mut tiles: Vec<((i32, i32, i32), &TileLocs)> = self.loc_overlay.iter().collect();
        tiles.sort_unstable_by_key(|(key, _)| *key);
        let place = |world: &mut World, level: i32, x: i32, z: i32, word: LocWord| {
            let (id, shape, angle) = loc_parts(word);
            let tile_level = if level < 3
                && self.mapl[1][x as usize][z as usize] as i32 & MapFlag::LINK_BELOW != 0
            {
                level + 1
            } else {
                level
            };
            ClientBuild::change_loc_unchecked(
                &self.cache,
                world,
                None,
                &self.groundh,
                LocInstance {
                    level,
                    x,
                    z,
                    id,
                    shape,
                    angle,
                },
                tile_level,
                self.loop_cycle,
            );
        };
        let word = |typecode: i32, typecode2: i32| LocWord {
            typecode,
            info: typecode2 as u8,
        };
        for &((level, x, z), want) in &tiles {
            let wall = world
                .get_wall(level, x, z)
                .map(|w| word(w.typecode, w.typecode2));
            if wall != want.wall {
                world.del_wall(level, x, z);
                if let Some(w) = want.wall {
                    place(world, level, x, z, w);
                }
            }
            let gd = world
                .get_gd(level, x, z)
                .map(|w| word(w.typecode, w.typecode2));
            if gd != want.ground_decor {
                world.del_ground_decor(level, x, z);
                if let Some(w) = want.ground_decor {
                    place(world, level, x, z, w);
                }
            }
            let mut wanted = want.sprites.clone();
            for index in world_tile_sprites(world, level, x, z) {
                let Some(sprite) = world.sprites[index].as_ref() else {
                    continue;
                };
                let held = scene_sprite_of(sprite);
                match wanted.iter().position(|s| *s == held) {
                    Some(at) => {
                        wanted.remove(at);
                    }
                    None => world.del_sprite(index),
                }
            }
        }
        let mut placed = HashSet::new();
        for &((level, x, z), want) in &tiles {
            let present: Vec<SceneSprite> = world_tile_sprites(world, level, x, z)
                .into_iter()
                .filter_map(|index| world.sprites[index].as_ref().map(scene_sprite_of))
                .collect();
            for sprite in &want.sprites {
                if !present.contains(sprite) && placed.insert(*sprite) {
                    place(
                        world,
                        i32::from(sprite.level),
                        i32::from(sprite.min_x),
                        i32::from(sprite.min_z),
                        LocWord {
                            typecode: sprite.typecode,
                            info: sprite.info,
                        },
                    );
                }
            }
        }
        for &((level, x, z), want) in &tiles {
            let decor = world
                .get_decor(level, x, z)
                .map(|w| word(w.typecode, w.typecode2));
            if decor != want.decor {
                world.del_decor(level, x, z);
                if let Some(w) = want.decor {
                    place(world, level, x, z, w);
                }
            }
        }
    }

    // ---- ground objects ----------------------------------------------

    /// `showObject` from client-ts: order the tile's stack (the most
    /// valuable object first) and, with a 3D world, place its pile model.
    pub(crate) fn show_object(&mut self, x: i32, z: i32) {
        let revision = self.revision();
        let level = self.minusedlevel;
        if self.ground_obj.get(level, x, z).is_none() {
            if let Some(world) = self.world.as_deref_mut() {
                world.del_obj(level, x, z);
            }
            return;
        }

        let (top, middle, bottom) = {
            let objs = self
                .ground_obj
                .get_mut(level, x, z)
                .expect("cell checked above");

            // First walk: the highest-cost object is the stack top; stackable
            // costs scale with the stack size (`count + 1`).
            let mut top_cost = -99_999_999;
            let mut top_id = 0;
            let mut top_count = 0;
            let mut has_top = false;
            let mut node = objs.head();
            while let Some(o) = node {
                let id = o.id;
                let count = o.count;
                let typ = self.cache.obj(id as usize);
                let mut cost = typ.cost;
                if typ.stackable {
                    if revision == ClientRevision::R289 {
                        // Java int arithmetic; valid piles must not panic after
                        // a staged zone frame has begun applying.
                        cost = cost.wrapping_mul(count.wrapping_add(1));
                    } else {
                        cost *= count + 1;
                    }
                }
                if cost > top_cost {
                    top_cost = cost;
                    top_id = id;
                    top_count = count;
                    has_top = true;
                }
                node = objs.next_node();
            }
            if !has_top {
                return; // custom: TS 7591
            }

            // Second walk: re-insert the top node as the head (TS
            // `objs.pushFront(topObj)` of the in-list node — never a
            // duplicate).
            let mut node = objs.head();
            while let Some(o) = node {
                if o.id == top_id && o.count == top_count {
                    objs.move_last_to_front();
                    break;
                }
                node = objs.next_node();
            }

            // Third walk from the head: the first other id is the bottom of
            // the stack, the first third id the middle.
            let top = ClientObj::new(top_id, top_count);
            let mut bottom: Option<ClientObj> = None;
            let mut middle: Option<ClientObj> = None;
            let mut node = objs.head();
            while let Some(o) = node {
                if o.id != top.id && bottom.is_none() {
                    bottom = Some(o.clone());
                }
                if o.id != top.id && middle.is_none() && matches!(&bottom, Some(b) if o.id != b.id)
                {
                    middle = Some(o.clone());
                }
                node = objs.next_node();
            }
            (top, middle, bottom)
        };

        let Some(world) = self.world.as_deref_mut() else {
            return;
        };
        let typecode = x.wrapping_add(z << 7).wrapping_add(0x6000_0000);
        let h = get_av_h(&self.groundh, &self.mapl, x * 128 + 64, z * 128 + 64, level);
        world.set_obj(
            x,
            z,
            h,
            level,
            typecode,
            ObjStack {
                top: Some((top.id, top.count)),
                middle: middle.map(|o| (o.id, o.count)),
                bottom: bottom.map(|o| (o.id, o.count)),
            },
        );
    }

    // ---- loc changes ---------------------------------------------------

    /// `locChangePostBuildCorrect()` from client-ts (7422): reconcile the
    /// pending loc-change queue with the fresh scene. Permanent changes
    /// (`end_time == -1`) re-snapshot the old appearance and become due
    /// next tick; timed ones are dropped.
    pub(crate) fn loc_change_post_build(&mut self) {
        let mut changes = std::mem::take(&mut self.loc_changes);
        let mut node = changes.head();
        while let Some(loc) = node {
            if loc.end_time == -1 {
                loc.start_time = 0;
                self.loc_change_set_old(loc);
            } else {
                changes.unlink_last();
            }
            node = changes.next_node();
        }
        self.loc_changes = changes;
    }

    /// `locChangeSetOld(loc)` from client-ts (7433): snapshot the tile's
    /// current appearance onto a loc-change node.
    fn loc_change_set_old(&self, loc: &mut LocChange) {
        let typecode = self.layer_type(loc.level, loc.x, loc.z, loc.layer);
        let (mut other_id, mut other_shape, mut other_angle) = (-1, 0, 0);
        if typecode != 0 {
            let other_info = self.type_code2(loc.level, loc.x, loc.z, typecode);
            other_id = (typecode >> 14) & 0x7fff;
            other_shape = other_info & 0x1f;
            other_angle = other_info >> 6;
        }
        loc.old_type = other_id;
        loc.old_shape = other_shape;
        loc.old_angle = other_angle;
    }

    /// `locChangeCreate(level, x, z, layer, type, shape, angle, startTime,
    /// endTime)` from client-ts (7396): reuse the tile's queued node when
    /// one exists, otherwise snapshot the old appearance and push a new one.
    /// The queued-node match compares `minusedlevel`, not `slot.level`, as
    /// TS does.
    pub(super) fn loc_change_create(
        &mut self,
        slot: LocSlot,
        r#type: i32,
        shape: i32,
        angle: i32,
        start_time: i32,
        end_time: i32,
    ) {
        let mut next = self.loc_changes.head();
        while let Some(loc) = next {
            if loc.level == self.minusedlevel
                && loc.x == slot.x
                && loc.z == slot.z
                && loc.layer == slot.layer
            {
                loc.new_type = r#type;
                loc.new_shape = shape;
                loc.new_angle = angle;
                loc.start_time = start_time;
                loc.end_time = end_time;
                return;
            }
            next = self.loc_changes.next_node();
        }

        let mut loc = LocChange {
            level: slot.level,
            layer: slot.layer,
            x: slot.x,
            z: slot.z,
            new_type: r#type,
            new_shape: shape,
            new_angle: angle,
            start_time,
            end_time,
            ..LocChange::default()
        };
        self.loc_change_set_old(&mut loc);
        self.loc_changes.push(loc);
    }

    /// Delete one layer's occupant from the overlay and the 3D world.
    fn del_layer(&mut self, level: i32, x: i32, z: i32, layer: i32) {
        let mut sink = OverlaySink {
            base: &self.region,
            overlay: &mut self.loc_overlay,
        };
        let world = self.world.as_deref_mut();
        match layer {
            LocLayer::WALL => {
                sink.del_wall(level, x, z);
                if let Some(world) = world {
                    world.del_wall(level, x, z);
                }
            }
            LocLayer::WALL_DECOR => {
                sink.del_decor(level, x, z);
                if let Some(world) = world {
                    world.del_decor(level, x, z);
                }
            }
            LocLayer::GROUND => {
                sink.del_loc(level, x, z);
                if let Some(world) = world {
                    world.del_loc(level, x, z);
                }
            }
            _ => {
                sink.del_ground_decor(level, x, z);
                if let Some(world) = world {
                    world.del_ground_decor(level, x, z);
                }
            }
        }
    }

    /// `locChangeUnchecked(level, layer, x, z, id, shape, angle)` from
    /// client-ts (7497): delete whatever occupies the tile on that layer
    /// (plus its collision), then place `id` when non-negative. The GROUND
    /// overflow check returns after the delete, before any collision or
    /// placement work. The change lands in the loc overlay (and the 3D
    /// world when one is resident); a collision edit copies only its plane.
    pub(super) fn loc_change_unchecked(&mut self, slot: LocSlot, id: i32, shape: i32, angle: i32) {
        let LocSlot { level, layer, x, z } = slot;
        if x < 1 || z < 1 || x > 102 || z > 102 {
            return;
        }

        if self.config.lowmem && level != self.minusedlevel {
            return;
        }

        self.loc_generation = self.loc_generation.wrapping_add(1);
        let typecode = self.layer_type(level, x, z, layer);
        if typecode != 0 {
            let other_info = self.type_code2(level, x, z, typecode);
            let other_id = (typecode >> 14) & 0x7fff;
            let other_shape = other_info & 0x1f;
            let other_angle = other_info >> 6;
            self.del_layer(level, x, z, layer);
            let r#type = self.cache.loc(other_id as usize);

            if layer == LocLayer::WALL {
                if r#type.blockwalk {
                    Arc::make_mut(&mut self.collision[level as usize]).del_wall(
                        x,
                        z,
                        other_shape,
                        other_angle,
                        r#type.blockrange,
                    );
                }
            } else if layer == LocLayer::GROUND {
                if x + r#type.width > BuildArea::SIZE - 1
                    || z + r#type.width > BuildArea::SIZE - 1
                    || x + r#type.length > BuildArea::SIZE - 1
                    || z + r#type.length > BuildArea::SIZE - 1
                {
                    return;
                }

                if r#type.blockwalk {
                    Arc::make_mut(&mut self.collision[level as usize]).del_loc(
                        x,
                        z,
                        r#type.width,
                        r#type.length,
                        other_angle,
                        r#type.blockrange,
                    );
                }
            } else if layer == LocLayer::GROUND_DECOR && r#type.blockwalk && r#type.active {
                Arc::make_mut(&mut self.collision[level as usize]).unblock_ground(x, z);
            }
        }

        if id >= 0 {
            let mut tile_level = level;
            if level < 3 && (self.mapl[1][x as usize][z as usize] as i32 & MapFlag::LINK_BELOW) != 0
            {
                tile_level = level + 1;
            }

            let cmap = if self.cache.loc(id as usize).blockwalk {
                Some(Arc::make_mut(&mut self.collision[level as usize]))
            } else {
                None
            };
            let mut sink = OverlaySink {
                base: &self.region,
                overlay: &mut self.loc_overlay,
            };
            ClientBuild::change_loc_unchecked(
                &self.cache,
                &mut sink,
                cmap,
                &self.groundh,
                LocInstance {
                    level,
                    x,
                    z,
                    id,
                    shape,
                    angle,
                },
                tile_level,
                self.loop_cycle,
            );
            if let Some(world) = self.world.as_deref_mut() {
                ClientBuild::change_loc_unchecked(
                    &self.cache,
                    world,
                    None,
                    &self.groundh,
                    LocInstance {
                        level,
                        x,
                        z,
                        id,
                        shape,
                        angle,
                    },
                    tile_level,
                    self.loop_cycle,
                );
            }
        }
    }
}

/// The arena indices referenced from one primary tile, in slot order.
fn world_tile_sprites(world: &World, level: i32, x: i32, z: i32) -> Vec<usize> {
    world.square(level, x, z).map_or_else(Vec::new, |tile| {
        (0..tile.sprite_count as usize)
            .filter_map(|i| tile.sprite(i))
            .collect()
    })
}

fn scene_sprite_of(sprite: &crate::dash3d::Sprite) -> SceneSprite {
    SceneSprite {
        typecode: sprite.typecode,
        info: sprite.typecode2 as u8,
        level: sprite.level as i8,
        min_x: sprite.min_tile_x as u8,
        min_z: sprite.min_tile_z as u8,
        max_x: sprite.max_tile_x as u8,
        max_z: sprite.max_tile_z as u8,
    }
}
