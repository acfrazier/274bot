use super::ctx::{make_nearest_sampler, make_texture_bind_group, GpuContext};
use super::workspace::NavStorageClaim;
use super::{
    GpuBackend, FRAME_H, FRAME_W, MINIMAP_H, MINIMAP_W, MINIMAP_X, MINIMAP_Y, SCENE_H, SCENE_W,
};
use crate::client::client::Client;
use crate::graphics::pix2d::coverage_guard;
use crate::graphics::{Pix2D, PixMap};
use crate::render::backend::retained_camera::OverlayCameraScope;
use crate::render::backend::{FrameKind, RenderFault};
use crate::render::budget::RenderLimit;
use crate::render::nav_debug::{NavMesh, NavVertex};
use crate::render::Renderer;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SceneCompose {
    Rebuilt,
    Retained,
    Loading,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NavProjectionKey {
    pub(super) cam_x: i32,
    pub(super) cam_y: i32,
    pub(super) cam_z: i32,
    pub(super) cam_pitch: i32,
    pub(super) cam_yaw: i32,
    pub(super) base_x: i32,
    pub(super) base_z: i32,
    pub(super) level: i32,
    pub(super) loc_generation: u64,
    pub(super) paint_generation: u64,
}

impl NavProjectionKey {
    pub(super) fn from_client(core: &Client) -> Self {
        Self {
            cam_x: core.cam_x,
            cam_y: core.cam_y,
            cam_z: core.cam_z,
            cam_pitch: core.cam_pitch,
            cam_yaw: core.cam_yaw,
            base_x: core.map_build_base_x,
            base_z: core.map_build_base_z,
            level: core.minusedlevel,
            loc_generation: core
                .loc_generation()
                .wrapping_add(core.region_build_generation() << 32),
            paint_generation: core.nav_debug_paint_generation(),
        }
    }
}

pub(super) struct NavOverlayTarget {
    pub(super) _storage: crate::profiling::Allocation,
    pub(super) _texture: wgpu::Texture,
    pub(super) view: wgpu::TextureView,
    pub(super) bind_group: wgpu::BindGroup,
    pub(super) vertex_buf: wgpu::Buffer,
    pub(super) vertex_capacity: usize,
}

impl NavOverlayTarget {
    pub(super) fn new(context: &GpuContext) -> Self {
        let texture = context.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("r274 retained nav overlay"),
            size: wgpu::Extent3d {
                width: SCENE_W,
                height: SCENE_H,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let vertex_capacity = 1 << 20;
        let vertex_buf = context.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("r274 focused nav vertices"),
            size: vertex_capacity as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let storage = crate::profiling::Allocation::new(
            vertex_buf.size(),
            crate::profiling::texture_bytes(&texture),
        );
        let view = texture.create_view(&Default::default());
        let sampler = make_nearest_sampler(&context.device, "r274 retained nav sampler");
        let bind_group = make_texture_bind_group(
            &context.device,
            &context.chrome_layout,
            "r274 retained nav group",
            &view,
            &sampler,
        );
        Self {
            _storage: storage,
            _texture: texture,
            view,
            bind_group,
            vertex_buf,
            vertex_capacity,
        }
    }
}

fn encode_nav_chunk(
    context: &GpuContext,
    target: &NavOverlayTarget,
    vertices: &[NavVertex],
    clear: bool,
) {
    let bytes = std::mem::size_of_val(vertices);
    context
        .queue
        .write_buffer(&target.vertex_buf, 0, bytemuck::cast_slice(vertices));
    let mut encoder = context
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("r274 nav overlay encoder"),
        });
    {
        let load = if clear {
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
        } else {
            wgpu::LoadOp::Load
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("r274 nav overlay replace pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&context.nav_pipeline);
        pass.set_vertex_buffer(0, target.vertex_buf.slice(..bytes as u64));
        pass.draw(0..vertices.len() as u32, 0..1);
    }
    context.queue.submit([encoder.finish()]);
}

impl GpuBackend {
    pub(super) fn release_nav_overlay(&mut self) {
        self.nav_mesh.release();
        self.nav_target = None;
        self.nav_projection_key = None;
        self.nav_claim = None;
    }

    fn claim_nav_storage(&mut self) -> bool {
        if self.nav_claim.is_some() {
            return true;
        }
        let Some(claim) = NavStorageClaim::try_claim() else {
            return false;
        };
        self.nav_claim = Some(claim);
        true
    }

    fn upload_nav_mesh_chunks(&mut self) {
        if self.nav_mesh.vertices.is_empty() {
            self.nav_mesh.release();
            self.nav_target = None;
            self.nav_claim = None;
            return;
        }
        let context = &self.context;
        let target = self
            .nav_target
            .get_or_insert_with(|| NavOverlayTarget::new(context));
        let vertex_size = std::mem::size_of::<NavVertex>();
        let vertices_per_chunk = (target.vertex_capacity / vertex_size / 3) * 3;
        debug_assert!(vertices_per_chunk >= 3);
        for (chunk, vertices) in self
            .nav_mesh
            .vertices
            .chunks(vertices_per_chunk)
            .enumerate()
        {
            encode_nav_chunk(context, target, vertices, chunk == 0);
        }
    }

    pub(super) fn render_nav_overlay(&mut self, core: &mut Client, r: &mut Renderer) {
        if core.nav_debug_paint().is_none() {
            self.release_nav_overlay();
            return;
        }
        if !self.scene_ready || self.last_kind != FrameKind::Game || core.scene_state != 2 {
            return;
        }
        let key = NavProjectionKey::from_client(core);
        if self.nav_projection_key == Some(key) || !self.claim_nav_storage() {
            return;
        }
        if let Err(error) = crate::render::nav_debug::build_gpu_mesh(core, r, &mut self.nav_mesh) {
            self.last_render_fault = Some(discard_failed_nav_mesh(
                &mut self.nav_mesh,
                &mut self.nav_projection_key,
                error,
            ));
            if self.nav_target.is_none() {
                self.nav_claim = None;
            }
            return;
        }
        self.nav_projection_key = Some(key);
        self.upload_nav_mesh_chunks();
    }

    pub(super) fn composite_nav_overlay(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        viewport: (f32, f32, f32, f32),
    ) {
        let Some(target) = self.nav_target.as_ref() else {
            return;
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("r274 nav composite pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_viewport(viewport.0, viewport.1, viewport.2, viewport.3, 0.0, 1.0);
        pass.set_pipeline(&self.context.chrome_pipeline);
        pass.set_bind_group(0, &target.bind_group, &[]);
        pass.set_vertex_buffer(0, self.chrome_vertex_buf.slice(..));
        pass.draw(0..6, 0..1);
    }

    pub(super) fn draw_scene_overlays(
        &mut self,
        core: &mut Client,
        r: &mut Renderer,
        compose: SceneCompose,
    ) {
        #[cfg(feature = "render-test-hooks")]
        super::test_hooks::at(super::test_hooks::SceneTestPoint::OverlayEntry);
        if compose == SceneCompose::Rebuilt {
            self.render_nav_overlay(core, r);
            if self.last_render_fault.is_some() {
                return;
            }
        }
        let host_overlays = crate::render::backend::cpu::host_overlays_active();
        if host_overlays || should_cls_scene_overlays(self.last_kind, core.scene_state) {
            if let Some(game) = r.area_game.as_mut() {
                let mut surface = Pix2D::with_pixels(&mut game.pixels, game.width, game.height);
                surface.cls();
            }
        }
        self.overlay_coverage.fill(0);
        let _cov_guard = coverage_guard(&mut self.overlay_coverage, SCENE_W, SCENE_H);
        if host_overlays && compose == SceneCompose::Loading {
            r.scene_loading_splash(core);
        }
        if let Some(game) = r.area_game.as_ref() {
            r.pix3d.set_clipping(game.width, game.height);
        }
        let camera = if host_overlays && self.scene_ready && compose != SceneCompose::Rebuilt {
            self.last_rebuild_camera
        } else {
            None
        };
        let mut camera_scope = OverlayCameraScope::enter(core, camera);
        let core = camera_scope.core();
        if let Err(error) = r.entity_overlays(core) {
            self.last_render_fault = Some(RenderFault::Budget(error));
            return;
        }
        r.coord_arrow(core);
        if let Err(error) = r.other_overlays(core) {
            self.last_render_fault = Some(RenderFault::Budget(error));
        }
        drop(_cov_guard);
    }
}

pub(super) fn discard_failed_nav_mesh(
    mesh: &mut NavMesh,
    projection_key: &mut Option<NavProjectionKey>,
    error: RenderLimit,
) -> RenderFault {
    mesh.release();
    *projection_key = None;
    RenderFault::Budget(error)
}

/// Keep compositing the last 3D texture (no mesh rebuild). Matches Java
/// `checkMinimap`: bind `area_game` without `cls` while `scene_state == 1`.
pub(crate) fn freeze_last_scene(kind: FrameKind, scene_state: i32) -> bool {
    kind == FrameKind::Game && scene_state == 1
}

/// Live 3D overlays `cls` so they do not accumulate. A freeze must not:
/// Java binds `areaGame` without `cls` so the last frame stays visible.
pub(crate) fn should_cls_scene_overlays(kind: FrameKind, scene_state: i32) -> bool {
    !freeze_last_scene(kind, scene_state)
}

#[derive(Clone, Copy)]
pub(super) struct ChromeUploadMask {
    pub(super) scene_ready: bool,
    pub(super) punch_minimap: bool,
}

#[inline(always)]
fn pack_rgb_alpha(rgb: i32, alpha: u8) -> [u8; 4] {
    [
        ((rgb >> 16) & 0xff) as u8,
        ((rgb >> 8) & 0xff) as u8,
        (rgb & 0xff) as u8,
        alpha,
    ]
}

pub(super) fn scene_overlay_changed(
    draw: &PixMap,
    coverage: &[u8],
    uploaded: &[u8],
    stride: u32,
    scene_ready: bool,
) -> bool {
    let scene_w = SCENE_W as usize;
    let frame_w = FRAME_W as usize;
    let stride = stride as usize;
    for y in 0..SCENE_H as usize {
        let up_start = (y + 4) * stride + 16;
        let (up_px, _) = uploaded[up_start..up_start + scene_w * 4].as_chunks::<4>();
        let pix_start = (y + 4) * frame_w + 4;
        let pix_row = &draw.pixels[pix_start..pix_start + scene_w];
        if scene_ready {
            let cov_row = &coverage[y * scene_w..(y + 1) * scene_w];
            for ((up, &alpha), &rgb) in up_px.iter().zip(cov_row).zip(pix_row) {
                if up[3] != alpha {
                    return true;
                }
                if alpha != 0 && *up != pack_rgb_alpha(rgb, alpha) {
                    return true;
                }
            }
        } else {
            for (up, &rgb) in up_px.iter().zip(pix_row) {
                if *up != pack_rgb_alpha(rgb, 255) {
                    return true;
                }
            }
        }
    }
    false
}

pub(super) fn fill_draw_area_rgba(
    draw_area: &PixMap,
    coverage: &[u8],
    mask: ChromeUploadMask,
    bytes_per_row: u32,
    bytes: &mut Vec<u8>,
) {
    let need = (bytes_per_row * FRAME_H) as usize;
    if bytes.len() < need {
        bytes.resize(need, 0);
    }
    let frame_w = FRAME_W as usize;
    let scene_w = SCENE_W as usize;
    let stride = bytes_per_row as usize;
    let mm_x0 = MINIMAP_X as usize;
    let mm_x1 = (MINIMAP_X + MINIMAP_W) as usize;
    let mm_y0 = MINIMAP_Y as usize;
    let mm_y1 = (MINIMAP_Y + MINIMAP_H) as usize;
    for y in 0..FRAME_H as usize {
        let pix_row = &draw_area.pixels[y * frame_w..(y + 1) * frame_w];
        let (out_px, _) = bytes[y * stride..y * stride + frame_w * 4].as_chunks_mut::<4>();
        for (dst, &rgb) in out_px.iter_mut().zip(pix_row) {
            *dst = pack_rgb_alpha(rgb, 255);
        }
        if mask.scene_ready && (4..338).contains(&y) {
            let cov_row = &coverage[(y - 4) * scene_w..(y - 3) * scene_w];
            for (dst, &alpha) in out_px[4..516].iter_mut().zip(cov_row) {
                dst[3] = alpha;
            }
        }
        if mask.punch_minimap && (mm_y0..mm_y1).contains(&y) {
            for dst in &mut out_px[mm_x0..mm_x1] {
                dst[3] = 0;
            }
        }
    }
}

pub(super) fn fill_minimap_rgba(map: &PixMap, bytes_per_row: u32, bytes: &mut Vec<u8>) {
    let need = (bytes_per_row * MINIMAP_H) as usize;
    if bytes.len() < need {
        bytes.resize(need, 0);
    }
    let w = map.width.max(0) as u32;
    let h = map.height.max(0) as u32;
    for y in 0..MINIMAP_H {
        for x in 0..MINIMAP_W {
            let o = (y * bytes_per_row + x * 4) as usize;
            let rgb = if x < w && y < h {
                map.pixels[(y * w + x) as usize]
            } else {
                0
            };
            bytes[o] = ((rgb >> 16) & 0xff) as u8;
            bytes[o + 1] = ((rgb >> 8) & 0xff) as u8;
            bytes[o + 2] = (rgb & 0xff) as u8;
            bytes[o + 3] = 255;
        }
    }
}

fn chat_scroll_dirty(core: &Client) -> bool {
    if core.chat_modal_id != -1 {
        return false;
    }
    let max_offset = core.chat_scroll_height - 77;
    let offset = (core.chat_scroll_height - core.chat_interface.scroll_pos - 77)
        .max(0)
        .min(max_offset);
    core.chat_scroll_pos != offset
}

pub(super) fn game_chrome_atlas_dirty(core: &Client) -> bool {
    let journal_visible = !core.journal_paint_hidden();
    let menu_dirty = core.is_menu_open && (core.menu_area == 1 || core.menu_area == 2);
    let modal_dirty = (journal_visible && core.side_modal_id != -1) || core.chat_modal_id != -1;
    let drag_dirty = (journal_visible && (core.selected_area == 2 || core.obj_drag_area == 2))
        || core.selected_area == 3
        || core.obj_drag_area == 3;
    let flash_dirty = journal_visible && core.tut_flash_icon != -1;
    let flags_dirty = (journal_visible && core.redraw_side)
        || core.redraw_chat
        || (journal_visible && core.redraw_icons)
        || core.redraw_chat_mode;
    menu_dirty || modal_dirty || drag_dirty || flash_dirty || flags_dirty || chat_scroll_dirty(core)
}
