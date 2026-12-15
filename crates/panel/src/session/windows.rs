//! One-shot **open-and-focus** for the panel's non-toggle window openers
//! (Profiles, General config, Nav config, Loadouts, Script prefs, Log,
//! Fleet, Debug, Browse, Load script, Import catalog, Fleet's WalkTo).
//!
//! Every click of such an opener calls [`Session::open_window`]: a closed
//! window opens with its usual first placement and docking, an open one is
//! raised and focused (its dock tab selected). The focus is requested once
//! and consumed by the target's next `Begin` ([`Session::take_window_focus`]),
//! never applied every frame. Toggles (WalkTo button, MultiBox, Grid) and
//! popups do not use it.

use super::Session;

/// A window that a non-toggle opener opens and focuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelWindow {
    Profiles,
    GeneralConfig,
    NavConfig,
    Loadouts,
    Quester,
    Servers,
    ScriptPrefs,
    Log,
    Fleet,
    Debug,
    Browse,
    #[cfg(any(feature = "js", feature = "luau"))]
    LoadScript,
    #[cfg(feature = "js")]
    ImportCatalog,
    WalkTo,
}

impl PanelWindow {
    #[cfg(feature = "js")]
    pub const ALL: [PanelWindow; 14] = [
        PanelWindow::Profiles,
        PanelWindow::GeneralConfig,
        PanelWindow::NavConfig,
        PanelWindow::Loadouts,
        PanelWindow::Quester,
        PanelWindow::Servers,
        PanelWindow::ScriptPrefs,
        PanelWindow::Log,
        PanelWindow::Fleet,
        PanelWindow::Debug,
        PanelWindow::Browse,
        PanelWindow::LoadScript,
        PanelWindow::ImportCatalog,
        PanelWindow::WalkTo,
    ];

    #[cfg(all(not(feature = "js"), feature = "luau"))]
    pub const ALL: [PanelWindow; 13] = [
        PanelWindow::Profiles,
        PanelWindow::GeneralConfig,
        PanelWindow::NavConfig,
        PanelWindow::Loadouts,
        PanelWindow::Quester,
        PanelWindow::Servers,
        PanelWindow::ScriptPrefs,
        PanelWindow::Log,
        PanelWindow::Fleet,
        PanelWindow::Debug,
        PanelWindow::Browse,
        PanelWindow::LoadScript,
        PanelWindow::WalkTo,
    ];

    #[cfg(not(any(feature = "js", feature = "luau")))]
    pub const ALL: [PanelWindow; 12] = [
        PanelWindow::Profiles,
        PanelWindow::GeneralConfig,
        PanelWindow::NavConfig,
        PanelWindow::Loadouts,
        PanelWindow::Quester,
        PanelWindow::Servers,
        PanelWindow::ScriptPrefs,
        PanelWindow::Log,
        PanelWindow::Fleet,
        PanelWindow::Debug,
        PanelWindow::Browse,
        PanelWindow::WalkTo,
    ];

    /// The stable ImGui window name its `Begin` uses (the `###` part keeps
    /// Fleet's identity), so focus and docking find the same window.
    pub const fn title(self) -> &'static str {
        match self {
            PanelWindow::Profiles
            | PanelWindow::GeneralConfig
            | PanelWindow::NavConfig
            | PanelWindow::Loadouts
            | PanelWindow::Quester
            | PanelWindow::Servers => self.config_window_title(),
            PanelWindow::ScriptPrefs | PanelWindow::Log | PanelWindow::Fleet => {
                self.tool_window_title()
            }
            PanelWindow::Debug | PanelWindow::Browse => self.debug_browse_title(),
            #[cfg(any(feature = "js", feature = "luau"))]
            PanelWindow::LoadScript => "Load script",
            #[cfg(feature = "js")]
            PanelWindow::ImportCatalog => "Import rs2b0t catalog",
            PanelWindow::WalkTo => "WalkTo",
        }
    }

    const fn config_window_title(self) -> &'static str {
        match self {
            PanelWindow::Profiles => "Profiles",
            PanelWindow::GeneralConfig => "General config",
            PanelWindow::NavConfig => "Nav config",
            PanelWindow::Loadouts => "Loadouts",
            PanelWindow::Quester => "Quester###quester-window",
            PanelWindow::Servers => "Servers",
            _ => unreachable!(),
        }
    }

    const fn tool_window_title(self) -> &'static str {
        match self {
            PanelWindow::ScriptPrefs => "Script prefs",
            PanelWindow::Log => "Log",
            PanelWindow::Fleet => "Fleet###fleet-window",
            _ => unreachable!(),
        }
    }

    const fn debug_browse_title(self) -> &'static str {
        match self {
            PanelWindow::Debug => "Debug",
            PanelWindow::Browse => crate::script_picker::BROWSE_WINDOW_TITLE,
            _ => unreachable!(),
        }
    }
}

impl Session {
    fn window_open_flag(&mut self, window: PanelWindow) -> &mut bool {
        match window {
            PanelWindow::Profiles
            | PanelWindow::GeneralConfig
            | PanelWindow::NavConfig
            | PanelWindow::Loadouts
            | PanelWindow::Quester
            | PanelWindow::Servers => self.config_window_flag(window),
            PanelWindow::ScriptPrefs | PanelWindow::Log | PanelWindow::Fleet => {
                self.tool_window_flag(window)
            }
            PanelWindow::Debug | PanelWindow::Browse => self.debug_browse_flag(window),
            #[cfg(any(feature = "js", feature = "luau"))]
            PanelWindow::LoadScript => &mut self.script_load_open,
            #[cfg(feature = "js")]
            PanelWindow::ImportCatalog => &mut self.rs2b0t_catalog_open,
            PanelWindow::WalkTo => &mut self.walkto_open,
        }
    }

    fn config_window_flag(&mut self, window: PanelWindow) -> &mut bool {
        match window {
            PanelWindow::Profiles => &mut self.wall.chooser_open,
            PanelWindow::GeneralConfig => &mut self.global_settings_open,
            PanelWindow::NavConfig => &mut self.nav_settings_open,
            PanelWindow::Loadouts => &mut self.loadouts_open,
            PanelWindow::Quester => &mut self.quester_open,
            PanelWindow::Servers => &mut self.servers_open,
            _ => unreachable!(),
        }
    }

    fn tool_window_flag(&mut self, window: PanelWindow) -> &mut bool {
        match window {
            PanelWindow::ScriptPrefs => &mut self.script_prefs_open,
            PanelWindow::Log => &mut self.log_window_open,
            PanelWindow::Fleet => &mut self.fleet_open,
            _ => unreachable!(),
        }
    }

    fn debug_browse_flag(&mut self, window: PanelWindow) -> &mut bool {
        match window {
            PanelWindow::Debug => &mut self.debug_panel_open,
            PanelWindow::Browse => &mut self.script_browse_open,
            _ => unreachable!(),
        }
    }

    /// Open `window` and ask for its focus once. Returns whether it was
    /// closed, so the caller initialises its dialog or draft only then: a
    /// click on an already-open window only brings it forward.
    pub fn open_window(&mut self, window: PanelWindow) -> bool {
        let opened = !std::mem::replace(self.window_open_flag(window), true);
        self.request_window_focus(window);
        opened
    }

    /// Bring `window` forward at its next `Begin` (once). A later request
    /// replaces an earlier one: only one window can hold the focus.
    pub fn request_window_focus(&mut self, window: PanelWindow) {
        self.window_focus = Some(window);
    }

    /// Consume a pending focus request for `window`; call immediately
    /// before its `Begin` and focus it when this returns true.
    pub fn take_window_focus(&mut self, window: PanelWindow) -> bool {
        if self.window_focus == Some(window) {
            self.window_focus = None;
            return true;
        }
        false
    }
}
