//! Panel runner configuration: redraw policy, theme and docking options.

/// Redraw behavior for the event loop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RedrawMode {
    /// Always redraw (`ControlFlow::Poll`).
    Poll,
    /// On-demand redraw (`ControlFlow::Wait`).
    Wait,
    /// Redraw at most `fps` per second using `ControlFlow::WaitUntil`.
    WaitUntil { fps: f32 },
    /// VSync-paced when animating; sleeps on OS events and background deadlines when idle.
    VSync,
}

/// Simple built-in theme applied before the `on_style` callback.
#[derive(Clone, Copy, Debug)]
pub enum Theme {
    Dark,
    Light,
    Classic,
}

/// Docking configuration.
#[derive(Clone, Copy, Debug)]
pub struct DockingConfig {
    /// Enable ImGui docking (sets `ConfigFlags::DOCKING_ENABLE`)
    pub enable: bool,
    /// Automatically create a fullscreen host window + dockspace over main viewport
    pub auto_dockspace: bool,
    /// Flags used for the created dockspace
    pub dockspace_flags: dear_imgui_rs::DockNodeFlags,
    /// Host window flags (for the fullscreen dockspace host)
    pub host_window_flags: dear_imgui_rs::WindowFlags,
    /// Optional host window name (useful to persist ini settings)
    pub host_window_name: &'static str,
}

impl Default for DockingConfig {
    fn default() -> Self {
        use dear_imgui_rs::{DockNodeFlags, WindowFlags};
        Self {
            enable: true,
            auto_dockspace: true,
            dockspace_flags: DockNodeFlags::PASSTHRU_CENTRAL_NODE,
            host_window_flags: WindowFlags::NO_TITLE_BAR
                | WindowFlags::NO_RESIZE
                | WindowFlags::NO_MOVE
                | WindowFlags::NO_COLLAPSE
                | WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS
                | WindowFlags::NO_NAV_FOCUS,
            host_window_name: "DockSpaceHost",
        }
    }
}

/// Panel runner configuration.
pub struct PanelConfig {
    pub window_title: String,
    pub window_size: (f64, f64),
    pub present_mode: wgpu::PresentMode,
    /// Use Mailbox on Wayland if supported. Enable only with paced redraws.
    pub prefer_wayland_mailbox: bool,
    pub clear_color: [f32; 4],
    pub docking: DockingConfig,
    pub ini_filename: Option<std::path::PathBuf>,
    pub restore_previous_geometry: bool,
    pub redraw: RedrawMode,
    /// Optional override for `Io::config_flags` in addition to the docking
    /// flag. If `Some`, it is merged with the docking flag; if `None`, only
    /// docking is applied.
    pub io_config_flags: Option<dear_imgui_rs::ConfigFlags>,
    /// Optional built-in theme to apply at startup (before `on_style`)
    pub theme: Option<Theme>,
}

impl Default for PanelConfig {
    fn default() -> Self {
        Self {
            window_title: "bot".into(),
            window_size: (1280.0, 720.0),
            present_mode: wgpu::PresentMode::Fifo,
            prefer_wayland_mailbox: false,
            clear_color: [0.1, 0.2, 0.3, 1.0],
            docking: DockingConfig::default(),
            ini_filename: None,
            restore_previous_geometry: true,
            redraw: RedrawMode::Poll,
            io_config_flags: None,
            theme: None,
        }
    }
}

pub(super) fn surface_present_mode(
    cfg: &PanelConfig,
    is_wayland: bool,
    modes: &[wgpu::PresentMode],
) -> wgpu::PresentMode {
    if cfg.prefer_wayland_mailbox && is_wayland && modes.contains(&wgpu::PresentMode::Mailbox) {
        wgpu::PresentMode::Mailbox
    } else {
        cfg.present_mode
    }
}

pub(super) fn apply_theme(ctx: &mut dear_imgui_rs::Context, theme: Theme) {
    use dear_imgui_rs::ThemePreset;
    let preset = match theme {
        Theme::Dark => ThemePreset::Dark,
        Theme::Light => ThemePreset::Light,
        Theme::Classic => ThemePreset::Classic,
    };
    let t = dear_imgui_rs::Theme {
        preset,
        ..Default::default()
    };
    t.apply_to_context(ctx);
}
