//! Visibility calculation: `resetVisCalc` and `testPoint` from the
//! original Java/TS `World` implementation.

use crate::core::world::MAX_ACTIVE_OCCLUDERS;
use crate::graphics::Pix3D;
use crate::render::budget::{reserve_vec, RenderLimit};

use super::constants::MAX_SPRITE_BUFFER;
use super::types::VIS_ROW_SIZE;
use super::RenderWorld;

impl RenderWorld {
    pub fn new() -> Self {
        let head_misc = crate::render::budget::RenderBudget::current_resource(
            crate::render::budget::RenderResource::HeadMisc,
        );
        let scoped = head_misc.is_some();
        RenderWorld {
            camera_sin_x: 0,
            camera_cos_x: 0,
            camera_sin_y: 0,
            camera_cos_y: 0,
            fill_left: 0,
            fill_queue: VecDeque::new(),
            fill_gen: 0,
            max_level: 0,
            cycle_no: 0,
            min_x: 0,
            max_x: 0,
            min_z: 0,
            max_z: 0,
            gx: 0,
            gz: 0,
            cx: 0,
            cy: 0,
            cz: 0,
            vis_backing: if scoped {
                Vec::new()
            } else {
                vec![false; 8 * 32 * VIS_ROW_SIZE]
            },
            vis_backing_dirty: None,
            x_clip: 0,
            y_clip: 0,
            x_clip2: 0,
            y_clip2: 0,
            x_orig: 0,
            y_orig: 0,
            num_active_occluders: 0,
            active_occluders: if scoped {
                Vec::new()
            } else {
                vec![None; MAX_ACTIVE_OCCLUDERS]
            },
            occlusion_cycle: Vec::new(),
            sprite_buffer: if scoped {
                Vec::new()
            } else {
                vec![None; MAX_SPRITE_BUFFER]
            },
            ground_draw_vertex_x: [0; 6],
            ground_draw_vertex_y: [0; 6],
            ground_draw_texture_vertex_x: [0; 6],
            ground_draw_texture_vertex_y: [0; 6],
            ground_draw_texture_vertex_z: [0; 6],
            tile_models: Vec::new(),
            linked_models: Vec::new(),
            tile_model_charge: None,
            sprite_models: Vec::new(),
            sprite_stamps: Vec::new(),
            share_tic: 0,
            share_map: Vec::new(),
            share_map2: Vec::new(),
            last_build_generation: 0,
            head_misc,
            storage_charges: Default::default(),
        }
    }

    pub(crate) fn prepare_fixed_buffers(&mut self) -> Result<(), RenderLimit> {
        self.bind_head_budget()?;
        let visibility = 8 * 32 * VIS_ROW_SIZE;
        let additional = visibility.saturating_sub(self.vis_backing.len());
        reserve_vec(
            &mut self.vis_backing,
            additional,
            &mut self.storage_charges.visibility,
            self.head_misc.as_ref(),
        )?;
        self.vis_backing.resize(visibility, false);
        let additional = MAX_ACTIVE_OCCLUDERS.saturating_sub(self.active_occluders.len());
        reserve_vec(
            &mut self.active_occluders,
            additional,
            &mut self.storage_charges.occluders,
            self.head_misc.as_ref(),
        )?;
        self.active_occluders.resize(MAX_ACTIVE_OCCLUDERS, None);
        let additional = MAX_SPRITE_BUFFER.saturating_sub(self.sprite_buffer.len());
        reserve_vec(
            &mut self.sprite_buffer,
            additional,
            &mut self.storage_charges.sprite_buffer,
            self.head_misc.as_ref(),
        )?;
        self.sprite_buffer.resize(MAX_SPRITE_BUFFER, None);
        Ok(())
    }

    /// `resetVisCalc(pitchDistance, frustumStart, frustumEnd, viewportWidth,
    /// viewportHeight)` from client-ts (World.ts 858): precompute
    /// `vis_backing` for every pitch/yaw pair by projecting a ±26-tile grid
    /// into the viewport and eroding with the 3×3 pitch/yaw-neighbourhood
    /// merge pass. TS calls it once per game load (`Client.ts` loadGame);
    /// `render_all` binds the current pitch/yaw row via `vis_backing_dirty`.
    /// The `pitch_distance[pitchLevel]` argument is the camera distance for
    /// that pitch level (the TS `distance` table at Client.ts 1225).
    pub fn reset_vis_calc(
        &mut self,
        pitch_distance: &[i32],
        frustum_start: i32,
        frustum_end: i32,
        viewport_width: i32,
        viewport_height: i32,
    ) -> Result<(), RenderLimit> {
        self.prepare_fixed_buffers()?;
        self.x_clip = 0;
        self.y_clip = 0;
        self.x_clip2 = viewport_width;
        self.y_clip2 = viewport_height;
        self.x_orig = viewport_width / 2;
        self.y_orig = viewport_height / 2;

        let _scratch_charge = self
            .head_misc
            .as_ref()
            .map(|budget| budget.reserve(9 * 32 * 53 * 53))
            .transpose()?;
        let mut scratch = vec![false; 9 * 32 * 53 * 53];
        self.sample_visibility_scratch(pitch_distance, frustum_start, frustum_end, &mut scratch);
        self.merge_visibility_scratch(&scratch);
        Ok(())
    }

    fn scratch_cell_visible_at(
        &self,
        x: i32,
        z: i32,
        distance: i32,
        frustum_start: i32,
        frustum_end: i32,
    ) -> bool {
        let mut y = -frustum_start;
        while y <= frustum_end {
            if self.test_point(x, z, distance + y) {
                return true;
            }
            y += 128;
        }
        false
    }

    fn sample_visibility_scratch(
        &mut self,
        pitch_distance: &[i32],
        frustum_start: i32,
        frustum_end: i32,
        scratch: &mut [bool],
    ) {
        for pitch in (128..=384).step_by(32) {
            self.camera_sin_x = Pix3D::sin_table()[pitch as usize];
            self.camera_cos_x = Pix3D::cos_table()[pitch as usize];
            let pitch_level = ((pitch - 128) / 32) as usize;
            let distance = pitch_distance[pitch_level];
            for yaw in (0..2048).step_by(64) {
                self.camera_sin_y = Pix3D::sin_table()[yaw as usize];
                self.camera_cos_y = Pix3D::cos_table()[yaw as usize];
                let yaw_level = (yaw / 64) as usize;
                for dx in -26..=26 {
                    for dz in -26..=26 {
                        let visible = self.scratch_cell_visible_at(
                            dx * 128,
                            dz * 128,
                            distance,
                            frustum_start,
                            frustum_end,
                        );
                        scratch[(pitch_level * 32 + yaw_level) * 53 * 53
                            + (dx + 26) as usize * 53
                            + (dz + 26) as usize] = visible;
                    }
                }
            }
        }
    }

    fn merge_visibility_scratch(&mut self, scratch: &[bool]) {
        for pitch_level in 0..8 {
            for yaw_level in 0..32 {
                for x in -25..25 {
                    for z in -25..25 {
                        let visible =
                            self.scratch_cell_visible(scratch, pitch_level, yaw_level, x, z);
                        let idx = (pitch_level * 32 + yaw_level) * VIS_ROW_SIZE
                            + (x + 25) as usize * 51
                            + (z + 25) as usize;
                        self.vis_backing[idx] = visible;
                    }
                }
            }
        }
    }

    fn scratch_cell_visible(
        &self,
        scratch: &[bool],
        pitch_level: usize,
        yaw_level: usize,
        x: i32,
        z: i32,
    ) -> bool {
        for dx in -1..=1 {
            for dz in -1..=1 {
                let xi = (x + dx + 26) as usize;
                let zi = (z + dz + 26) as usize;
                for (pl, yl) in [
                    (pitch_level, yaw_level),
                    (pitch_level, (yaw_level + 1) % 31),
                    (pitch_level + 1, yaw_level),
                    (pitch_level + 1, (yaw_level + 1) % 31),
                ] {
                    if scratch[(pl * 32 + yl) * 53 * 53 + xi * 53 + zi] {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// `World.testPoint` from client-ts (931): project a scene point into
    /// the `resetVisCalc` viewport and answer whether it lands inside it.
    pub(crate) fn test_point(&self, x: i32, z: i32, y: i32) -> bool {
        let px = (z * self.camera_sin_y + x * self.camera_cos_y) >> 16;
        let tmp = (z * self.camera_cos_y - x * self.camera_sin_y) >> 16;
        let pz = (y * self.camera_sin_x + tmp * self.camera_cos_x) >> 16;
        let py = (y * self.camera_cos_x - tmp * self.camera_sin_x) >> 16;

        if !(50..=3500).contains(&pz) {
            return false;
        }

        let viewport_x = self.x_orig + ((px << 9) / pz);
        let viewport_y = self.y_orig + ((py << 9) / pz);
        viewport_x >= self.x_clip
            && viewport_x <= self.x_clip2
            && viewport_y >= self.y_clip
            && viewport_y <= self.y_clip2
    }
}

use std::collections::VecDeque;

/// `World.visBackingDirty[x][z]` read (TS `null` reads false everywhere).
pub(super) fn vis_backing_at(world: &RenderWorld, dx: i32, dz: i32) -> bool {
    let Some(row) = world.vis_backing_dirty else {
        return false;
    };
    let index = row + dx as usize * 51 + dz as usize;
    world.vis_backing.get(index).copied().unwrap_or(false)
}
