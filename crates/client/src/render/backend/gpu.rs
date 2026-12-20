//! The wgpu backend (task 7): the 3D scene is rasterized on the GPU into
//! a texture and the 2D chrome composites over it as one CPU texture
//! upload — the RuneLite pattern (the game's CPU immediate-mode draws the
//! UI into a canvas, and the GPU plugin uploads that canvas and draws it
//! over the scene). The whole frame is composited on the GPU and handed to
//! the host as a full-frame texture, with no scene readback. The scene
//! mesh (`RenderWorld::capture_scene`) is the CPU painter's own pass —
//! `render_all`'s tile order, occluders and `render2` face order — with
//! each triangle captured in camera space (the exact CPU fixed-point
//! math) instead of rasterized. The vertex shader does the perspective
//! divide and the triangles are drawn in capture order with no depth
//! test, so later faces overwrite earlier ones exactly like the CPU
//! raster. The `CpuBackend` stays the pixel-faithful oracle/fallback.
//!
//! One device/queue per process: the first `GpuBackend::try_new`
//! initialises a shared `GpuContext` (`CONTEXT`, a `OnceLock`) and every
//! backend clones it — or the host injects its own device/queue first via
//! [`inject_device`] (the shared-device seam), which wins the slot. A
//! failed self-init is cached and logged once; the renderer falls back to
//! `CpuBackend` — a missing GPU never takes the bot down. The
//! `R274_TEST_FORCE_NO_GPU` env var forces an init failure for the
//! selection test.
//!
//! Known divergences from the CPU path: triangles are rasterized with the
//! GPU's rules and shaded per pixel (textured faces sample the model
//! texture array, see `gpu_atlas.rs`). Nav paint is projected into direct
//! GPU primitives over the scene. Other 2D viewport overlays and chrome
//! remain CPU-drawn; `finish` uploads their RGBA8 atlas lazily and uses the
//! coverage byte to expose the 3D/nav scene beneath it.

mod ctx;
mod finish;
mod overlay;
mod scene;
mod shaders;
#[cfg(feature = "render-test-hooks")]
pub mod test_hooks;
mod workspace;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use ctx::{
    context, make_frame_target, make_nearest_sampler, make_quad_layer, make_scene_target,
    GpuContext, QuadLayerSpec, GPU_BACKEND_TRIED, SHADER_MODULES_CREATED,
};
use overlay::{game_chrome_atlas_dirty, NavOverlayTarget, NavProjectionKey};
use workspace::{NavStorageClaim, GPU_HEADS, GPU_SCENE_LOCK, SCENE_VERTEX_BYTES};

use crate::client::client::Client;
use crate::graphics::Pix3DDraw;
use crate::render::backend::present::{PresentGate, PresentToken};
use crate::render::backend::{
    BackendKind, CpuBackend, FrameKind, FrameOutput, RenderBackend, RenderFault, SceneProgress,
    TextureHandle,
};
use crate::render::budget::RenderBytes;
use crate::render::nav_debug::NavMesh;
use crate::render::world::SceneMesh;
use crate::render::Renderer;

#[cfg(test)]
use crate::graphics::{Pix2D, PixMap};
#[cfg(all(test, feature = "render-test-hooks"))]
use crate::render::backend::present::PresentSubmit;
#[cfg(test)]
use ctx::check_vertex_storage;
#[cfg(all(test, feature = "render-test-hooks"))]
use ctx::TEST_ADAPTER_INFO;
#[cfg(test)]
use overlay::{discard_failed_nav_mesh, fill_draw_area_rgba, ChromeUploadMask, SceneCompose};
#[cfg(test)]
use workspace::{scene_workspace, SceneVertices};

pub use ctx::inject_device;
pub(crate) use ctx::logical_texture_bytes;
pub(crate) use overlay::freeze_last_scene;
pub use workspace::{
    current_scene_submit_result, process_capture_storage_bytes, set_scene_admission_hook,
    set_scene_workspace_hook, SceneAdmission, SceneSubmit,
};

const SCENE_W: u32 = 512;
const SCENE_H: u32 = 334;
const FRAME_W: u32 = crate::client::client::APPLET_W as u32;
const FRAME_H: u32 = crate::client::client::APPLET_H as u32;
const MINIMAP_X: u32 = 550;
const MINIMAP_Y: u32 = 4;
const MINIMAP_W: u32 = 172;
const MINIMAP_H: u32 = 156;

const CHROME_LAYER_SPEC: QuadLayerSpec = QuadLayerSpec {
    tex_label: "r274 chrome upload",
    group_label: "r274 chrome upload group",
    buf_label: "r274 chrome quad",
    x: 0,
    y: 0,
    width: FRAME_W,
    height: FRAME_H,
};

const MINIMAP_LAYER_SPEC: QuadLayerSpec = QuadLayerSpec {
    tex_label: "r274 minimap upload",
    group_label: "r274 minimap upload group",
    buf_label: "r274 minimap quad",
    x: MINIMAP_X,
    y: MINIMAP_Y,
    width: MINIMAP_W,
    height: MINIMAP_H,
};

/// The wgpu scene backend (see the module docs). `begin`/`scene`/`chrome`
/// delegate to the inner `CpuBackend` for UI fidelity; the 3D world and nav
/// overlay are GPU primitives, while the remaining CPU chrome is uploaded
/// lazily and composited with the live minimap into the stable frame target.
pub struct GpuBackend {
    _gpu_storage: crate::profiling::Allocation,
    context: Arc<GpuContext>,
    scene_texture: wgpu::Texture,
    scene_view: wgpu::TextureView,
    frame_textures: [wgpu::Texture; 2],
    frame_views: [wgpu::TextureView; 2],
    present_texture: wgpu::Texture,
    present_view: wgpu::TextureView,
    present_slot: usize,
    present_gate: Arc<PresentGate>,
    last_present_token: Option<PresentToken>,
    last_present_valid: bool,
    model_bind_group: wgpu::BindGroup,
    scene_mesh: SceneMesh,
    last_rebuild_camera: Option<[i32; 5]>,
    nav_mesh: NavMesh,
    nav_target: Option<NavOverlayTarget>,
    nav_claim: Option<NavStorageClaim>,
    nav_projection_key: Option<NavProjectionKey>,
    cpu: CpuBackend,
    chrome_texture: wgpu::Texture,
    chrome_bind_group: wgpu::BindGroup,
    chrome_vertex_buf: wgpu::Buffer,
    chrome_rgba: Vec<u8>,
    chrome_upload_pending: bool,
    chrome_uploaded: bool,
    chrome_upload_count: u64,
    minimap_texture: wgpu::Texture,
    minimap_bind_group: wgpu::BindGroup,
    minimap_vertex_buf: wgpu::Buffer,
    minimap_rgba: Vec<u8>,
    minimap_live: bool,
    minimap_held: bool,
    minimap_upload_count: u64,
    overlay_coverage: Vec<u8>,
    scene_ready: bool,
    scene_progress: SceneProgress,
    last_kind: FrameKind,
    last_render_fault: Option<RenderFault>,
}

fn gpu_storage_allocation(
    textures: [&wgpu::Texture; 6],
    buffers: u64,
) -> crate::profiling::Allocation {
    let texture_bytes = textures
        .into_iter()
        .map(crate::profiling::texture_bytes)
        .sum();
    crate::profiling::Allocation::new(buffers, texture_bytes)
}

impl GpuBackend {
    const MAX_VERTEX_RETAINED_BYTES: usize = 128 * 1024 * 1024;

    /// Initialise the process-wide device/queue + shared pipelines (once)
    /// and build the per-backend view textures. Returns
    /// `Err` on any init failure (or a cached one); the renderer logs and
    /// falls back to `CpuBackend`.
    pub fn try_new() -> Result<GpuBackend, String> {
        if std::env::var("SKIP_GPU").ok().as_deref() == Some("1") {
            return Err("SKIP_GPU=1".into());
        }
        GPU_BACKEND_TRIED.fetch_add(1, Ordering::Relaxed);
        let context = context().ok_or_else(|| "no GPU context".to_string())?;
        if !context.budget_matches_current() {
            return Err("GPU context is not charged to the active render budget".to_string());
        }

        let (scene_texture, scene_view) = make_scene_target(&context.device);
        let (frame_texture_a, frame_view_a) = make_frame_target(&context.device, "r274 frame a");
        let (frame_texture_b, frame_view_b) = make_frame_target(&context.device, "r274 frame b");
        let (present_texture, present_view) =
            make_frame_target(&context.device, "r274 present stable");
        let sampler = make_nearest_sampler(&context.device, "r274 chrome sampler");
        let chrome = make_quad_layer(&context, CHROME_LAYER_SPEC, &sampler);
        let minimap = make_quad_layer(&context, MINIMAP_LAYER_SPEC, &sampler);

        let gpu_storage = gpu_storage_allocation(
            [
                &scene_texture,
                &frame_texture_a,
                &frame_texture_b,
                &present_texture,
                &chrome.texture,
                &minimap.texture,
            ],
            chrome.vertex_buf.size() + minimap.vertex_buf.size(),
        );
        let model_bind_group = context.model_bind_group.clone();
        let backend = GpuBackend {
            _gpu_storage: gpu_storage,
            context,
            scene_texture,
            scene_view,
            frame_textures: [frame_texture_a, frame_texture_b],
            frame_views: [frame_view_a, frame_view_b],
            present_texture,
            present_view,
            present_slot: 0,
            present_gate: PresentGate::new(),
            last_present_token: None,
            last_present_valid: false,
            last_render_fault: None,
            model_bind_group,
            scene_mesh: SceneMesh::default(),
            last_rebuild_camera: None,
            nav_mesh: NavMesh::default(),
            nav_target: None,
            nav_claim: None,
            nav_projection_key: None,
            cpu: CpuBackend::embedded(),
            chrome_texture: chrome.texture,
            chrome_bind_group: chrome.bind_group,
            chrome_vertex_buf: chrome.vertex_buf,
            chrome_rgba: chrome.rgba,
            chrome_upload_pending: true,
            chrome_uploaded: false,
            chrome_upload_count: 0,
            minimap_texture: minimap.texture,
            minimap_bind_group: minimap.bind_group,
            minimap_vertex_buf: minimap.vertex_buf,
            minimap_rgba: minimap.rgba,
            minimap_live: false,
            minimap_held: false,
            minimap_upload_count: 0,
            overlay_coverage: vec![0; (SCENE_W * SCENE_H) as usize],
            scene_ready: false,
            scene_progress: SceneProgress::NoScene,
            last_kind: FrameKind::Title,
        };
        GPU_HEADS.fetch_add(1, Ordering::AcqRel);
        Ok(backend)
    }

    /// wgpu device initialisations attempted in this process (the task-8
    /// headless counter; a cached failure still counts one attempt).
    pub fn tried() -> usize {
        GPU_BACKEND_TRIED.load(Ordering::Relaxed)
    }

    /// How many times the shared context built its shader modules /
    /// pipelines (task 6): two `try_new` must count one — the second
    /// backend reuses the process-wide `GpuContext`.
    pub fn shader_modules_created() -> usize {
        SHADER_MODULES_CREATED.load(Ordering::Relaxed)
    }

    /// Test hook: the device the process-wide context renders on (the
    /// host's device after injection, or the self-init fallback). Lets the
    /// shared-device test assert which device won the context.
    #[doc(hidden)]
    pub fn device(&self) -> &wgpu::Device {
        &self.context.device
    }

    #[doc(hidden)]
    pub fn embedded_cpu_retained_storage_allocations(&self) -> u64 {
        self.cpu.retained_storage_allocations()
    }

    #[doc(hidden)]
    pub fn embedded_cpu_retained_storage_bytes(&self) -> usize {
        self.cpu.retained_storage_bytes()
    }

    /// How many chrome-atlas `write_texture`s this backend has run.
    #[doc(hidden)]
    pub fn chrome_upload_count(&self) -> u64 {
        self.chrome_upload_count
    }

    /// How many minimap-layer `write_texture`s this backend has run.
    #[doc(hidden)]
    pub fn minimap_upload_count(&self) -> u64 {
        self.minimap_upload_count
    }

    /// Minimap layer size (always 172×156).
    #[doc(hidden)]
    pub fn minimap_texture_size(&self) -> (u32, u32) {
        (self.minimap_texture.width(), self.minimap_texture.height())
    }

    /// Test hook: force the next `finish` to treat the minimap layer as live
    /// (upload + hold for composite) without running a full chrome stage.
    #[doc(hidden)]
    pub fn set_minimap_live_for_test(&mut self, live: bool) {
        self.minimap_live = live;
    }

    /// Test hook: mark the chrome atlas dirty so the next `finish` uploads.
    #[doc(hidden)]
    pub fn mark_chrome_dirty_for_test(&mut self) {
        self.chrome_upload_pending = true;
    }

    /// Test hook: upload the model textures from `pix`, render `mesh` into
    /// the scene texture and read the scene back (the model-texture
    /// sampling test asserts the rendered texels are non-white). The
    /// production frame never reads back — `finish` hands the texture.
    #[doc(hidden)]
    pub fn render_scene_for_test(&mut self, mesh: &SceneMesh, pix: &Pix3DDraw) -> Vec<i32> {
        let sampled_texture_ids = mesh.sampled_texture_ids();
        let mut workspace = GPU_SCENE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut assets = self
                .context
                .assets
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            assets
                .ensure_model_textures(pix)
                .expect("test model textures fit their configured fixture");
            assets
                .stage_animated_model_textures(pix, &sampled_texture_ids)
                .expect("test animated textures fit their configured fixture");
        }
        self.render_scene(mesh, &mut workspace)
            .expect("GPU render test mesh fits the device vertex-storage limit");
        let handle = TextureHandle::untracked(
            self.context.device.clone(),
            self.context.queue.clone(),
            self.scene_view.clone(),
            SCENE_W,
            SCENE_H,
        );
        handle.read_back()
    }
}

impl RenderBackend for GpuBackend {
    fn begin(&mut self, core: &mut Client, r: &mut Renderer, kind: FrameKind) {
        self.scene_progress = SceneProgress::NoScene;
        self.last_render_fault = None;
        self.last_kind = kind;
        if core.nav_debug_paint().is_none() {
            self.release_nav_overlay();
        }
        if kind == FrameKind::Title || core.fullscreen_interface_id_0 != -1 {
            self.scene_ready = false;
        }
        self.cpu.begin(core, r, kind);
        self.last_render_fault = self.cpu.render_fault();
    }

    fn scene(&mut self, core: &mut Client, r: &mut Renderer, kind: FrameKind) {
        self.run_scene_stage(core, r, kind);
    }

    fn composite_scene(&mut self, core: &mut Client, r: &mut Renderer, kind: FrameKind) {
        if core.fullscreen_interface_id_0 != -1 {
            return;
        }
        if freeze_last_scene(kind, core.scene_state) {
            if let Some(game) = &r.area_game {
                game.blit_into(&mut r.draw_area, 4, 4);
            }
            return;
        }
        self.cpu.composite_scene(core, r, kind);
    }

    fn chrome(&mut self, core: &mut Client, r: &mut Renderer, kind: FrameKind) {
        if kind == FrameKind::Game && core.fullscreen_interface_id_0 != -1 {
            self.minimap_live = false;
            self.minimap_held = false;
            self.chrome_upload_pending = true;
            self.cpu.chrome(core, r, kind);
            return;
        }
        let atlas_dirty =
            kind == FrameKind::Title || (kind == FrameKind::Game && game_chrome_atlas_dirty(core));
        self.minimap_live = kind == FrameKind::Game && core.scene_state == 2;
        self.chrome_upload_pending = atlas_dirty || !self.chrome_uploaded;
        self.cpu.chrome(core, r, kind);
        if self.last_render_fault.is_none() {
            self.last_render_fault = self.cpu.render_fault();
        }
    }

    fn finish(&mut self, r: &mut Renderer) -> FrameOutput {
        self.run_finish_stage(r)
    }

    fn release_nav_debug_overlay(&mut self) {
        self.release_nav_overlay();
    }

    fn scene_progress(&self) -> SceneProgress {
        self.scene_progress
    }

    fn has_valid_scene(&self) -> bool {
        self.scene_ready
    }

    fn retained_storage_allocations(&self) -> u64 {
        0
    }

    fn retained_storage_bytes(&self) -> usize {
        0
    }

    fn render_bytes(&self) -> RenderBytes {
        self.collect_render_bytes()
    }

    fn kind(&self) -> BackendKind {
        BackendKind::Gpu
    }
}

impl Drop for GpuBackend {
    fn drop(&mut self) {
        self.present_gate.retire();
        if GPU_HEADS.fetch_sub(1, Ordering::AcqRel) == 1 {
            let mut workspace = GPU_SCENE_LOCK
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if GPU_HEADS.load(Ordering::Acquire) == 0 {
                *workspace = None;
                SCENE_VERTEX_BYTES.store(0, Ordering::Release);
            }
        }
    }
}

#[cfg(test)]
fn draw_area_rgba(
    draw_area: &PixMap,
    coverage: &[u8],
    scene_ready: bool,
    punch_minimap: bool,
    bytes_per_row: u32,
) -> Vec<u8> {
    let mut bytes = vec![0u8; (bytes_per_row * FRAME_H) as usize];
    fill_draw_area_rgba(
        draw_area,
        coverage,
        ChromeUploadMask {
            scene_ready,
            punch_minimap,
        },
        bytes_per_row,
        &mut bytes,
    );
    bytes
}

#[cfg(test)]
#[path = "gpu_overlay_tests.rs"]
mod overlay_tests;

#[cfg(test)]
#[cfg(feature = "render-test-hooks")]
#[path = "gpu_retained_tests.rs"]
mod retained_tests;

#[cfg(test)]
#[cfg(feature = "render-test-hooks")]
#[path = "gpu_compact_vertex_tests.rs"]
mod compact_vertex_tests;

#[cfg(test)]
mod tests {
    use super::overlay::should_cls_scene_overlays;
    use super::{draw_area_rgba, freeze_last_scene, FRAME_H, FRAME_W, SCENE_H, SCENE_W};
    use crate::graphics::PixMap;
    use crate::render::backend::{FrameKind, RenderBackend};
    use crate::render::Renderer;

    #[test]
    #[ignore = "requires a real GPU; verifies final-head scene storage and budget release"]
    fn last_gpu_head_releases_scene_storage_and_budget() {
        const CHILD: &str = "T44_LAST_GPU_HEAD_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "render::backend::gpu::tests::last_gpu_head_releases_scene_storage_and_budget",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        use crate::render::budget::{RenderBudget, RenderBudgetLimits, RenderResource};
        use std::sync::atomic::Ordering;

        crate::profiling::enable();
        assert_eq!(super::GPU_HEADS.load(Ordering::Acquire), 0);
        let first = super::GpuBackend::try_new().expect("GPU required for first head");
        let second = super::GpuBackend::try_new().expect("GPU required for second head");
        assert!(std::sync::Arc::ptr_eq(&first.context, &second.context));
        let buffers_before_workspace = crate::profiling::gpu_bytes().buffers;
        let budget = RenderBudget::new(RenderBudgetLimits {
            vertex: 3 << 20,
            ..RenderBudgetLimits::uniform(0)
        });
        let vertex_budget = budget.for_resource(RenderResource::Vertex).unwrap();
        {
            let _scope = budget.scope();
            let mut workspace = super::GPU_SCENE_LOCK.lock().unwrap();
            assert!(workspace.is_none());
            let mut vertices = super::SceneVertices::new(&first.context).unwrap();
            assert_eq!(vertices.brightness_buf.size(), 16);
            assert_eq!(
                crate::profiling::gpu_bytes().buffers - buffers_before_workspace,
                (1 << 20) + 16,
                "two GPU heads allocate one vertex floor and one brightness uniform"
            );
            vertices
                .ensure_vertex_buffer(&first.context, (1 << 20) + 1)
                .unwrap();
            *workspace = Some(vertices);
        }
        assert_eq!(first.render_bytes().gpu_vertex_live(), 2 << 20);
        assert_eq!(vertex_budget.live(), 2 << 20);
        assert_eq!(
            crate::profiling::gpu_bytes().buffers - buffers_before_workspace,
            (2 << 20) + 16,
            "vertex replacement keeps the uniform once, not once per GPU head"
        );
        drop(first);
        assert_eq!(super::GPU_HEADS.load(Ordering::Acquire), 1);
        assert_eq!(second.render_bytes().gpu_vertex_live(), 2 << 20);
        assert_eq!(vertex_budget.live(), 2 << 20);
        assert!(super::GPU_SCENE_LOCK.lock().unwrap().is_some());
        drop(second);
        assert_eq!(super::GPU_HEADS.load(Ordering::Acquire), 0);
        assert!(super::GPU_SCENE_LOCK.lock().unwrap().is_none());
        assert_eq!(super::SCENE_VERTEX_BYTES.load(Ordering::Acquire), 0);
        assert_eq!(vertex_budget.live(), 0);

        let next = super::GpuBackend::try_new().expect("GPU required after final-head release");
        assert_eq!(next.render_bytes().gpu_vertex_live(), 0);
        {
            let _scope = budget.scope();
            let mut workspace = super::GPU_SCENE_LOCK.lock().unwrap();
            let vertices = super::SceneVertices::new(&next.context).unwrap();
            assert_eq!(vertices.vertex_buf_capacity, 1 << 20);
            *workspace = Some(vertices);
        }
        assert_eq!(vertex_budget.live(), 1 << 20);
        drop(next);
        assert_eq!(vertex_budget.live(), 0);
        assert!(super::GPU_SCENE_LOCK.lock().unwrap().is_none());
        println!("T44_LAST_GPU_HEAD first_drop_keeps_shared=true last_drop_releases_storage=true vertex_budget_after_last_drop=0 reattach_starts_at_floor=true");
    }

    #[test]
    fn failed_nav_projection_discards_partial_mesh_and_retries_projection() {
        let mut mesh = crate::render::nav_debug::NavMesh::default();
        mesh.vertices.push(crate::render::nav_debug::NavVertex {
            x: 1.0,
            y: 2.0,
            rgba: [3, 4, 5, 6],
        });
        let key = super::NavProjectionKey {
            cam_x: 0,
            cam_y: 0,
            cam_z: 0,
            cam_pitch: 0,
            cam_yaw: 0,
            base_x: 0,
            base_z: 0,
            level: 0,
            loc_generation: 0,
            paint_generation: 0,
        };
        let mut projection_key = Some(key);
        let error = crate::render::budget::RenderLimit::new(
            crate::render::budget::RenderResource::NavVertices,
            64,
            32,
        );

        let fault = super::discard_failed_nav_mesh(&mut mesh, &mut projection_key, error);

        assert_eq!(fault, crate::render::backend::RenderFault::Budget(error));
        assert!(mesh.vertices.is_empty());
        assert_eq!(mesh.vertices.capacity(), 0);
        assert_eq!(projection_key, None);
    }

    #[test]
    fn gpu_vertex_storage_requirement_rejects_unsupported_adapters() {
        use wgpu::DownlevelFlags;

        assert!(super::check_vertex_storage(DownlevelFlags::VERTEX_STORAGE, 1).is_ok());
        assert!(super::check_vertex_storage(
            DownlevelFlags::all() - DownlevelFlags::VERTEX_STORAGE,
            8,
        )
        .is_err());
        assert!(super::check_vertex_storage(DownlevelFlags::VERTEX_STORAGE, 0).is_err());
    }

    #[test]
    fn viewport_overlay_moves_and_clears_without_chrome_redraw() {
        use crate::render::backend::{FrameOutput, RenderBackend};
        let Ok(mut backend) = super::GpuBackend::try_new() else {
            eprintln!("no adapter on this machine; the overlay regression skips");
            return;
        };
        let mut r = crate::render::Renderer::new(false);
        backend.last_kind = FrameKind::Game;
        backend.scene_ready = true;
        r.area_map = Some(PixMap::new(172, 156));
        r.area_map.as_mut().unwrap().pixels.fill(0x0000ff);
        backend.minimap_live = true;
        let first = (4 * FRAME_W + 4) as usize;
        r.draw_area.pixels[first] = 0xff0000;
        backend.overlay_coverage[0] = 255;
        let FrameOutput::Texture(frame) = backend.finish(&mut r) else {
            panic!("GPU frame");
        };
        assert_eq!(frame.read_back()[first], 0xff0000);
        let uploads = backend.chrome_upload_count();
        let minimap_pixel = (4 * FRAME_W + 550) as usize;
        assert_eq!(frame.read_back()[minimap_pixel], 0x0000ff);
        backend.minimap_live = false;
        r.draw_area.pixels[first] = 0;
        r.draw_area.pixels[first + 1] = 0x00ff00;
        backend.overlay_coverage[0] = 0;
        backend.overlay_coverage[1] = 255;
        let FrameOutput::Texture(frame) = backend.finish(&mut r) else {
            panic!("GPU frame");
        };
        let pixels = frame.read_back();
        assert_eq!(
            pixels[minimap_pixel], 0x0000ff,
            "freeze overlay upload must retain minimap"
        );
        assert_eq!(pixels[first], 0, "old overlay must disappear");
        assert_eq!(pixels[first + 1], 0x00ff00, "new overlay must appear");
        assert_eq!(backend.chrome_upload_count(), uploads + 1);
        backend.overlay_coverage[1] = 0;
        let FrameOutput::Texture(frame) = backend.finish(&mut r) else {
            panic!("GPU frame");
        };
        assert_eq!(frame.read_back()[first + 1], 0);
        let uploads = backend.chrome_upload_count();
        r.draw_area.pixels[first + 1] = 0xff00ff;
        backend.finish(&mut r);
        assert_eq!(
            backend.chrome_upload_count(),
            uploads,
            "unchanged visible overlay stays lazy"
        );
    }

    #[test]
    fn sealed_scene_window_uploads_modal_rgb_without_chrome_redraw() {
        use crate::render::backend::{FrameOutput, RenderBackend};
        let Ok(mut backend) = super::GpuBackend::try_new() else {
            eprintln!("no adapter on this machine; the sealed-modal regression skips");
            return;
        };
        let mut r = crate::render::Renderer::new(false);
        backend.last_kind = FrameKind::Game;
        backend.scene_ready = false;
        backend.chrome_upload_pending = true;
        let first = (4 * FRAME_W + 4) as usize;
        r.draw_area.pixels[first] = 0;
        let FrameOutput::Texture(frame) = backend.finish(&mut r) else {
            panic!("GPU frame");
        };
        assert_eq!(
            frame.read_back()[first],
            0,
            "sealed empty window starts black"
        );
        let uploads = backend.chrome_upload_count();
        r.draw_area.pixels[first] = 0x0033_6699;
        backend.overlay_coverage[0] = 255;
        let FrameOutput::Texture(frame) = backend.finish(&mut r) else {
            panic!("GPU frame");
        };
        assert_eq!(
            frame.read_back()[first] & 0x00ff_ffff,
            0x0033_6699,
            "sealed chrome must re-upload modal RGB without atlas dirty flags"
        );
        assert_eq!(backend.chrome_upload_count(), uploads + 1);
        let uploads = backend.chrome_upload_count();
        backend.finish(&mut r);
        assert_eq!(
            backend.chrome_upload_count(),
            uploads,
            "unchanged sealed modal stays lazy"
        );
    }

    #[test]
    fn freeze_last_scene_only_while_the_game_is_loading() {
        assert!(
            freeze_last_scene(FrameKind::Game, 1),
            "scene_state==1 keeps the last 3D texture (Java no-cls)"
        );
        assert!(
            !freeze_last_scene(FrameKind::Game, 2),
            "a built scene is redrawn, not frozen"
        );
        assert!(
            !freeze_last_scene(FrameKind::Game, 0),
            "no scene: punch the 3D hole"
        );
        assert!(
            !freeze_last_scene(FrameKind::Title, 1),
            "title must not keep an ingame scene"
        );
    }

    #[test]
    fn freeze_does_not_cls_the_frozen_viewport() {
        assert!(
            !should_cls_scene_overlays(FrameKind::Game, 1),
            "Java freeze binds areaGame without cls"
        );
        assert!(
            should_cls_scene_overlays(FrameKind::Game, 2),
            "a live scene still cls overlays so they do not accumulate"
        );
    }

    #[test]
    fn gpu_finish_composes_changed_overlay_and_skips_unchanged_upload() {
        let Ok(mut backend) = super::GpuBackend::try_new() else {
            return;
        };
        let mut renderer = Renderer::new(false);
        renderer.area_game = Some(PixMap::new(SCENE_W as i32, SCENE_H as i32));
        let (mut core, _environment) = crate::client::test_support::isolated_client(
            crate::client::config::ClientConfig {
                host: String::new(),
                port: 0,
                cache_dir: String::new(),
                members: true,
                lowmem: false,
            },
            crate::io::ClientRevision::R274,
        );
        core.scene_state = 2;
        let overlay_index = (4 * FRAME_W + 4) as usize;
        renderer.area_game.as_mut().unwrap().pixels[0] = 0x00112233;
        renderer.draw_area.pixels[overlay_index] = 0x00112233;
        backend.overlay_coverage[0] = 255;

        backend.composite_scene(&mut core, &mut renderer, FrameKind::Game);
        let first = backend.finish(&mut renderer);
        let first_pixels = match first {
            super::FrameOutput::Texture(handle) => handle.read_back(),
            _ => unreachable!("GPU finish returns a texture"),
        };
        let first_uploads = backend.chrome_upload_count();
        assert_eq!(first_pixels[overlay_index], 0x00112233);

        backend.composite_scene(&mut core, &mut renderer, FrameKind::Game);
        let unchanged = backend.finish(&mut renderer);
        let unchanged_pixels = match unchanged {
            super::FrameOutput::Texture(handle) => handle.read_back(),
            _ => unreachable!("GPU finish returns a texture"),
        };
        assert_eq!(backend.chrome_upload_count(), first_uploads);
        assert_eq!(unchanged_pixels[overlay_index], 0x00112233);

        renderer.area_game.as_mut().unwrap().pixels[0] = 0;
        renderer.draw_area.pixels[overlay_index] = 0;
        backend.overlay_coverage[0] = 0;
        backend.composite_scene(&mut core, &mut renderer, FrameKind::Game);
        let blink_off = backend.finish(&mut renderer);
        let blink_off_pixels = match blink_off {
            super::FrameOutput::Texture(handle) => handle.read_back(),
            _ => unreachable!("GPU finish returns a texture"),
        };
        assert!(backend.chrome_upload_count() > first_uploads);
        assert_eq!(blink_off_pixels[overlay_index], 0);
    }

    #[test]
    fn draw_area_rgba_uses_coverage_as_scene_window_alpha() {
        let mut draw = PixMap::new(FRAME_W as i32, FRAME_H as i32);
        draw.pixels[(4 * FRAME_W + 4) as usize] = 0x00ff0000;
        draw.pixels[(4 * FRAME_W + 5) as usize] = 0x000000ff;
        let mut coverage = vec![0u8; (SCENE_W * SCENE_H) as usize];
        coverage[0] = 255;
        coverage[1] = 82;
        let bytes_per_row = (FRAME_W * 4).div_ceil(256) * 256;
        let bytes = draw_area_rgba(&draw, &coverage, true, false, bytes_per_row);
        let px = |x: u32, y: u32| {
            let o = (y * bytes_per_row + x * 4) as usize;
            (bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3])
        };
        assert_eq!(px(4, 4), (255, 0, 0, 255), "opaque overlay keeps A=255");
        assert_eq!(
            px(5, 4),
            (0, 0, 255, 82),
            "nav fill coverage is the overlay alpha"
        );
        assert_eq!(px(6, 4).3, 0, "uncovered scene pixel is the 3D hole");
        assert_eq!(px(0, 0).3, 255, "chrome outside the scene window is opaque");
    }

    #[test]
    fn draw_area_rgba_title_is_fully_opaque() {
        let mut draw = PixMap::new(FRAME_W as i32, FRAME_H as i32);
        draw.pixels[(4 * FRAME_W + 4) as usize] = 0x00ff8800;
        let coverage = vec![0u8; (SCENE_W * SCENE_H) as usize];
        let bytes_per_row = (FRAME_W * 4).div_ceil(256) * 256;
        let bytes = draw_area_rgba(&draw, &coverage, false, false, bytes_per_row);
        let o = (4 * bytes_per_row + 4 * 4) as usize;
        assert_eq!(
            bytes[o + 3],
            255,
            "title (no scene) must not punch a hole through the left torch column"
        );
    }
}
