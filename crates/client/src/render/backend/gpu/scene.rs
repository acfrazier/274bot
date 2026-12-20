use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard};

use super::ctx::GpuContext;
use super::overlay::{freeze_last_scene, SceneCompose};
use super::workspace::{
    current_scene_admission, scene_workspace, try_host_capture, CaptureScratch, PreparedScene,
    SceneAdmission, SceneSubmit, SceneVertices, GPU_SCENE_LOCK, SCENE_VERTEX_BYTES,
};
use super::GpuBackend;
use crate::client::client::Client;
use crate::graphics::{Pix3D, Pix3DDraw};
use crate::render::backend::gpu_atlas::GpuAssets;
use crate::render::backend::{FrameKind, RenderFault, SceneProgress};
use crate::render::budget::{RenderBudget, RenderLimit, RenderResource};
use crate::render::draw::{get_av_h, CamFollowArgs};
#[cfg(feature = "render-test-hooks")]
use crate::render::world::GpuVertex;
use crate::render::world::{ModelContext, SceneEye, SceneMesh};
use crate::render::Renderer;

struct CapturedScene {
    rebuild_camera: [i32; 5],
    cycle: i32,
    sampled_texture_ids: [bool; 50],
}

fn lock_scene_workspace(
    admission: SceneAdmission,
) -> Option<MutexGuard<'static, Option<SceneVertices>>> {
    if admission == SceneAdmission::Standalone {
        return Some(
            GPU_SCENE_LOCK
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
    }
    match GPU_SCENE_LOCK.try_lock() {
        Ok(guard) => Some(guard),
        Err(std::sync::TryLockError::Poisoned(error)) => Some(error.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

fn lock_assets(
    assets: &Mutex<GpuAssets>,
    admission: SceneAdmission,
) -> Option<MutexGuard<'_, GpuAssets>> {
    match admission {
        SceneAdmission::Standalone => {
            Some(assets.lock().unwrap_or_else(|error| error.into_inner()))
        }
        SceneAdmission::Rebuild => match assets.try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::Poisoned(error)) => Some(error.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        },
        SceneAdmission::Retained => None,
    }
}

fn take_capture_mesh(
    host_capture: &mut Option<MutexGuard<'static, CaptureScratch>>,
    fallback: &mut SceneMesh,
) -> SceneMesh {
    if let Some(capture) = host_capture.as_mut() {
        std::mem::take(&mut capture.mesh)
    } else {
        std::mem::take(fallback)
    }
}

fn restore_capture_mesh(
    host_capture: &mut Option<MutexGuard<'static, CaptureScratch>>,
    fallback: &mut SceneMesh,
    mesh: SceneMesh,
) {
    if let Some(mut capture) = host_capture.take() {
        capture.mesh = mesh;
        drop(capture);
    } else {
        *fallback = mesh;
    }
}

fn prepare_scene_entities(core: &mut Client, r: &mut Renderer) -> Option<RenderFault> {
    r.add_players(core, true)
        .and_then(|_| r.add_npcs(core, true))
        .and_then(|_| r.add_players(core, false))
        .and_then(|_| r.add_npcs(core, false))
        .and_then(|_| r.add_projectiles(core))
        .and_then(|_| r.add_map_anim(core))
        .err()
        .map(RenderFault::Budget)
}

#[cfg(feature = "render-diagnostics")]
fn report_diagnostics_camera(core: &Client, pre_jitter: [i32; 5], jittered: [i32; 5]) {
    crate::render::diagnostics::begin_frame(crate::render::diagnostics::FrameCam {
        cycle: core.loop_cycle,
        eye_x: jittered[0],
        eye_y: jittered[1],
        eye_z: jittered[2],
        yaw: jittered[4],
        pitch: jittered[3],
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

fn update_scene_camera(core: &mut Client, r: &mut Renderer) -> (i32, [i32; 5], [i32; 5]) {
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
    let level = if core.cinema_cam {
        r.roof_check2(core)
    } else {
        core.on_top_level_camera(core.cam_pitch);
        r.roof_check(core)
    };
    let eye = [
        core.cam_x,
        core.cam_y,
        core.cam_z,
        core.cam_pitch,
        core.cam_yaw,
    ];
    let (cam_x, cam_y, cam_z, cam_pitch, cam_yaw) =
        r.cam_shake_jitter(core, eye[0], eye[1], eye[2], eye[3], eye[4]);
    let jittered = [cam_x, cam_y, cam_z, cam_pitch, cam_yaw];
    #[cfg(feature = "render-diagnostics")]
    report_diagnostics_camera(core, eye, jittered);
    (level, eye, jittered)
}

fn ensure_vis_calc(r: &mut Renderer) -> Result<(), RenderLimit> {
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

fn capture_scene_mesh(
    core: &mut Client,
    r: &mut Renderer,
    mesh: &mut SceneMesh,
) -> Result<CapturedScene, RenderLimit> {
    let (level, rebuild_camera, cam) = update_scene_camera(core, r);
    ensure_vis_calc(r)?;
    let cycle = r.pix3d.cycle;
    r.pix3d.mouse_check = true;
    r.pix3d.picked_count = 0;
    r.pix3d.mouse_x = core.shell.mouse_x - 4;
    r.pix3d.mouse_y = core.shell.mouse_y - 4;
    r.pix3d.set_clipping(512, 334);
    let cache = &core.cache;
    let loop_cycle = core.loop_cycle;
    r.world.capture_scene_with_varps(
        core.world
            .as_deref_mut()
            .expect(crate::render::RENDER_WORLD),
        &mut r.pix3d,
        ModelContext {
            cache,
            loop_cycle,
            varps: &core.var,
        },
        SceneEye {
            x: cam[0],
            y: cam[1],
            z: cam[2],
            max_level: level,
            yaw: cam[4],
            pitch: cam[3],
        },
        mesh,
    )?;
    let sampled_texture_ids = mesh.sampled_texture_ids();
    for (id, sampled) in sampled_texture_ids.iter().copied().enumerate() {
        if sampled {
            r.pix3d.note_texture_used(id);
        }
    }
    #[cfg(feature = "render-test-hooks")]
    if super::test_hooks::at(super::test_hooks::SceneTestPoint::VertexCoordinateOverflow) {
        GpuVertex::new(i32::from(i16::MAX) + 1, 0, 50, 0, 255)?;
    }
    Ok(CapturedScene {
        rebuild_camera,
        cycle,
        sampled_texture_ids,
    })
}

#[cfg(feature = "render-test-hooks")]
fn after_admission_fault(admission: SceneAdmission) -> Option<RenderFault> {
    if admission == SceneAdmission::Rebuild
        && super::test_hooks::at(super::test_hooks::SceneTestPoint::AfterAdmission)
    {
        Some(RenderFault::InjectedResourceLimit)
    } else {
        None
    }
}

#[cfg(not(feature = "render-test-hooks"))]
fn after_admission_fault(_admission: SceneAdmission) -> Option<RenderFault> {
    None
}

#[cfg(feature = "render-test-hooks")]
fn apply_before_terminal_hook(admission: SceneAdmission, prep_fault: &mut Option<RenderFault>) {
    if admission == SceneAdmission::Rebuild
        && super::test_hooks::at(super::test_hooks::SceneTestPoint::BeforeTerminal)
        && prep_fault.is_none()
    {
        *prep_fault = Some(RenderFault::InjectedResourceLimit);
    }
}

#[cfg(not(feature = "render-test-hooks"))]
fn apply_before_terminal_hook(_admission: SceneAdmission, _prep_fault: &mut Option<RenderFault>) {}

fn ensure_scene_workspace<'a>(
    context: &GpuContext,
    workspace: &'a mut Option<SceneVertices>,
    bytes: usize,
) -> Result<&'a SceneVertices, RenderLimit> {
    if workspace.is_none() {
        let created = SceneVertices::new(context)?;
        SCENE_VERTEX_BYTES.store(created.vertex_buf_capacity, Ordering::Release);
        *workspace = Some(created);
    }
    let shared = workspace.as_mut().expect("scene storage was initialized");
    shared.ensure_vertex_buffer(context, bytes)?;
    Ok(shared)
}

impl GpuBackend {
    fn encode_scene_pass(&self, shared: &SceneVertices, vertex_count: u32) {
        let mut encoder =
            self.context
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("r274 scene encoder"),
                });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("r274 scene pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.scene_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_vertex_buffer(0, shared.vertex_buf.slice(..));
            pass.set_bind_group(0, &self.model_bind_group, &[]);
            pass.set_bind_group(1, &shared.scene_bind_group, &[]);
            pass.set_pipeline(&self.context.pipeline_scene);
            pass.draw(0..vertex_count, 0..1);
        }
        self.context.queue.submit([encoder.finish()]);
    }

    pub(super) fn render_scene(
        &mut self,
        mesh: &SceneMesh,
        workspace: &mut Option<SceneVertices>,
    ) -> Result<(), RenderLimit> {
        let vertices = mesh.vertices();
        if vertices.is_empty() {
            self.scene_ready = false;
            return Ok(());
        }
        let vertex_count = u32::try_from(vertices.len()).map_err(|_| {
            RenderLimit::new(RenderResource::Vertex, vertices.len(), u32::MAX as usize)
        })?;
        let bytes = std::mem::size_of_val(vertices);
        let shared = ensure_scene_workspace(&self.context, workspace, bytes)?;
        self.context
            .queue
            .write_buffer(&shared.vertex_buf, 0, bytemuck::cast_slice(vertices));
        let brightness = [Pix3D::colour_brightness() as f32, 0.0f32, 0.0f32, 0.0f32];
        self.context.queue.write_buffer(
            &shared.brightness_buf,
            0,
            bytemuck::cast_slice(&brightness),
        );
        self.encode_scene_pass(shared, vertex_count);
        self.scene_ready = true;
        Ok(())
    }

    fn finish_retained_scene(&mut self, core: &mut Client, r: &mut Renderer) {
        self.scene_progress = if self.scene_ready {
            SceneProgress::Retained
        } else {
            SceneProgress::NoScene
        };
        self.draw_scene_overlays(core, r, SceneCompose::Retained);
    }

    fn run_non_live_scene(&mut self, core: &mut Client, r: &mut Renderer, kind: FrameKind) {
        if freeze_last_scene(kind, core.scene_state) {
            self.scene_progress = if self.scene_ready {
                SceneProgress::Retained
            } else {
                SceneProgress::NoScene
            };
            self.draw_scene_overlays(core, r, SceneCompose::Loading);
        } else {
            self.scene_ready = false;
        }
    }

    fn ensure_scene_model_textures(
        &self,
        pix: &Pix3DDraw,
        admission: SceneAdmission,
    ) -> Option<RenderFault> {
        let Some(mut assets) = lock_assets(&self.context.assets, admission) else {
            return Some(RenderFault::AssetsContended);
        };
        assets
            .ensure_model_textures(pix)
            .err()
            .map(RenderFault::Budget)
    }

    fn stage_animated_textures(
        &self,
        pix: &Pix3DDraw,
        sampled: &[bool; 50],
        admission: SceneAdmission,
    ) -> Result<(), RenderFault> {
        let Some(mut assets) = lock_assets(&self.context.assets, admission) else {
            return Err(RenderFault::AssetsContended);
        };
        assets
            .stage_animated_model_textures(pix, sampled)
            .map_err(RenderFault::Budget)
    }

    fn commit_captured_scene(
        &mut self,
        pix: &Pix3DDraw,
        mesh: &SceneMesh,
        sampled: &[bool; 50],
        admission: SceneAdmission,
    ) -> SceneSubmit {
        let Some(mut scene_guard) = lock_scene_workspace(admission) else {
            self.last_render_fault = Some(RenderFault::SceneLockContended);
            return SceneSubmit::LockContended;
        };
        if let Err(fault) = self.stage_animated_textures(pix, sampled, admission) {
            self.last_render_fault = Some(fault);
            return SceneSubmit::ResourceLimited;
        }
        match self.render_scene(mesh, &mut scene_guard) {
            Ok(()) => SceneSubmit::Submitted,
            Err(error) => {
                self.last_render_fault = Some(RenderFault::Budget(error));
                SceneSubmit::ResourceLimited
            }
        }
    }

    fn prepare_and_capture_scene(
        &self,
        core: &mut Client,
        r: &mut Renderer,
        mesh: &mut SceneMesh,
        admission: SceneAdmission,
    ) -> (Option<CapturedScene>, Option<RenderFault>) {
        r.scene_cycle += 1;
        let mut prep_fault = prepare_scene_entities(core, r);
        if prep_fault.is_none() {
            prep_fault = self.ensure_scene_model_textures(&r.pix3d, admission);
        }
        let captured = if prep_fault.is_none() {
            match capture_scene_mesh(core, r, mesh) {
                Ok(captured) => Some(captured),
                Err(error) => {
                    prep_fault = Some(RenderFault::Budget(error));
                    None
                }
            }
        } else {
            None
        };
        apply_before_terminal_hook(admission, &mut prep_fault);
        (captured, prep_fault)
    }

    fn run_admitted_scene(
        &mut self,
        core: &mut Client,
        r: &mut Renderer,
        admission: SceneAdmission,
        mut host_capture: Option<MutexGuard<'static, CaptureScratch>>,
    ) -> bool {
        let mut prepared = PreparedScene::new(core, r);
        let core = &mut *prepared.core;
        let r = &mut *prepared.renderer;
        let mut mesh = take_capture_mesh(&mut host_capture, &mut self.scene_mesh);

        let (captured, prep_fault) = self.prepare_and_capture_scene(core, r, &mut mesh, admission);
        let resource_limited = prep_fault.is_some();
        self.last_render_fault = prep_fault;

        let mut mesh_returned = false;
        let result = scene_workspace(admission, || {
            let result = match captured.as_ref() {
                Some(captured) if !resource_limited => self.commit_captured_scene(
                    &r.pix3d,
                    &mesh,
                    &captured.sampled_texture_ids,
                    admission,
                ),
                _ => SceneSubmit::ResourceLimited,
            };
            restore_capture_mesh(
                &mut host_capture,
                &mut self.scene_mesh,
                std::mem::take(&mut mesh),
            );
            mesh_returned = true;
            result
        });
        if !mesh_returned {
            restore_capture_mesh(&mut host_capture, &mut self.scene_mesh, mesh);
        }

        let did_submit = result == SceneSubmit::Submitted && self.scene_ready;
        if let Some(captured) = captured.filter(|_| did_submit) {
            r.texture_run_anims(core, captured.cycle);
            core.pick_count = r.pix3d.picked_count;
            crate::client::client::copy_indexed_i32(
                &mut core.pick_typecodes,
                crate::client::client::PICK_CAPACITY,
                &r.pix3d.picked_entity_typecode,
            );
            prepared.mark_submitted();
            if admission == SceneAdmission::Rebuild {
                self.last_rebuild_camera = Some(captured.rebuild_camera);
            }
        }
        did_submit
    }

    fn fail_admitted_scene(
        &mut self,
        core: &mut Client,
        r: &mut Renderer,
        admission: SceneAdmission,
        fault: RenderFault,
    ) {
        self.last_render_fault = Some(fault);
        scene_workspace(admission, || SceneSubmit::ResourceLimited);
        self.finish_retained_scene(core, r);
    }

    pub(super) fn run_scene_stage(&mut self, core: &mut Client, r: &mut Renderer, kind: FrameKind) {
        self.scene_progress = SceneProgress::NoScene;
        if core.fullscreen_interface_id_0 != -1 {
            self.scene_ready = false;
            return;
        }
        if kind != FrameKind::Game || core.scene_state != 2 {
            self.run_non_live_scene(core, r, kind);
            return;
        }
        let admission = current_scene_admission();
        if admission == SceneAdmission::Retained {
            self.finish_retained_scene(core, r);
            return;
        }
        if let Some(fault) = after_admission_fault(admission) {
            self.fail_admitted_scene(core, r, admission, fault);
            return;
        }
        let host_capture = if admission == SceneAdmission::Rebuild && RenderBudget::is_scoped() {
            match try_host_capture() {
                Ok(capture) => Some(capture),
                Err(error) => {
                    self.fail_admitted_scene(core, r, admission, RenderFault::Budget(error));
                    return;
                }
            }
        } else {
            None
        };
        let scene_submitted = self.run_admitted_scene(core, r, admission, host_capture);
        self.scene_progress = if scene_submitted {
            SceneProgress::Rebuilt
        } else if self.scene_ready {
            SceneProgress::Retained
        } else {
            SceneProgress::NoScene
        };
        let compose = if scene_submitted {
            SceneCompose::Rebuilt
        } else {
            SceneCompose::Retained
        };
        self.draw_scene_overlays(core, r, compose);
    }
}
