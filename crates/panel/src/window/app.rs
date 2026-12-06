//! The panel's winit [`ApplicationHandler`]: window lifecycle, GPU
//! bring-up polling and the redraw control flow.

use std::sync::mpsc::TryRecvError;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dear_imgui_rs as imgui;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

use frontend_core::lock_order::Mutex;

use super::config::{PanelConfig, RedrawMode};
#[cfg(feature = "render-diagnostics")]
use super::error::error_kind;
use super::error::PanelError;
use super::frame::poll_pending_capture;
use super::gpu::{AppWindow, Gpu, PendingGpu, GPU_INIT_POLL};
use super::gpu_state::release_renderer;
use super::shot_state::ShotState;
#[cfg(feature = "render-diagnostics")]
use super::window_diagnostics::WindowDiagnostics;

pub(super) struct RecreateWindowState {
    focused: bool,
    visible: bool,
    minimized: bool,
    occluded: bool,
}

impl RecreateWindowState {
    fn read(window: &Window, occluded: bool) -> Self {
        Self {
            focused: window.has_focus(),
            visible: window.is_visible().unwrap_or(true),
            minimized: window.is_minimized().unwrap_or(false),
            occluded,
        }
    }
}

#[cfg(target_os = "macos")]
fn with_main_thread_marker<T>(
    on_main_thread: impl FnOnce(objc2_foundation::MainThreadMarker) -> T,
) -> Option<T> {
    let main_thread = objc2_foundation::MainThreadMarker::new()?;
    Some(on_main_thread(main_thread))
}

#[cfg(target_os = "macos")]
pub(super) fn application_is_active() -> bool {
    use objc2_app_kit::NSApplication;

    with_main_thread_marker(|main_thread| {
        let application = NSApplication::sharedApplication(main_thread);
        #[expect(
            unused_doc_comments,
            reason = "SAFETY comment for kiss-ai compatibility"
        )]
        /// SAFETY: MainThreadMarker proves this call runs on the main thread.
        unsafe {
            application.isActive()
        }
    })
    .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
pub(super) fn application_is_active() -> bool {
    true
}

pub(super) fn create_panel_window<W, E>(
    mut attributes: WindowAttributes,
    previous: Option<RecreateWindowState>,
    application_active: impl FnOnce() -> bool,
    create: impl FnOnce(WindowAttributes) -> Result<W, E>,
    minimize: impl FnOnce(&W),
) -> Result<W, E> {
    let minimized = if let Some(previous) = previous {
        attributes = attributes
            .with_active(previous.focused && !previous.minimized && !previous.occluded)
            .with_visible(previous.visible);
        previous.minimized
    } else {
        attributes = attributes.with_active(application_active());
        false
    };
    let window = create(attributes)?;
    if minimized {
        minimize(&window);
    }
    Ok(window)
}

/// Lifecycle callbacks: style tweak after the theme, and the GPU-init hook
/// that hands the live `Arc<Window>` to the panel (rail resize path).
pub(super) type StyleCallback = Box<dyn FnMut(&mut imgui::Context)>;
pub(super) type GpuInitCallback =
    Box<dyn FnMut(&Arc<Window>, &wgpu::Device, &wgpu::Queue, &wgpu::SurfaceConfiguration)>;

pub(super) struct Lifecycle {
    pub(super) on_style: Option<StyleCallback>,
    pub(super) on_gpu_init: Option<GpuInitCallback>,
}

struct App<F>
where
    F: FnMut(&imgui::Ui, &mut Gpu) -> bool + 'static,
{
    cfg: PanelConfig,
    window: Option<AppWindow>,
    /// The window exists but its adapter/device are still being requested.
    pub(super) pending: Option<PendingGpu>,
    lifecycle: Lifecycle,
    ui_frame: F,
    on_gpu_shutdown: Box<dyn FnMut(&mut Gpu)>,
    /// Whole-window shot coordination shared with the UI body (the
    /// scenario sink's requests) and the render readback.
    shots: Arc<Mutex<ShotState>>,
    last_wake: Instant,
    occluded: bool,
    #[cfg(feature = "render-diagnostics")]
    diagnostics: WindowDiagnostics,
    /// Why the loop stopped without a window (creation or rebuild failed);
    /// [`run`] returns it, so the process exits non-zero.
    pub(super) failure: Option<PanelError>,
}

impl<F> App<F>
where
    F: FnMut(&imgui::Ui, &mut Gpu) -> bool + 'static,
{
    fn new(
        cfg: PanelConfig,
        lifecycle: Lifecycle,
        shots: Arc<Mutex<ShotState>>,
        on_gpu_shutdown: impl FnMut(&mut Gpu) + 'static,
        ui_frame: F,
    ) -> Self {
        Self {
            cfg,
            window: None,
            pending: None,
            lifecycle,
            ui_frame,
            on_gpu_shutdown: Box::new(on_gpu_shutdown),
            shots,
            last_wake: Instant::now(),
            occluded: false,
            #[cfg(feature = "render-diagnostics")]
            diagnostics: WindowDiagnostics::new(),
            failure: None,
        }
    }

    fn drop_window(&mut self) {
        if let Some(mut window) = self.window.take() {
            release_renderer(
                &window.device,
                &window.queue,
                &mut window.imgui.renderer,
                &mut self.on_gpu_shutdown,
            );
        }
    }

    fn close_window(&mut self, event_loop: &ActiveEventLoop, _reason: &'static str) {
        self.drop_window();
        self.pending = None;
        #[cfg(feature = "render-diagnostics")]
        self.diagnostics.close(_reason);
        event_loop.exit();
    }

    /// Create the window and start its GPU bring-up; the loop keeps pumping
    /// until [`App::poll_gpu`] completes it.
    fn start_gpu(&mut self, event_loop: &ActiveEventLoop, previous: Option<RecreateWindowState>) {
        #[cfg(feature = "render-diagnostics")]
        let start = AppWindow::start(event_loop, &self.cfg, previous, &mut self.diagnostics);
        #[cfg(not(feature = "render-diagnostics"))]
        let start = AppWindow::start(event_loop, &self.cfg, previous);
        match start {
            Ok(pending) => self.pending = Some(pending),
            Err(e) => {
                #[cfg(feature = "render-diagnostics")]
                {
                    self.diagnostics.error(error_kind(&e));
                    self.diagnostics.close("window_start_failed");
                }
                self.failure = Some(e);
                event_loop.exit();
            }
        }
    }

    /// Finish a pending bring-up once the worker answers. Returns whether
    /// it is still pending.
    fn poll_gpu(&mut self, event_loop: &ActiveEventLoop) -> bool {
        let Some(pending) = self.pending.take() else {
            return false;
        };
        let result = match pending.ready.try_recv() {
            Ok(Ok(parts)) => {
                AppWindow::finish(pending.window, parts, &self.cfg, &mut self.lifecycle)
            }
            Ok(Err(e)) => Err(e),
            Err(TryRecvError::Empty) => {
                self.pending = Some(pending);
                return true;
            }
            Err(TryRecvError::Disconnected) => Err(PanelError::GpuInitLost),
        };
        match result {
            Ok(window) => {
                window.window.request_redraw();
                self.window = Some(window);
            }
            Err(e) => {
                #[cfg(feature = "render-diagnostics")]
                {
                    self.diagnostics.error(error_kind(&e));
                    self.diagnostics.close("gpu_initialization_failed");
                }
                self.failure = Some(e);
                event_loop.exit();
            }
        }
        false
    }
}

fn current_os_window_id(
    window: &Option<AppWindow>,
    pending: &Option<PendingGpu>,
) -> Option<WindowId> {
    if let Some(window) = window {
        return Some(window.window.id());
    }
    pending.as_ref().map(|pending| pending.window.id())
}

impl<F> ApplicationHandler for App<F>
where
    F: FnMut(&imgui::Ui, &mut Gpu) -> bool + 'static,
{
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if event_loop.exiting() {
            return;
        }
        if self.window.is_none() && self.pending.is_none() {
            self.start_gpu(event_loop, None);
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if current_os_window_id(&self.window, &self.pending) != Some(window_id) {
            return;
        }
        if let WindowEvent::Occluded(occluded) = &event {
            self.occluded = *occluded;
        }
        if !self.handle_platform_event(event_loop, window_id, &event) {
            return;
        }
        match event {
            WindowEvent::Destroyed => self.close_window(event_loop, "destroyed"),
            WindowEvent::CloseRequested => self.close_window(event_loop, "close_requested"),
            WindowEvent::RedrawRequested => self.handle_redraw_request(event_loop),
            _ => self.handle_other_event(event_loop, event),
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if event_loop.exiting() {
            #[cfg(feature = "render-diagnostics")]
            self.diagnostics.about_to_wait(Instant::now());
            return;
        }
        let pump_now = Instant::now();
        #[cfg(feature = "render-diagnostics")]
        self.diagnostics.about_to_wait(pump_now);
        let render_due = frontend_core::surface::pump_render(pump_now);
        if self.poll_gpu(event_loop) {
            event_loop.set_control_flow(ControlFlow::WaitUntil(earliest(
                Instant::now() + GPU_INIT_POLL,
                render_due,
            )));
            return;
        }
        let readback_pending = self.pump_capture_state();
        let (capture_queued, ui_due) = self.shot_deadlines();
        let pump = PumpState {
            capture_queued,
            readback_pending,
        };
        let deadlines = RedrawDeadline {
            pump_now,
            render_due,
            ui_due,
        };
        if ui_due.is_some_and(|due| due <= pump_now) {
            self.request_redraw_if_windowed();
        }
        match self.cfg.redraw {
            RedrawMode::Poll => self.apply_poll_redraw(event_loop, deadlines),
            RedrawMode::Wait => {
                self.apply_wait_redraw(event_loop, pump, deadlines);
            }
            RedrawMode::WaitUntil { fps } => {
                self.apply_wait_until_redraw(event_loop, fps, readback_pending, deadlines);
            }
        }
    }
}

impl<F> App<F>
where
    F: FnMut(&imgui::Ui, &mut Gpu) -> bool + 'static,
{
    fn handle_platform_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: &WindowEvent,
    ) -> bool {
        let Some(window) = self.window.as_mut() else {
            return true;
        };
        if let Err(error) =
            window
                .imgui
                .platform
                .handle_window_event(&mut window.imgui.context, window_id, event)
        {
            let error = PanelError::Platform(error);
            #[cfg(feature = "render-diagnostics")]
            self.diagnostics.error(error_kind(&error));
            self.failure = Some(error);
            self.close_window(event_loop, "platform_error");
            return false;
        }
        true
    }

    fn handle_redraw_request(&mut self, event_loop: &ActiveEventLoop) {
        let mut need_recreate = false;
        if let Some(window) = self.window.as_mut() {
            #[cfg(feature = "render-diagnostics")]
            let render = window.render(
                &mut self.ui_frame,
                &self.cfg.docking,
                self.shots.as_ref(),
                &mut self.diagnostics,
            );
            #[cfg(not(feature = "render-diagnostics"))]
            let render = window.render(&mut self.ui_frame, &self.cfg.docking, self.shots.as_ref());
            match render {
                Ok(true) => event_loop.exit(),
                Ok(false) if matches!(self.cfg.redraw, RedrawMode::Poll) => {
                    window.window.request_redraw();
                }
                Ok(false) => {}
                Err(e) => {
                    #[cfg(feature = "render-diagnostics")]
                    self.diagnostics.error(error_kind(&e));
                    eprintln!("Render error: {e}; attempting to recover by recreating GPU state");
                    need_recreate = true;
                }
            }
        }
        if need_recreate && !event_loop.exiting() {
            self.recreate_after_render_error(event_loop);
        }
    }

    fn recreate_after_render_error(&mut self, event_loop: &ActiveEventLoop) {
        let previous = self
            .window
            .as_ref()
            .map(|window| RecreateWindowState::read(&window.window, self.occluded));
        self.drop_window();
        #[cfg(feature = "render-diagnostics")]
        self.diagnostics.close("render_error");
        self.start_gpu(event_loop, previous);
    }

    fn handle_other_event(&mut self, _event_loop: &ActiveEventLoop, event: WindowEvent) {
        let Some(window) = self.window.as_mut() else {
            return;
        };
        if let WindowEvent::KeyboardInput { event, .. } = &event {
            if !event.repeat {
                crate::input_capture::add_shifted_key_event(
                    window.imgui.context.io_mut(),
                    &event.logical_key,
                    event.location,
                    event.state == winit::event::ElementState::Pressed,
                );
            }
        }
        match event {
            WindowEvent::Resized(physical_size) => {
                window.resize(physical_size);
                window.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                window.apply_dpi_scale(window.window.scale_factor() as f32);
                let new_size = window.window.inner_size();
                window.resize(new_size);
                window.window.request_redraw();
            }
            _ => {}
        }
    }

    fn pump_capture_state(&mut self) -> bool {
        let mut readback_pending = false;
        if let Some(window) = self.window.as_mut() {
            if poll_pending_capture(&mut window.pending_capture, self.shots.as_ref()) {
                window.window.request_redraw();
            }
            readback_pending = window.pending_capture.is_some();
        }
        readback_pending
    }

    fn shot_deadlines(&self) -> (bool, Option<Instant>) {
        let shots = self.shots.lock().expect("shots lock is never poisoned");
        (shots.capture_pending(), shots.ui_work_deadline)
    }

    fn request_redraw_if_windowed(&self) {
        if let Some(window) = &self.window {
            window.window.request_redraw();
        }
    }

    fn apply_poll_redraw(&mut self, event_loop: &ActiveEventLoop, deadlines: RedrawDeadline) {
        event_loop.set_control_flow(render_deadline_control_flow(
            self.cfg.redraw,
            deadlines.pump_now,
            deadlines.render_due,
            deadlines.ui_due,
        ));
        self.request_redraw_if_windowed();
    }

    fn apply_wait_redraw(
        &mut self,
        event_loop: &ActiveEventLoop,
        pump: PumpState,
        deadlines: RedrawDeadline,
    ) {
        if pump.capture_queued && !pump.readback_pending {
            self.request_redraw_if_windowed();
        }
        event_loop.set_control_flow(if pump.capture_queued || pump.readback_pending {
            ControlFlow::Poll
        } else {
            render_deadline_control_flow(
                self.cfg.redraw,
                deadlines.pump_now,
                deadlines.render_due,
                deadlines.ui_due,
            )
        });
    }

    fn apply_wait_until_redraw(
        &mut self,
        event_loop: &ActiveEventLoop,
        fps: f32,
        readback_pending: bool,
        deadlines: RedrawDeadline,
    ) {
        let frame = Duration::from_secs_f32(1.0f32 / fps.max(1.0));
        let now = Instant::now();
        let mut next_wake = self.last_wake + frame;
        if now >= next_wake {
            self.last_wake = now;
            next_wake = self.last_wake + frame;
            self.request_redraw_if_windowed();
        }
        event_loop.set_control_flow(if readback_pending {
            ControlFlow::Poll
        } else {
            render_deadline_control_flow(
                self.cfg.redraw,
                next_wake,
                deadlines.render_due,
                deadlines.ui_due,
            )
        });
    }
}

/// The earlier of the window's own wake and the render pump's deadline.
fn earliest(wake: Instant, render_due: Option<Instant>) -> Instant {
    render_due.map_or(wake, |due| due.min(wake))
}

#[cfg(target_os = "macos")]
fn macos_event_loop_activate_ignoring_other_apps() -> bool {
    false
}

/// Independent wake deadlines the redraw scheduling consults each pump.
struct RedrawDeadline {
    pump_now: Instant,
    render_due: Option<Instant>,
    ui_due: Option<Instant>,
}

/// Capture work the next pump must not sleep past.
struct PumpState {
    capture_queued: bool,
    readback_pending: bool,
}

/// Poll pumps every loop turn; sleeping modes wake for whichever independent
/// deadline comes first.
fn render_deadline_control_flow(
    redraw: RedrawMode,
    panel_due: Instant,
    render_due: Option<Instant>,
    ui_due: Option<Instant>,
) -> ControlFlow {
    let next_due = match (render_due, ui_due) {
        (Some(render), Some(ui)) => Some(render.min(ui)),
        (render, ui) => render.or(ui),
    };
    match redraw {
        RedrawMode::Poll => ControlFlow::Poll,
        RedrawMode::Wait => next_due.map_or(ControlFlow::Wait, ControlFlow::WaitUntil),
        RedrawMode::WaitUntil { .. } => ControlFlow::WaitUntil(earliest(panel_due, next_due)),
    }
}

fn build_event_loop() -> Result<EventLoop<()>, winit::error::EventLoopError> {
    let mut builder = EventLoop::builder();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        builder.with_activate_ignoring_other_apps(macos_event_loop_activate_ignoring_other_apps());
    }
    builder.build()
}

fn apply_initial_control_flow(event_loop: &EventLoop<()>, cfg: &PanelConfig) {
    match cfg.redraw {
        RedrawMode::Poll => event_loop.set_control_flow(ControlFlow::Poll),
        RedrawMode::Wait => event_loop.set_control_flow(ControlFlow::Wait),
        RedrawMode::WaitUntil { fps } => {
            let frame = Duration::from_secs_f32(1.0f32 / fps.max(1.0));
            event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + frame));
        }
    }
}

/// Run the panel window loop. `ui_frame` is called every frame with the Ui
/// and `Gpu` handle, and returns `true` to end the loop after that frame.
/// `on_gpu_init` fires once the device/queue/surface exist. `on_gpu_shutdown`
/// runs before the renderer is dropped or rebuilt, while its GPU handle is
/// still live. `shots` coordinates whole-window captures.
pub fn run<F>(
    cfg: PanelConfig,
    on_style: impl FnMut(&mut imgui::Context) + 'static,
    on_gpu_init: impl FnMut(&Arc<Window>, &wgpu::Device, &wgpu::Queue, &wgpu::SurfaceConfiguration)
        + 'static,
    on_gpu_shutdown: impl FnMut(&mut Gpu) + 'static,
    shots: Arc<Mutex<ShotState>>,
    ui_frame: F,
) -> Result<(), PanelError>
where
    F: FnMut(&imgui::Ui, &mut Gpu) -> bool + 'static,
{
    let event_loop = match build_event_loop() {
        Ok(event_loop) => event_loop,
        Err(error) => {
            #[cfg(feature = "render-diagnostics")]
            {
                let mut diagnostics = WindowDiagnostics::new();
                diagnostics.error("event_loop");
            }
            return Err(error.into());
        }
    };
    apply_initial_control_flow(&event_loop, &cfg);

    let lifecycle = Lifecycle {
        on_style: Some(Box::new(on_style)),
        on_gpu_init: Some(Box::new(on_gpu_init)),
    };
    let mut app = App::new(cfg, lifecycle, shots, on_gpu_shutdown, ui_frame);
    let run_result = event_loop.run_app(&mut app);
    app.drop_window();
    app.pending = None;
    #[cfg(feature = "render-diagnostics")]
    if run_result.is_err() {
        app.diagnostics.error("event_loop");
    }
    #[cfg(feature = "render-diagnostics")]
    app.diagnostics.close("event_loop_returned");
    run_result?;
    match app.failure.take() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}
