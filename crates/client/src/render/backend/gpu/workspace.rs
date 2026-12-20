use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock};

use super::ctx::GpuContext;
use super::GpuBackend;
use crate::client::client::Client;
use crate::render::budget::{BudgetCharge, RenderBudget, RenderLimit, RenderResource};
use crate::render::world::SceneMesh;
use crate::render::Renderer;

pub(super) static GPU_SCENE_LOCK: Mutex<Option<SceneVertices>> = Mutex::new(None);
pub(super) static SCENE_VERTEX_BYTES: AtomicUsize = AtomicUsize::new(0);
pub(super) static GPU_HEADS: AtomicUsize = AtomicUsize::new(0);
static NAV_STORAGE_CLAIMED: AtomicBool = AtomicBool::new(false);

pub(super) struct NavStorageClaim;

impl NavStorageClaim {
    pub(super) fn try_claim() -> Option<Self> {
        NAV_STORAGE_CLAIMED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for NavStorageClaim {
    fn drop(&mut self) {
        NAV_STORAGE_CLAIMED.store(false, Ordering::Release);
    }
}

pub(super) struct CaptureScratch {
    pub(super) mesh: SceneMesh,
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

pub(super) fn try_host_capture() -> Result<MutexGuard<'static, CaptureScratch>, RenderLimit> {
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

pub(super) fn current_scene_admission() -> SceneAdmission {
    SCENE_ADMISSION
        .get()
        .map_or(SceneAdmission::Standalone, |admit| admit())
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

pub(super) fn scene_workspace(
    admission: SceneAdmission,
    submit: impl FnOnce() -> SceneSubmit,
) -> SceneSubmit {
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

struct SceneRollback {
    camera: [i32; 5],
    ground: [i32; 2],
    click: bool,
}

pub(super) struct PreparedScene<'a> {
    pub(super) core: &'a mut Client,
    pub(super) renderer: &'a mut Renderer,
    rollback: SceneRollback,
    submitted: bool,
}

impl<'a> PreparedScene<'a> {
    pub(super) fn new(core: &'a mut Client, renderer: &'a mut Renderer) -> Self {
        let world = core.world.as_deref().expect(crate::render::RENDER_WORLD);
        let rollback = SceneRollback {
            camera: [
                core.cam_x,
                core.cam_y,
                core.cam_z,
                core.cam_pitch,
                core.cam_yaw,
            ],
            ground: [world.ground_x, world.ground_z],
            click: world.click,
        };
        Self {
            core,
            renderer,
            rollback,
            submitted: false,
        }
    }

    pub(super) fn mark_submitted(&mut self) {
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
            self.renderer.pix3d.capture = None;
        }
    }
}

pub(super) struct SceneVertices {
    vertex_storage: crate::profiling::Allocation,
    _uniform_storage: crate::profiling::Allocation,
    vertex_budget_charge: Option<BudgetCharge>,
    pub(super) vertex_buf: wgpu::Buffer,
    pub(super) vertex_buf_capacity: usize,
    pub(super) brightness_buf: wgpu::Buffer,
    pub(super) scene_bind_group: wgpu::BindGroup,
}

impl SceneVertices {
    pub(super) fn new(context: &GpuContext) -> Result<Self, RenderLimit> {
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

    pub(super) fn ensure_vertex_buffer(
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
        SCENE_VERTEX_BYTES.store(capacity, Ordering::Release);
        self.vertex_storage = storage;
        if let Some(charge) = next_charge {
            self.vertex_budget_charge = Some(charge);
        }
        Ok(())
    }
}
