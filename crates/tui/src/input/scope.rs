use frontend_core::{FleetOrder, MemoryNotice};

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
            Pane::Drawer => "Logs",
            Pane::Detail => self.screen.label(),
        }
    }

    /// The command group of the focused pane (listed first in the palette).
    pub fn key_scope_group(&self) -> Group {
        match self.key_focus {
            Pane::Fleet => Group::Fleet,
            Pane::Drawer => Group::Logs,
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

    /// The keys of [`Self::key_scope`], for the footer.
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
    if app.settings_state.folder_editing {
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

fn fleet_log_hints(app: &TuiApp, scope: &str) -> Option<&'static str> {
    match scope {
        "Fleet filter" => Some("type: name, wN, state · Up/Down move · Enter keep · Esc clear"),
        "Fleet" if app.fleet_model.order() == FleetOrder::LoadOrder => {
            Some("Up/Down move · Alt-Up/Down reorder · Enter select · Space select row · / filter · s sort · m log in · U log out (marked, else loaded shown; asks first) · W world · N new profile")
        }
        "Fleet" => Some("Up/Down move · Enter select · Space select row · / filter · s sort · m log in · U log out (marked, else loaded shown; asks first) · W world · N new profile"),
        "Log search" => Some("type to search · Enter done · Esc done"),
        "Log drawer" | "Logs" => {
            Some("/ search · v level · s source · b scope · f follow · Up/Down scroll · w save")
        }
        _ => None,
    }
}

fn detail_hints(app: &TuiApp, scope: &str) -> Option<&'static str> {
    match scope {
        "Map search" => Some("name or x,z,plane · Up/Down results · Enter jump · Esc close"),
        "Overview" if app.memory.is_some_and(MemoryNotice::can_relog) => {
            Some("i log in · u log out · r Relog now · x remove · o settings · l loadouts · w manual walk")
        }
        "Overview" => Some("i log in · u log out · x remove · o settings · l loadouts · w manual walk"),
        "Map" => {
            Some("arrows pan · +/- zoom · v radar · Enter select/walk · / search · g group · t teleport · Esc back")
        }
        "Chat" if app.chat_data.is_modal_open() => {
            Some("Up/Down choose · Space/Enter answer · p paint/chat")
        }
        "Chat" => Some("p paint/chat · 1-9 paint buttons · Up/Down/Enter paint button"),
        _ => None,
    }
}

fn script_scope_hint(scope: &str) -> &'static str {
    match scope {
        #[cfg(any(feature = "js", feature = "luau"))]
        "Script: load file" => "Up/Down · Enter open · Esc close",
        #[cfg(feature = "js")]
        "Script: load failures" => "Up/Down pick · PgUp/PgDn text · Esc or Enter close",
        "Script: catalog folder" => "Up/Down · Enter open · Esc not now",
        "Script: Browse" => "Up/Down pick · Enter or Esc closes, the pick stays",
        #[cfg(feature = "js")]
        "Script" => {
            "b browse · t start · P pause · e stop · f load · v params · R reload · T/E all"
        }
        #[cfg(all(feature = "luau", not(feature = "js")))]
        "Script" => "b browse · t start · P pause · e stop · f load · v params · T/E all",
        #[cfg(not(any(feature = "js", feature = "luau")))]
        "Script" => "b browse · t start · P pause · e stop · v params · T/E all",
        _ => "",
    }
}
