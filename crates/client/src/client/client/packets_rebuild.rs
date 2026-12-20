// Focused Client implementation slice.
use super::*;

impl Client {
    pub(crate) fn apply_rebuild_normal(&mut self, payload: &mut Packet) {
        let zone_x = payload.g2();
        let zone_z = payload.g2();
        self.apply_rebuild_zones(zone_x, zone_z);
    }

    pub(crate) fn begin_rebuild_zones(&mut self, zone_x: i32, zone_z: i32) -> bool {
        if self.map_build_centre_zone_x == zone_x
            && self.map_build_centre_zone_z == zone_z
            && self.scene_state == 2
        {
            self.ptype = -1;
            return false;
        }

        self.map_build_centre_zone_x = zone_x;
        self.map_build_centre_zone_z = zone_z;
        self.map_build_base_x = (self.map_build_centre_zone_x - 6) * 8;
        self.map_build_base_z = (self.map_build_centre_zone_z - 6) * 8;

        self.within_tutorial_island = ((self.map_build_centre_zone_x / 8 == 48
            || self.map_build_centre_zone_x / 8 == 49)
            && self.map_build_centre_zone_z / 8 == 48)
            || (self.map_build_centre_zone_x / 8 == 48 && self.map_build_centre_zone_z / 8 == 148);

        self.scene_state = 1;
        self.scene_load_start_time = Instant::now();

        // The loading splash is drawn by the renderer: `check_minimap`
        // paints it (and builds the scene) on the next `mainredraw`.
        true
    }

    pub(crate) fn apply_rebuild_zones(&mut self, zone_x: i32, zone_z: i32) {
        self.clear_zone_replay_marks();
        if !self.begin_rebuild_zones(zone_x, zone_z) {
            return;
        }

        let start_x = (self.map_build_centre_zone_x - 6) / 8;
        let end_x = (self.map_build_centre_zone_x + 6) / 8;
        let start_z = (self.map_build_centre_zone_z - 6) / 8;
        let end_z = (self.map_build_centre_zone_z + 6) / 8;
        let regions = ((end_x - start_x + 1) * (end_z - start_z + 1)) as usize;

        self.map_build_ground_data = vec![None; regions];
        self.map_build_location_data = vec![None; regions];
        self.reset_released_squares();
        self.map_build_index = vec![0; regions];
        self.map_build_ground_file = vec![0; regions];
        self.map_build_location_file = vec![0; regions];

        self.populate_rebuild_zones(start_x, end_x, start_z, end_z);
        self.finish_rebuild_zones();
    }

    fn populate_rebuild_zones(&mut self, start_x: i32, end_x: i32, start_z: i32, end_z: i32) {
        let mut map_count = 0;
        for x in start_x..=end_x {
            for z in start_z..=end_z {
                if self.populate_rebuild_zone_cell(x, z, map_count) {
                    map_count += 1;
                }
            }
        }
    }

    fn populate_rebuild_zone_cell(&mut self, x: i32, z: i32, map_count: usize) -> bool {
        self.map_build_index[map_count] = (x << 8) + z;
        if self.within_tutorial_island
            && (z == 49 || z == 149 || z == 147 || x == 50 || (x == 49 && z == 47))
        {
            self.map_build_ground_file[map_count] = -1;
            self.map_build_location_file[map_count] = -1;
            return true;
        }
        let Some(od) = &mut self.on_demand else {
            return false;
        };
        let land_file = od.get_map_file(x, z, 0);
        self.map_build_ground_file[map_count] = land_file;
        if land_file != -1 {
            od.request(3, land_file);
        }
        let loc_file = od.get_map_file(x, z, 1);
        self.map_build_location_file[map_count] = loc_file;
        if loc_file != -1 {
            od.request(3, loc_file);
        }
        true
    }

    pub(crate) fn finish_rebuild_zones(&mut self) {
        let dx = self.map_build_base_x - self.map_build_prev_base_x;
        let dz = self.map_build_base_z - self.map_build_prev_base_z;
        self.map_build_prev_base_x = self.map_build_base_x;
        self.map_build_prev_base_z = self.map_build_base_z;
        self.shift_rebuild_entities(dx, dz);
        self.awaiting_player_info = true;
        self.shift_rebuild_scene(dx, dz);
        // Java 289 client.java:3122 and Java 377 Client.java:8301: only an actual rebuild ends the cutscene.
        self.cinema_cam = false;
    }

    fn shift_rebuild_entities(&mut self, dx: i32, dz: i32) {
        for npc in self.npc.iter_mut().flatten() {
            Self::shift_rebuild_entity(npc, dx, dz);
        }
        for player in self.players.iter_mut().flatten() {
            Self::shift_rebuild_entity(player, dx, dz);
        }
        // Java `localPlayer` IS `players[LOCAL_PLAYER_INDEX]`, so the
        // shift loop above also moves the local body with the build
        // origin; the Rust clone must follow or NPC_INFO places new
        // NPCs relative to an unshifted local.
        if let Some(local) = self.local_player.as_mut() {
            Self::shift_rebuild_entity(local, dx, dz);
        }
    }

    fn shift_rebuild_entity(
        entity: &mut crate::dash3d::client_entity::ClientEntity,
        dx: i32,
        dz: i32,
    ) {
        for j in 0..10 {
            entity.route_x[j] -= dx;
            entity.route_z[j] -= dz;
        }
        entity.x -= dx * 128;
        entity.z -= dz * 128;
    }

    fn shift_rebuild_scene(&mut self, dx: i32, dz: i32) {
        // TS 6907-6948: carry groundObj and locChanges across the
        // build-area move. A zero delta is a no-op, so skip the whole shift.
        if dx == 0 && dz == 0 {
            return;
        }
        let (start_tile_x, end_tile_x, dir_x) = Self::rebuild_scan_range(dx);
        let (start_tile_z, end_tile_z, dir_z) = Self::rebuild_scan_range(dz);
        let mut x = start_tile_x;
        while x != end_tile_x {
            let mut z = start_tile_z;
            while z != end_tile_z {
                self.shift_rebuild_ground_tile(x, z, dx, dz);
                z += dir_z;
            }
            x += dir_x;
        }
        self.shift_rebuild_locations(dx, dz);
        self.shift_rebuild_markers(dx, dz);
    }

    fn rebuild_scan_range(delta: i32) -> (i32, i32, i32) {
        if delta < 0 {
            (BuildArea::SIZE - 1, -1, -1)
        } else {
            (0, BuildArea::SIZE, 1)
        }
    }

    fn shift_rebuild_ground_tile(&mut self, x: i32, z: i32, dx: i32, dz: i32) {
        let last_x = x + dx;
        let last_z = z + dz;
        for level in 0..BuildArea::LEVELS {
            let cell = if last_x >= 0
                && last_z >= 0
                && last_x < BuildArea::SIZE
                && last_z < BuildArea::SIZE
            {
                self.ground_obj.take(level, last_x, last_z)
            } else {
                None
            };
            self.ground_obj.set(level, x, z, cell);
        }
    }

    fn shift_rebuild_locations(&mut self, dx: i32, dz: i32) {
        let mut node = self.loc_changes.head();
        while let Some(loc) = node {
            loc.x -= dx;
            loc.z -= dz;
            if loc.x < 0 || loc.z < 0 || loc.x >= BuildArea::SIZE || loc.z >= BuildArea::SIZE {
                self.loc_changes.unlink_last();
            }
            node = self.loc_changes.next_node();
        }
    }

    fn shift_rebuild_markers(&mut self, dx: i32, dz: i32) {
        if self.minimap_flag_x != 0 {
            self.minimap_flag_x -= dx;
            self.minimap_flag_z -= dz;
        }
        for (x, z) in &mut self.try_move_path {
            *x -= dx;
            *z -= dz;
        }
    }

    pub(crate) fn fill_map_build_square(&mut self, file: i32, data: Vec<u8>) {
        if self.scene_state != 1
            || self.map_build_ground_data.len() != self.map_build_location_data.len()
        {
            return;
        }
        for i in 0..self.map_build_ground_data.len() {
            if self.map_build_ground_file[i] == file {
                if crate::render_debug_enabled() {
                    eprintln!(
                        "[client-map] ground file={file} slot={i} mapsquare=({},{})",
                        self.map_build_index[i] >> 8,
                        self.map_build_index[i] & 0xff
                    );
                }
                self.map_build_ground_data[i] =
                    Some(intern_map_square_bytes(self.revision, false, file, data));
                return;
            }
            if self.map_build_location_file[i] == file {
                if crate::render_debug_enabled() {
                    eprintln!(
                        "[client-map] loc file={file} slot={i} mapsquare=({},{})",
                        self.map_build_index[i] >> 8,
                        self.map_build_index[i] & 0xff
                    );
                }
                self.map_build_location_data[i] =
                    Some(intern_map_square_bytes(self.revision, true, file, data));
                return;
            }
        }
    }

    pub(crate) fn inbound_end(&self, payload: &Packet) -> usize {
        if let Some(end) = payload.frame_end() {
            return end;
        }
        // Compatibility for socket-free callers with an explicit nonzero
        // psize. Production always stamps frame_end, including declared zero.
        // Never silently shorten an impossible R289 declaration to allocation.
        if self.revision.spec().strict_frame_bounds && self.psize != 0 {
            let end = usize::try_from(self.psize).expect("incomplete frame header");
            assert!(end <= payload.length(), "declared frame exceeds storage");
            return end;
        }
        let psize = self.psize as usize;
        if psize > 0 && psize <= payload.length() {
            psize
        } else {
            payload.length()
        }
    }

    pub(crate) fn require_frame_bytes(payload: &Packet, end: usize, n: usize) {
        if payload.pos + n > end {
            panic!("inventory frame truncated or overrun past psize");
        }
    }

    pub(crate) fn read_inv_count_bounded(payload: &mut Packet, end: usize) -> (i32, i32) {
        Self::require_frame_bytes(payload, end, 2);
        let id = payload.g2();
        Self::require_frame_bytes(payload, end, 1);
        let mut count = payload.g1();
        if count == 255 {
            Self::require_frame_bytes(payload, end, 4);
            count = payload.g4();
        }
        (id, count)
    }

    pub(crate) fn apply_update_inv_full(&mut self, payload: &mut Packet, count_is_g2: bool) {
        self.redraw_side = true;
        let end = self.inbound_end(payload);

        Self::require_frame_bytes(payload, end, 2);
        let com_id = payload.g2();
        let size = if count_is_g2 {
            Self::require_frame_bytes(payload, end, 2);
            payload.g2()
        } else {
            Self::require_frame_bytes(payload, end, 1);
            payload.g1()
        };

        let mut slots = Vec::with_capacity(size.max(0) as usize);
        for _ in 0..size {
            slots.push(Self::read_inv_count_bounded(payload, end));
        }
        // R289: exact declared payload end before any inventory publication.
        // 274 retains historical allowance for leftover pad inside psize.
        if self.revision.spec().strict_frame_bounds && payload.pos != end {
            panic!("R289 UPDATE_INV_FULL must consume exact declared payload end");
        }

        if let Some(inv) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(com_id as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
        {
            if let (Some(link_types), Some(link_numbers)) =
                (inv.link_obj_type.as_mut(), inv.link_obj_number.as_mut())
            {
                let n = size.min(link_types.len() as i32) as usize;
                for i in 0..n {
                    link_types[i] = slots[i].0;
                    link_numbers[i] = slots[i].1;
                }
                for i in n..link_types.len() {
                    link_types[i] = 0;
                    link_numbers[i] = 0;
                }
            }
        }
        self.observe_inventory_full(com_id);
    }

    pub(crate) fn apply_update_inv_partial(&mut self, payload: &mut Packet, slot_is_gsmart: bool) {
        self.redraw_side = true;
        let end = self.inbound_end(payload);

        Self::require_frame_bytes(payload, end, 2);
        let com_id = payload.g2();

        let mut staged: Vec<(i32, i32, i32)> = Vec::new();
        while payload.pos < end {
            let slot = if slot_is_gsmart {
                // gsmart peeks one byte then consumes 1 or 2.
                Self::require_frame_bytes(payload, end, 1);
                let first = payload.data()[payload.pos];
                if first < 0x80 {
                    payload.g1()
                } else {
                    Self::require_frame_bytes(payload, end, 2);
                    payload.g2() - 0x8000
                }
            } else {
                Self::require_frame_bytes(payload, end, 1);
                payload.g1()
            };
            let (id, count) = Self::read_inv_count_bounded(payload, end);
            staged.push((slot, id, count));
        }

        if let Some(inv) = Arc::make_mut(&mut self.ifaces_mut)
            .get_mut(com_id as usize)
            .and_then(|o| o.as_mut())
            .map(Arc::make_mut)
        {
            if let (Some(link_types), Some(link_numbers)) =
                (inv.link_obj_type.as_mut(), inv.link_obj_number.as_mut())
            {
                for &(slot, id, count) in &staged {
                    if slot >= 0 && (slot as usize) < link_types.len() {
                        link_types[slot as usize] = id;
                        link_numbers[slot as usize] = count;
                    }
                }
            }
        }
        self.observe_inventory_partial(com_id);
        #[cfg(feature = "scenario-observe")]
        self.observe_decoded_inventory_partial(com_id, staged.iter().copied());
    }
}
