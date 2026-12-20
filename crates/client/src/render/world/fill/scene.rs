//! Scene preparation, render entry points, capture, and fill queue management.

use crate::config::Cache;
use crate::core::world::{ground_h, tile_at, tile_at_mut, World};
use crate::graphics::{Pix2D, Pix3D, Pix3DDraw};
use crate::render::budget::{reserve_deque, RenderLimit};

use super::super::types::ModelContext;
use super::super::RenderWorld;
use super::super::{ground, types, visibility};
use super::context::FillCtx;

impl RenderWorld {
    /// The pre-fill half of `render_all`: drop the previous build's
    /// lazily-resolved models when the sim world was reset, run the
    /// `finishBuild` share-light pass (flagged by the sim) over the
    /// freshly-resolved models once — resolve every tile/wall/sprite model,
    /// then merge + light them (the TS 331 `shareLight(64, 768, -50, -10,
    /// -50)` constants) — clamp the eye, bind the camera trig/visibility
    /// backing, set the viewport bounds, run `calcOcclude`, and mark every
    /// tile in the camera's 51×51 window drawable this frame. `render_all`
    /// then runs the two fill passes over the marked tiles.
    fn prepare_occlusion_cycle(&mut self, world: &World) -> Result<(), RenderLimit> {
        let corners =
            (world.max_tile_level * (world.max_tile_x + 1) * (world.max_tile_z + 1)) as usize;
        let additional = corners.saturating_sub(self.occlusion_cycle.len());
        crate::render::budget::reserve_vec(
            &mut self.occlusion_cycle,
            additional,
            &mut self.storage_charges.occlusion,
            self.head_misc.as_ref(),
        )?;
        if self.occlusion_cycle.len() != corners {
            self.occlusion_cycle.resize(corners, 0);
            self.occlusion_cycle.fill(0);
        }
        Ok(())
    }

    fn invalidate_models_for_new_build(&mut self, world: &mut World) {
        if world.build_generation != self.last_build_generation {
            self.clear_tile_models();
            self.sprite_models.clear();
            self.sprite_stamps.clear();
            self.last_build_generation = world.build_generation;
        }
    }

    fn run_pending_share_light(
        &mut self,
        world: &mut World,
        cache: &Cache,
        loop_cycle: i32,
    ) -> Result<(), RenderLimit> {
        if world.share_light_pending {
            self.clear_tile_models();
            self.sprite_models.clear();
            self.sprite_stamps.clear();
            self.run_share_light(world, cache, loop_cycle)?;
            self.apply_share_light(world, 64, 768, -50, -10, -50)?;
            world.share_light_pending = false;
        }
        Ok(())
    }

    fn clamp_eye_position(world: &World, eye_x: &mut i32, eye_z: &mut i32) {
        if *eye_x < 0 {
            *eye_x = 0;
        } else if *eye_x >= world.max_tile_x * 128 {
            *eye_x = world.max_tile_x * 128 - 1;
        }
        if *eye_z < 0 {
            *eye_z = 0;
        } else if *eye_z >= world.max_tile_z * 128 {
            *eye_z = world.max_tile_z * 128 - 1;
        }
    }

    fn update_camera_trig(&mut self, eye_yaw: i32, eye_pitch: i32) {
        self.cycle_no += 1;
        self.camera_sin_x = Pix3D::sin_table()
            .get(eye_pitch as usize)
            .copied()
            .unwrap_or(0);
        self.camera_cos_x = Pix3D::cos_table()
            .get(eye_pitch as usize)
            .copied()
            .unwrap_or(0);
        self.camera_sin_y = Pix3D::sin_table()
            .get(eye_yaw as usize)
            .copied()
            .unwrap_or(0);
        self.camera_cos_y = Pix3D::cos_table()
            .get(eye_yaw as usize)
            .copied()
            .unwrap_or(0);
    }

    fn update_vis_backing_dirty(&mut self, eye_yaw: i32, eye_pitch: i32) {
        let pitch_level = ((eye_pitch - 128) / 32) as usize;
        let yaw_level = (eye_yaw / 64) as usize;
        self.vis_backing_dirty = if pitch_level < 8 && yaw_level < 32 {
            Some((pitch_level * 32 + yaw_level) * types::VIS_ROW_SIZE)
        } else {
            None
        };
    }

    fn update_view_bounds(
        &mut self,
        world: &World,
        eye_x: i32,
        eye_y: i32,
        eye_z: i32,
        max_level: i32,
    ) {
        self.cx = eye_x;
        self.cy = eye_y;
        self.cz = eye_z;
        self.gx = eye_x / 128;
        self.gz = eye_z / 128;
        self.max_level = max_level;

        self.min_x = (self.gx - 25).max(0);
        self.min_z = (self.gz - 25).max(0);
        self.max_x = (self.gx + 25).min(world.max_tile_x);
        self.max_z = (self.gz + 25).min(world.max_tile_z);
    }

    fn tile_visible(&self, world: &World, level: i32, x: i32, z: i32, eye_y: i32) -> Option<bool> {
        let tile = tile_at(&world.squares, level, x, z)?;
        Some(
            tile.draw_level <= self.max_level
                && (visibility::vis_backing_at(self, x + 25 - self.gx, z + 25 - self.gz)
                    || ground_h(world, level, x, z) - eye_y >= 2000),
        )
    }

    fn set_tile_visibility(world: &mut World, level: i32, x: i32, z: i32, visible: bool) {
        if let Some(tile) = tile_at_mut(&mut world.squares, level, x, z) {
            if visible {
                tile.draw_front = true;
                tile.draw_back = true;
                tile.draw_sprites = tile.sprite_count > 0;
            } else {
                tile.draw_front = false;
                tile.draw_back = false;
                tile.corner_sides = 0;
            }
        }
    }

    fn mark_tile_visibility(&mut self, world: &mut World, eye_y: i32) {
        self.calc_occlude(world);
        self.fill_left = 0;

        for level in world.min_level..world.max_tile_level {
            for x in self.min_x..self.max_x {
                for z in self.min_z..self.max_z {
                    let Some(visible) = self.tile_visible(world, level, x, z, eye_y) else {
                        continue;
                    };
                    Self::set_tile_visibility(world, level, x, z, visible);
                    if visible {
                        self.fill_left += 1;
                    }
                }
            }
        }
    }

    pub(crate) fn prepare_scene(
        &mut self,
        world: &mut World,
        cache: &Cache,
        loop_cycle: i32,
        eye: types::SceneEye,
    ) -> Result<(), RenderLimit> {
        use super::super::types::SceneEye;
        let SceneEye {
            x: mut eye_x,
            y: eye_y,
            z: mut eye_z,
            max_level,
            yaw: eye_yaw,
            pitch: eye_pitch,
        } = eye;
        self.prepare_fixed_buffers()?;
        self.prepare_occlusion_cycle(world)?;
        self.invalidate_models_for_new_build(world);
        self.run_pending_share_light(world, cache, loop_cycle)?;
        // Task 5 rule 6: an unheaded build recorded only the tile stamps;
        // the first paint after the build materializes the overlay meshes.
        if world.overlay_pending {
            self.materialize_overlay(world)?;
        }

        Self::clamp_eye_position(world, &mut eye_x, &mut eye_z);
        self.update_camera_trig(eye_yaw, eye_pitch);
        self.update_vis_backing_dirty(eye_yaw, eye_pitch);
        self.update_view_bounds(world, eye_x, eye_y, eye_z, max_level);
        self.mark_tile_visibility(world, eye_y);
        Ok(())
    }

    /// `renderAll(eyeX, eyeY, eyeZ, maxLevel, eyeYaw, eyePitch)` from
    /// client-ts. The `cache` and `loop_cycle` parameters are required, not
    /// optional: the TS `sprite.model?.worldRender(...)` chain calls
    /// `ModelSource.worldRender` -> `getTempModel()`, which rebuilds
    /// player/npc/loc-anim models from the config `Cache` and
    /// `Client.loopCycle` during the pass. `pix.hclip` is set per face as
    /// TS does (the Task 2 raster contract).
    pub fn render_all(
        &mut self,
        world: &mut World,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        cache: &Cache,
        loop_cycle: i32,
        eye: types::SceneEye,
    ) -> Result<(), RenderLimit> {
        self.render_all_with_varps(
            world,
            pix,
            surface,
            ModelContext {
                cache,
                loop_cycle,
                varps: &[],
            },
            eye,
        )
    }

    /// The live-client pass borrows varps; immutable cache tables remain
    /// shared between heads, and no per-frame selector snapshot is copied.
    pub fn render_all_with_varps(
        &mut self,
        world: &mut World,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        models: ModelContext<'_>,
        eye: types::SceneEye,
    ) -> Result<(), RenderLimit> {
        // The pre-fill state (task 7): the build/share-light check, camera
        // fields, viewport bounds and the per-tile draw-front marking. The
        // wgpu backend runs this alone and rasterizes the marked tiles
        // itself; the CPU path runs it here ahead of the fill passes.
        self.prepare_scene(world, models.cache, models.loop_cycle, eye)?;

        let mut ctx = FillCtx::new(self, world, pix, surface, models);
        if ctx.run_fill_passes()? {
            ctx.world.click = false;
            return Ok(());
        }

        // A successful pick this frame has already written `ground_x`.
        // Drop `click` so the next frame cannot re-raycast the same
        // screen coords as the camera follows the player (dest-flag hop).
        // Incomplete fills that never picked keep `click` so the next
        // frame retries, matching Java when `fillLeft` never hits 0.
        if ctx.world.ground_x != -1 {
            ctx.world.click = false;
        }
        Ok(())
    }

    /// The wgpu scene pass: `render_all`'s painter traversal (visibility,
    /// occluders, tile order, wall/decor/sprite passes, `render2`'s
    /// depth/priority face order, picking and the ground click) with every
    /// triangle appended to `mesh` in draw order instead of rasterized.
    /// The backend draws the mesh in that order without a depth test, so
    /// later faces overwrite earlier ones exactly as the CPU raster does:
    /// a wall decoration always lands on its wall, priority-layered model
    /// faces keep Java's order, and translucent faces blend in sequence.
    pub fn capture_scene(
        &mut self,
        world: &mut World,
        pix: &mut Pix3DDraw,
        cache: &Cache,
        loop_cycle: i32,
        eye: types::SceneEye,
        mesh: &mut ground::SceneMesh,
    ) -> Result<(), RenderLimit> {
        self.capture_scene_with_varps(
            world,
            pix,
            ModelContext {
                cache,
                loop_cycle,
                varps: &[],
            },
            eye,
            mesh,
        )
    }

    /// The GPU capture uses the same current location forms as CPU paint.
    pub fn capture_scene_with_varps(
        &mut self,
        world: &mut World,
        pix: &mut Pix3DDraw,
        models: ModelContext<'_>,
        eye: types::SceneEye,
        mesh: &mut ground::SceneMesh,
    ) -> Result<(), RenderLimit> {
        use super::super::ground::{CaptureWorldScope, SceneCaptureScope};
        use super::super::types::SCENE_VIEW_H;
        use super::super::types::SCENE_VIEW_W;

        let cleanup = CaptureWorldScope {
            render: self,
            world,
        };
        mesh.prepare_budget()?;
        mesh.clear();
        let mut capture = SceneCaptureScope::new(pix, mesh);
        // The scene viewport bounds `world_render` culls against. Nothing
        // is written through it while the capture is bound.
        let mut surface = Pix2D::with_pixels(&mut [], SCENE_VIEW_W, SCENE_VIEW_H);
        cleanup.render.render_all_with_varps(
            cleanup.world,
            capture.pix(),
            &mut surface,
            models,
            eye,
        )
    }

    /// Java/TS `LinkList.push`: if the square is already queued, unlink it
    /// and append at the tail. Stamping the square and the deque entry makes
    /// the older copy a no-op when popped.
    pub(crate) fn enqueue_fill(
        &mut self,
        world: &mut World,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(), RenderLimit> {
        reserve_deque(
            &mut self.fill_queue,
            1,
            &mut self.storage_charges.fill_queue,
            self.head_misc.as_ref(),
        )?;
        self.fill_gen = self.fill_gen.wrapping_add(1);
        if self.fill_gen == 0 {
            self.fill_gen = 1;
        }
        let stamp = self.fill_gen;
        if let Some(tile) = tile_at_mut(&mut world.squares, level, x, z) {
            tile.fill_stamp = stamp;
        }
        self.fill_queue.push_back((level, x, z, stamp));
        Ok(())
    }
}
