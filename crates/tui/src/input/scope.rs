use frontend_core::MemoryNotice;

use crate::app::TuiApp;
use crate::commands::Group;
use crate::layout::{Pane, Screen};
use crate::overlay::Modal;

use super::screen_group;

impl TuiApp {
    /// The pane the keyboard points at, as help sections name it.
    pub fn key_scope_context(&self) -> &'static str {
        if self.modal == Some(Modal::Manual) {
            return "Manual walk";
        }
        match self.key_focus {
            Pane::Fleet => "Fleet",
            Pane::Drawer => "Log",
            Pane::View => "View",
            Pane::Detail => self.screen.label(),
        }
    }

    /// The command group of the focused pane (listed first in the palette).
    pub fn key_scope_group(&self) -> Group {
        match self.key_focus {
            Pane::Fleet => Group::Fleet,
            Pane::Drawer => Group::Logs,
            Pane::View => Group::View,
            Pane::Detail => screen_group(self.screen),
        }
    }

    /// The keyboard scope the footer always shows: popup, overlay, text
    /// field or pane.
    pub fn key_scope(&self) -> &'static str {
        if let Some(scope) = popup_scope(self) {
            return scope;
        }
        pane_scope(self)
    }

    /// Whether a popup, overlay or settings pane owns the keyboard (its own
    /// hint text names the keys; a pane's keys come from the keybar's list).
    pub(crate) fn key_scope_is_popup(&self) -> bool {
        popup_scope(self).is_some()
    }

    /// The hint text of [`Self::key_scope`] when it is not a pane's keybar
    /// list: a popup, an overlay or a text field.
    pub fn key_hints(&self) -> &'static str {
        if let Some(hints) = popup_hints(self) {
            return hints;
        }
        scope_hints(self)
    }
}

fn popup_scope(app: &TuiApp) -> Option<&'static str> {
    if let Some(scope) = data_popup_scope(app) {
        return Some(scope);
    }
    if app.settings_state.open {
        return Some("Settings");
    }
    if let Some(modal) = &app.modal {
        return Some(modal.scope());
    }
    script_popup_scope(app)
}

fn data_popup_scope(app: &TuiApp) -> Option<&'static str> {
    if app.params_state.open {
        return Some("Parameters");
    }
    if app.loadouts_state.open {
        return Some("Loadouts");
    }
    if app.servers_state.open {
        return Some("Servers");
    }
    None
}

fn script_popup_scope(app: &TuiApp) -> Option<&'static str> {
    #[cfg(any(feature = "js", feature = "luau"))]
    if app.script_load_open {
        return Some("Script: load file");
    }
    #[cfg(feature = "js")]
    {
        if app.rs2b0t_catalog_open {
            return Some("Script: catalog folder");
        }
        if app.script_failures_open {
            return Some("Script: load failures");
        }
    }
    if app.script_browse_open {
        return Some("Script: Browse");
    }
    None
}

fn pane_scope(app: &TuiApp) -> &'static str {
    match app.key_focus {
        Pane::Fleet if app.table.editing => "Fleet filter",
        Pane::Fleet => "Fleet",
        Pane::Drawer if app.log.editing => "Log search",
        Pane::Drawer => "Log drawer",
        Pane::View if app.map_search_open => "Map search",
        Pane::View => "View",
        Pane::Detail => match app.screen {
            Screen::Map if app.map_search_open => "Map search",
            Screen::Logs if app.log.editing => "Log search",
            screen => screen.label(),
        },
    }
}

fn popup_hints(app: &TuiApp) -> Option<&'static str> {
    if app.params_state.open {
        return Some("Up/Down row · Enter edit · Space toggle · a apply to all · Esc close");
    }
    if app.loadouts_state.open {
        return Some("Up/Down/Tab row · Enter/Space act · type into fields · Esc close");
    }
    if app.settings_state.open {
        return Some(settings_hints(app));
    }
    if let Some(modal) = &app.modal {
        return Some(modal.hints());
    }
    None
}

fn settings_hints(app: &TuiApp) -> &'static str {
    if app.settings_state.folder_editing || app.settings_state.combat_path_editing {
        return "type path · Backspace erase · Enter/Esc finish editing";
    }
    if app.settings_memory.is_some_and(MemoryNotice::can_relog) {
        return "Up/Down row · Enter/Space act · r Relog now · Esc close";
    }
    "Up/Down row · Enter/Space act · Esc close"
}

fn scope_hints(app: &TuiApp) -> &'static str {
    let scope = app.key_scope();
    if let Some(hints) = fleet_log_hints(app, scope) {
        return hints;
    }
    if let Some(hints) = detail_hints(app, scope) {
        return hints;
    }
    script_scope_hint(scope)
}

fn fleet_log_hints(_app: &TuiApp, scope: &str) -> Option<&'static str> {
    match scope {
        "Fleet filter" => Some("type: name, wN, state · Up/Down move · Enter keep · Esc clear"),
        "Log search" => Some("type to search · Enter done · Esc done"),
        _ => None,
    }
}

fn detail_hints(_app: &TuiApp, scope: &str) -> Option<&'static str> {
    match scope {
        "Map search" => Some("name or x,z,plane · Up/Down results · Enter jump · Esc close"),
        _ => None,
    }
}

fn script_scope_hint(scope: &str) -> &'static str {
    match scope {
        #[cfg(any(feature = "js", feature = "luau"))]
        "Script: load file" => "Up/Down · Enter run the row · Esc close",
        #[cfg(feature = "js")]
        "Script: load failures" => "Up/Down pick · PgUp/PgDn text · Esc or Enter close",
        "Script: catalog folder" => "Up/Down · Enter run the row · Esc not now",
        "Script: Browse" => {
            "Up/Down cursor · Enter pick or run the row · / filter · Esc close, the pick stays"
        }
        _ => "",
    }
}
