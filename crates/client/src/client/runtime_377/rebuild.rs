//! Rebuild handling for revision 377: `apply_rebuild_377` for normal and
//! instance rebuilds, plus region ground/location loading from instance
//! templates.
use super::appearance::region_chunk_377;
use super::*;
use crate::client::packet_377::rebuild_377::Rebuild377;
use crate::core::build::LocScene;

/// The destination tile and plane for one ground-load step.
struct GroundTileDest {
    plane: usize,
    x: i32,
    z: i32,
}

/// The data sources and mutation targets for one ground-load step.
struct GroundLoadCtx<'a> {
    build: &'a mut ClientBuild,
    ground: &'a [Option<Arc<Vec<u8>>>],
    groundh: &'a mut LevelHeightmaps,
    mapl: &'a mut MapFlags,
    collision: &'a mut Arc<CollisionMap>,
}

impl Client {
    /// Apply a rebuild operation: normal rebuilds clear the instance grid
    /// and apply zones; instance rebuilds store the grid, prepare map
    /// scratch, and request land/location files.
    pub(super) fn apply_rebuild_377(&mut self, rebuild: Rebuild377) {
        let (zone_x, zone_z) = rebuild.zone_center();
        match rebuild {
            Rebuild377::Normal { .. } => {
                // Java Client.java:8095 changes mode even on the same-center
                // early return; no instance grid may leak into a normal build.
                self.set_instance_region_377(None);
                self.apply_rebuild_zones(zone_x, zone_z);
            }
            instance @ Rebuild377::Instance { .. } => {
                self.apply_instance_rebuild(instance, zone_x, zone_z);
            }
        }
    }

    /// Apply an instance rebuild: store the grid, begin zones, prepare
    /// scratch buffers, and request map files.
    fn apply_instance_rebuild(&mut self, instance: Rebuild377, zone_x: i32, zone_z: i32) {
        // Client.java:8096-8124 stores the grid before the early return.
        // Move the decoder's box: no second grid allocation or copy.
        self.set_instance_region_377(Some(instance));
        if !self.begin_rebuild_zones(zone_x, zone_z) {
            return;
        }
        self.prepare_instance_scratch();
        self.request_instance_map_files();
        self.finish_rebuild_zones();
    }

    /// Prepare the bounded scratch buffers for an instance rebuild: one
    /// entry per destination slot, reused across rebuilds.
    fn prepare_instance_scratch(&mut self) {
        let region = self
            .revision_state
            .r377()
            .and_then(|state| state.map_build_region.as_ref())
            .expect("instance grid stored above");
        self.map_build_index.clear();
        // Java's bounded scratch is one entry per destination slot.
        // Reuse its capacity across instance rebuilds.
        self.map_build_index.reserve(
            region
                .template_slots()
                .expect("an instance rebuild carries its template grid")
                .len(),
        );
        self.map_build_index.extend(region.unique_map_squares());
        let count = self.map_build_index.len();
        self.map_build_ground_data.clear();
        self.map_build_ground_data.resize_with(count, || None);
        self.map_build_location_data.clear();
        self.map_build_location_data.resize_with(count, || None);
        self.map_build_ground_file.clear();
        self.map_build_ground_file.resize(count, -1);
        self.map_build_location_file.clear();
        self.map_build_location_file.resize(count, -1);
        self.reset_released_squares();
    }

    /// Request land and location map files for every unique square in an
    /// instance rebuild, in first-appearance order.
    fn request_instance_map_files(&mut self) {
        // Client.java:8182-8233: unique source squares, first appearance
        // order, land request before locations, without tutorial skips.
        if let Some(od) = &mut self.on_demand {
            for (index, &square) in self.map_build_index.iter().enumerate() {
                let x = square >> 8;
                let z = square & 0xff;
                let land = od.get_map_file(x, z, 0);
                self.map_build_ground_file[index] = land;
                if land != -1 {
                    od.request(3, land);
                }
                let loc = od.get_map_file(x, z, 1);
                self.map_build_location_file[index] = loc;
                if loc != -1 {
                    od.request(3, loc);
                }
            }
        }
    }

    /// Load ground regions for an instance rebuild. Java Client.java:3556-3620.
    /// Keep missing-slot clearing interleaved with loaded chunks: its
    /// left/bottom seams read preceding chunks.
    pub(in crate::client::client) fn load_region_ground_377(
        &self,
        build: &mut ClientBuild,
        ground: &[Option<Arc<Vec<u8>>>],
        groundh: &mut LevelHeightmaps,
        mapl: &mut MapFlags,
        collisions: &mut [Arc<CollisionMap>; 4],
    ) {
        let region = self
            .instance_region_377()
            .expect("region ground loads only for an instance rebuild");
        let mut tiles = region.region_tiles().peekable();
        for (plane, collision) in collisions.iter_mut().enumerate() {
            for x in 0..13 {
                for z in 0..13 {
                    let mut ctx = GroundLoadCtx {
                        build,
                        ground,
                        groundh,
                        mapl,
                        collision,
                    };
                    self.load_ground_tile(
                        &mut tiles,
                        &mut ctx,
                        GroundTileDest {
                            plane,
                            x: x * 8,
                            z: z * 8,
                        },
                    );
                }
            }
        }
        self.fade_missing_template_slots(region, build, groundh);
    }

    /// Load one ground tile: find the matching template tile, load its data
    /// if present, otherwise clear the region.
    fn load_ground_tile(
        &self,
        tiles: &mut std::iter::Peekable<
            impl Iterator<Item = crate::client::packet_377::rebuild_377::MapRegionTileTemplate377>,
        >,
        ctx: &mut GroundLoadCtx<'_>,
        dest: GroundTileDest,
    ) {
        let tile = tiles.next_if(|tile| {
            tile.plane == dest.plane
                && tile.destination_tile_x - self.map_build_base_x == dest.x
                && tile.destination_tile_z - self.map_build_base_z == dest.z
        });
        let mut loaded = false;
        if let Some(tile) = tile {
            let square = ((tile.source_zone_x / 8) << 8) + tile.source_zone_z / 8;
            if let Some(index) = self.map_build_index.iter().position(|&id| id == square) {
                if let Some(data) = &ctx.ground[index] {
                    ctx.build.load_ground_region(
                        ctx.groundh,
                        ctx.mapl,
                        Arc::make_mut(ctx.collision),
                        data,
                        region_chunk_377(&tile, dest.x, dest.z),
                    );
                    loaded = true;
                }
            }
        }
        if !loaded {
            ClientBuild::clear_ground_region(ctx.groundh, dest.plane, dest.x, dest.z);
        }
    }

    /// Fade adjacent tiles for template slots marked -1.
    fn fade_missing_template_slots(
        &self,
        region: &Rebuild377,
        build: &mut ClientBuild,
        groundh: &mut LevelHeightmaps,
    ) {
        let slots = region
            .template_slots()
            .expect("an instance rebuild carries its template grid");
        for x in 0..13 {
            for z in 0..13 {
                if slots[x * 13 + z] == -1 {
                    build.fade_adjacent(groundh, z as i32 * 8, x as i32 * 8, 8, 8);
                }
            }
        }
    }

    /// Load location regions for an instance rebuild. Java Client.java:3571-3596
    /// selects only the source chunk/plane.
    pub(in crate::client::client) fn load_region_locations_377(
        &self,
        build: &mut ClientBuild,
        location: &[Option<Arc<Vec<u8>>>],
        world: &mut World,
        collision: &mut [Arc<CollisionMap>; 4],
        groundh: &LevelHeightmaps,
        mapl: &MapFlags,
    ) {
        let region = self
            .instance_region_377()
            .expect("region locations load only for an instance rebuild");
        let mut scene = LocScene {
            cache: &self.cache,
            world,
            groundh,
            mapl,
        };
        for tile in region.region_tiles() {
            let square = ((tile.source_zone_x / 8) << 8) + tile.source_zone_z / 8;
            if let Some(index) = self.map_build_index.iter().position(|&id| id == square) {
                if let Some(data) = &location[index] {
                    let chunk = region_chunk_377(
                        &tile,
                        tile.destination_tile_x - self.map_build_base_x,
                        tile.destination_tile_z - self.map_build_base_z,
                    );
                    build.load_locations_region(&mut scene, collision, data, chunk);
                }
            }
        }
    }
}
