//! GPU bring-up: backend probing, adapter and device request, and the
//! surface configuration derived from the adapter's capabilities.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use dear_imgui_rs as imgui;
use dear_imgui_rs::ConfigFlags;
use dear_imgui_wgpu as imgui_wgpu;
use pollster::block_on;
use winit::raw_window_handle::HasWindowHandle;
use winit::window::Window;

use super::app::Lifecycle;
use super::config::{apply_theme, surface_present_mode, PanelConfig};
use super::error::PanelError;
use super::font::add_panel_font;
use super::gpu::{Gpu, GpuParts, ImguiState};
use super::ime::attach_platform;

/// Backends to try, in order. `WGPU_BACKEND` pins one set. On Windows,
/// Vulkan first: enumerating D3D12 adapters loads every GPU's D3D12 driver,
/// and on a hybrid laptop a cold NVIDIA D3D12 driver held that for ~140 s
/// even when the Intel GPU was then chosen, while Vulkan answered in 0.3 s.
/// D3D12 stays the fallback for GPUs without a Vulkan driver.
fn backend_attempts() -> Vec<wgpu::Backends> {
    if let Some(backends) = wgpu::Backends::from_env() {
        return vec![backends];
    }
    if cfg!(windows) {
        vec![wgpu::Backends::VULKAN, wgpu::Backends::DX12]
    } else {
        vec![wgpu::Backends::PRIMARY]
    }
}

/// One instance per attempt; the wgpu debug flags follow the environment.
fn instance_for(backends: wgpu::Backends) -> wgpu::Instance {
    wgpu::Instance::new(
        wgpu::InstanceDescriptor {
            backends,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        }
        .with_env(),
    )
}

/// The first attempt that can create a surface for `window`, plus the
/// attempts after it. Runs on the UI thread (macOS requires it there).
pub(super) fn first_surface(
    window: &Arc<Window>,
) -> Result<(wgpu::Instance, wgpu::Surface<'static>, Vec<wgpu::Backends>), PanelError> {
    let mut attempts = backend_attempts();
    loop {
        let instance = instance_for(attempts.remove(0));
        match instance.create_surface(window.clone()) {
            Ok(surface) => return Ok((instance, surface, attempts)),
            Err(error) if attempts.is_empty() => return Err(PanelError::SurfaceCreation(error)),
            Err(_) => {}
        }
    }
}

/// Non-panicking sink for wgpu uncaptured errors and device-lost callbacks.
///
/// Without an explicit handler, wgpu's default uncaptured error callback panics;
/// on Windows session switches (Fast User Switching / RDP disconnect), a panic
/// while a `SurfaceTexture` is live triggers a second panic during `Surface::drop`
/// (`wgpu#8243`: `SwapchainAcquireSemaphore` still in use) and aborts the process.
#[derive(Default)]
pub(super) struct GpuFaultState {
    device_lost: AtomicBool,
    device_lost_message: StdMutex<Option<String>>,
    uncaptured_error: StdMutex<Option<String>>,
}

impl GpuFaultState {
    pub(super) fn record_uncaptured(&self, error: wgpu::Error) {
        let message = error.to_string();
        if let Ok(mut slot) = self.uncaptured_error.lock() {
            if slot.is_none() {
                *slot = Some(message);
            }
        }
    }

    pub(super) fn record_device_lost(&self, reason: wgpu::DeviceLostReason, message: String) {
        if matches!(reason, wgpu::DeviceLostReason::Destroyed) {
            return;
        }
        self.device_lost.store(true, Ordering::Release);
        if let Ok(mut slot) = self.device_lost_message.lock() {
            if slot.is_none() {
                *slot = Some(if message.is_empty() {
                    format!("{reason:?}")
                } else {
                    format!("{reason:?}: {message}")
                });
            }
        }
    }

    pub(super) fn take_device_lost(&self) -> Option<String> {
        if !self.device_lost.load(Ordering::Acquire) {
            return None;
        }
        self.device_lost_message
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
            .or_else(|| Some("device lost".to_owned()))
    }

    pub(super) fn take_uncaptured(&self) -> Option<String> {
        self.uncaptured_error
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }
}

/// Adapter and device for `surface` on one backend.
pub(super) fn adapter_and_device(
    instance: &wgpu::Instance,
    surface: &wgpu::Surface<'static>,
    override_preference: Option<wgpu::PowerPreference>,
) -> Result<(wgpu::Adapter, wgpu::Device, wgpu::Queue, Arc<GpuFaultState>), PanelError> {
    let request_options = panel_adapter_request_options(Some(surface), override_preference);
    let adapter = block_on(instance.request_adapter(&request_options))
        .map_err(PanelError::AdapterUnavailable)?;
    let device_desc = wgpu::DeviceDescriptor {
        label: None,
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        memory_hints: wgpu::MemoryHints::default(),
        ..Default::default()
    };
    let (device, queue) =
        block_on(adapter.request_device(&device_desc)).map_err(PanelError::DeviceRequest)?;
    let faults = Arc::new(GpuFaultState::default());
    let err_faults = Arc::clone(&faults);
    device.on_uncaptured_error(Arc::new(move |error| {
        err_faults.record_uncaptured(error);
    }));
    let lost_faults = Arc::clone(&faults);
    device.set_device_lost_callback(move |reason, message| {
        lost_faults.record_device_lost(reason, message);
    });
    Ok((adapter, device, queue, faults))
}

fn panel_power_preference(
    override_preference: Option<wgpu::PowerPreference>,
) -> wgpu::PowerPreference {
    override_preference.unwrap_or(if cfg!(target_os = "linux") {
        wgpu::PowerPreference::None
    } else {
        wgpu::PowerPreference::LowPower
    })
}

fn panel_adapter_request_options<'a>(
    compatible_surface: Option<&'a wgpu::Surface<'a>>,
    override_preference: Option<wgpu::PowerPreference>,
) -> wgpu::RequestAdapterOptions<'a, 'a> {
    wgpu::RequestAdapterOptions {
        power_preference: panel_power_preference(override_preference),
        compatible_surface,
        force_fallback_adapter: false,
    }
}

/// Adapter and device for `surface`, off the UI thread. When the current
/// backend yields no usable adapter or device, the next attempt gets a
/// fresh instance and surface here (only Windows has a next attempt, and a
/// Win32 window accepts a surface from any thread). Linux keeps the system's
/// adapter order. Other platforms prefer low power to avoid the discrete
/// GPU's cold start on hybrid laptops. `WGPU_POWER_PREF` overrides both.
pub(super) fn request_gpu(
    instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
    window: Arc<Window>,
    fallbacks: Vec<wgpu::Backends>,
) -> Result<GpuParts, PanelError> {
    let override_preference = wgpu::PowerPreference::from_env();
    let mut fallbacks = fallbacks.into_iter();
    let mut attempt = (instance, surface);
    loop {
        let error = match adapter_and_device(&attempt.0, &attempt.1, override_preference) {
            Ok((adapter, device, queue, faults)) => {
                let (instance, surface) = attempt;
                return Ok(GpuParts {
                    instance,
                    surface,
                    adapter,
                    device,
                    queue,
                    faults,
                });
            }
            Err(error) => error,
        };
        let next = fallbacks.by_ref().find_map(|backends| {
            let candidate = instance_for(backends);
            let candidate_surface = candidate.create_surface(window.clone()).ok()?;
            Some((candidate, candidate_surface))
        });
        match next {
            Some(next) => attempt = next,
            None => return Err(error),
        }
    }
}

pub(super) fn note_adapter_identity(adapter: &wgpu::Adapter) {
    #[cfg(feature = "memory-profile")]
    {
        let info = adapter.get_info();
        frontend_core::bench::record_adapter(
            frontend_core::bench::AdapterIdentity::new(
                info.name,
                format!("{:?}", info.backend),
                format!("{:?}", info.device_type),
            )
            .with_driver(info.driver, info.driver_info)
            .with_pci(info.vendor, info.device, info.device_pci_bus_id),
        );
    }
    #[cfg(feature = "live-harness")]
    crate::qualify::note_adapter(adapter);
    if std::env::var("BOT_DEBUG").as_deref() == Ok("1") {
        let info = adapter.get_info();
        eprintln!(
            "[panel] adapter name={} backend={:?} device_type={:?} vendor={:#x} device={:#x}",
            info.name, info.backend, info.device_type, info.vendor, info.device
        );
    }
}

pub(super) fn surface_configuration(
    window: &Window,
    surface: &wgpu::Surface<'static>,
    adapter: &wgpu::Adapter,
    cfg: &PanelConfig,
) -> Result<(wgpu::SurfaceConfiguration, bool), PanelError> {
    let physical_size = window.inner_size();
    let caps = surface.get_capabilities(adapter);
    let preferred_srgb = [
        wgpu::TextureFormat::Bgra8UnormSrgb,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    ];
    let format = preferred_srgb
        .iter()
        .cloned()
        .find(|f| caps.formats.contains(f))
        .or_else(|| caps.formats.first().copied())
        .ok_or_else(|| {
            PanelError::SurfaceConfiguration("surface reports no supported texture formats".into())
        })?;
    let surface_copyable = adapter
        .get_texture_format_features(format)
        .allowed_usages
        .contains(wgpu::TextureUsages::COPY_SRC);
    let surface_usage = if surface_copyable {
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC
    } else {
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST
    };
    let is_wayland = matches!(
        window.window_handle().map(|handle| handle.as_raw()),
        Ok(winit::raw_window_handle::RawWindowHandle::Wayland(_))
    );
    let surface_desc = wgpu::SurfaceConfiguration {
        usage: surface_usage,
        format,
        width: physical_size.width,
        height: physical_size.height,
        present_mode: surface_present_mode(cfg, is_wayland, &caps.present_modes),
        alpha_mode: wgpu::CompositeAlphaMode::Auto,
        view_formats: vec![],
        desired_maximum_frame_latency: 2,
    };
    Ok((surface_desc, surface_copyable))
}

pub(super) fn create_panel_imgui_context() -> imgui::Context {
    #[expect(
        clippy::disallowed_methods,
        reason = "the panel applies its ini policy after context creation"
    )]
    imgui::Context::create()
}

/// Run the owner's GPU shutdown hook with a handle on `renderer`, before
/// the renderer drops, so that the owner can unregister its textures.
pub(super) fn release_renderer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut imgui_wgpu::WgpuRenderer,
    release: &mut dyn FnMut(&mut Gpu),
) {
    let mut gpu = Gpu::new(device, queue, renderer);
    release(&mut gpu);
}

/// Everything [`finish_imgui_state`] needs to build the imgui stack.
pub(super) struct ImguiStateInit<'a> {
    pub(super) window: &'a Arc<Window>,
    pub(super) cfg: &'a PanelConfig,
    pub(super) lifecycle: &'a mut Lifecycle,
    pub(super) device: &'a wgpu::Device,
    pub(super) queue: &'a wgpu::Queue,
    pub(super) format: wgpu::TextureFormat,
}

pub(super) fn finish_imgui_state(init: ImguiStateInit<'_>) -> Result<ImguiState, PanelError> {
    let ImguiStateInit {
        window,
        cfg,
        lifecycle,
        device,
        queue,
        format,
    } = init;
    let mut context = create_panel_imgui_context();
    let _clipboard_ok = crate::clipboard::install_native_clipboard(&mut context);
    configure_ini(&mut context, cfg);
    if let Some(theme) = cfg.theme {
        apply_theme(&mut context, theme);
    }
    if let Some(cb) = lifecycle.on_style.as_mut() {
        cb(&mut context);
    }
    let base_style = context.style().clone();
    crate::app::apply_ui_scale(context.style_mut(), window.scale_factor() as f32);
    let glyphs_present = add_panel_font(&mut context);
    assert!(
        glyphs_present,
        "embedded 3270 font must cover the panel's drawn glyphs"
    );
    let platform = attach_platform(&mut context, window)?;
    let renderer = create_wgpu_renderer(device, queue, format, &mut context)?;
    configure_io_flags(&mut context, cfg);
    Ok(ImguiState {
        context,
        platform,
        renderer,
        base_style,
    })
}

pub(super) fn configure_ini(context: &mut imgui::Context, cfg: &PanelConfig) {
    if cfg.restore_previous_geometry {
        if let Some(path) = &cfg.ini_filename {
            let _ = context.set_ini_filename(Some(path.clone()));
            return;
        }
    }
    let _ = context.set_ini_filename(None::<String>);
}

pub(super) fn create_wgpu_renderer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    format: wgpu::TextureFormat,
    context: &mut imgui::Context,
) -> Result<imgui_wgpu::WgpuRenderer, PanelError> {
    let init_info = imgui_wgpu::WgpuInitInfo::new(device.clone(), queue.clone(), format);
    let mut renderer =
        imgui_wgpu::WgpuRenderer::new(init_info, context).map_err(PanelError::RendererInit)?;
    renderer.set_gamma_mode(if format.is_srgb() {
        imgui_wgpu::GammaMode::Srgb
    } else {
        imgui_wgpu::GammaMode::Linear
    });
    Ok(renderer)
}

pub(super) fn configure_io_flags(context: &mut imgui::Context, cfg: &PanelConfig) {
    let io = context.io_mut();
    let mut flags = io.config_flags();
    if cfg.docking.enable {
        flags.insert(ConfigFlags::DOCKING_ENABLE);
    }
    if let Some(extra) = &cfg.io_config_flags {
        let merged = flags.bits() | extra.bits();
        flags = ConfigFlags::from_bits_retain(merged);
    }
    io.set_config_flags(flags);
    io.set_config_dpi_scale_fonts(false);
    io.set_config_docking_always_tab_bar(false);
}

#[cfg(test)]
mod tests {
    use super::GpuFaultState;

    #[test]
    fn destroyed_device_lost_is_ignored() {
        let faults = GpuFaultState::default();
        faults.record_device_lost(wgpu::DeviceLostReason::Destroyed, "shutdown".to_owned());
        assert!(faults.take_device_lost().is_none());
    }

    #[test]
    fn unexpected_device_lost_latches_and_drains_message() {
        let faults = GpuFaultState::default();
        faults.record_device_lost(
            wgpu::DeviceLostReason::Unknown,
            "DXGI_ERROR_DEVICE_REMOVED".to_owned(),
        );
        let first = faults.take_device_lost().expect("device lost should latch");
        assert!(first.contains("DXGI_ERROR_DEVICE_REMOVED"), "{first}");
        let second = faults
            .take_device_lost()
            .expect("device lost remains latched once set");
        assert_eq!(second, "device lost");
    }

    #[test]
    fn uncaptured_error_records_first_and_drains() {
        let faults = GpuFaultState::default();
        faults.record_uncaptured(wgpu::Error::Internal {
            source: Box::new(std::io::Error::other("surface lost")),
            description: "surface lost".to_owned(),
        });
        faults.record_uncaptured(wgpu::Error::Internal {
            source: Box::new(std::io::Error::other("second")),
            description: "second".to_owned(),
        });
        let captured = faults
            .take_uncaptured()
            .expect("uncaptured error should be recorded");
        assert!(captured.contains("surface lost"), "{captured}");
        assert!(faults.take_uncaptured().is_none());
    }
}
