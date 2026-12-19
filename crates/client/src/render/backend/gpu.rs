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

use std::cell::Cell;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};

use super::retained_camera::OverlayCameraScope;
use crate::client::client::Client;
use crate::graphics::pix2d::coverage_guard;
use crate::graphics::{Pix2D, Pix3D, Pix3DDraw, PixMap};
use crate::render::backend::gpu_atlas::GpuAssets;
use crate::render::backend::present::PresentToken;
use crate::render::backend::present::{PresentGate, PresentSubmit};
use crate::render::backend::{
    BackendKind, CaptureGeometry, CpuBackend, FrameKind, FrameOutput, RenderBackend, RenderFault,
    SceneProgress, TextureHandle,
};
use crate::render::budget::{BudgetCharge, RenderBudget, RenderBytes, RenderLimit, RenderResource};
use crate::render::draw::get_av_h;
use crate::render::nav_debug::{NavMesh, NavVertex};
use crate::render::world::{GpuVertex, SceneMesh};
use crate::render::Renderer;

/// The wgpu scene texture size: `area_game` is 512×334, blitted at (4, 4).
const SCENE_W: u32 = 512;
const SCENE_H: u32 = 334;

/// The full-frame size: the 765×503 applet `draw_area`.
const FRAME_W: u32 = crate::client::client::APPLET_W as u32;
const FRAME_H: u32 = crate::client::client::APPLET_H as u32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SceneCompose {
    Rebuilt,
    Retained,
    Loading,
}

/// One 765×503 composite target (`finish` ping-pongs two of these).
fn make_frame_target(
    device: &wgpu::Device,
    label: &'static str,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: FRAME_W,
            height: FRAME_H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        // TEXTURE_BINDING: the shared-device seam — the host samples
        // the frame texture directly in its ImGui renderer.
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    (texture, view)
}

/// The shared wgpu device/queue home (one per process). `Result` so a
/// failed init is cached: the fallback log fires once and later renderers
/// do not retry (and cannot take the bot down).
static CONTEXT: OnceLock<Result<Arc<GpuContext>, String>> = OnceLock::new();
#[cfg(test)]
static TEST_ADAPTER_INFO: OnceLock<wgpu::AdapterInfo> = OnceLock::new();

/// Shared-device seam (campaign task 3): hand the host's wgpu device/queue
/// to the process-wide GPU context so the client renders on the host's
/// device and the host binds the frame texture directly (no read-back
/// round-trip). Call before any `GpuBackend` exists; the first context
/// wins — an injection arriving after a self-init (or vice versa) is a
/// no-op, so a slot renderer can never create its own device once the host
/// injected. The headless host never injects and falls back to `init_gpu`.
pub fn inject_device(device: wgpu::Device, queue: wgpu::Queue) {
    CONTEXT.get_or_init(|| GpuContext::new(device, queue).map_err(|error| error.to_string()));
}

/// Whether the init failure has been logged (once per process).
static FAILURE_LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// How many times `GpuBackend::try_new` asked for a wgpu device (task 8).
/// The headless proof (`tests/headless.rs`) asserts a pure `Client` run
/// keeps it at 0.
static GPU_BACKEND_TRIED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Serializes each slot's animated model-layer staging through its scene
/// submission. Backends share one process-wide `GpuAssets` array, so another
/// slot must not replace layers 17/24 between the current slot's staging
/// writes and `queue.submit`. Tests use the same production ordering scope.
///
/// Standalone renderers wait for this lock. An admitted host rebuild tries
/// it once and reports contention through [`SceneSubmit`].
static GPU_SCENE_LOCK: Mutex<Option<SceneVertices>> = Mutex::new(None);
static SCENE_VERTEX_BYTES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
// Registration covers each successfully constructed head, including heads
// that have not rendered a scene yet. The last drop clears the shared owner
// under the same mutex as submissions, so a concurrent attach can safely
// reuse the owner or initialize a new one on its first scene.
static GPU_HEADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

// Focus handoff is asynchronous across slot owners. This nonblocking claim
// prevents a second GPU nav allocation before the old owner releases its
// scratch and target. It never protects scene storage or waits for a peer.
static NAV_STORAGE_CLAIMED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

struct NavStorageClaim;

impl NavStorageClaim {
    fn try_claim() -> Option<Self> {
        NAV_STORAGE_CLAIMED
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .ok()
            .map(|_| Self)
    }
}

impl Drop for NavStorageClaim {
    fn drop(&mut self) {
        NAV_STORAGE_CLAIMED.store(false, std::sync::atomic::Ordering::Release);
    }
}

struct CaptureScratch {
    mesh: SceneMesh,
}

static HOST_CAPTURE: LazyLock<Mutex<CaptureScratch>> = LazyLock::new(|| {
    Mutex::new(CaptureScratch {
        mesh: SceneMesh::default(),
    })
});

/// Return the process-wide host capture mesh capacity, including while no
/// backend currently holds the host workspace.
pub fn process_capture_storage_bytes() -> usize {
    HOST_CAPTURE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .mesh
        .retained_bytes()
}
fn try_host_capture() -> Result<MutexGuard<'static, CaptureScratch>, RenderLimit> {
    let maximum = RenderBudget::current_resource(RenderResource::Capture)
        .map(|budget| budget.maximum())
        .unwrap_or(0);
    match HOST_CAPTURE.try_lock() {
        Ok(guard) => Ok(guard),
        Err(std::sync::TryLockError::Poisoned(error)) => Ok(error.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => Err(RenderLimit::new(
            RenderResource::Capture,
            maximum.saturating_add(1),
            maximum,
        )),
    }
}

/// How the embedding host admits one scene submission into the shared GPU
/// scene workspace; see [`set_scene_workspace_hook`].
static SCENE_WORKSPACE: OnceLock<fn(&mut dyn FnMut())> = OnceLock::new();

/// Run every GPU scene submission (the [`GPU_SCENE_LOCK`] section, from
/// animated model-layer staging through `queue.submit`) through `hook`,
/// which calls its argument once. A host uses it to hold its own render
/// reservation for exactly that section. Set once per process; later calls
/// do nothing. Without a hook the section runs directly.
pub fn set_scene_workspace_hook(hook: fn(&mut dyn FnMut())) {
    let _ = SCENE_WORKSPACE.set(hook);
}

/// The host's decision for this scene invocation. Unused admission hooks keep
/// the standalone client's blocking submit and callback fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneAdmission {
    Standalone,
    Rebuild,
    Retained,
}

/// The terminal outcome of one scene invocation, visible inside its workspace
/// callback after that callback invokes the submit closure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneSubmit {
    NotRun,
    Submitted,
    LockContended,
    ResourceLimited,
}

static SCENE_ADMISSION: OnceLock<fn() -> SceneAdmission> = OnceLock::new();

/// Install the host's admission callback once. Without it, scenes remain
/// standalone. Admission runs before any scene preparation.
pub fn set_scene_admission_hook(hook: fn() -> SceneAdmission) {
    let _ = SCENE_ADMISSION.set(hook);
}

thread_local! {
    static SCENE_RESULT: Cell<SceneSubmit> = const { Cell::new(SceneSubmit::NotRun) };
}

/// Read this invocation's result from its workspace callback. Outside that
/// callback, the prior enclosing invocation's result is restored.
pub fn current_scene_submit_result() -> SceneSubmit {
    SCENE_RESULT.get()
}

struct SceneResultScope {
    previous: SceneSubmit,
}

impl SceneResultScope {
    fn enter() -> Self {
        Self {
            previous: SCENE_RESULT.replace(SceneSubmit::NotRun),
        }
    }
}

impl Drop for SceneResultScope {
    fn drop(&mut self) {
        SCENE_RESULT.set(self.previous);
    }
}

/// The terminal callback runs once even on a resource failure. Only standalone
/// scenes retain the old fallback when a hook omits its submit closure.
fn scene_workspace(admission: SceneAdmission, submit: impl FnOnce() -> SceneSubmit) -> SceneSubmit {
    let _scope = SceneResultScope::enter();
    let mut submit = Some(submit);
    let mut run = || {
        if let Some(submit) = submit.take() {
            SCENE_RESULT.set(submit());
        }
    };
    if let Some(hook) = SCENE_WORKSPACE.get() {
        hook(&mut run);
    } else {
        run();
    }
    if admission == SceneAdmission::Standalone {
        run();
    }
    current_scene_submit_result()
}

/// Scoped controls for integration tests of the production scene boundary.
/// Product frontends never enable this feature.
#[cfg(feature = "render-test-hooks")]
pub mod test_hooks {
    use crate::render::backend::TextureHandle;
    use std::cell::Cell;
    use std::marker::PhantomData;
    use std::rc::Rc;
    use std::sync::MutexGuard;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SceneTestPoint {
        AfterAdmission,
        BeforeTerminal,
        VertexCoordinateOverflow,
        OverlayEntry,
    }

    thread_local! {
        static HOOK: Cell<Option<fn(SceneTestPoint)>> = const { Cell::new(None) };
        static RESOURCE_FAILURE: Cell<Option<SceneTestPoint>> = const { Cell::new(None) };
    }

    pub struct ScopedSceneTestHook {
        previous: Option<fn(SceneTestPoint)>,
        thread_bound: PhantomData<Rc<()>>,
    }

    pub fn install_for_thread(hook: fn(SceneTestPoint)) -> ScopedSceneTestHook {
        ScopedSceneTestHook {
            previous: HOOK.replace(Some(hook)),
            thread_bound: PhantomData,
        }
    }

    impl Drop for ScopedSceneTestHook {
        fn drop(&mut self) {
            HOOK.set(self.previous);
        }
    }

    pub struct ScopedResourceFailure {
        previous: Option<SceneTestPoint>,
        thread_bound: PhantomData<Rc<()>>,
    }

    pub fn resource_failure_at(point: SceneTestPoint) -> ScopedResourceFailure {
        assert!(point != SceneTestPoint::OverlayEntry);
        ScopedResourceFailure {
            previous: RESOURCE_FAILURE.replace(Some(point)),
            thread_bound: PhantomData,
        }
    }

    impl Drop for ScopedResourceFailure {
        fn drop(&mut self) {
            RESOURCE_FAILURE.set(self.previous);
        }
    }

    pub struct SceneLockHolder {
        _guard: MutexGuard<'static, Option<super::SceneVertices>>,
    }

    pub fn hold_scene_lock() -> SceneLockHolder {
        SceneLockHolder {
            _guard: super::GPU_SCENE_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        }
    }
    /// Run `f` while holding the process GPU context's actual shared-assets
    /// mutex. The test fixture cannot retain the guard or substitute a lock.
    pub fn with_shared_assets_locked<R>(f: impl FnOnce() -> R) -> Result<R, String> {
        let context =
            super::context().ok_or_else(|| "shared GPU context is unavailable".to_string())?;
        let _assets = context
            .assets
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        Ok(f())
    }
    /// Run `f` while holding the tracked frame's actual present-state mutex.
    /// This is a test-only contention seam; production submission stays try-lock.
    pub fn with_present_gate_locked<R>(handle: &TextureHandle, f: impl FnOnce() -> R) -> R {
        let gate = handle
            .gate
            .as_ref()
            .expect("present-gate fixture requires a tracked texture");
        let _state = gate.state.lock().unwrap_or_else(|error| error.into_inner());
        f()
    }

    pub(super) fn at(point: SceneTestPoint) -> bool {
        if let Some(hook) = HOOK.get() {
            hook(point);
        }
        RESOURCE_FAILURE.get() == Some(point)
    }
}

/// Own preparation rollback through terminal delivery and unwind. The scalar
/// snapshot keeps failed picks armed without copying either client pick array.
struct SceneRollback {
    camera: [i32; 5],
    ground: [i32; 2],
    click: bool,
}

struct PreparedScene<'a> {
    core: &'a mut Client,
    renderer: &'a mut Renderer,
    rollback: SceneRollback,
    submitted: bool,
}

impl<'a> PreparedScene<'a> {
    fn new(core: &'a mut Client, renderer: &'a mut Renderer) -> Self {
        let rollback = SceneRollback {
            camera: [
                core.cam_x,
                core.cam_y,
                core.cam_z,
                core.cam_pitch,
                core.cam_yaw,
            ],
            ground: [
                core.world
                    .as_deref()
                    .expect(crate::render::RENDER_WORLD)
                    .ground_x,
                core.world
                    .as_deref()
                    .expect(crate::render::RENDER_WORLD)
                    .ground_z,
            ],
            click: core
                .world
                .as_deref()
                .expect(crate::render::RENDER_WORLD)
                .click,
        };
        Self {
            core,
            renderer,
            rollback,
            submitted: false,
        }
    }

    fn mark_submitted(&mut self) {
        self.submitted = true;
    }
}

impl Drop for PreparedScene<'_> {
    fn drop(&mut self) {
        self.renderer.world.remove_sprites(
            self.core
                .world
                .as_deref_mut()
                .expect(crate::render::RENDER_WORLD),
        );
        if !self.submitted {
            let [x, y, z, pitch, yaw] = self.rollback.camera;
            self.core.cam_x = x;
            self.core.cam_y = y;
            self.core.cam_z = z;
            self.core.cam_pitch = pitch;
            self.core.cam_yaw = yaw;
            if let Some(world) = self.core.world.as_deref_mut() {
                [world.ground_x, world.ground_z] = self.rollback.ground;
                world.click = self.rollback.click;
            }
            // capture_scene normally returns this storage before the terminal
            // callback. Unwind must not leave capture bound for a later paint.
            self.renderer.pix3d.capture = None;
        }
    }
}

/// How many times the shared context built its shader modules / pipelines
/// (task 6): the `OnceLock` means the first `GpuContext::new` builds them
/// and a second `GpuBackend::try_new` reuses them, so two heads pay one
/// `create_shader_module` batch.
static SHADER_MODULES_CREATED: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// The process-wide wgpu state (one per process): the device/queue, shared
/// asset store, immutable model binding handles, and shader pipelines.
struct GpuContext {
    device: wgpu::Device,
    queue: wgpu::Queue,
    assets: Arc<Mutex<GpuAssets>>,
    render_budget: Option<RenderBudget>,
    model_bind_group: wgpu::BindGroup,
    scene_data_layout: wgpu::BindGroupLayout,
    pipeline_scene: wgpu::RenderPipeline,
    chrome_layout: wgpu::BindGroupLayout,
    chrome_pipeline: wgpu::RenderPipeline,
    nav_pipeline: wgpu::RenderPipeline,
}

impl GpuContext {
    /// Build fixed context resources once. The immutable model binding is
    /// cloned before the mutable atlas owner is placed behind its mutex.
    fn new(device: wgpu::Device, queue: wgpu::Queue) -> Result<Arc<GpuContext>, RenderLimit> {
        SHADER_MODULES_CREATED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let render_budget = RenderBudget::current();
        let assets = GpuAssets::new(&device, &queue)?;
        let model_bind_group = assets.model_bind_group.clone();
        let model_bind_group_layout = assets.model_bind_group_layout.clone();
        let assets = Arc::new(Mutex::new(assets));

        let scene_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("r274 scene shader"),
            source: wgpu::ShaderSource::Wgsl(SCENE_SHADER.into()),
        });

        let scene_data_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("r274 scene data layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(
                            3 * std::mem::size_of::<GpuVertex>() as u64,
                        ),
                    },
                    count: None,
                },
            ],
        });
        let scene_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("r274 scene layout"),
                bind_group_layouts: &[Some(&model_bind_group_layout), Some(&scene_data_layout)],
                immediate_size: 0,
            });
        let pipeline_scene = make_pipeline(&device, &scene_pipeline_layout, &scene_shader);
        let nav_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("r274 nav overlay shader"),
            source: wgpu::ShaderSource::Wgsl(NAV_SHADER.into()),
        });
        let nav_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("r274 nav overlay layout"),
            bind_group_layouts: &[],
            immediate_size: 0,
        });
        let nav_pipeline = make_nav_pipeline(&device, &nav_pipeline_layout, &nav_shader);

        let chrome_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("r274 chrome composite shader"),
            source: wgpu::ShaderSource::Wgsl(CHROME_SHADER.into()),
        });
        let chrome_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("r274 chrome composite layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let chrome_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("r274 chrome composite pipeline layout"),
                bind_group_layouts: &[Some(&chrome_layout)],
                immediate_size: 0,
            });
        let chrome_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("r274 chrome composite"),
            layout: Some(&chrome_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &chrome_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<ChromeVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2],
                }],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            fragment: Some(wgpu::FragmentState {
                module: &chrome_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::SrcAlpha,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent::OVER,
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        Ok(Arc::new(GpuContext {
            device,
            queue,
            assets,
            render_budget,
            model_bind_group,
            scene_data_layout,
            pipeline_scene,
            nav_pipeline,
            chrome_layout,
            chrome_pipeline,
        }))
    }

    fn scene_bind_group(
        &self,
        brightness: &wgpu::Buffer,
        vertices: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("r274 scene data group"),
            layout: &self.scene_data_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: brightness.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: vertices.as_entire_binding(),
                },
            ],
        })
    }
    fn budget_matches_current(&self) -> bool {
        let Some(current) = RenderBudget::current() else {
            return true;
        };
        self.render_budget.as_ref().is_some_and(|configured| {
            configured
                .for_resource(RenderResource::ContextCpu)
                .expect("ContextCpu is a byte-budget resource")
                .same_budget(
                    current
                        .for_resource(RenderResource::ContextCpu)
                        .expect("ContextCpu is a byte-budget resource"),
                )
                && configured
                    .for_resource(RenderResource::ContextGpu)
                    .expect("ContextGpu is a byte-budget resource")
                    .same_budget(
                        current
                            .for_resource(RenderResource::ContextGpu)
                            .expect("ContextGpu is a byte-budget resource"),
                    )
        })
    }
}

/// The process-wide GPU context, or `None` on a (cached) init failure.
fn context() -> Option<Arc<GpuContext>> {
    let result = CONTEXT.get_or_init(|| {
        if std::env::var_os("R274_TEST_FORCE_NO_GPU").is_some() {
            return Err("GPU init disabled by R274_TEST_FORCE_NO_GPU (test hook)".into());
        }
        init_gpu()
    });
    match result {
        Ok(ctx) => Some(ctx.clone()),
        Err(err) => {
            if !FAILURE_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                eprintln!("gpu: {err}; falling back to the CPU backend");
            }
            None
        }
    }
}

fn check_vertex_storage(
    flags: wgpu::DownlevelFlags,
    max_storage_buffers_per_shader_stage: u32,
) -> Result<(), &'static str> {
    if !flags.contains(wgpu::DownlevelFlags::VERTEX_STORAGE)
        || max_storage_buffers_per_shader_stage == 0
    {
        return Err("adapter does not support vertex-stage storage buffers");
    }
    Ok(())
}

/// Backends to try, in order; the same policy as the bot host's panel
/// window. `WGPU_BACKEND` pins one set. On Windows, Vulkan first:
/// enumerating D3D12 adapters loads every GPU's D3D12 driver, and a cold
/// NVIDIA D3D12 driver on a hybrid laptop held that for ~140 s even when
/// the Intel GPU was then chosen. D3D12 stays the fallback.
fn backend_attempts() -> Vec<wgpu::Backends> {
    if let Some(backends) = wgpu::Backends::from_env() {
        return vec![backends];
    }
    if cfg!(windows) {
        vec![wgpu::Backends::VULKAN, wgpu::Backends::DX12]
    } else {
        vec![wgpu::Backends::default()]
    }
}

/// A usable device on one backend set: an adapter, vertex-stage storage,
/// and a device.
fn device_on(
    backends: wgpu::Backends,
    power_preference: wgpu::PowerPreference,
) -> Result<(wgpu::Device, wgpu::Queue), String> {
    let instance = wgpu::Instance::new(
        wgpu::InstanceDescriptor {
            backends,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        }
        .with_env(),
    );
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .map_err(|e| format!("no adapter: {e}"))?;
    // GL's aggregate storage limit can hide a lack of vertex-stage storage.
    // Reject it before layout creation so context() can select the CPU fallback.
    check_vertex_storage(
        adapter.get_downlevel_capabilities().flags,
        adapter.limits().max_storage_buffers_per_shader_stage,
    )?;
    let device_and_queue = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("r274 client"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        experimental_features: wgpu::ExperimentalFeatures::default(),
        memory_hints: wgpu::MemoryHints::default(),
        trace: wgpu::Trace::default(),
    }))
    .map_err(|e| format!("device: {e}"))?;
    #[cfg(test)]
    TEST_ADAPTER_INFO.get_or_init(|| adapter.get_info());
    Ok(device_and_queue)
}

fn init_gpu() -> Result<Arc<GpuContext>, String> {
    // Low power by default (on a hybrid laptop the integrated GPU driving
    // the display, skipping the discrete GPU's cold start);
    // `WGPU_POWER_PREF` overrides. A backend that yields no usable device
    // moves on to the next attempt before the CPU fallback.
    let power_preference =
        wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::LowPower);
    let mut last_error = String::new();
    for backends in backend_attempts() {
        match device_on(backends, power_preference) {
            Ok((device, queue)) => {
                return GpuContext::new(device, queue).map_err(|error| error.to_string())
            }
            Err(e) => last_error = e,
        }
    }
    Err(last_error)
}

/// The scene pipeline: the unchanged camera-space projection plus lossless
/// 16-byte integer vertices. Flat faces convert the raw 16-bit shade to RGB
/// via `hslToRgb` in the vertex shader (so gouraud faces
/// interpolate RGB, not the packed shade); textured faces sample the
/// shared `texture_2d_array`. Their integer screen vertices retain the
/// CPU's scanline/eight-pixel lighting bands rather than interpolating a
/// perspective shade and choosing different brightness buckets.
const SCENE_SHADER: &str = r#"
const NEAR: f32 = 50.0;
const SCALE_X: f32 = 2.0;
const SCALE_Y: f32 = -512.0 / 167.0;

@group(0) @binding(0) var model_atlas: texture_2d_array<f32>;
@group(0) @binding(1) var model_sampler: sampler;

struct SceneUniforms {
    brightness: f32,
};
@group(1) @binding(0) var<uniform> scene: SceneUniforms;

// Raw storage words view the same 16-byte input, without a second representation.
struct SceneVertex {
    xy: u32,
    z_shade: u32,
    uv: u32,
    attributes: u32,
};
@group(1) @binding(1) var<storage, read> vertices: array<SceneVertex>;

struct VsIn {
    @location(0) xyz_shade: vec4<i32>,
    @location(1) uv: vec2<i32>,
    @location(2) attributes: u32,
};

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec3<f32>,
    @location(2) u: f32,
    @location(3) v: f32,
    @location(4) @interpolate(flat) tex_id: u32,
    @location(5) alpha: f32,
    @location(6) @interpolate(flat) shade_a: vec3<i32>,
    @location(7) @interpolate(flat) shade_b: vec3<i32>,
    @location(8) @interpolate(flat) shade_c: vec3<i32>,
    @location(9) @interpolate(flat) shade_ab: vec2<i32>,
    @location(10) @interpolate(flat) shade_bc: vec2<i32>,
    @location(11) @interpolate(flat) shade_ac: vec2<i32>,
    @location(12) @interpolate(flat) hclip: u32,
};

// `build_colour_table`'s HSL→RGB + gamma (the `hsl_to_rgb.glsl` port):
// flat faces must match `Pix3D::colour_table()[shade] / 256.0`.
fn hslToRgb(hsl: u32) -> vec3<f32> {
    let hue = f32((hsl >> 10) & 0x3fu) / 64.0 + 0.0078125;
    let sat = f32((hsl >> 7) & 0x7u) / 8.0 + 0.0625;
    let lum = f32(hsl & 0x7fu);
    let var11 = lum / 128.0;
    var r = var11;
    var g = var11;
    var b = var11;

    let var19 = select(var11 + sat - var11 * sat, var11 * (1.0 + sat), var11 < 0.5);
    let var21 = 2.0 * var11 - var19;
    var var23 = hue + 0.3333333333333333;
    if (var23 > 1.0) { var23 -= 1.0; }
    var var27 = hue - 0.3333333333333333;
    if (var27 < 0.0) { var27 += 1.0; }

    if (6.0 * var23 < 1.0) {
        r = var21 + (var19 - var21) * 6.0 * var23;
    } else if (2.0 * var23 < 1.0) {
        r = var19;
    } else if (3.0 * var23 < 2.0) {
        r = var21 + (var19 - var21) * (0.6666666666666666 - var23) * 6.0;
    } else {
        r = var21;
    }

    if (6.0 * hue < 1.0) {
        g = var21 + (var19 - var21) * 6.0 * hue;
    } else if (2.0 * hue < 1.0) {
        g = var19;
    } else if (3.0 * hue < 2.0) {
        g = var21 + (var19 - var21) * (0.6666666666666666 - hue) * 6.0;
    } else {
        g = var21;
    }

    if (6.0 * var27 < 1.0) {
        b = var21 + (var19 - var21) * 6.0 * var27;
    } else if (2.0 * var27 < 1.0) {
        b = var19;
    } else if (3.0 * var27 < 2.0) {
        b = var21 + (var19 - var21) * (0.6666666666666666 - var27) * 6.0;
    } else {
        b = var21;
    }

    // `build_colour_table` truncates each channel to `(r * 256)` and gamma
    // corrects that quantized value, so mirror the double rounding or dark
    // shades drift well off the CPU table.
    let r0 = floor(r * 256.0) / 256.0;
    let g0 = floor(g * 256.0) / 256.0;
    let b0 = floor(b * 256.0) / 256.0;
    return vec3<f32>(pow(r0, scene.brightness), pow(g0, scene.brightness), pow(b0, scene.brightness));
}

fn signedLow(word: u32) -> i32 {
    return bitcast<i32>(word << 16u) >> 16u;
}

fn signedHigh(word: u32) -> i32 {
    return bitcast<i32>(word) >> 16u;
}

fn shadeVertex(index: u32) -> vec3<i32> {
    let v = vertices[index];
    let x = signedLow(v.xy);
    let y = signedHigh(v.xy);
    let z = signedLow(v.z_shade);
    return vec3<i32>(
        256 + (x << 9u) / z,
        167 + (y << 9u) / z,
        i32(v.z_shade >> 16u),
    );
}

@vertex
fn vs_main(in: VsIn, @builtin(vertex_index) index: u32) -> VsOut {
    var out: VsOut;
    let pos = vec3<f32>(in.xyz_shade.xyz);
    let z = pos.z;
    let alpha = f32(in.attributes & 0xffu) / 255.0;
    let hsl = bitcast<u32>(in.xyz_shade.w) & 0xffffu;
    let tex_id = (in.attributes >> 8u) & 0x3fu;
    // Hardware fetch sign-extends the same wrapped 16-bit texture coordinates.
    let u = in.uv.x;
    let v = in.uv.y;

    // The projection mirrors the CPU `origin + (x << 9) / z` (origin = the
    // 512×334 area_game centre); w = z gives perspective-correct
    // interpolation. There is no depth attachment — the capture's painter
    // order resolves overlap — so clip.z only has to stay inside the clip
    // volume, which it does for every z >= 50 (the CPU near plane).
    out.position = vec4<f32>(pos.x * SCALE_X, pos.y * SCALE_Y, z - NEAR, z);
    out.color = hslToRgb(hsl);
    out.u = f32(u);
    out.v = f32(v);
    out.tex_id = tex_id;
    out.alpha = alpha;
    // Only the first (provoking) vertex supplies flat triangle metadata.
    // Read the already-uploaded mesh; no expanded vertices or second upload.
    if (tex_id > 0u && index % 3u == 0u) {
        var a = shadeVertex(index);
        var b = shadeVertex(index + 1u);
        var c = shadeVertex(index + 2u);
        if (a.y > b.y) { let t = a; a = b; b = t; }
        if (b.y > c.y) { let t = b; b = c; c = t; }
        if (a.y > b.y) { let t = a; a = b; b = t; }
        out.shade_a = a;
        out.shade_b = b;
        out.shade_c = c;
        out.shade_ab = shadeStep(a, b);
        out.shade_bc = shadeStep(b, c);
        out.shade_ac = shadeStep(a, c);
        out.hclip = (in.attributes >> 14u) & 1u;
    }
    return out;
}

// Pix3D.texture_triangle advances both X and shade in 16.16 along the
// integer projected edges. Recover the same scanline, not the fragment
// centre's perspective-interpolated shade.
fn shadeStep(a: vec3<i32>, b: vec3<i32>) -> vec2<i32> {
    // Divide per vertex, not per fragment. Flat varyings carry these exact
    // integer gradients from the provoking vertex.
    return ((b.xz - a.xz) << vec2<u32>(16u)) / max(b.y - a.y, 1);
}

fn shadeEdge(a: vec3<i32>, step: vec2<i32>, y: i32) -> vec2<i32> {
    return (a.xz << vec2<u32>(16u)) + step * (y - a.y);
}

fn textureShade(in: VsOut) -> u32 {
    let a = in.shade_a;
    let b = in.shade_b;
    let c = in.shade_c;
    // GPU pixel-centre coverage can extend past the integer CPU edges.
    // Shade those fringe pixels from the nearest CPU scanline/block,
    // never by extrapolating a negative shade into an unsigned shift.
    let y = clamp(i32(in.position.y), a.y, max(a.y, c.y - 1));
    let long = shadeEdge(a, in.shade_ac, y);
    var short = shadeEdge(b, in.shade_bc, y);
    if (y < b.y) { short = shadeEdge(a, in.shade_ab, y); }
    let left = select(short, long, long.x < short.x);
    let right = select(long, short, long.x < short.x);
    var start = left.x >> 16u;
    let end = right.x >> 16u;
    var shade = left.y >> 8u;
    let shade_end = right.y >> 8u;
    var stride = 0;
    if (in.hclip != 0u || min(a.x, min(b.x, c.x)) < 0 || max(a.x, max(b.x, c.x)) > 511) {
        // hclip: derive the per-pixel step before clipping the span.
        let step = (shade_end - shade) / max(end - start, 1);
        if (start < 0) { shade -= start * step; start = 0; }
        stride = step << 12u;
    } else if (end - start > 7) {
        // The unclipped CPU path uses div_table[span / 8], not / span.
        stride = ((shade_end - shade) * (32768 / ((end - start) >> 3u))) >> 6u;
    }
    let block = clamp(i32(in.position.x) - start, 0, max(end - start - 1, 0)) >> 3u;
    let lo = min(a.z, min(b.z, c.z)) << 17u;
    let hi = max(a.z, max(b.z, c.z)) << 17u;
    return u32(clamp((shade << 9u) + block * stride, lo, hi));
}

fn shadeTexel(colour: vec3<f32>, shade: u32) -> vec3<f32> {
    // get_texels bakes packed RGB blocks. Channel-wise float factors lose
    // both the F8F8FF quantization and the packed subtraction/shift carries.
    let channels = vec3<u32>(round(colour * 255.0));
    var rgb = ((channels.r << 16u) | (channels.g << 8u) | channels.b) & 0xf8f8ffu;
    switch ((shade >> 21u) & 3u) {
        case 1u: { rgb -= rgb >> 3u; }
        case 2u: { rgb -= rgb >> 2u; }
        case 3u: { rgb = rgb - (rgb >> 2u) - (rgb >> 3u); }
        default: {}
    }
    rgb = (rgb & 0xf8f8ffu) >> ((shade >> 23u) & 31u);
    return vec3<f32>(f32((rgb >> 16u) & 255u), f32((rgb >> 8u) & 255u), f32(rgb & 255u)) / 255.0;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    if (in.tex_id > 0u) {
        // The `texture_2d_array` has one 128×128 layer per texture id;
        // the packed `tex_id` is texture id + 1. u/v are in 1/256 texture
        // units, so 0..256 maps across the whole layer (u/256 × 128 = u/2), sampled
        // with the layer clamped to the array depth (RuneLite `frag.glsl`
        // samples `textures` by `fTextureId - 1`; ids beyond the array
        // clamp instead of dropping, so textured faces never vanish).
        let id = min(in.tex_id - 1u, 49u);
        // RuneLite `vert.glsl`: `fUv = tex / 256` with no shader clamp.
        // `frag.glsl` samples the mipmapped atlas, then `textureLod(..., 0)`
        // for alpha discard so mips do not punch holes.
        let uv = vec2<f32>(in.u, in.v) / 256.0;
        let t = textureSample(model_atlas, model_sampler, uv, i32(id));
        let t0 = textureSampleLevel(model_atlas, model_sampler, uv, i32(id), 0.0);
        if (t0.a < 1.0) { discard; }
        let shade = textureShade(in);
        // Texture 1's fine ripples and texture 17's sparse animated flecks
        // lose their intended water detail when colour is mip-averaged.
        // Other texture ids retain mip-filtered colour.
        let colour = select(t.rgb, t0.rgb, id == 1u || id == 17u);
        let lit = shadeTexel(colour, shade);
        // Non-opaque CPU spans skip zero after packed shading. A sparse
        // transparent mip can quantize to zero too; do not turn that hole
        // into opaque black. Fully opaque texels may legitimately be black.
        if (t.a < 1.0 && all(lit == vec3<f32>(0.0))) { discard; }
        return vec4<f32>(lit, in.alpha);
    }
    return vec4<f32>(in.color, in.alpha);
}
"#;

/// Screen-space nav geometry. Integer projection coordinates name pixel
/// centres in the 512×334 game viewport; packed colour/alpha comes directly
/// from the panel theme and established overlay opacity.
const NAV_SHADER: &str = r#"
struct VsIn {
    @location(0) pos: vec2<f32>,
    @location(1) rgba: vec4<f32>,
};

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) rgba: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.position = vec4<f32>(
        (in.pos.x + 0.5) * (2.0 / 512.0) - 1.0,
        1.0 - (in.pos.y + 0.5) * (2.0 / 334.0),
        0.0,
        1.0,
    );
    out.rgba = in.rgba;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return in.rgba;
}
"#;

/// The 2D chrome composite shader: a full-frame passthrough that samples
/// the CPU-drawn `draw_area` uploaded as one RGBA8 texture (the RuneLite
/// pattern — the UI is never recorded as GPU quads). The alpha byte the
/// upload carries decides what covers the scene: opaque chrome, or the
/// scene's transparent hole (black pixels inside the scene window).
const CHROME_SHADER: &str = r#"
@group(0) @binding(0) var chrome_texture: texture_2d<f32>;
@group(0) @binding(1) var chrome_sampler: sampler;

struct VsIn {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
};

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    // draw_area pixels -> NDC (the same mapping the chrome quad shader
    // used: the full frame maps exactly onto the 765x503 viewport).
    out.position = vec4<f32>(
        in.pos.x * (2.0 / 765.0) - 1.0,
        1.0 - in.pos.y * (2.0 / 503.0),
        0.0,
        1.0,
    );
    out.uv = in.uv;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return textureSample(chrome_texture, chrome_sampler, in.uv);
}
"#;

/// One corner of the full-frame chrome quad (position in draw_area pixels,
/// UV in texture space). Six vertices, uploaded once.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ChromeVertex {
    x: f32,
    y: f32,
    u: f32,
    v: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NavProjectionKey {
    cam_x: i32,
    cam_y: i32,
    cam_z: i32,
    cam_pitch: i32,
    cam_yaw: i32,
    base_x: i32,
    base_z: i32,
    level: i32,
    loc_generation: u64,
    paint_generation: u64,
}

impl NavProjectionKey {
    fn from_client(core: &Client) -> Self {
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

/// Lazily allocated retained overlay. Primitive writes replace RGBA, matching
/// Pix2D's last-writer-wins coverage; one composite then blends over the scene.
struct NavOverlayTarget {
    _storage: crate::profiling::Allocation,
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    vertex_buf: wgpu::Buffer,
    vertex_capacity: usize,
}

impl NavOverlayTarget {
    fn new(context: &GpuContext) -> Self {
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
        // Nav never borrows the scene workspace. Its bounded streaming buffer
        // preserves painter order by submitting whole-triangle chunks.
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
        let sampler = context.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("r274 retained nav sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let bind_group = context
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("r274 retained nav group"),
                layout: &context.chrome_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&sampler),
                    },
                ],
            });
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

/// Minimap / compass blit rect on the 765×503 applet (`area_map` at (550, 4)).
const MINIMAP_X: u32 = 550;
const MINIMAP_Y: u32 = 4;
const MINIMAP_W: u32 = 172;
const MINIMAP_H: u32 = 156;

/// One process-wide scene buffer and matching binding, accessible only through
/// the GPU scene lock inside the scene-workspace callback. No head retains a
/// binding to an old buffer. Nav and chrome never access this owner.
struct SceneVertices {
    vertex_storage: crate::profiling::Allocation,
    _uniform_storage: crate::profiling::Allocation,
    vertex_budget_charge: Option<BudgetCharge>,
    vertex_buf: wgpu::Buffer,
    vertex_buf_capacity: usize,
    brightness_buf: wgpu::Buffer,
    scene_bind_group: wgpu::BindGroup,
}

impl SceneVertices {
    fn new(context: &GpuContext) -> Result<Self, RenderLimit> {
        let capacity = 1 << 20;
        let charge = RenderBudget::current_resource(RenderResource::Vertex)
            .map(|budget| budget.reserve(capacity))
            .transpose()?;
        let brightness_buf = context.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("r274 shared scene uniforms"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let vertex_buf = context.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("r274 shared scene vertices"),
            size: capacity as u64,
            usage: wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let scene_bind_group = context.scene_bind_group(&brightness_buf, &vertex_buf);
        Ok(Self {
            vertex_storage: crate::profiling::Allocation::new(vertex_buf.size(), 0),
            _uniform_storage: crate::profiling::Allocation::new(16, 0),
            vertex_budget_charge: charge,
            vertex_buf,
            vertex_buf_capacity: capacity,
            brightness_buf,
            scene_bind_group,
        })
    }

    fn ensure_vertex_buffer(
        &mut self,
        context: &GpuContext,
        bytes: usize,
    ) -> Result<(), RenderLimit> {
        let device_maximum = context.device.limits().max_storage_buffer_binding_size as usize;
        let active_budget = RenderBudget::current_resource(RenderResource::Vertex);
        let maximum = GpuBackend::MAX_VERTEX_RETAINED_BYTES.min(device_maximum);
        if let Some(budget) = active_budget.as_ref() {
            let already_charged = self.vertex_budget_charge.as_ref().is_some_and(|charge| {
                charge.belongs_to(budget) && charge.bytes() == self.vertex_buf_capacity
            });
            if !already_charged {
                self.vertex_budget_charge = Some(budget.reserve(self.vertex_buf_capacity)?);
            }
        }
        if bytes <= self.vertex_buf_capacity {
            return Ok(());
        }
        let capacity = bytes
            .checked_next_power_of_two()
            .ok_or_else(|| RenderLimit::new(RenderResource::Vertex, usize::MAX, maximum))?;
        if capacity > maximum {
            return Err(RenderLimit::new(RenderResource::Vertex, capacity, maximum));
        }
        // Reserve old plus new before allocating. At the largest growth the
        // single process owner charges 64 + 128 MiB, never that sum per head.
        let next_charge = active_budget
            .as_ref()
            .map(|budget| budget.reserve(capacity))
            .transpose()?;
        let storage = crate::profiling::Allocation::new(capacity as u64, 0);
        let vertex_buf = context.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("r274 shared scene vertices"),
            size: capacity as u64,
            usage: wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let scene_bind_group = context.scene_bind_group(&self.brightness_buf, &vertex_buf);
        self.vertex_buf = vertex_buf;
        self.scene_bind_group = scene_bind_group;
        self.vertex_buf_capacity = capacity;
        SCENE_VERTEX_BYTES.store(capacity, std::sync::atomic::Ordering::Release);
        self.vertex_storage = storage;
        if let Some(charge) = next_charge {
            self.vertex_budget_charge = Some(charge);
        }
        Ok(())
    }
}

/// The wgpu scene backend (see the module docs). `begin`/`scene`/`chrome`
/// delegate to the inner `CpuBackend` for UI fidelity; the 3D world and nav
/// overlay are GPU primitives, while the remaining CPU chrome is uploaded
/// lazily and composited with the live minimap into the stable frame target.
pub struct GpuBackend {
    _gpu_storage: crate::profiling::Allocation,
    context: Arc<GpuContext>,
    scene_texture: wgpu::Texture,
    scene_view: wgpu::TextureView,
    /// Ping-pong pair of full-frame 765×503 write targets (scene at (4, 4)
    /// plus chrome and minimap). `finish` writes the slot the other is not
    /// resolving from, then copies into [`Self::present_texture`].
    frame_textures: [wgpu::Texture; 2],
    frame_views: [wgpu::TextureView; 2],
    /// Stable host-facing composite. Always returned from `finish` so
    /// ImGui registers once; ping-pong stays internal.
    present_texture: wgpu::Texture,
    present_view: wgpu::TextureView,
    /// Slot last written. The next `finish` writes `1 - this`.
    present_slot: usize,
    present_gate: Arc<PresentGate>,
    last_present_token: Option<PresentToken>,
    last_present_valid: bool,
    /// The shared model-texture-array bind group, bound each scene pass.
    model_bind_group: wgpu::BindGroup,
    /// The captured scene triangles, reused frame to frame so the capture
    /// keeps its allocation.
    scene_mesh: SceneMesh,
    last_rebuild_camera: Option<[i32; 5]>,
    /// Projected nav triangles and ordering/dedup scratch. The retained
    /// overlay target avoids rebuilding or uploading while camera and paint
    /// are unchanged; both allocations are released when paint disappears.
    nav_mesh: NavMesh,
    nav_target: Option<NavOverlayTarget>,
    nav_claim: Option<NavStorageClaim>,
    nav_projection_key: Option<NavProjectionKey>,
    /// The 2D chrome/title half: the CPU fidelity path the frame stages
    /// delegate to. The chrome draws into the persistent `draw_area`.
    cpu: CpuBackend,
    /// Chrome atlas (chat, side, map border, buttons) — not the minimap.
    /// Uploaded only when redraw flags fire; still composited every frame.
    chrome_texture: wgpu::Texture,
    chrome_bind_group: wgpu::BindGroup,
    /// The full-frame quad (six `ChromeVertex`es, uploaded once).
    chrome_vertex_buf: wgpu::Buffer,
    /// Reused RGBA scratch for the chrome atlas upload (no per-finish alloc).
    chrome_rgba: Vec<u8>,
    /// Set in `chrome` when side/chat/icons/chat_mode/title need a new atlas.
    chrome_upload_pending: bool,
    /// At least one chrome atlas upload has landed (first frame forces one).
    chrome_uploaded: bool,
    /// How many chrome atlas `write_texture`s ran (tests / BOT_DEBUG).
    chrome_upload_count: u64,

    /// Live minimap/compass layer (172×156), uploaded every `scene_state==2`
    /// frame and composited over the hole punched in the chrome atlas.
    minimap_texture: wgpu::Texture,
    minimap_bind_group: wgpu::BindGroup,
    minimap_vertex_buf: wgpu::Buffer,
    minimap_rgba: Vec<u8>,
    /// `chrome` saw `scene_state==2` this frame — upload a fresh minimap.
    minimap_live: bool,
    /// Last minimap upload is still the fill for a punched chrome hole.
    /// Cleared when chrome uploads without a punch (title / sealed atlas).
    /// Freeze (`scene_state==1`) keeps compositing this layer so the hole
    /// does not show through as black/3D.
    minimap_held: bool,
    /// How many minimap `write_texture`s ran (tests).
    minimap_upload_count: u64,
    /// The overlay-coverage marks (one byte per scene-window pixel): the
    /// GPU overlay pass records which `area_game` pixels it wrote here,
    /// and `finish` keys the scene-window transparency off it.
    overlay_coverage: Vec<u8>,
    /// Last 3D texture is valid to composite. Title and `scene_state == 0`
    /// clear it. `scene_state == 1` keeps it (Java `area_game` without
    /// `cls` — freeze the last 3D frame under the loading splash).
    scene_ready: bool,
    scene_progress: SceneProgress,
    last_kind: FrameKind,
    last_render_fault: Option<RenderFault>,
}

impl GpuBackend {
    /// Initialise the process-wide device/queue + shared pipelines (once)
    /// and build the per-backend view textures. Returns
    /// `Err` on any init failure (or a cached one); the renderer logs and
    /// falls back to `CpuBackend`.
    pub fn try_new() -> Result<GpuBackend, String> {
        if std::env::var("SKIP_GPU").ok().as_deref() == Some("1") {
            return Err("SKIP_GPU=1".into());
        }
        GPU_BACKEND_TRIED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let context = context().ok_or_else(|| "no GPU context".to_string())?;
        if !context.budget_matches_current() {
            return Err("GPU context is not charged to the active render budget".to_string());
        }

        let scene_texture = context.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("r274 scene"),
            size: wgpu::Extent3d {
                width: SCENE_W,
                height: SCENE_H,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // Not sRGB: the colour-table values are already display-encoded.
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let scene_view = scene_texture.create_view(&Default::default());

        let (frame_texture_a, frame_view_a) = make_frame_target(&context.device, "r274 frame a");
        let (frame_texture_b, frame_view_b) = make_frame_target(&context.device, "r274 frame b");
        let (present_texture, present_view) =
            make_frame_target(&context.device, "r274 present stable");

        // The scene shader/layout/pipelines are the shared `GpuContext`
        // (task 6): a second backend reuses them instead of rebuilding.
        let model_bind_group = context.model_bind_group.clone();

        // The chrome composite (the RuneLite canvas-upload pattern): the
        // CPU `draw_area` uploads as one RGBA8 texture each frame and the
        // shared chrome pipeline draws it over the scene. The texture +
        // bind group are per-backend (each frame's upload); the
        // shader/layout/pipeline are the shared `GpuContext`.
        let chrome_texture = context.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("r274 chrome upload"),
            size: wgpu::Extent3d {
                width: FRAME_W,
                height: FRAME_H,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let chrome_view = chrome_texture.create_view(&Default::default());
        let chrome_sampler = context.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("r274 chrome sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let chrome_bind_group = context
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("r274 chrome upload group"),
                layout: &context.chrome_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&chrome_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&chrome_sampler),
                    },
                ],
            });
        let chrome_vertices: [ChromeVertex; 6] = [
            ChromeVertex {
                x: 0.0,
                y: 0.0,
                u: 0.0,
                v: 0.0,
            },
            ChromeVertex {
                x: FRAME_W as f32,
                y: 0.0,
                u: 1.0,
                v: 0.0,
            },
            ChromeVertex {
                x: 0.0,
                y: FRAME_H as f32,
                u: 0.0,
                v: 1.0,
            },
            ChromeVertex {
                x: 0.0,
                y: FRAME_H as f32,
                u: 0.0,
                v: 1.0,
            },
            ChromeVertex {
                x: FRAME_W as f32,
                y: 0.0,
                u: 1.0,
                v: 0.0,
            },
            ChromeVertex {
                x: FRAME_W as f32,
                y: FRAME_H as f32,
                u: 1.0,
                v: 1.0,
            },
        ];
        let chrome_vertex_buf = context.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("r274 chrome quad"),
            size: (chrome_vertices.len() * std::mem::size_of::<ChromeVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        context.queue.write_buffer(
            &chrome_vertex_buf,
            0,
            bytemuck::cast_slice(&chrome_vertices),
        );

        // Minimap layer: 172×156 at (550, 4), own texture + quad (composited
        // every live frame; chrome atlas punches a hole so this is visible).
        let minimap_texture = context.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("r274 minimap upload"),
            size: wgpu::Extent3d {
                width: MINIMAP_W,
                height: MINIMAP_H,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let minimap_view = minimap_texture.create_view(&Default::default());
        let minimap_bind_group = context
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("r274 minimap upload group"),
                layout: &context.chrome_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&minimap_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&chrome_sampler),
                    },
                ],
            });
        let mx0 = MINIMAP_X as f32;
        let my0 = MINIMAP_Y as f32;
        let mx1 = (MINIMAP_X + MINIMAP_W) as f32;
        let my1 = (MINIMAP_Y + MINIMAP_H) as f32;
        let minimap_vertices: [ChromeVertex; 6] = [
            ChromeVertex {
                x: mx0,
                y: my0,
                u: 0.0,
                v: 0.0,
            },
            ChromeVertex {
                x: mx1,
                y: my0,
                u: 1.0,
                v: 0.0,
            },
            ChromeVertex {
                x: mx0,
                y: my1,
                u: 0.0,
                v: 1.0,
            },
            ChromeVertex {
                x: mx0,
                y: my1,
                u: 0.0,
                v: 1.0,
            },
            ChromeVertex {
                x: mx1,
                y: my0,
                u: 1.0,
                v: 0.0,
            },
            ChromeVertex {
                x: mx1,
                y: my1,
                u: 1.0,
                v: 1.0,
            },
        ];
        let minimap_vertex_buf = context.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("r274 minimap quad"),
            size: (minimap_vertices.len() * std::mem::size_of::<ChromeVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        context.queue.write_buffer(
            &minimap_vertex_buf,
            0,
            bytemuck::cast_slice(&minimap_vertices),
        );

        let chrome_bytes_per_row = (FRAME_W * 4).div_ceil(256) * 256;
        let minimap_bytes_per_row = (MINIMAP_W * 4).div_ceil(256) * 256;

        let textures = [
            &scene_texture,
            &frame_texture_a,
            &frame_texture_b,
            &present_texture,
            &chrome_texture,
            &minimap_texture,
        ]
        .into_iter()
        .map(crate::profiling::texture_bytes)
        .sum();
        let buffers = chrome_vertex_buf.size() + minimap_vertex_buf.size();
        let backend = GpuBackend {
            _gpu_storage: crate::profiling::Allocation::new(buffers, textures),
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
            chrome_texture,
            chrome_bind_group,
            chrome_vertex_buf,
            chrome_rgba: vec![0u8; (chrome_bytes_per_row * FRAME_H) as usize],
            chrome_upload_pending: true,
            chrome_uploaded: false,
            chrome_upload_count: 0,

            minimap_texture,
            minimap_bind_group,
            minimap_vertex_buf,
            minimap_rgba: vec![0u8; (minimap_bytes_per_row * MINIMAP_H) as usize],
            minimap_live: false,
            minimap_held: false,
            minimap_upload_count: 0,
            overlay_coverage: vec![0; (SCENE_W * SCENE_H) as usize],
            scene_ready: false,
            scene_progress: SceneProgress::NoScene,
            last_kind: FrameKind::Title,
        };
        GPU_HEADS.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Ok(backend)
    }

    /// wgpu device initialisations attempted in this process (the task-8
    /// headless counter; a cached failure still counts one attempt).
    pub fn tried() -> usize {
        GPU_BACKEND_TRIED.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// How many times the shared context built its shader modules /
    /// pipelines (task 6): two `try_new` must count one — the second
    /// backend reuses the process-wide `GpuContext`.
    pub fn shader_modules_created() -> usize {
        SHADER_MODULES_CREATED.load(std::sync::atomic::Ordering::Relaxed)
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
            let mut assets = self.context.assets.lock().unwrap();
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

    // Retained process-wide cap. Budget admission separately charges both
    // old and replacement storage (64 + 128 MiB at the largest growth).
    const MAX_VERTEX_RETAINED_BYTES: usize = 128 * 1024 * 1024;

    /// Upload the mesh and rasterize it into `scene_texture` in capture
    /// (painter) order: one alpha-blended draw, no depth test. No readback:
    /// the composite step copies the texture into the full-frame on the GPU.
    fn render_scene(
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
        if workspace.is_none() {
            *workspace = Some(SceneVertices::new(&self.context)?);
            SCENE_VERTEX_BYTES.store(
                workspace
                    .as_ref()
                    .expect("scene storage was initialized")
                    .vertex_buf_capacity,
                std::sync::atomic::Ordering::Release,
            );
        }
        let shared = workspace.as_mut().expect("scene storage was initialized");
        shared.ensure_vertex_buffer(&self.context, bytes)?;
        self.context
            .queue
            .write_buffer(&shared.vertex_buf, 0, bytemuck::cast_slice(vertices));
        // The scene shader's `hslToRgb` gamma must match the CPU colour
        // table the flat-face shades were built with (process-wide).
        let brightness = [Pix3D::colour_brightness() as f32, 0.0f32, 0.0f32, 0.0f32];
        self.context.queue.write_buffer(
            &shared.brightness_buf,
            0,
            bytemuck::cast_slice(&brightness),
        );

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
        self.scene_ready = true;
        Ok(())
    }

    fn release_nav_overlay(&mut self) {
        self.nav_mesh.release();
        self.nav_target = None;
        self.nav_projection_key = None;
        self.nav_claim = None;
    }

    fn render_nav_overlay(&mut self, core: &mut Client, r: &mut Renderer) {
        if core.nav_debug_paint().is_none() {
            self.release_nav_overlay();
            return;
        }
        if !self.scene_ready || self.last_kind != FrameKind::Game || core.scene_state != 2 {
            return;
        }

        let key = NavProjectionKey::from_client(core);
        if self.nav_projection_key != Some(key) {
            if self.nav_claim.is_none() {
                let Some(claim) = NavStorageClaim::try_claim() else {
                    return;
                };
                self.nav_claim = Some(claim);
            }
            if let Err(error) =
                crate::render::nav_debug::build_gpu_mesh(core, r, &mut self.nav_mesh)
            {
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
            if self.nav_mesh.vertices.is_empty() {
                self.nav_mesh.release();
                self.nav_target = None;
                self.nav_claim = None;
            } else {
                let target = self
                    .nav_target
                    .get_or_insert_with(|| NavOverlayTarget::new(&self.context));
                // Nav owns this bounded buffer outside the scene lease.
                let vertex_size = std::mem::size_of::<crate::render::nav_debug::NavVertex>();
                let vertices_per_chunk = (target.vertex_capacity / vertex_size / 3) * 3;
                debug_assert!(vertices_per_chunk >= 3);
                for (chunk, vertices) in self
                    .nav_mesh
                    .vertices
                    .chunks(vertices_per_chunk)
                    .enumerate()
                {
                    let bytes = std::mem::size_of_val(vertices);
                    self.context.queue.write_buffer(
                        &target.vertex_buf,
                        0,
                        bytemuck::cast_slice(vertices),
                    );
                    let mut encoder = self.context.device.create_command_encoder(
                        &wgpu::CommandEncoderDescriptor {
                            label: Some("r274 nav overlay encoder"),
                        },
                    );
                    {
                        let load = if chunk == 0 {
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
                        pass.set_pipeline(&self.context.nav_pipeline);
                        pass.set_vertex_buffer(0, target.vertex_buf.slice(..bytes as u64));
                        pass.draw(0..vertices.len() as u32, 0..1);
                    }
                    self.context.queue.submit([encoder.finish()]);
                }
            }
        }
    }

    /// Composite nav separately from the clean retained scene. Losing focus
    /// can then remove it even while the scene is frozen or resource-limited.
    fn composite_nav_overlay(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        viewport: (f32, f32, f32, f32),
    ) {
        let Some(target) = self.nav_target.as_ref() else {
            return;
        };
        {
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
    }

    /// CPU entity/interface overlays into `area_game` plus coverage marks.
    /// Nav has a separate retained target, composited at `finish`. Freezes
    /// keep the clean scene and nav target without accumulating alpha.
    fn draw_scene_overlays(&mut self, core: &mut Client, r: &mut Renderer, compose: SceneCompose) {
        #[cfg(feature = "render-test-hooks")]
        test_hooks::at(test_hooks::SceneTestPoint::OverlayEntry);
        if compose == SceneCompose::Rebuilt {
            self.render_nav_overlay(core, r);
            if self.last_render_fault.is_some() {
                return;
            }
        }
        let host_overlays = super::cpu::host_overlays_active();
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
fn discard_failed_nav_mesh(
    mesh: &mut crate::render::nav_debug::NavMesh,
    projection_key: &mut Option<NavProjectionKey>,
    error: RenderLimit,
) -> RenderFault {
    mesh.release();
    *projection_key = None;
    RenderFault::Budget(error)
}

/// The scene pipeline: the captured painter-ordered triangles, alpha-blended
/// (opaque faces carry alpha 255), with no depth-stencil state.
fn make_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
) -> wgpu::RenderPipeline {
    let vertex = wgpu::VertexState {
        module: shader,
        entry_point: Some("vs_main"),
        compilation_options: Default::default(),
        buffers: &[wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<GpuVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![
                0 => Sint16x4,
                1 => Sint16x2,
                2 => Uint32,
            ],
        }],
    };
    let fragment = wgpu::FragmentState {
        module: shader,
        entry_point: Some("fs_main"),
        compilation_options: Default::default(),
        targets: &[Some(wgpu::ColorTargetState {
            format: wgpu::TextureFormat::Rgba8Unorm,
            blend: Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::SrcAlpha,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent::OVER,
            }),
            write_mask: wgpu::ColorWrites::ALL,
        })],
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("r274 scene"),
        layout: Some(layout),
        vertex,
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None, // the CPU winding test already culled backfaces
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState {
            count: 1,
            mask: !0,
            alpha_to_coverage_enabled: false,
        },
        fragment: Some(fragment),
        multiview_mask: None,
        cache: None,
    })
}

fn make_nav_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("r274 nav overlay"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<NavVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Unorm8x4],
            }],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                // Pix2D stored each primitive's RGB and coverage, replacing
                // earlier writes. The retained texture does the same; its
                // completed pixels blend over the scene exactly once.
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl RenderBackend for GpuBackend {
    /// Frame start: delegate to the CPU backend. The 2D chrome draws into
    /// the persistent `draw_area`, so the `redraw_frame` gating (the
    /// chrome-strip blits and the frozen-frame blit) works exactly like
    /// the CPU path.
    fn begin(&mut self, core: &mut Client, r: &mut Renderer, kind: FrameKind) {
        self.scene_progress = SceneProgress::NoScene;
        self.last_render_fault = None;
        self.last_kind = kind;
        if core.nav_debug_paint().is_none() {
            self.release_nav_overlay();
        }
        if kind == FrameKind::Title || core.fullscreen_interface_id_0 != -1 {
            // Left torch column sits inside the scene-window rect. A stale
            // `scene_ready` from the last ingame frame would punch a 3D
            // hole through the flames. Title has no scene.
            self.scene_ready = false;
        }
        self.cpu.begin(core, r, kind);
        self.last_render_fault = self.cpu.render_fault();
    }

    /// `gameDrawMain`'s 3D pass on the GPU: the same entity/camera/prep
    /// steps as the CPU backend, then the CPU `render_all` pass with its
    /// triangles captured (`RenderWorld::capture_scene`) and rasterized in
    /// that order into the wgpu scene texture. The retained nav texture
    /// composites over it; chat bubbles, modals and the minimenu remain CPU
    /// viewport overlays composited afterward.
    fn scene(&mut self, core: &mut Client, r: &mut Renderer, kind: FrameKind) {
        self.scene_progress = SceneProgress::NoScene;
        if core.fullscreen_interface_id_0 != -1 {
            self.scene_ready = false;
            return;
        }
        if kind != FrameKind::Game || core.scene_state != 2 {
            // Loading keeps the last 3D texture. Host overlays redraw over it
            // after clearing their CPU surface. Other states invalidate it.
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
            return;
        }

        let admission = SCENE_ADMISSION
            .get()
            .map_or(SceneAdmission::Standalone, |admit| admit());
        let budgeted = RenderBudget::is_scoped();
        if admission == SceneAdmission::Retained {
            self.scene_progress = if self.scene_ready {
                SceneProgress::Retained
            } else {
                SceneProgress::NoScene
            };
            self.draw_scene_overlays(core, r, SceneCompose::Retained);
            return;
        }
        #[cfg(feature = "render-test-hooks")]
        if admission == SceneAdmission::Rebuild
            && test_hooks::at(test_hooks::SceneTestPoint::AfterAdmission)
        {
            self.last_render_fault = Some(RenderFault::InjectedResourceLimit);
            scene_workspace(admission, || SceneSubmit::ResourceLimited);
            self.scene_progress = if self.scene_ready {
                SceneProgress::Retained
            } else {
                SceneProgress::NoScene
            };
            self.draw_scene_overlays(core, r, SceneCompose::Retained);
            return;
        }

        let mut host_capture = if admission == SceneAdmission::Rebuild && budgeted {
            match try_host_capture() {
                Ok(capture) => Some(capture),
                Err(error) => {
                    self.last_render_fault = Some(RenderFault::Budget(error));
                    scene_workspace(admission, || SceneSubmit::ResourceLimited);
                    self.scene_progress = if self.scene_ready {
                        SceneProgress::Retained
                    } else {
                        SceneProgress::NoScene
                    };
                    self.draw_scene_overlays(core, r, SceneCompose::Retained);
                    return;
                }
            }
        } else {
            None
        };

        let scene_submitted = {
            let mut prepared = PreparedScene::new(core, r);
            let core = &mut *prepared.core;
            let r = &mut *prepared.renderer;
            let mut mesh = if let Some(capture) = host_capture.as_mut() {
                std::mem::take(&mut capture.mesh)
            } else {
                std::mem::take(&mut self.scene_mesh)
            };

            r.scene_cycle += 1;
            let mut prep_fault = r
                .add_players(core, true)
                .and_then(|_| r.add_npcs(core, true))
                .and_then(|_| r.add_players(core, false))
                .and_then(|_| r.add_npcs(core, false))
                .and_then(|_| r.add_projectiles(core))
                .and_then(|_| r.add_map_anim(core))
                .err()
                .map(RenderFault::Budget);

            // Static model textures are initialized before capture. Admitted
            // host work never waits for another renderer holding the atlas.
            if prep_fault.is_none() {
                let result = match admission {
                    SceneAdmission::Standalone => Some(
                        self.context
                            .assets
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .ensure_model_textures(&r.pix3d),
                    ),
                    SceneAdmission::Rebuild => match self.context.assets.try_lock() {
                        Ok(mut assets) => Some(assets.ensure_model_textures(&r.pix3d)),
                        Err(std::sync::TryLockError::Poisoned(error)) => {
                            Some(error.into_inner().ensure_model_textures(&r.pix3d))
                        }
                        Err(std::sync::TryLockError::WouldBlock) => None,
                    },
                    SceneAdmission::Retained => None,
                };
                prep_fault = match result {
                    Some(Ok(())) => None,
                    Some(Err(error)) => Some(RenderFault::Budget(error)),
                    None => Some(RenderFault::AssetsContended),
                };
            }
            let prep_ok = prep_fault.is_none();

            let mut rebuild_camera = None;
            let mut cycle = 0;
            let mut sampled_texture_ids = [false; 50];
            if prep_ok {
                let capture_result = (|| -> Result<(), RenderLimit> {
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
                            r.cam_follow(
                                core,
                                pitch,
                                yaw,
                                core.orbit_camera_x,
                                target_y,
                                core.orbit_camera_z,
                                pitch * 3 + 600,
                            );
                        }
                    }

                    let level = if core.cinema_cam {
                        r.roof_check2(core)
                    } else {
                        if core.revision().is_377() {
                            core.top_level_packet_377(core.cam_pitch);
                        }
                        r.roof_check(core)
                    };

                    let eye_x = core.cam_x;
                    let eye_y = core.cam_y;
                    let eye_z = core.cam_z;
                    let eye_pitch = core.cam_pitch;
                    let eye_yaw = core.cam_yaw;
                    rebuild_camera = Some([eye_x, eye_y, eye_z, eye_pitch, eye_yaw]);

                    let (cam_x, cam_y, cam_z, cam_pitch, cam_yaw) =
                        r.cam_shake_jitter(core, eye_x, eye_y, eye_z, eye_pitch, eye_yaw);

                    #[cfg(feature = "render-diagnostics")]
                    crate::render::diagnostics::begin_frame(crate::render::diagnostics::FrameCam {
                        cycle: core.loop_cycle,
                        eye_x: cam_x,
                        eye_y: cam_y,
                        eye_z: cam_z,
                        yaw: cam_yaw,
                        pitch: cam_pitch,
                        pre_jitter_x: eye_x,
                        pre_jitter_y: eye_y,
                        pre_jitter_z: eye_z,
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

                    if !r.vis_calc_done {
                        let mut distance = [0i32; 9];
                        for (x, slot) in distance.iter_mut().enumerate() {
                            let angle = x as i32 * 32 + 128 + 15;
                            let offset = angle * 3 + 600;
                            let sin = Pix3D::sin_table().get(angle as usize).copied().unwrap_or(0);
                            *slot = (offset * sin) >> 16;
                        }
                        r.world.reset_vis_calc(&distance, 500, 800, 512, 334)?;
                        r.vis_calc_done = true;
                    }

                    cycle = r.pix3d.cycle;
                    r.pix3d.mouse_check = true;
                    r.pix3d.picked_count = 0;
                    r.pix3d.mouse_x = core.shell.mouse_x - 4;
                    r.pix3d.mouse_y = core.shell.mouse_y - 4;
                    // The projection origin the painter pass's winding/pick
                    // tests read (the CPU scene binds it via set_clipping).
                    r.pix3d.set_clipping(512, 334);

                    let cache = &core.cache;
                    let loop_cycle = core.loop_cycle;
                    r.world.capture_scene_with_varps(
                        core.world
                            .as_deref_mut()
                            .expect(crate::render::RENDER_WORLD),
                        &mut r.pix3d,
                        cache,
                        loop_cycle,
                        &core.var,
                        cam_x,
                        cam_y,
                        cam_z,
                        level,
                        cam_yaw,
                        cam_pitch,
                        &mut mesh,
                    )?;
                    sampled_texture_ids = mesh.sampled_texture_ids();
                    for (id, sampled) in sampled_texture_ids.iter().copied().enumerate() {
                        if sampled {
                            r.pix3d.note_texture_used(id);
                        }
                    }
                    Ok(())
                })();
                // Exercise checked construction at the capture boundary for
                // the retained-scene regression; no partial scene may publish.
                #[cfg(feature = "render-test-hooks")]
                let capture_result = if capture_result.is_ok()
                    && test_hooks::at(test_hooks::SceneTestPoint::VertexCoordinateOverflow)
                {
                    GpuVertex::new(i32::from(i16::MAX) + 1, 0, 50, 0, 255).map(|_| ())
                } else {
                    capture_result
                };
                if let Err(error) = capture_result {
                    prep_fault = Some(RenderFault::Budget(error));
                }
            }

            #[cfg(feature = "render-test-hooks")]
            let forced_resource_limit = admission == SceneAdmission::Rebuild
                && test_hooks::at(test_hooks::SceneTestPoint::BeforeTerminal);
            #[cfg(not(feature = "render-test-hooks"))]
            let forced_resource_limit = false;
            #[cfg(feature = "render-test-hooks")]
            if forced_resource_limit && prep_fault.is_none() {
                prep_fault = Some(RenderFault::InjectedResourceLimit);
            }
            let resource_limited = prep_fault.is_some() || forced_resource_limit;
            self.last_render_fault = prep_fault;

            // Both success and pre-submit failure reach this terminal callback.
            // Host capture storage is returned before the callback releases
            // the host's render reservation.
            let mut mesh_returned = false;
            let result = scene_workspace(admission, || {
                let result = if resource_limited {
                    SceneSubmit::ResourceLimited
                } else {
                    let scene_guard = if admission == SceneAdmission::Standalone {
                        Some(
                            GPU_SCENE_LOCK
                                .lock()
                                .unwrap_or_else(|error| error.into_inner()),
                        )
                    } else {
                        match GPU_SCENE_LOCK.try_lock() {
                            Ok(guard) => Some(guard),
                            Err(std::sync::TryLockError::Poisoned(error)) => {
                                Some(error.into_inner())
                            }
                            Err(std::sync::TryLockError::WouldBlock) => None,
                        }
                    };
                    if let Some(mut scene_guard) = scene_guard {
                        let staged = if admission == SceneAdmission::Standalone {
                            Some(
                                self.context
                                    .assets
                                    .lock()
                                    .unwrap_or_else(|error| error.into_inner())
                                    .stage_animated_model_textures(&r.pix3d, &sampled_texture_ids),
                            )
                        } else {
                            match self.context.assets.try_lock() {
                                Ok(mut assets) => {
                                    Some(assets.stage_animated_model_textures(
                                        &r.pix3d,
                                        &sampled_texture_ids,
                                    ))
                                }
                                Err(std::sync::TryLockError::Poisoned(error)) => {
                                    Some(error.into_inner().stage_animated_model_textures(
                                        &r.pix3d,
                                        &sampled_texture_ids,
                                    ))
                                }
                                Err(std::sync::TryLockError::WouldBlock) => None,
                            }
                        };
                        match staged {
                            Some(Ok(())) => match self.render_scene(&mesh, &mut scene_guard) {
                                Ok(()) => SceneSubmit::Submitted,
                                Err(error) => {
                                    self.last_render_fault = Some(RenderFault::Budget(error));
                                    SceneSubmit::ResourceLimited
                                }
                            },
                            Some(Err(error)) => {
                                self.last_render_fault = Some(RenderFault::Budget(error));
                                SceneSubmit::ResourceLimited
                            }
                            None => {
                                self.last_render_fault = Some(RenderFault::AssetsContended);
                                SceneSubmit::ResourceLimited
                            }
                        }
                    } else {
                        self.last_render_fault = Some(RenderFault::SceneLockContended);
                        SceneSubmit::LockContended
                    }
                };

                let mesh = std::mem::take(&mut mesh);
                if let Some(mut capture) = host_capture.take() {
                    capture.mesh = mesh;
                    drop(capture);
                } else {
                    self.scene_mesh = mesh;
                }
                mesh_returned = true;
                result
            });
            // A host hook that violates the once-call contract cannot strand
            // either the process scratch lock or its mesh allocation.
            if !mesh_returned {
                if let Some(mut capture) = host_capture.take() {
                    capture.mesh = mesh;
                    drop(capture);
                } else {
                    self.scene_mesh = mesh;
                }
            }

            let did_submit = result == SceneSubmit::Submitted && self.scene_ready;
            if did_submit {
                r.texture_run_anims(core, cycle);
                core.pick_count = r.pix3d.picked_count;
                core.pick_typecodes
                    .copy_from_slice(&r.pix3d.picked_entity_typecode);
                prepared.mark_submitted();
            }
            if did_submit && admission == SceneAdmission::Rebuild {
                self.last_rebuild_camera = rebuild_camera;
            }
            did_submit
        };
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

    /// The composite seam: `area_game` overlay pixels blit into
    /// `draw_area` at (4, 4). The CPU backend only blits while
    /// `scene_state==2`; GPU also blits on a freeze so the modal coverage
    /// lands on the last 3D texture.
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

    /// 2D chrome: delegate to the `CpuBackend` body, which draws the
    /// side/chat/icons/minimap/title into the persistent `draw_area`. The
    /// redraw flags gate the draws (no forced redraw — the persistent
    /// `draw_area` carries the previous frame's chrome until a redraw
    /// flag is set). Atlas upload is gated on those same flags (plus
    /// title flames every frame); minimap is a separate layer.
    fn chrome(&mut self, core: &mut Client, r: &mut Renderer, kind: FrameKind) {
        if kind == FrameKind::Game && core.fullscreen_interface_id_0 != -1 {
            self.minimap_live = false;
            self.minimap_held = false;
            self.chrome_upload_pending = true;
            self.cpu.chrome(core, r, kind);
            return;
        }
        // Capture atlas dirtiness before cpu.chrome clears the flags.
        let mut atlas_dirty = kind == FrameKind::Title;
        if kind == FrameKind::Game {
            // Same force cases as CpuBackend::chrome, without re-running
            // animate_interface (cpu.chrome owns that call).
            if core.is_menu_open && (core.menu_area == 1 || core.menu_area == 2) {
                atlas_dirty = true;
            }
            // Side/chat modals draw outside the scene comparison and retain
            // their CPU force path. A hidden journal retains the side panel;
            // chat remains live. Main modals/overlays are observed in
            // `finish` through the final uploaded scene-window RGBA/coverage.
            if (!core.journal_paint_hidden() && core.side_modal_id != -1)
                || core.chat_modal_id != -1
            {
                atlas_dirty = true;
            }
            if (!core.journal_paint_hidden()
                && (core.selected_area == 2 || core.obj_drag_area == 2))
                || core.selected_area == 3
                || core.obj_drag_area == 3
            {
                atlas_dirty = true;
            }
            if !core.journal_paint_hidden() && core.tut_flash_icon != -1 {
                atlas_dirty = true;
            }
            // Chat scrollbar may flip redraw_chat inside cpu.chrome.
            if core.chat_modal_id == -1 {
                let mut offset = core.chat_scroll_height - core.chat_interface.scroll_pos - 77;
                if offset < 0 {
                    offset = 0;
                }
                if offset > core.chat_scroll_height - 77 {
                    offset = core.chat_scroll_height - 77;
                }
                if core.chat_scroll_pos != offset {
                    atlas_dirty = true;
                }
            }
            atlas_dirty |= (!core.journal_paint_hidden() && core.redraw_side)
                || core.redraw_chat
                || (!core.journal_paint_hidden() && core.redraw_icons)
                || core.redraw_chat_mode;
        }
        self.minimap_live = kind == FrameKind::Game && core.scene_state == 2;
        self.chrome_upload_pending = atlas_dirty || !self.chrome_uploaded;
        self.cpu.chrome(core, r, kind);
        if self.last_render_fault.is_none() {
            self.last_render_fault = self.cpu.render_fault();
        }
    }

    /// The full-frame composite: clear the back buffer, copy the GPU scene
    /// at (4, 4) when ready, upload chrome atlas only when dirty (reuse
    /// last otherwise), always composite chrome, upload the 172×156
    /// minimap only while live (`scene_state==2`), and composite the last
    /// minimap while live or still held over a punched hole (freeze).
    /// Then copy the write slot into the stable present texture the host
    /// samples.
    fn finish(&mut self, r: &mut Renderer) -> FrameOutput {
        if let Some(fault) = self.last_render_fault {
            return FrameOutput::Texture(TextureHandle::nonfresh(
                self.context.device.clone(),
                self.context.queue.clone(),
                self.present_view.clone(),
                CaptureGeometry::new(FRAME_W, FRAME_H),
                self.last_present_token,
                self.last_present_valid,
                Arc::clone(&self.present_gate),
                Some(fault),
            ));
        }
        let write = 1 - self.present_slot;
        let mut copy_encoder =
            self.context
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("r274 frame copy encoder"),
                });
        {
            // An empty clear pass (begin + immediate end) — the frame
            // starts black each frame.
            let _pass = copy_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("r274 frame clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.frame_views[write],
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
        }
        if self.last_kind == FrameKind::Title {
            self.scene_ready = false;
        }
        if self.scene_ready {
            copy_encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.scene_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &self.frame_textures[write],
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 4, y: 4, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: SCENE_W,
                    height: SCENE_H,
                    depth_or_array_layers: 1,
                },
            );
        }
        self.context.queue.submit([copy_encoder.finish()]);

        let chrome_bytes_per_row = (FRAME_W * 4).div_ceil(256) * 256;
        // Viewport overlays share the atlas, but their motion/removal does
        // not set chat/sidebar redraw flags. Compare with the last upload
        // without another retained image or allocation. Match fill alpha:
        // coverage only while a 3D texture is composited; otherwise the
        // scene window is sealed opaque chrome (empty mesh still blits
        // main-modal pixels into draw_area and must re-upload on change).
        let overlay_changed = self.chrome_uploaded
            && scene_overlay_changed(
                &r.draw_area,
                &self.overlay_coverage,
                &self.chrome_rgba,
                chrome_bytes_per_row,
                self.scene_ready,
            );
        // An overlay-only update must preserve the previously punched
        // minimap during freeze. Explicit chrome redraws still seal the
        // atlas when not live (including title transitions).
        let punch_minimap = self.minimap_live
            || (overlay_changed && !self.chrome_upload_pending && self.minimap_held);
        if self.chrome_upload_pending || overlay_changed {
            fill_draw_area_rgba(
                &r.draw_area,
                &self.overlay_coverage,
                self.scene_ready,
                punch_minimap,
                chrome_bytes_per_row,
                &mut self.chrome_rgba,
            );
            self.context.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.chrome_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &self.chrome_rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(chrome_bytes_per_row),
                    rows_per_image: Some(FRAME_H),
                },
                wgpu::Extent3d {
                    width: FRAME_W,
                    height: FRAME_H,
                    depth_or_array_layers: 1,
                },
            );
            self.chrome_upload_count += 1;
            self.chrome_uploaded = true;
            self.chrome_upload_pending = false;
            if !punch_minimap {
                self.minimap_held = false;
            }
        }

        // Upload only on live frames; freeze reuses the last texture.
        if self.minimap_live {
            if let Some(map) = r.area_map.as_ref() {
                let minimap_bytes_per_row = (MINIMAP_W * 4).div_ceil(256) * 256;
                fill_minimap_rgba(map, minimap_bytes_per_row, &mut self.minimap_rgba);
                self.context.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.minimap_texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &self.minimap_rgba,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(minimap_bytes_per_row),
                        rows_per_image: Some(MINIMAP_H),
                    },
                    wgpu::Extent3d {
                        width: MINIMAP_W,
                        height: MINIMAP_H,
                        depth_or_array_layers: 1,
                    },
                );
                self.minimap_upload_count += 1;
                self.minimap_held = true;
            }
        }

        let composite_minimap = self.minimap_live || self.minimap_held;
        let mut chrome_encoder =
            self.context
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("r274 chrome encoder"),
                });
        if self.scene_ready {
            self.composite_nav_overlay(
                &mut chrome_encoder,
                &self.frame_views[write],
                (4.0, 4.0, SCENE_W as f32, SCENE_H as f32),
            );
        }
        {
            let mut pass = chrome_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("r274 chrome composite pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.frame_views[write],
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
            pass.set_pipeline(&self.context.chrome_pipeline);
            pass.set_bind_group(0, &self.chrome_bind_group, &[]);
            pass.set_vertex_buffer(0, self.chrome_vertex_buf.slice(..));
            pass.draw(0..6, 0..1);
            if composite_minimap {
                pass.set_bind_group(0, &self.minimap_bind_group, &[]);
                pass.set_vertex_buffer(0, self.minimap_vertex_buf.slice(..));
                pass.draw(0..6, 0..1);
            }
        }
        let submission = self.present_gate.submit_present(
            &self.context.queue,
            chrome_encoder,
            &self.frame_textures[write],
            &self.present_texture,
            self.scene_ready,
        );
        match submission {
            PresentSubmit::Fresh(token) => {
                self.present_slot = write;
                self.last_present_token = Some(token);
                self.last_present_valid = self.scene_ready;
                FrameOutput::Texture(TextureHandle::presented(
                    self.context.device.clone(),
                    self.context.queue.clone(),
                    self.present_view.clone(),
                    CaptureGeometry::new(FRAME_W, FRAME_H),
                    token,
                    self.scene_ready,
                    Arc::clone(&self.present_gate),
                    true,
                    self.last_render_fault,
                ))
            }
            PresentSubmit::Busy => {
                self.last_render_fault = Some(RenderFault::PresentContended);
                FrameOutput::Texture(TextureHandle::nonfresh(
                    self.context.device.clone(),
                    self.context.queue.clone(),
                    self.present_view.clone(),
                    CaptureGeometry::new(FRAME_W, FRAME_H),
                    self.last_present_token,
                    self.last_present_valid,
                    Arc::clone(&self.present_gate),
                    self.last_render_fault,
                ))
            }
            PresentSubmit::IdentityExhausted => {
                self.last_render_fault = Some(RenderFault::PresentIdentityExhausted);
                FrameOutput::Texture(TextureHandle::nonfresh(
                    self.context.device.clone(),
                    self.context.queue.clone(),
                    self.present_view.clone(),
                    CaptureGeometry::new(FRAME_W, FRAME_H),
                    self.last_present_token,
                    self.last_present_valid,
                    Arc::clone(&self.present_gate),
                    self.last_render_fault,
                ))
            }
            PresentSubmit::Retired => {
                self.last_render_fault = Some(RenderFault::PresentRetired);
                FrameOutput::Texture(TextureHandle::nonfresh(
                    self.context.device.clone(),
                    self.context.queue.clone(),
                    self.present_view.clone(),
                    CaptureGeometry::new(FRAME_W, FRAME_H),
                    self.last_present_token,
                    self.last_present_valid,
                    Arc::clone(&self.present_gate),
                    self.last_render_fault,
                ))
            }
        }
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
        let fixed_textures = [
            &self.scene_texture,
            &self.frame_textures[0],
            &self.frame_textures[1],
            &self.present_texture,
            &self.chrome_texture,
            &self.minimap_texture,
        ]
        .into_iter()
        .map(logical_texture_bytes)
        .fold(0usize, usize::saturating_add);
        let fixed_buffers = [
            self.chrome_vertex_buf.size(),
            self.minimap_vertex_buf.size(),
        ]
        .into_iter()
        .map(|bytes| usize::try_from(bytes).expect("GPU buffer sizes fit usize"))
        .fold(0usize, usize::saturating_add);
        let nav_target = self
            .nav_target
            .as_ref()
            .map(|target| logical_texture_bytes(&target._texture))
            .unwrap_or_default();
        let assets = self
            .context
            .assets
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let (context_cpu, context_gpu) = assets.render_bytes();
        drop(assets);
        // Process snapshot: callers count this row once, not once per head.
        // Never wait for a peer's leased scene merely to sample its bytes.
        let scene_vertices = SCENE_VERTEX_BYTES.load(std::sync::atomic::Ordering::Acquire);
        let scene_uniforms = usize::from(scene_vertices != 0) * 16;
        RenderBytes {
            capture: self.scene_mesh.retained_bytes(),
            nav_vertices: self.nav_mesh.vertices_capacity_bytes(),
            nav_quads: self.nav_mesh.quads_capacity_bytes(),
            nav_edges: self.nav_mesh.edges_capacity_bytes(),
            gpu_fixed_textures: fixed_textures,
            gpu_fixed_buffers: fixed_buffers,
            gpu_vertex_live: scene_vertices,
            gpu_vertex_retired: 0,
            gpu_nav_target: nav_target,
            gpu_nav_vertices: self
                .nav_target
                .as_ref()
                .map_or(0, |target| target.vertex_capacity),
            gpu_retained_present: self.present_gate.retained_present_bytes(),
            gpu_upload_scratch: self
                .chrome_rgba
                .capacity()
                .saturating_add(self.minimap_rgba.capacity())
                .saturating_add(self.overlay_coverage.capacity()),
            // The workspace's Rust descriptors also moved out of each head.
            // Its static mutex/Option storage exists even before first use.
            context_cpu: context_cpu
                + std::mem::size_of_val(&GPU_SCENE_LOCK)
                + std::mem::size_of_val(&GPU_HEADS),
            context_gpu: context_gpu + scene_uniforms,
            scalar_state: std::mem::size_of::<Self>(),
            ..RenderBytes::default()
        }
    }

    fn kind(&self) -> BackendKind {
        BackendKind::Gpu
    }
}

impl Drop for GpuBackend {
    fn drop(&mut self) {
        self.present_gate.retire();
        if GPU_HEADS.fetch_sub(1, std::sync::atomic::Ordering::AcqRel) == 1 {
            let mut workspace = GPU_SCENE_LOCK
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            // A new head can register while this drop waits for the lock.
            if GPU_HEADS.load(std::sync::atomic::Ordering::Acquire) == 0 {
                *workspace = None;
                SCENE_VERTEX_BYTES.store(0, std::sync::atomic::Ordering::Release);
            }
        }
    }
}
/// Return the logical payload of a texture, independent of whether the
/// optional native-allocation profiler is enabled.
pub(super) fn logical_texture_bytes(texture: &wgpu::Texture) -> usize {
    let bytes_per_block = u64::from(
        texture
            .format()
            .block_copy_size(None)
            .expect("GPU texture format has a known block size"),
    );
    let (block_width, block_height) = texture.format().block_dimensions();
    let bytes = (0..texture.mip_level_count())
        .try_fold(0u64, |total, mip| {
            let width = u64::from((texture.width() >> mip).max(1).div_ceil(block_width));
            let height = u64::from((texture.height() >> mip).max(1).div_ceil(block_height));
            let layers = if texture.dimension() == wgpu::TextureDimension::D3 {
                u64::from((texture.depth_or_array_layers() >> mip).max(1))
            } else {
                u64::from(texture.depth_or_array_layers())
            };
            total.checked_add(
                width
                    .checked_mul(height)?
                    .checked_mul(layers)?
                    .checked_mul(bytes_per_block)?
                    .checked_mul(u64::from(texture.sample_count()))?,
            )
        })
        .expect("GPU texture logical byte size fits u64");
    usize::try_from(bytes).expect("GPU texture logical byte size fits usize")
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

/// Test helper: allocate + fill chrome RGBA (production reuses `chrome_rgba`
/// via [`fill_draw_area_rgba`]). When the scene was rendered, the scene
/// window — the fixed rect x∈[4,516), y∈[4,338) — takes overlay alpha from
/// the coverage byte: 255 is opaque chrome (minimenu black bars stay black),
/// 0 is the 3D hole, 1..=254 is translucent nav paint over the scene. Outside
/// the scene window the chrome is opaque; with no scene (title screen) the
/// whole frame is opaque. When `punch_minimap` is set, the 172×156 minimap
/// rect is alpha 0 so the separate minimap layer composites through.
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
        scene_ready,
        punch_minimap,
        bytes_per_row,
        &mut bytes,
    );
    bytes
}

/// Compare visible viewport RGBA with the retained upload buffer. Alpha
/// matches `fill_draw_area_rgba`: coverage while `scene_ready`, else opaque
/// sealed chrome. RGB under zero coverage is immaterial; coverage / sealed
/// RGB changes still invalidate.
#[inline(always)]
fn pack_rgb_alpha(rgb: i32, alpha: u8) -> [u8; 4] {
    [
        ((rgb >> 16) & 0xff) as u8,
        ((rgb >> 8) & 0xff) as u8,
        (rgb & 0xff) as u8,
        alpha,
    ]
}

fn scene_overlay_changed(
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

fn fill_draw_area_rgba(
    draw_area: &PixMap,
    coverage: &[u8],
    scene_ready: bool,
    punch_minimap: bool,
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
        if scene_ready && (4..338).contains(&y) {
            let cov_row = &coverage[(y - 4) * scene_w..(y - 3) * scene_w];
            for (dst, &alpha) in out_px[4..516].iter_mut().zip(cov_row) {
                dst[3] = alpha;
            }
        }
        if punch_minimap && (mm_y0..mm_y1).contains(&y) {
            for dst in &mut out_px[mm_x0..mm_x1] {
                dst[3] = 0;
            }
        }
    }
}

/// Pack `area_map` (172×156 `0x00RRGGBB`) into a padded RGBA8 upload buffer.
fn fill_minimap_rgba(map: &PixMap, bytes_per_row: u32, bytes: &mut Vec<u8>) {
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

#[cfg(test)]
#[path = "gpu_overlay_tests.rs"]
mod overlay_tests;

#[cfg(all(test, feature = "render-test-hooks"))]
#[path = "gpu_retained_tests.rs"]
mod retained_tests;

#[cfg(all(test, feature = "render-test-hooks"))]
#[path = "gpu_compact_vertex_tests.rs"]
mod compact_vertex_tests;

#[cfg(test)]
mod tests {
    use super::{
        draw_area_rgba, freeze_last_scene, should_cls_scene_overlays, FRAME_H, FRAME_W, SCENE_H,
        SCENE_W,
    };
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
        let budget = RenderBudget::new(RenderBudgetLimits::new(
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            3 << 20,
            0,
            0,
        ));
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
        // A newly allocated GPU texture is zero-initialized. Hold it as
        // the frozen scene while changing only the overlay.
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
        backend.minimap_live = false; // loading retains the last minimap
                                      // Same live/frozen scene texture, new overlay pixels, no UI redraw.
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
        // Coverage-only removal must clear even when RGB storage is retained.
        backend.overlay_coverage[1] = 0;
        let FrameOutput::Texture(frame) = backend.finish(&mut r) else {
            panic!("GPU frame");
        };
        assert_eq!(frame.read_back()[first + 1], 0);
        let uploads = backend.chrome_upload_count();
        r.draw_area.pixels[first + 1] = 0xff00ff; // invisible RGB is immaterial
        backend.finish(&mut r);
        assert_eq!(
            backend.chrome_upload_count(),
            uploads,
            "unchanged visible overlay stays lazy"
        );
    }

    /// Empty mesh leaves `scene_ready` false (synthetic main-modal fixture).
    /// The scene window is sealed opaque chrome; modal RGB in `draw_area`
    /// must still force a lazy atlas upload without HUD redraw flags.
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
        // Full-path main-modal: coverage is marked but scene_ready stays false.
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
