//! Panel application and window-loop errors.

#[cfg(target_os = "linux")]
const GRAPHICS_HELP: &str = "the panel window needs Vulkan: the Vulkan loader \
(libvulkan.so.1) and a Vulkan driver (ICD). Install your GPU's Vulkan driver, or \
mesa-vulkan-drivers for Mesa lavapipe software rendering. BOT_CPU=1 does not help: it only \
draws the game view on the CPU";
#[cfg(windows)]
const GRAPHICS_HELP: &str = "the panel window needs a Direct3D 12 or Vulkan driver; update \
the GPU driver. BOT_CPU=1 does not help: it only draws the game view on the CPU";
#[cfg(target_os = "macos")]
const GRAPHICS_HELP: &str = "the panel window needs Metal. BOT_CPU=1 does not help: it only \
draws the game view on the CPU";
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
const GRAPHICS_HELP: &str = "the panel window needs a Vulkan driver (ICD). BOT_CPU=1 does not \
help: it only draws the game view on the CPU";

/// Panel application or window-loop error.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PanelError {
    #[error("server profile: {0}")]
    ServerProfile(String),
    #[error("event loop error: {0}")]
    EventLoop(#[from] winit::error::EventLoopError),
    #[cfg(feature = "live-harness")]
    #[error("live harness failed: {0}")]
    LiveHarnessFailure(String),
    #[error("memory run failed: {0}")]
    MemoryRunFailure(String),
    #[error("startup failed: {0}")]
    StartupFailure(String),
    #[error("window creation failed: {0}")]
    WindowCreation(#[source] winit::error::OsError),
    #[error("WGPU surface creation failed: {0}; {help}", help = GRAPHICS_HELP)]
    SurfaceCreation(#[source] wgpu::CreateSurfaceError),
    #[error("no suitable WGPU adapter found: {0}; {help}", help = GRAPHICS_HELP)]
    AdapterUnavailable(#[source] wgpu::RequestAdapterError),
    #[error("WGPU device request failed: {0}; {help}", help = GRAPHICS_HELP)]
    DeviceRequest(#[source] wgpu::RequestDeviceError),
    #[error("GPU initialization thread could not start: {0}")]
    GpuThread(#[source] std::io::Error),
    #[error("GPU initialization thread ended without an adapter or device")]
    GpuInitLost,
    #[error("Winit platform operation failed: {0}")]
    Platform(#[from] dear_imgui_winit::WinitPlatformError),
    #[error("Dear ImGui dockspace failed: {0}")]
    Dockspace(#[from] dear_imgui_rs::DockspaceError),
    #[error("WGPU renderer initialization failed: {0}")]
    RendererInit(#[source] dear_imgui_wgpu::RendererError),
    #[error("WGPU renderer frame preparation failed: {0}")]
    FramePrepare(#[source] dear_imgui_wgpu::RendererError),
    #[error("WGPU renderer draw failed: {0}")]
    Render(#[source] dear_imgui_wgpu::RendererError),
    #[error("WGPU surface validation failed while acquiring the next frame")]
    SurfaceValidation,
    #[error("WGPU surface configuration failed: {0}")]
    SurfaceConfiguration(String),
    #[error("WGPU device fault: {0}")]
    GpuFault(String),
}

#[cfg(feature = "render-diagnostics")]
pub(super) fn error_kind(error: &PanelError) -> &'static str {
    match error {
        PanelError::ServerProfile(_)
        | PanelError::StartupFailure(_)
        | PanelError::EventLoop(_)
        | PanelError::MemoryRunFailure(_) => startup_error_kind(error),
        #[cfg(feature = "live-harness")]
        PanelError::LiveHarnessFailure(_) => startup_error_kind(error),
        PanelError::WindowCreation(_)
        | PanelError::SurfaceCreation(_)
        | PanelError::AdapterUnavailable(_)
        | PanelError::DeviceRequest(_)
        | PanelError::GpuThread(_)
        | PanelError::GpuInitLost => gpu_error_kind(error),
        _ => render_error_kind(error),
    }
}

#[cfg(feature = "render-diagnostics")]
fn startup_error_kind(error: &PanelError) -> &'static str {
    match error {
        PanelError::ServerProfile(_) => "server_profile",
        PanelError::StartupFailure(_) => "startup",
        PanelError::EventLoop(_) => "event_loop",
        #[cfg(feature = "live-harness")]
        PanelError::LiveHarnessFailure(_) => "live_harness",
        PanelError::MemoryRunFailure(_) => "memory_run",
        _ => "event_loop",
    }
}

#[cfg(feature = "render-diagnostics")]
fn gpu_error_kind(error: &PanelError) -> &'static str {
    match error {
        PanelError::WindowCreation(_) => "native_window_creation",
        PanelError::SurfaceCreation(_) => "surface_creation",
        PanelError::AdapterUnavailable(_) => "adapter_unavailable",
        PanelError::DeviceRequest(_) => "device_request",
        PanelError::GpuThread(_) => "gpu_thread_start",
        PanelError::GpuInitLost => "gpu_init_lost",
        _ => "gpu_init_lost",
    }
}

#[cfg(feature = "render-diagnostics")]
fn render_error_kind(error: &PanelError) -> &'static str {
    match error {
        PanelError::Platform(_) => "platform",
        PanelError::Dockspace(_) => "dockspace",
        PanelError::RendererInit(_) => "renderer_init",
        PanelError::FramePrepare(_) => "frame_prepare",
        PanelError::Render(_) => "render",
        PanelError::SurfaceValidation => "surface_validation",
        PanelError::SurfaceConfiguration(_) => "surface_configuration",
        PanelError::GpuFault(_) => "gpu_fault",
        _ => "render",
    }
}
