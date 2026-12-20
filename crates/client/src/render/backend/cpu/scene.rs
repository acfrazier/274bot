use super::CpuBackend;
use crate::client::client::Client;
use crate::graphics::{Pix2D, Pix3D};
use crate::render::backend::{RenderFault, SceneProgress};
use crate::render::budget::RenderLimit;
use crate::render::draw::{get_av_h, CamFollowArgs};
use crate::render::world::{ModelContext, SceneEye};
use crate::render::Renderer;

struct CpuSceneScope<'a> {
    core: &'a mut Client,
    renderer: &'a mut Renderer,
    camera: [i32; 5],
    ground: (i32, i32, bool),
    completed: bool,
}

impl<'a> CpuSceneScope<'a> {
    fn new(core: &'a mut Client, renderer: &'a mut Renderer) -> Self {
        let world = core.world.as_deref().expect(crate::render::RENDER_WORLD);
        let ground = (world.ground_x, world.ground_z, world.click);
        Self {
            camera: [
                core.cam_x,
                core.cam_y,
                core.cam_z,
                core.cam_pitch,
                core.cam_yaw,
            ],
            ground,
            core,
            renderer,
            completed: false,
        }
    }

    fn parts(&mut self) -> (&mut Client, &mut Renderer) {
        (self.core, self.renderer)
    }
}

impl Drop for CpuSceneScope<'_> {
    fn drop(&mut self) {
        self.renderer.world.remove_sprites(
            self.core
                .world
                .as_deref_mut()
                .expect(crate::render::RENDER_WORLD),
        );
        if !self.completed {
            restore_scene_state(self.core, self.camera, self.ground);
        }
    }
}

struct SceneCamera {
    eye: SceneEye,
    pre_jitter: [i32; 5],
}

fn restore_scene_state(core: &mut Client, camera: [i32; 5], ground: (i32, i32, bool)) {
    [
        core.cam_x,
        core.cam_y,
        core.cam_z,
        core.cam_pitch,
        core.cam_yaw,
    ] = camera;
    if let Some(world) = core.world.as_deref_mut() {
        (world.ground_x, world.ground_z, world.click) = ground;
    }
}

pub(super) fn handle_inactive_scene(backend: &mut CpuBackend, core: &mut Client, r: &mut Renderer) {
    if core.scene_state == 1 && backend.valid_scene {
        backend.scene_progress = SceneProgress::Retained;
    } else if core.scene_state == 0 {
        backend.valid_scene = false;
    }
    if core.scene_state == 1 && backend.host_retention_enabled() {
        if let Err(error) = backend.draw_retained_overlays(core, r, true) {
            backend.render_fault = Some(RenderFault::Budget(error));
        }
    }
}

pub(super) fn render_live_scene(backend: &mut CpuBackend, core: &mut Client, r: &mut Renderer) {
    let mut cleanup = CpuSceneScope::new(core, r);
    let camera_before = cleanup.camera;
    let ground_before = cleanup.ground;
    let (core, r) = cleanup.parts();
    let result = render_live_scene_body(backend, core, r);
    if let Err(error) = result {
        r.world.remove_sprites(
            core.world
                .as_deref_mut()
                .expect(crate::render::RENDER_WORLD),
        );
        restore_scene_state(core, camera_before, ground_before);
        backend.recover_scene(core, r, error);
    }
    cleanup.completed = result.is_ok();
}

fn render_live_scene_body(
    backend: &mut CpuBackend,
    core: &mut Client,
    r: &mut Renderer,
) -> Result<(), RenderLimit> {
    add_dynamic_entities(core, r)?;
    let camera = prepare_scene_camera(core, r);
    ensure_vis_calc(r)?;
    let pre_jitter = camera.pre_jitter;
    let (rendered, cycle) = rasterize_world(backend, core, r, camera)?;
    draw_scene_overlays(core, r, cycle, pre_jitter)?;
    if rendered {
        backend.valid_scene = true;
        backend.scene_progress = SceneProgress::Rebuilt;
    }
    Ok(())
}

fn add_dynamic_entities(core: &mut Client, r: &mut Renderer) -> Result<(), RenderLimit> {
    r.scene_cycle += 1;
    r.add_players(core, true)?;
    r.add_npcs(core, true)?;
    r.add_players(core, false)?;
    r.add_npcs(core, false)?;
    r.add_projectiles(core)?;
    r.add_map_anim(core)
}

fn prepare_scene_camera(core: &mut Client, r: &mut Renderer) -> SceneCamera {
    // Camera (TS 4183-4195): a cutscene camera skips the orbit follow;
    // otherwise the orbit camera follows the local player.
    let mut pitch = core.orbit_camera_pitch;
    if core.camera_pitch_clamp / 256 > pitch {
        pitch = core.camera_pitch_clamp / 256;
    }
    if core.cam_shake[4] && core.cam_shake_ran[4] + 128 > pitch {
        pitch = core.cam_shake_ran[4] + 128;
    }
    let yaw = (core.orbit_camera_yaw + core.macro_camera_angle) & 0x7ff;

    if !core.cinema_cam {
        if let Some(player) = &core.local_player {
            let target_y = get_av_h(
                &core.groundh,
                &core.mapl,
                player.x,
                player.z,
                core.minusedlevel,
            ) - 50;
            Renderer::cam_follow(
                core,
                CamFollowArgs {
                    pitch,
                    yaw,
                    target_x: core.orbit_camera_x,
                    target_y,
                    target_z: core.orbit_camera_z,
                    distance: pitch * 3 + 600,
                },
            );
        }
    }

    // TS 4197-4203: the cutscene camera uses roofCheck2's eye height.
    let max_level = if core.cinema_cam {
        r.roof_check2(core)
    } else {
        core.on_top_level_camera(core.cam_pitch);
        r.roof_check(core)
    };

    // TS 4205-4209: snapshot the pre-jitter eye so it can be restored
    // after the pass (the camShake jitter is per-frame only).
    let pre_jitter = [
        core.cam_x,
        core.cam_y,
        core.cam_z,
        core.cam_pitch,
        core.cam_yaw,
    ];

    // TS 4211-4235: the camShake jitter applies to the rendered eye.
    let (x, y, z, pitch, yaw) = r.cam_shake_jitter(
        core,
        pre_jitter[0],
        pre_jitter[1],
        pre_jitter[2],
        pre_jitter[3],
        pre_jitter[4],
    );

    let eye = SceneEye {
        x,
        y,
        z,
        max_level,
        yaw,
        pitch,
    };
    #[cfg(feature = "render-diagnostics")]
    record_frame_cam(core, &eye, pre_jitter);

    SceneCamera { eye, pre_jitter }
}

#[cfg(feature = "render-diagnostics")]
fn record_frame_cam(core: &Client, eye: &SceneEye, pre_jitter: [i32; 5]) {
    crate::render::diagnostics::begin_frame(crate::render::diagnostics::FrameCam {
        cycle: core.loop_cycle,
        eye_x: eye.x,
        eye_y: eye.y,
        eye_z: eye.z,
        yaw: eye.yaw,
        pitch: eye.pitch,
        pre_jitter_x: pre_jitter[0],
        pre_jitter_y: pre_jitter[1],
        pre_jitter_z: pre_jitter[2],
        orbit_x: core.orbit_camera_x,
        orbit_z: core.orbit_camera_z,
        orbit_yaw: core.orbit_camera_yaw,
        orbit_pitch: core.orbit_camera_pitch,
        macro_x: core.macro_camera_x,
        macro_z: core.macro_camera_z,
        macro_angle: core.macro_camera_angle,
        base_x: core.map_build_base_x,
        base_z: core.map_build_base_z,
    });
}

fn ensure_vis_calc(r: &mut Renderer) -> Result<(), RenderLimit> {
    // `World.resetVisCalc` (Client.ts loadGame 1222-1235): once per
    // game, so `vis_backing` is populated before `render_all` binds its
    // pitch/yaw row.
    if r.vis_calc_done {
        return Ok(());
    }
    let mut distance = [0i32; 9];
    for (x, slot) in distance.iter_mut().enumerate() {
        let angle = x as i32 * 32 + 128 + 15;
        let offset = angle * 3 + 600;
        let sin = Pix3D::sin_table().get(angle as usize).copied().unwrap_or(0);
        *slot = (offset * sin) >> 16;
    }
    r.world.reset_vis_calc(&distance, 500, 800, 512, 334)?;
    r.vis_calc_done = true;
    Ok(())
}

fn rasterize_world(
    backend: &mut CpuBackend,
    core: &mut Client,
    r: &mut Renderer,
    camera: SceneCamera,
) -> Result<(bool, i32), RenderLimit> {
    // TS 4238-4242: the model picking state for this frame.
    let cycle = r.pix3d.cycle;
    r.pix3d.mouse_check = true;
    r.pix3d.picked_count = 0;
    r.pix3d.mouse_x = core.shell.mouse_x - 4;
    r.pix3d.mouse_y = core.shell.mouse_y - 4;

    // `Pix2D.cls()` on area_game, `Pix3D.setClipping(512, 334)`, then
    // the world pass (TS 4238-4245).
    let cache = &core.cache;
    let loop_cycle = core.loop_cycle;
    let (pix3d, world) = (&mut r.pix3d, &mut r.world);
    let mut rendered = false;
    if let Some(game) = r.area_game.as_mut() {
        let mut surface = Pix2D::with_pixels(&mut game.pixels, game.width, game.height);
        surface.cls();
        pix3d.set_clipping(game.width, game.height);
        world.render_all_with_varps(
            core.world
                .as_deref_mut()
                .expect(crate::render::RENDER_WORLD),
            pix3d,
            &mut surface,
            ModelContext {
                cache,
                loop_cycle,
                varps: &core.var,
            },
            camera.eye,
        )?;
        rendered = true;
    }
    world.remove_sprites(
        core.world
            .as_deref_mut()
            .expect(crate::render::RENDER_WORLD),
    );
    if rendered && backend.host_retention_enabled() {
        if let Some(game) = r.area_game.as_ref() {
            backend.capture_clean(&game.pixels, camera.pre_jitter);
        }
    }
    Ok((rendered, cycle))
}

fn draw_scene_overlays(
    core: &mut Client,
    r: &mut Renderer,
    cycle: i32,
    pre_jitter: [i32; 5],
) -> Result<(), RenderLimit> {
    r.entity_overlays(core)?;
    r.coord_arrow(core);
    r.texture_run_anims(core, cycle);

    // Mirror this frame's 3D pick list onto `Client` BEFORE the menu
    // build: `other_overlays` → `build_minimenu` → `add_world_options`
    // consumes the picks in the same pass (task-2b fix round 1; the old
    // end-of-frame copy was one frame stale).
    core.pick_count = r.pix3d.picked_count;
    crate::client::client::copy_indexed_i32(
        &mut core.pick_typecodes,
        crate::client::client::PICK_CAPACITY,
        &r.pix3d.picked_entity_typecode,
    );
    r.other_overlays(core)?;

    // TS 4252-4257: restore the pre-jitter eye.
    [
        core.cam_x,
        core.cam_y,
        core.cam_z,
        core.cam_pitch,
        core.cam_yaw,
    ] = pre_jitter;
    Ok(())
}
