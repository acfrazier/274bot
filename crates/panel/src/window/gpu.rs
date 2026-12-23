//! The panel's GPU handle, window/surface bring-up and per-frame draw path.

use std::sync::mpsc;
use std::sync::Arc;
#[cfg(feature = "render-diagnostics")]
use std::time::Instant;

use dear_imgui_rs as imgui;
use dear_imgui_wgpu as imgui_wgpu;
use frontend_core::lock_order::Mutex;
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

#[cfg(feature = "render-diagnostics")]
use super::window_diagnostics::{UiPaintObservation, WindowDiagnostics};

use super::app::{application_is_active, create_panel_window, Lifecycle, RecreateWindowState};
use super::clamp::fit_new_window;
use super::config::{DockingConfig, PanelConfig};
use super::error::PanelError;
use super::frame::{
    acquired_surface_frame, submit_acquired_frame, CaptureOwners, FrameSubmission, GpuFrame,
    PendingCapture,
};
use super::gpu_state::{
    finish_imgui_state, first_surface, note_adapter_identity, request_gpu, surface_configuration,
    GpuFaultState, ImguiStateInit,
};
use super::shot_state::ShotState;
#[cfg(feature = "render-test-hooks")]
use super::test_hooks;

/// GPU access for the UI body: device/queue plus external-texture
/// registration into the ImGui renderer's texture store.
/// `device()`/`queue()` are the seam later tasks use; the texture-id
/// calls delegate straight to the renderer.
pub struct Gpu<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    renderer: &'a mut imgui_wgpu::WgpuRenderer,
    #[cfg(feature = "render-diagnostics")]
    window_paints: UiPaintObservation,
}

impl<'a> Gpu<'a> {
    pub(crate) fn new(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        renderer: &'a mut imgui_wgpu::WgpuRenderer,
    ) -> Self {
        Self {
            device,
            queue,
            renderer,
            #[cfg(feature = "render-diagnostics")]
            window_paints: UiPaintObservation::default(),
        }
    }

    #[cfg(feature = "render-diagnostics")]
    pub(crate) fn note_main_view_build(&mut self, built: bool) {
        self.window_paints.note_main_view_build(built);
    }

    #[cfg(feature = "render-diagnostics")]
    pub(crate) fn note_rail_presence(&mut self, present: bool) {
        self.window_paints.note_rail_presence(present);
    }

    #[cfg(feature = "render-diagnostics")]
    pub(crate) fn note_rail_build(&mut self, built: bool) {
        self.window_paints.note_rail_build(built);
    }

    #[cfg(feature = "render-diagnostics")]
    fn window_paint_observation(&self) -> UiPaintObservation {
        self.window_paints
    }

    /// Access the WGPU device
    pub fn device(&self) -> &wgpu::Device {
        self.device
    }

    /// Access the default WGPU queue
    pub fn queue(&self) -> &wgpu::Queue {
        self.queue
    }

    pub fn register_texture(&mut self, view: &wgpu::TextureView) -> imgui_wgpu::ExternalTextureId {
        self.renderer
            .register_external_texture(view)
            .expect("panel registers its view with the active renderer")
    }

    /// Unregister a previously registered texture
    pub fn unregister_texture(&mut self, tex_id: imgui_wgpu::ExternalTextureId) {
        self.renderer
            .unregister_external_texture(tex_id)
            .expect("panel unregisters each texture once with its original renderer");
    }
}

pub(super) struct ImguiState {
    pub(super) context: imgui::Context,
    pub(super) platform: dear_imgui_winit::WinitPlatform,
    pub(super) renderer: imgui_wgpu::WgpuRenderer,
    pub(super) base_style: imgui::Style,
}

pub(super) struct AppWindow {
    /// Kept alive to ensure the surface outlives its instance on all backends,
    /// and reused to recreate the surface in place when a session switch invalidates it.
    instance: wgpu::Instance,
    pub(super) device: wgpu::Device,
    pub(super) queue: wgpu::Queue,
    faults: Arc<GpuFaultState>,
    pub(super) window: Arc<Window>,
    surface_desc: wgpu::SurfaceConfiguration,
    surface_copyable: bool,
    surface_needs_configure: bool,
    surface: wgpu::Surface<'static>,
    pub(super) imgui: ImguiState,
    clear_color: wgpu::Color,
    /// Offscreen target for backends whose surface textures cannot be `COPY_SRC`. The imgui pass
    /// renders here (surface format, so the present blit is a legal copy); readback and present
    /// read it. Occluded capture reuses it; COPY_SRC backends allocate a one-off instead.
    offscreen: Option<wgpu::Texture>,
    /// One nonblocking process-budgeted readback owned through mapping.
    pub(super) pending_capture: Option<PendingCapture>,
    /// Monotonic identity of composed window paints; never sampled at
    /// completion time.
    paint_sequence: u64,
    /// Whether the most recent draw pass presented a frame to the swapchain.
    last_frame_presented: bool,
}

/// How often the loop checks a pending GPU bring-up. Only runs until the
/// device exists.
pub(super) const GPU_INIT_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// GPU bring-up in flight: the OS window exists and the event loop keeps
/// pumping while a worker requests the adapter and device. A cold NVIDIA
/// D3D12 device on a hybrid laptop has taken minutes here; blocking the UI
/// thread on it made Windows mark the window Not Responding after ~5 s.
pub(super) struct PendingGpu {
    pub(super) window: Arc<Window>,
    pub(super) ready: mpsc::Receiver<Result<GpuParts, PanelError>>,
}

/// What the worker hands back to the UI thread.
pub(super) struct GpuParts {
    pub(super) instance: wgpu::Instance,
    pub(super) surface: wgpu::Surface<'static>,
    pub(super) adapter: wgpu::Adapter,
    pub(super) device: wgpu::Device,
    pub(super) queue: wgpu::Queue,
    pub(super) faults: Arc<GpuFaultState>,
}

/// Persistent offscreen target for backends whose surface textures cannot be `COPY_SRC`
/// (`copy_texture_to_texture`) is a legal copy.
pub(super) fn make_offscreen(
    device: &wgpu::Device,
    desc: &wgpu::SurfaceConfiguration,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("274 panel shot offscreen"),
        size: wgpu::Extent3d {
            width: desc.width,
            height: desc.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: desc.format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn deferred_readback_message(shots: &Mutex<ShotState>, surface: &str) -> Option<String> {
    let shots = shots.lock().expect("shots lock is never poisoned");
    if shots.wanted.is_empty() {
        return None;
    }
    let labels = shots
        .wanted
        .iter()
        .map(|(label, _)| label.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "[panel] capture readback deferred by surface {surface}: {labels}"
    ))
}

fn report_deferred_readback(shots: &Mutex<ShotState>, surface: &str) {
    if std::env::var("BOT_DEBUG").as_deref() == Ok("1") {
        if let Some(message) = deferred_readback_message(shots, surface) {
            eprintln!("{message}");
        }
    }
}

impl AppWindow {
    pub(super) fn apply_dpi_scale(&mut self, dpi: f32) {
        let base_style = self.imgui.base_style.clone();
        *self.imgui.context.style_mut() = base_style;
        crate::app::apply_ui_scale(self.imgui.context.style_mut(), dpi);
    }

    /// Create the OS window and surface, then hand adapter/device creation
    /// to a worker. [`AppWindow::finish`] completes the stack on the UI
    /// thread once the worker answers.
    pub(super) fn start(
        event_loop: &ActiveEventLoop,
        cfg: &PanelConfig,
        previous: Option<RecreateWindowState>,
        #[cfg(feature = "render-diagnostics")] diagnostics: &mut WindowDiagnostics,
    ) -> Result<PendingGpu, PanelError> {
        let window = {
            let size = winit::dpi::LogicalSize::new(cfg.window_size.0, cfg.window_size.1);
            Arc::new(
                create_panel_window(
                    Window::default_attributes()
                        .with_title(cfg.window_title.clone())
                        .with_inner_size(size),
                    previous,
                    application_is_active,
                    |attributes| event_loop.create_window(attributes),
                    |window| window.set_minimized(true),
                )
                .map_err(PanelError::WindowCreation)?,
            )
        };
        #[cfg(feature = "render-diagnostics")]
        diagnostics.window_created(window.id(), cfg.redraw);
        fit_new_window(&window, event_loop);
        #[cfg(feature = "memory-profile")]
        frontend_core::bench::mark_startup(frontend_core::bench::StartupMark::WindowCreated);
        let (instance, surface, fallbacks) = first_surface(&window)?;
        let (tx, ready) = mpsc::sync_channel(1);
        let worker_window = window.clone();
        std::thread::Builder::new()
            .name("panel-gpu-init".into())
            .spawn(move || {
                let _ = tx.send(request_gpu(instance, surface, worker_window, fallbacks));
            })
            .map_err(PanelError::GpuThread)?;
        Ok(PendingGpu { window, ready })
    }

    pub(super) fn finish(
        window: Arc<Window>,
        parts: GpuParts,
        cfg: &PanelConfig,
        lifecycle: &mut Lifecycle,
    ) -> Result<Self, PanelError> {
        let GpuParts {
            instance,
            surface,
            adapter,
            device,
            queue,
            faults,
        } = parts;
        note_adapter_identity(&adapter);
        let (surface_desc, surface_copyable) =
            surface_configuration(&window, &surface, &adapter, cfg)?;
        let mut surface_needs_configure = true;
        let mut offscreen = None;
        if surface_desc.width > 0 && surface_desc.height > 0 {
            surface.configure(&device, &surface_desc);
            if let Some(msg) = faults.take_device_lost() {
                return Err(PanelError::GpuFault(msg));
            }
            if faults.take_uncaptured().is_none() {
                surface_needs_configure = false;
                if !surface_copyable {
                    offscreen = Some(make_offscreen(&device, &surface_desc));
                }
            }
        }
        if let Some(cb) = lifecycle.on_gpu_init.as_mut() {
            cb(&window, &device, &queue, &surface_desc);
        }
        let imgui = finish_imgui_state(ImguiStateInit {
            window: &window,
            cfg,
            lifecycle,
            device: &device,
            queue: &queue,
            format: surface_desc.format,
        })?;
        #[cfg(feature = "memory-profile")]
        frontend_core::bench::mark_startup(frontend_core::bench::StartupMark::GpuReady);
        Ok(Self {
            instance,
            device,
            queue,
            faults,
            window,
            surface_desc,
            surface_copyable,
            surface_needs_configure,
            surface,
            imgui,
            clear_color: wgpu::Color {
                r: cfg.clear_color[0] as f64,
                g: cfg.clear_color[1] as f64,
                b: cfg.clear_color[2] as f64,
                a: cfg.clear_color[3] as f64,
            },
            offscreen,
            pending_capture: None,
            paint_sequence: 0,
            last_frame_presented: false,
        })
    }

    pub(super) fn surface_fifo_presented(&self) -> bool {
        self.surface_desc.present_mode == wgpu::PresentMode::Fifo && self.last_frame_presented
    }

    pub(super) fn monitor_refresh_fps(&self) -> f32 {
        self.window
            .current_monitor()
            .and_then(|monitor| monitor.refresh_rate_millihertz())
            .map(|mhz| (mhz as f32 / 1000.0).clamp(30.0, 240.0))
            .unwrap_or(60.0)
    }

    fn try_configure_current_surface(&mut self) -> Result<bool, PanelError> {
        let _ = self.faults.take_uncaptured();
        self.surface.configure(&self.device, &self.surface_desc);
        if let Some(msg) = self.faults.take_device_lost() {
            return Err(PanelError::GpuFault(msg));
        }
        Ok(self.faults.take_uncaptured().is_none())
    }

    fn recreate_and_configure_surface(&mut self) -> Result<bool, PanelError> {
        let Ok(fresh_surface) = self.instance.create_surface(Arc::clone(&self.window)) else {
            return Ok(false);
        };
        self.surface = fresh_surface;
        self.try_configure_current_surface()
    }

    fn configure_surface(&mut self, width: u32, height: u32) -> Result<bool, PanelError> {
        if let Some(msg) = self.faults.take_device_lost() {
            return Err(PanelError::GpuFault(msg));
        }
        if width == 0 || height == 0 {
            self.surface_needs_configure = true;
            return Ok(false);
        }
        self.surface_desc.width = width;
        self.surface_desc.height = height;
        let configured = if self.try_configure_current_surface()? {
            true
        } else {
            self.recreate_and_configure_surface()?
        };
        self.surface_needs_configure = !configured;
        if configured && !self.surface_copyable {
            self.offscreen = Some(make_offscreen(&self.device, &self.surface_desc));
        }
        Ok(configured)
    }

    pub(super) fn resize(&mut self, new_size: winit::dpi::PhysicalSize<u32>) {
        let _ = self.configure_surface(new_size.width, new_size.height);
    }

    fn build_gui_frame<F>(
        &mut self,
        gui: &mut F,
        docking: &DockingConfig,
        shots: &Mutex<ShotState>,
        #[cfg(feature = "render-diagnostics")] diagnostics: &mut WindowDiagnostics,
    ) -> Result<bool, PanelError>
    where
        F: FnMut(&imgui::Ui, &mut Gpu) -> bool,
    {
        self.imgui
            .platform
            .prepare_frame(&mut self.imgui.context, &self.window)?;
        let ui = self.imgui.context.frame();
        build_dockspace(ui, docking)?;
        let mut gpu = Gpu {
            device: &self.device,
            queue: &self.queue,
            renderer: &mut self.imgui.renderer,
            #[cfg(feature = "render-diagnostics")]
            window_paints: UiPaintObservation::default(),
        };
        reset_actor_confirmation(shots);
        let exit_requested = gui(ui, &mut gpu);
        #[cfg(feature = "render-diagnostics")]
        diagnostics.record_ui_frame(gpu.window_paint_observation(), Instant::now());
        self.imgui.platform.prepare_render(ui, &self.window)?;
        Ok(exit_requested)
    }

    fn finish_skipped_frame(
        &mut self,
        reconfigure_size: Option<winit::dpi::PhysicalSize<u32>>,
    ) -> Result<bool, PanelError> {
        self.last_frame_presented = false;
        submit_queued_uploads(&self.queue);
        if let Some(size) = reconfigure_size {
            let _ = self.configure_surface(size.width, size.height)?;
        }
        Ok(false)
    }

    pub(super) fn render<F>(
        &mut self,
        gui: &mut F,
        docking: &DockingConfig,
        shots: &Mutex<ShotState>,
        #[cfg(feature = "render-diagnostics")] diagnostics: &mut WindowDiagnostics,
    ) -> Result<bool, PanelError>
    where
        F: FnMut(&imgui::Ui, &mut Gpu) -> bool,
    {
        if let Some(msg) = self.faults.take_device_lost() {
            return Err(PanelError::GpuFault(msg));
        }
        let inner = self.window.inner_size();
        if self.surface_needs_configure && inner.width > 0 && inner.height > 0 {
            let _ = self.configure_surface(inner.width, inner.height)?;
        }
        let _profile_frame = client_adapter::profiling::UI_FRAME.start();
        #[cfg(feature = "memory-profile")]
        let memory_profile_frame = frontend_core::bench::PanelFrameTimer::start();
        #[cfg(feature = "render-diagnostics")]
        let exit_requested = self.build_gui_frame(gui, docking, shots, diagnostics)?;
        #[cfg(not(feature = "render-diagnostics"))]
        let exit_requested = self.build_gui_frame(gui, docking, shots)?;
        let frame = imgui_frame_data(&mut self.imgui.context, &mut self.imgui.renderer)?;
        if exit_requested {
            reconcile_pending_frame(&mut self.imgui.renderer, frame)?;
            return Ok(true);
        }
        if inner.width == 0 || inner.height == 0 || self.surface_needs_configure {
            reconcile_pending_frame(&mut self.imgui.renderer, frame)?;
            return self.finish_skipped_frame(None);
        }
        let next_paint_sequence = self.paint_sequence.checked_add(1);
        let surface_frame = self.surface.get_current_texture();
        let Some(acquired) = acquired_surface_frame(&surface_frame)? else {
            let need_reconfigure = surface_frame_needs_reconfigure(&surface_frame, shots);
            drop(surface_frame);
            reconcile_pending_frame(&mut self.imgui.renderer, frame)?;
            return self.finish_skipped_frame(need_reconfigure.then_some(inner));
        };
        let submission = submit_acquired_frame(
            &mut self.imgui.renderer,
            frame,
            GpuFrame {
                device: &self.device,
                queue: &self.queue,
                clear_color: self.clear_color,
                desc: &self.surface_desc,
                offscreen: self.offscreen.as_ref(),
            },
            acquired,
            CaptureOwners {
                shots,
                pending: &mut self.pending_capture,
                paint_sequence: next_paint_sequence,
            },
        )?;
        self.present_submitted_frame(
            submission,
            surface_frame,
            next_paint_sequence,
            inner,
            #[cfg(feature = "memory-profile")]
            memory_profile_frame,
            #[cfg(feature = "render-diagnostics")]
            diagnostics,
        )?;
        Ok(exit_requested)
    }

    fn present_submitted_frame(
        &mut self,
        submission: FrameSubmission,
        surface_frame: wgpu::CurrentSurfaceTexture,
        next_paint_sequence: Option<u64>,
        inner: winit::dpi::PhysicalSize<u32>,
        #[cfg(feature = "memory-profile")]
        memory_profile_frame: frontend_core::bench::PanelFrameTimer,
        #[cfg(feature = "render-diagnostics")] diagnostics: &mut WindowDiagnostics,
    ) -> Result<(), PanelError> {
        let submitted = !matches!(&submission, &FrameSubmission::Skipped);
        let reconfigure = matches!(surface_frame, wgpu::CurrentSurfaceTexture::Suboptimal(_));
        let presented = present_surface_frame(surface_frame);
        self.last_frame_presented = presented;
        #[cfg(feature = "memory-profile")]
        if presented {
            memory_profile_frame.presented();
        }
        #[cfg(not(feature = "memory-profile"))]
        let _ = presented;
        self.record_submitted_paint(
            submitted,
            next_paint_sequence,
            #[cfg(feature = "render-diagnostics")]
            diagnostics,
        );
        if let Some(msg) = self.faults.take_device_lost() {
            return Err(PanelError::GpuFault(msg));
        }
        if reconfigure {
            let _ = self.configure_surface(inner.width, inner.height)?;
        } else if let Some(msg) = self.faults.take_uncaptured() {
            if std::env::var("BOT_DEBUG").as_deref() == Ok("1") {
                eprintln!("[panel] wgpu uncaptured error during frame: {msg}");
            }
            self.surface_needs_configure = true;
        }
        Ok(())
    }
}

fn reset_actor_confirmation(shots: &Mutex<ShotState>) {
    shots
        .lock()
        .expect("shots lock is never poisoned")
        .reset_actor_display_confirmation();
}

fn reconcile_pending_frame(
    renderer: &mut imgui_wgpu::WgpuRenderer,
    frame: imgui::render::PendingFrame<'_>,
) -> Result<(), PanelError> {
    let _ = renderer
        .reconcile_frame(frame)
        .map_err(PanelError::FramePrepare)?;
    Ok(())
}

fn imgui_frame_data<'ctx>(
    context: &'ctx mut imgui::Context,
    renderer: &mut imgui_wgpu::WgpuRenderer,
) -> Result<imgui::render::PendingFrame<'ctx>, PanelError> {
    let consumer = renderer
        .renderer_consumer()
        .map_err(PanelError::FramePrepare)?;
    context
        .try_render(consumer)
        .map_err(|error| PanelError::FramePrepare(error.into()))
}

fn build_dockspace(ui: &mut imgui::Ui, docking: &DockingConfig) -> Result<(), PanelError> {
    if !docking.enable || !docking.auto_dockspace {
        return Ok(());
    }
    let viewport = ui.main_viewport();
    ui.set_next_window_viewport(viewport.id());
    let pos = viewport.pos();
    let size = viewport.size();
    let flags = docking.dockspace_flags;
    let mut win_flags = docking.host_window_flags;
    if flags.contains(dear_imgui_rs::DockNodeFlags::PASSTHRU_CENTRAL_NODE) {
        win_flags |= dear_imgui_rs::WindowFlags::NO_BACKGROUND;
    }
    ui.window(docking.host_window_name)
        .flags(win_flags)
        .position([pos[0], pos[1]], imgui::Condition::Always)
        .size([size[0], size[1]], imgui::Condition::Always)
        .build(|| build_dockspace_window(ui, docking, flags))
        .transpose()?;
    Ok(())
}

fn build_dockspace_window(
    ui: &imgui::Ui,
    docking: &DockingConfig,
    flags: dear_imgui_rs::DockNodeFlags,
) -> Result<imgui::Id, dear_imgui_rs::DockspaceError> {
    ui.dockspace()
        .root_id(ui.get_id(docking.host_window_name))
        .current_window(ui.content_region_avail().map(|size| size.max(1.0)))
        .flags(flags)
        .build()
}

fn surface_frame_needs_reconfigure(
    surface_frame: &wgpu::CurrentSurfaceTexture,
    shots: &Mutex<ShotState>,
) -> bool {
    match surface_frame {
        wgpu::CurrentSurfaceTexture::Lost => {
            report_deferred_readback(shots, "lost");
            true
        }
        wgpu::CurrentSurfaceTexture::Outdated => {
            report_deferred_readback(shots, "outdated");
            true
        }
        wgpu::CurrentSurfaceTexture::Timeout => {
            report_deferred_readback(shots, "timeout");
            false
        }
        _ => false,
    }
}

fn present_surface_frame(surface_frame: wgpu::CurrentSurfaceTexture) -> bool {
    match surface_frame {
        wgpu::CurrentSurfaceTexture::Success(frame)
        | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
            frame.present();
            #[cfg(feature = "live-harness")]
            crate::qualify::note_frame_presented();
            true
        }
        wgpu::CurrentSurfaceTexture::Occluded => false,
        _ => false,
    }
}

impl AppWindow {
    fn record_submitted_paint(
        &mut self,
        submitted: bool,
        next_paint_sequence: Option<u64>,
        #[cfg(feature = "render-diagnostics")] diagnostics: &mut WindowDiagnostics,
    ) {
        if !submitted {
            return;
        }
        if let Some(sequence) = next_paint_sequence {
            self.paint_sequence = sequence;
            #[cfg(feature = "render-test-hooks")]
            test_hooks::note_submitted_paint();
        }
        #[cfg(feature = "render-diagnostics")]
        diagnostics.submitted_native_paint(next_paint_sequence, Instant::now());
    }
}

fn submit_queued_uploads(queue: &wgpu::Queue) {
    queue.submit([]);
}
