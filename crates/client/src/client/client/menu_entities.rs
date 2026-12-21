// Focused Client implementation slice.
use super::*;

mod entities;
mod scene;

impl Client {
    pub fn ensure_menu_slot(&mut self, index: usize) -> bool {
        if index >= MENU_CAPACITY {
            return false;
        }
        let len = index + 1;
        if self.menu_option.len() < len {
            self.menu_option.resize_with(len, String::new);
        }
        if self.menu_action.len() < len {
            self.menu_action.resize(len, 0);
        }
        if self.menu_param_a.len() < len {
            self.menu_param_a.resize(len, 0);
        }
        if self.menu_param_b.len() < len {
            self.menu_param_b.resize(len, 0);
        }
        if self.menu_param_c.len() < len {
            self.menu_param_c.resize(len, 0);
        }
        true
    }

    pub fn set_menu_entry(
        &mut self,
        index: usize,
        option: Option<String>,
        action: i32,
        a: i32,
        b: i32,
        c: i32,
    ) -> bool {
        if !self.ensure_menu_slot(index) {
            return false;
        }
        if let Some(option) = option {
            self.menu_option[index] = option;
        }
        self.menu_action[index] = action;
        self.menu_param_a[index] = a;
        self.menu_param_b[index] = b;
        self.menu_param_c[index] = c;
        true
    }

    pub(crate) fn push_option(&mut self, option: String, action: i32, a: i32, b: i32, c: i32) {
        if self.menu_num_entries as usize >= MENU_CAPACITY {
            return;
        }
        let index = self.menu_num_entries as usize;
        if !self.ensure_menu_slot(index) {
            return;
        }
        self.menu_option[index] = option;
        self.menu_action[index] = action;
        self.menu_param_a[index] = a;
        self.menu_param_b[index] = b;
        self.menu_param_c[index] = c;
        self.menu_num_entries += 1;
    }

    pub fn world_viewport_hit(x: i32, y: i32) -> bool {
        x > 4 && y > 4 && x < 516 && y < 338
    }

    pub fn menu_option_at(&self, x: i32, y: i32) -> Option<i32> {
        let (x, y) = match (self.fullscreen_interface_id_0 != -1, self.menu_area) {
            (false, 0) => (x - 4, y - 4),
            (false, 1) => (x - 553, y - 205),
            (false, 2) => (x - 17, y - 357),
            _ => (x, y),
        };
        let mut option = None;
        for i in 0..self.menu_num_entries {
            let option_y = self.menu_y + (self.menu_num_entries - 1 - i) * 15 + 31;
            if x > self.menu_x
                && x < self.menu_x + self.menu_width
                && y > option_y - 13
                && y < option_y + 3
            {
                option = Some(i);
            }
        }
        option
    }

    pub fn minimap_hit(x: i32, y: i32) -> Option<(i32, i32)> {
        let x = x - 575;
        let y = y - 8;
        if x < 0 || y < 0 || x >= 146 || y >= 151 {
            return None;
        }
        Some((x - 73, y - 75))
    }

    pub fn minimap_loop(&mut self) {
        if self.fullscreen_interface_id_0 != -1
            || self.minimap_state != 0
            || self.shell.mouse_click_button != 1
        {
            return;
        }
        let (px, pz, src_x, src_z) = match &self.local_player {
            Some(p) => (p.x, p.z, p.route_x[0], p.route_z[0]),
            None => return,
        };

        let (x, y) = match Self::minimap_hit(self.shell.mouse_click_x, self.shell.mouse_click_y) {
            Some(offsets) => offsets,
            None => return,
        };

        let yaw = (self.orbit_camera_yaw + self.macro_minimap_angle) & 0x7ff;
        let mut sin_yaw = Pix3D::sin_table().get(yaw as usize).copied().unwrap_or(0);
        let mut cos_yaw = Pix3D::cos_table().get(yaw as usize).copied().unwrap_or(0);
        sin_yaw = (sin_yaw * (self.macro_minimap_zoom + 256)) >> 8;
        cos_yaw = (cos_yaw * (self.macro_minimap_zoom + 256)) >> 8;

        let rel_x = (y * sin_yaw + x * cos_yaw) >> 11;
        let rel_y = (y * cos_yaw - x * sin_yaw) >> 11;

        let tile_x = (px + rel_x) >> 7;
        let tile_z = (pz - rel_y) >> 7;

        if self.tryMove(TryMoveArgs {
            src_x,
            src_z,
            dx: tile_x,
            dz: tile_z,
            try_nearest: true,
            move_type: 1,
            ..TryMoveArgs::default()
        }) {
            // the 14 bytes trailing MOVE_MINIMAPCLICK, as TS 2773-2781
            self.out.p1(x);
            self.out.p1(y);
            self.out.p2(self.orbit_camera_yaw);
            self.out.p1(57);
            self.out.p1(self.macro_minimap_angle);
            self.out.p1(self.macro_minimap_zoom);
            self.out.p1(89);
            self.out.p2(px);
            self.out.p2(pz);
            self.out.p1(self.try_move_nearest);
            self.out.p1(63);
        }
    }

    pub(crate) fn check_minimap(&mut self) {
        if self.config.lowmem
            && self.scene_state == 2
            && self.build_minusedlevel != self.minusedlevel
        {
            self.scene_state = 1;
            self.scene_load_start_time = Instant::now();
        }

        if self.scene_state == 1 {
            // TS logs a "glcfb" hang line when checkScene stalls past
            // 360 s; the console write is not ported.
            let _status = self.check_scene();
        }
    }

    pub fn check_scene(&mut self) -> i32 {
        if !self.has_instance_region_377()
            && (self.map_build_index.is_empty() || !self.map_squares_known())
        {
            return -1000; // custom
        }
        self.restore_released_squares();

        for i in 0..self.map_build_ground_data.len() {
            if self.map_build_ground_data[i].is_none() && self.map_build_ground_file[i] != -1 {
                return -1;
            }

            if self.map_build_location_data[i].is_none() && self.map_build_location_file[i] != -1 {
                return -2;
            }
        }

        // Only `lowMem` is consulted while waiting, so use the associated
        // `checkLocations` variant instead of a full `ClientBuild` (four
        // 4×104×104 grids plus the shadow/mapo scratch) every frame.
        let mut ready = true;
        for i in 0..self.map_build_ground_data.len() {
            if let Some(data) = &self.map_build_location_data[i] {
                // Java 377 Client.java:3485-3488 checks source-square models
                // in-area even when their world coordinates are far away.
                let (x, z) = if self.has_instance_region_377() {
                    (10, 10)
                } else {
                    (
                        (self.map_build_index[i] >> 8) * 64 - self.map_build_base_x,
                        (self.map_build_index[i] & 0xff) * 64 - self.map_build_base_z,
                    )
                };
                if !ClientBuild::check_locations_low_mem(
                    self.config.lowmem,
                    &self.cache,
                    data,
                    x,
                    z,
                ) {
                    ready = false;
                }
            }
        }

        if !ready {
            return -3;
        } else if self.awaiting_player_info {
            return -4;
        }

        self.scene_state = 2;
        self.map_build();
        self.emit_map_build_complete();
        0
    }

    pub fn unload_unused_lowmem_models(&self) {}

    pub(crate) fn loc_change_do_queue(&mut self) {
        if self.scene_state != 2 {
            return;
        }

        let mut node = self.loc_changes.head();
        while let Some(loc) = node {
            if loc.end_time > 0 {
                loc.end_time -= 1;
            }

            if loc.end_time != 0 {
                if loc.start_time > 0 {
                    loc.start_time -= 1;
                }

                if loc.start_time == 0
                    && loc.x >= 1
                    && loc.z >= 1
                    && loc.x <= 102
                    && loc.z <= 102
                    && (loc.new_type < 0
                        || ClientBuild::change_loc_available(
                            &self.cache,
                            loc.new_type,
                            loc.new_shape,
                        ))
                {
                    let slot = LocSlot::of(loc);
                    let new_type = loc.new_type;
                    let new_shape = loc.new_shape;
                    let new_angle = loc.new_angle;
                    let unlink = (loc.old_type == loc.new_type && loc.old_type == -1)
                        || (loc.old_type == loc.new_type
                            && loc.old_angle == loc.new_angle
                            && loc.old_shape == loc.new_shape);
                    loc.start_time = -1;
                    self.loc_change_unchecked(slot, new_type, new_shape, new_angle);
                    if unlink {
                        self.loc_changes.unlink_last();
                    }
                }
            } else if loc.old_type < 0
                || ClientBuild::change_loc_available(&self.cache, loc.old_type, loc.old_shape)
            {
                let slot = LocSlot::of(loc);
                let old_type = loc.old_type;
                let old_shape = loc.old_shape;
                let old_angle = loc.old_angle;
                self.loc_change_unchecked(slot, old_type, old_shape, old_angle);
                self.loc_changes.unlink_last();
            }

            node = self.loc_changes.next_node();
        }
    }

    pub fn cinema_camera(&mut self) {
        let mut x = self.cam_move_to_lx * 128 + 64;
        let mut z = self.cam_move_to_lz * 128 + 64;
        let mut y =
            get_av_h(&self.groundh, &self.mapl, x, z, self.minusedlevel) - self.cam_move_to_hei;

        Self::approach_camera_axis(
            &mut self.cam_x,
            x,
            self.cam_move_to_rate,
            self.cam_move_to_rate2,
        );
        Self::approach_camera_axis(
            &mut self.cam_y,
            y,
            self.cam_move_to_rate,
            self.cam_move_to_rate2,
        );
        Self::approach_camera_axis(
            &mut self.cam_z,
            z,
            self.cam_move_to_rate,
            self.cam_move_to_rate2,
        );

        x = self.cam_look_at_lx * 128 + 64;
        z = self.cam_look_at_lz * 128 + 64;
        y = get_av_h(&self.groundh, &self.mapl, x, z, self.minusedlevel) - self.cam_look_at_hei;

        let dx = x - self.cam_x;
        let dy = y - self.cam_y;
        let dz = z - self.cam_z;

        let distance = (f64::sqrt((dx * dx + dz * dz) as f64)) as i32;
        let mut pitch = ((dy as f64).atan2(distance as f64) * 325.949) as i32 & 0x7ff;
        let yaw = ((dx as f64).atan2(dz as f64) * -325.949) as i32 & 0x7ff;

        pitch = pitch.clamp(128, 383);
        Self::approach_camera_axis(
            &mut self.cam_pitch,
            pitch,
            self.cam_look_at_rate,
            self.cam_look_at_rate2,
        );

        let delta_yaw = Self::camera_delta(yaw - self.cam_yaw);
        if delta_yaw > 0 {
            self.cam_yaw += self.cam_look_at_rate + ((delta_yaw * self.cam_look_at_rate2) / 1000);
            self.cam_yaw &= 0x7ff;
        }
        if delta_yaw < 0 {
            self.cam_yaw -=
                self.cam_look_at_rate + (((-delta_yaw) * self.cam_look_at_rate2) / 1000);
            self.cam_yaw &= 0x7ff;
        }

        let tmp = Self::camera_delta(yaw - self.cam_yaw);
        if (tmp < 0 && delta_yaw > 0) || (tmp > 0 && delta_yaw < 0) {
            self.cam_yaw = yaw;
        }
    }

    fn approach_camera_axis(current: &mut i32, target: i32, rate: i32, rate2: i32) {
        if *current < target {
            *current += rate + (((target - *current) * rate2) / 1000);
            if *current > target {
                *current = target;
            }
        }
        if *current > target {
            *current -= rate + (((*current - target) * rate2) / 1000);
            if *current < target {
                *current = target;
            }
        }
    }

    fn camera_delta(delta: i32) -> i32 {
        if delta > 1024 {
            delta - 2048
        } else if delta < -1024 {
            delta + 2048
        } else {
            delta
        }
    }
}

#[cfg(test)]
mod menu_lazy_tests {
    use super::*;

    #[test]
    fn menu_vectors_grow_on_demand_up_to_capacity() {
        let mut client = Client::from_shared_with_revision(
            ClientConfig {
                host: String::new(),
                port: 0,
                cache_dir: String::new(),
                members: true,
                lowmem: false,
            },
            Arc::new(crate::config::Cache::default()),
            Arc::new(Vec::new()),
            Arc::new(Vec::new()),
            ClientRevision::R377,
        );
        assert_eq!(client.menu_option.capacity(), 0);
        assert_eq!(client.menu_action.capacity(), 0);
        assert_eq!(client.menu_param_a.capacity(), 0);
        assert_eq!(client.menu_param_b.capacity(), 0);
        assert_eq!(client.menu_param_c.capacity(), 0);
        for index in 0..MENU_CAPACITY {
            client.push_option(format!("option {index}"), index as i32, 1, 2, 3);
        }
        assert_eq!(client.menu_num_entries as usize, MENU_CAPACITY);
        assert_eq!(client.menu_option.len(), MENU_CAPACITY);
        assert_eq!(client.menu_action.len(), MENU_CAPACITY);
        assert_eq!(client.menu_param_a.len(), MENU_CAPACITY);
        assert_eq!(client.menu_param_b.len(), MENU_CAPACITY);
        assert_eq!(client.menu_param_c.len(), MENU_CAPACITY);
        assert_eq!(
            client.menu_option[MENU_CAPACITY - 1],
            format!("option {}", MENU_CAPACITY - 1)
        );
        client.push_option("overflow".into(), 0, 0, 0, 0);
        assert_eq!(client.menu_num_entries as usize, MENU_CAPACITY);
        assert!(!client.ensure_menu_slot(MENU_CAPACITY));

        assert!(client.set_menu_entry(0, Some("edited".into()), 55, 7, 8, 9));
        assert_eq!(client.menu_option.len(), MENU_CAPACITY);
        assert_eq!(client.menu_action.len(), MENU_CAPACITY);
        assert_eq!(client.menu_action[0], 55);
        assert_eq!(
            client.menu_action[MENU_CAPACITY - 1],
            (MENU_CAPACITY - 1) as i32
        );
    }
}
