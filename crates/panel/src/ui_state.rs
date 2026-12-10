//! Persisted panel UI prefs (`~/.274bot/panel-ui.json`): last focused
//! profile and per-profile collapsed section maps.
//!
//! The file is the operator preferences the process local-state service
//! owns ([`Preferences`]): the panel reads and writes it only through the
//! session's handle, never by path.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::nav_settings::NavSettings;

use frontend_core::UiPreferences as Preferences;
use serde_json::{Map, Value};

#[derive(Debug, thiserror::Error)]
#[error("panel preferences at {path}: invalid panel preferences: {source}")]
pub struct PanelUiStateError {
    path: PathBuf,
    #[source]
    source: serde_json::Error,
}

impl PanelUiStateError {
    fn new(path: &Path, source: serde_json::Error) -> Self {
        Self {
            path: path.to_path_buf(),
            source,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PanelUiState {
    pub last_focus: Option<String>,
    #[serde(default)]
    pub collapsed: HashMap<String, HashMap<String, bool>>,
    #[serde(default)]
    pub nav: NavSettings,
    /// Per-member rail blit override. Absent = focused folded, others open.
    #[serde(default)]
    pub rail_preview: HashMap<String, bool>,
    /// Global none/GPU/CPU for every slot (General config).
    #[serde(default)]
    pub raster: frontend_core::command::RasterMode,
    /// Global lowmem for every slot. Default true (headless default).
    #[serde(default = "default_true")]
    pub lowmem: bool,
    /// Server revision selected before the process profile is bound.
    /// The default is used when the preference is absent.
    #[serde(default = "default_server_revision")]
    pub server_revision: u16,
    /// Strip collapsing-header order. Empty = [`crate::chrome::HEADING_ORDER`].
    #[serde(default)]
    pub section_order: Vec<String>,
    /// Script Browse category chip order. Unknown categories append at open.
    #[serde(default)]
    pub script_category_order: Vec<String>,
    /// Last directory visited in the out-of-tree Load file browser.
    #[serde(default)]
    pub script_load_last_dir: Option<PathBuf>,
    /// Last directory visited in the catalog-import folder dialog.
    #[serde(default)]
    pub script_catalog_last_dir: Option<PathBuf>,
    /// Read-only parameters preview in the rail (default off).
    #[serde(default)]
    pub show_parameters_rail: bool,
    /// Global capture input pref (General config). Default on.
    #[serde(default = "default_true")]
    pub capture: bool,
    /// Panel strip section visibility. Absent = on (parameters uses
    /// [`Self::show_parameters_rail`]).
    #[serde(default)]
    pub panel_sections: HashMap<String, bool>,
    /// General config collapsible rows closed. Absent = open.
    #[serde(default)]
    pub config_collapsed: HashMap<String, bool>,
    /// Operator acknowledged that other profiles keep running in the background.
    #[serde(default)]
    pub background_bots_ack: bool,
    /// The operator pressed "Don't show again" on the render-all warning.
    /// Absent = ask every time. "Only render focused" itself is never saved.
    #[serde(default)]
    pub render_all_warning_ack: bool,
    /// "sidecar 50 fps": unfocused wall members at 50 fps. Absent = off.
    #[serde(default)]
    pub sidecar_50: bool,
    /// "focused 50 fps": the Game pane's bot at 50 fps. Absent = on, as it
    /// was before the choice was saved.
    #[serde(default = "default_true")]
    pub focused_50: bool,
    /// Panel CRT palette (named theme consts). Absent = amber defaults.
    #[serde(default)]
    pub chrome: crate::theme::ChromeColors,
    /// Remembered answer to the local WalkTo terrain bake warning, shared
    /// with the TUI. Absent or unknown = ask.
    #[serde(default)]
    pub map_bake: frontend_core::MapBakeChoice,
    /// Shared 3D viewport and world residency across slots. Absent or unknown
    /// = active only.
    #[serde(default)]
    pub viewport_residency: frontend_core::ViewportResidency,
    /// Write a per-session log file under `~/.274bot/logs/` (shared with the
    /// TUI as `frontend_core::log_file::SESSION_LOG_KEY`). Absent = off.
    #[serde(default)]
    pub session_log_file: bool,
    /// Fleet window status-column toggles that differ from their defaults
    /// (see `fleet_columns`).
    #[serde(default)]
    pub fleet_columns: HashMap<String, bool>,
    /// The fleet toolbar is open (not folded to its header) in the rail and
    /// the strip's fleet section. Absent = open. Apart from the tile folds.
    #[serde(default = "default_true")]
    pub fleet_toolbar_open: bool,
    /// Debug command recents and favorites. Argument buffers stay ephemeral
    /// because the selected content pin may change command shapes.
    #[serde(default)]
    pub debug_panel: crate::debug_panel::DebugPanelPrefs,
}

/// Panel subsection ids in General config (parameters shares
/// [`PanelUiState::show_parameters_rail`]).
pub const PANEL_SECTION_IDS: &[&str] = &[
    "status",
    "fleet",
    "resource",
    "profile",
    "script",
    "debug",
    "log",
    "parameters",
];

/// Whether a panel strip heading should draw in [`crate::app::panel_window`].
pub fn panel_section_visible(state: &PanelUiState, id: &str) -> bool {
    if id == "parameters" {
        return state.show_parameters_rail;
    }
    state.panel_sections.get(id).copied().unwrap_or(true)
}

/// Write a panel strip heading visibility bit (parameters →
/// `show_parameters_rail`).
pub fn set_panel_section_visible(state: &mut PanelUiState, id: &str, visible: bool) {
    if id == "parameters" {
        state.show_parameters_rail = visible;
    } else {
        state.panel_sections.insert(id.to_string(), visible);
    }
}

fn default_true() -> bool {
    true
}

fn default_server_revision() -> u16 {
    274
}

impl Default for PanelUiState {
    fn default() -> Self {
        Self {
            last_focus: None,
            collapsed: HashMap::new(),
            nav: NavSettings::default(),
            rail_preview: HashMap::new(),
            raster: frontend_core::command::RasterMode::Gpu,
            lowmem: true,
            server_revision: default_server_revision(),
            section_order: Vec::new(),
            script_category_order: Vec::new(),
            script_load_last_dir: None,
            script_catalog_last_dir: None,
            show_parameters_rail: false,
            capture: true,
            panel_sections: HashMap::new(),
            config_collapsed: HashMap::new(),
            background_bots_ack: false,
            render_all_warning_ack: false,
            sidecar_50: false,
            focused_50: true,
            chrome: crate::theme::ChromeColors::default(),
            map_bake: frontend_core::MapBakeChoice::Ask,
            viewport_residency: frontend_core::ViewportResidency::ActiveOnly,
            session_log_file: false,
            fleet_columns: HashMap::new(),
            fleet_toolbar_open: true,
            debug_panel: crate::debug_panel::DebugPanelPrefs::default(),
        }
    }
}

/// Default closed (collapsed) when no persisted entry: script + parameters only.
pub fn default_section_closed(id: &str) -> bool {
    id == "script" || id == "parameters"
}

/// Read panel preferences, returning defaults when the store refuses the document.
pub fn load(preferences: &Preferences) -> Result<PanelUiState, PanelUiStateError> {
    let Ok(document) = preferences.document() else {
        return Ok(PanelUiState::default());
    };
    load_snapshot(&preferences.path(), &document)
}

pub(crate) fn load_snapshot(
    path: &Path,
    document: &Map<String, Value>,
) -> Result<PanelUiState, PanelUiStateError> {
    from_document(document).map_err(|source| PanelUiStateError::new(path, source))
}

pub(crate) fn from_document(
    document: &Map<String, Value>,
) -> Result<PanelUiState, serde_json::Error> {
    let mut state = serde_json::from_value::<PanelUiState>(Value::Object(document.clone()))?;
    state.debug_panel.normalize();
    Ok(state)
}

/// `state` with the previews of the requests still pending laid over it,
/// oldest first, so the newest request of a member decides its value.
pub(crate) fn apply_pending_members<'a>(
    mut state: PanelUiState,
    members: impl IntoIterator<Item = (&'a [String], &'a Option<Value>)>,
) -> PanelUiState {
    let Ok(mut serialized) = serde_json::to_value(&state) else {
        return state;
    };
    let Some(root) = serialized.as_object_mut() else {
        return state;
    };
    for (path, value) in members {
        apply_json_member(root, path, value);
    }
    if let Ok(mut updated) = serde_json::from_value::<PanelUiState>(serialized) {
        updated.debug_panel.normalize();
        state = updated;
    }
    state
}

/// Whether the member at `path` is a remembered launch choice: the server
/// revision and the Game-pane raster and low-memory modes. Such a choice
/// takes effect only when its own write is durable (its owner applies it
/// then), so a pending preview never lays over it.
pub(crate) fn is_launch_choice(path: &[String]) -> bool {
    matches!(
        path.first().map(String::as_str),
        Some("raster" | "lowmem" | "server_revision")
    )
}

/// The panel view after a change: the `saved` panel preferences (the latest
/// durable document, or what an unreadable store loads before any was
/// adopted) with the previews of the requests still `pending` laid over
/// them (oldest first, so the newest of a member wins). What the panel does
/// not read from the document stays as `current` has it: the saved choices
/// the core owns (draw switches, bake choice, notices, session file, walk
/// grants, the special-areas overlay and the manual-walk pause) and the
/// server revision (its owner follows it). The remembered raster and memory
/// mode follow the saved value while no bot is focused (`bot_focused`
/// false); with a bot focused the controls show that bot's own saved modes,
/// so they stay. A member this does not name follows the saved value, so a
/// new panel-owned member is rebased by default.
pub(crate) fn rebased<'a>(
    current: &PanelUiState,
    saved: PanelUiState,
    pending: impl IntoIterator<Item = (&'a [String], &'a Option<Value>)>,
    bot_focused: bool,
) -> PanelUiState {
    let next = apply_pending_members(
        saved,
        pending
            .into_iter()
            .filter(|(path, _)| !is_launch_choice(path)),
    );
    let nav = NavSettings {
        allow_teleports: current.nav.allow_teleports,
        allow_wilderness: current.nav.allow_wilderness,
        allow_bank_fetch: current.nav.allow_bank_fetch,
        allow_prereq_dialogue: current.nav.allow_prereq_dialogue,
        allow_quest_start: current.nav.allow_quest_start,
        allow_danger_zones: current.nav.allow_danger_zones,
        script_scope_notice_ack: current.nav.script_scope_notice_ack,
        show_special_areas: current.nav.show_special_areas,
        pause_script_on_manual_walk_abort: current.nav.pause_script_on_manual_walk_abort,
        ..next.nav
    };
    let (raster, lowmem) = if bot_focused {
        (current.raster, current.lowmem)
    } else {
        (next.raster, next.lowmem)
    };
    PanelUiState {
        capture: current.capture,
        sidecar_50: current.sidecar_50,
        focused_50: current.focused_50,
        map_bake: current.map_bake,
        viewport_residency: current.viewport_residency,
        session_log_file: current.session_log_file,
        background_bots_ack: current.background_bots_ack,
        render_all_warning_ack: current.render_all_warning_ack,
        raster,
        lowmem,
        server_revision: current.server_revision,
        nav,
        ..next
    }
}

fn apply_json_member(root: &mut Map<String, Value>, path: &[String], value: &Option<Value>) {
    let Some((leaf, parents)) = path.split_last() else {
        return;
    };
    let mut object = root;
    for parent in parents {
        let entry = object
            .entry(parent.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        object = entry
            .as_object_mut()
            .expect("a preference path parent was made an object");
    }
    match value {
        Some(value) => {
            object.insert(leaf.clone(), value.clone());
        }
        None => {
            object.remove(leaf);
        }
    }
}
