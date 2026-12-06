//! Content-derived debug command catalog and its Settings-style panel.
//!
//! The panel deliberately owns only UI state.  Admission, target selection,
//! queueing and logging remain in [`Session::send_debug_command`].  Command
//! names and name pickers come from the selected game-data pin; this module
//! does not maintain a second cheat table.

mod command_editor;
mod command_list;
mod confirm_send;
mod name_picker_ui;
mod targets;

use std::sync::Arc;

use api::debug_commands::{DebugCatalog, DebugCommand, DebugName};
use dear_imgui_rs::Ui;
use serde::{Deserialize, Serialize};

use crate::name_picker;
use crate::session::Session;
use crate::theme::{ACCENT, ERROR};

use command_editor::draw_command_editor;
use command_list::{
    clear_selection, default_argument_values, draw_command_groups, draw_saved_commands,
    draw_search_row, refresh_filter_cache,
};
use confirm_send::draw_confirmation;
use name_picker_ui::draw_name_picker;
use targets::{draw_target_controls, draw_target_header};

pub(crate) use confirm_send::request_bulk_send;
pub(crate) use targets::send_block;

const NAME_PICKER_KINDS: &[&str] = &[
    "obj",
    "namedobj",
    "npc",
    "loc",
    "seq",
    "spotanim",
    "interface",
    "stat",
    "varp",
    "inv",
    "idkit",
];
const NAME_PICKER_LIMIT: usize = 40;
const MAX_RECENTS: usize = 8;
const MAX_FAVORITES: usize = 32;
const PICKER_POPUP: &str = "##debug-name-picker";
const CONFIRM_POPUP: &str = "##debug-destructive-confirm";
const CATEGORY_ORDER: &[&str] = &["Account", "Item", "Teleport", "Quest", "Client & Engine"];

/// Persisted command convenience state in [`crate::ui_state::PanelUiState`].
///
/// Entries are wire command names (including `~` for content debugprocs), not
/// formatted invocations.  Arguments are intentionally not persisted: a
/// command may change shape when the selected content pin changes and stale
/// argument values are unsafe to replay.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DebugPanelPrefs {
    /// Most recently successfully queued command names, newest first.
    pub recents: Vec<String>,
    /// Command names pinned by the operator, in insertion order.
    pub favorites: Vec<String>,
}

impl DebugPanelPrefs {
    /// Keep persisted state bounded and remove empty/duplicate entries.
    ///
    /// This is also used when loading old or hand-edited preferences, so a
    /// malformedly large list never becomes a per-frame UI allocation.
    pub fn normalize(&mut self) {
        normalize_names(&mut self.recents, MAX_RECENTS);
        normalize_names(&mut self.favorites, MAX_FAVORITES);
    }

    /// Remember one successfully queued command, newest first.
    pub fn remember_recent(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        self.recents.retain(|entry| entry != name);
        self.recents.insert(0, name.to_string());
        self.recents.truncate(MAX_RECENTS);
    }

    /// Toggle a command pin and return its new pinned state. When full, the
    /// oldest pin is evicted so the newly chosen command is visible.
    pub fn toggle_favorite(&mut self, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        if let Some(index) = self.favorites.iter().position(|entry| entry == name) {
            self.favorites.remove(index);
            false
        } else {
            if self.favorites.len() >= MAX_FAVORITES {
                let remove = self.favorites.len() - (MAX_FAVORITES - 1);
                self.favorites.drain(..remove);
            }
            self.favorites.push(name.to_string());
            true
        }
    }

    pub fn is_favorite(&self, name: &str) -> bool {
        self.favorites.iter().any(|entry| entry == name)
    }
}

fn normalize_names(names: &mut Vec<String>, limit: usize) {
    let mut seen = std::collections::HashSet::with_capacity(names.len().min(limit));
    names.retain(|name| !name.trim().is_empty() && seen.insert(name.clone()));
    names.truncate(limit);
}

/// Which target scope Debug sends use. Mark membership remains in the
/// shared fleet model ([`Session::fleet_model`]); this enum never stores a
/// second mark set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum DebugTargetMode {
    #[default]
    Focused,
    Marked,
}

type TargetRow = (frontend_core::ProfileIdentity, String);

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingSend {
    command_name: String,
    wires: Vec<String>,
    summary: String,
    targets: Vec<TargetRow>,
    /// False for bulk sends that raise state (the maxme rail): the confirm
    /// keeps its accurate wording and never wears destructive styling.
    destructive: bool,
    /// Accurate one-line effect for a non-destructive confirm, if any.
    confirm_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PanelStatus {
    success: bool,
    text: String,
}

/// A catalog identity is a stable pointer/length pair for the generated
/// command slice. Filtered indices are rebuilt only when this or the query
/// changes, rather than cloning the command catalog every frame.
type CatalogKey = (usize, usize);

#[derive(Debug, Clone, PartialEq, Eq)]
enum CommandAction {
    Select(String),
    ToggleFavorite(String),
}

/// Ephemeral ImGui state for the Debug tab.
///
/// Command argument buffers intentionally live here rather than in
/// [`DebugPanelPrefs`].  They are reset whenever the selected command changes
/// or the selected game-data pin changes, preventing stale values from being
/// silently sent to a different content table.
#[derive(Debug, Clone, Default)]
pub struct DebugPanelState {
    search: String,
    selected_command: Option<String>,
    values: Vec<String>,
    picker_arg: Option<usize>,
    picker_query: String,
    picker_anchor: Option<[[f32; 2]; 2]>,
    pending_send: Option<PendingSend>,
    status: Option<PanelStatus>,
    target_mode: DebugTargetMode,
    filter_catalog: Option<CatalogKey>,
    filter_query: String,
    filtered_indices: Vec<usize>,
    selected_catalog: Option<CatalogKey>,
    picker_cached_kind: String,
    picker_cached_query: String,
    picker_hits: Vec<DebugName>,
    picker_rows: name_picker::PickerRows,
    /// Decoded only while the Debug window is open. The selected game facts
    /// never retain this catalog.
    catalog: Option<Arc<DebugCatalog>>,
    catalog_error: Option<String>,
    catalog_profile: Option<usize>,
}

impl DebugPanelState {
    pub(crate) fn catalog(&self) -> Option<&DebugCatalog> {
        self.catalog.as_deref()
    }

    pub(crate) fn catalog_profile(&self) -> Option<usize> {
        self.catalog_profile
    }

    pub(crate) fn set_catalog_profile(&mut self, profile: Option<usize>) {
        self.catalog_profile = profile;
    }

    pub(crate) fn catalog_error(&self) -> Option<&str> {
        self.catalog_error.as_deref()
    }

    pub(crate) fn attach_catalog(&mut self, catalog: Arc<DebugCatalog>) {
        self.catalog = Some(catalog);
        self.catalog_error = None;
        self.filter_catalog = None;
        self.selected_catalog = None;
        self.picker_cached_kind.clear();
        self.picker_cached_query.clear();
        self.picker_hits.clear();
        command_list::reset_selection_state(self);
    }

    pub(crate) fn set_catalog_error(&mut self, error: String) {
        self.catalog = None;
        self.catalog_error = Some(error);
        self.filter_catalog = None;
        self.selected_catalog = None;
        self.filtered_indices.clear();
        command_list::reset_selection_state(self);
    }

    /// Drop the lazily decoded catalog and all command-derived ephemeral
    /// state. Persisted recents/favorites live in [`PanelUiState`] instead.
    pub(crate) fn release_catalog(&mut self) {
        self.catalog = None;
        self.catalog_error = None;
        self.catalog_profile = None;
        self.filter_catalog = None;
        self.selected_catalog = None;
        self.filtered_indices.clear();
        self.picker_cached_kind.clear();
        self.picker_cached_query.clear();
        self.picker_hits.clear();
        command_list::reset_selection_state(self);
    }

    pub(crate) fn clear_target_feedback(&mut self) {
        self.pending_send = None;
        self.status = None;
    }
}

/// Draw the body of the Settings-style Debug tab.
///
/// The containing window and the existing Teleports popup are owned by
/// `app.rs`; the link below only sets `Session::debug_open_teleports`.
pub fn draw(ui: &Ui, session: &mut Session) {
    draw_target_header(ui, session);
    crate::app::panel_member_feedback_line(ui, session, &["debug_panel"]);
    if !session.debug_ui() {
        ui.text_colored(ERROR, "Debug commands require a Local profile.");
        return;
    }
    if let Err(error) = session.ensure_debug_catalog() {
        ui.text_colored(ERROR, format!("Debug catalog unavailable: {error}"));
        return;
    }
    // Clone only the Arc handle: command rows remain borrowed from the
    // lazily attached catalog while the panel's mutable UI state changes.
    let catalog = session.debug_panel.catalog.clone();
    let commands: &[DebugCommand] = catalog.as_deref().map_or(&[], DebugCatalog::commands);

    draw_target_controls(ui, session);
    draw_search_row(ui, session);
    draw_teleports_link(ui, session);
    sync_selected_command(session, commands);

    refresh_filter_cache(&mut session.debug_panel, commands);
    let visible_indices = std::mem::take(&mut session.debug_panel.filtered_indices);
    let search_active = !session.debug_panel.search.trim().is_empty();
    draw_saved_commands(ui, session, commands);

    if let Some(name) = session.debug_panel.selected_command.clone() {
        if let Some(command) =
            command_for_name(commands, &name).filter(|command| !command.production_only)
        {
            draw_command_editor(ui, session, command);
        }
    }

    draw_commands_list(ui, session, commands, &visible_indices, search_active);
    draw_name_picker(ui, session, catalog.as_deref());
    draw_confirmation(ui, session);
    session.debug_panel.filtered_indices = visible_indices;
}

fn draw_teleports_link(ui: &Ui, session: &mut Session) {
    if ui.button("Open Teleports") {
        session.debug_open_teleports = true;
    }
    ui.set_item_tooltip("Open the existing Teleports controls; this tab does not duplicate them.");
}

fn sync_selected_command(session: &mut Session, commands: &[DebugCommand]) {
    let selected_catalog = catalog_key(commands);
    if session.debug_panel.selected_catalog != Some(selected_catalog) {
        session.debug_panel.selected_catalog = Some(selected_catalog);
        clear_selection(session);
    }
    let selected_name = session.debug_panel.selected_command.clone();
    if let Some(name) = selected_name.as_deref() {
        if command_for_name(commands, name).is_none_or(|command| command.production_only) {
            clear_selection(session);
        } else if let Some(command) = command_for_name(commands, name) {
            let expected = command.args.len();
            if session.debug_panel.values.len() != expected {
                session.debug_panel.values = default_argument_values(command);
            }
        }
    }
}

fn draw_commands_list(
    ui: &Ui,
    session: &mut Session,
    commands: &[DebugCommand],
    visible_indices: &[usize],
    search_active: bool,
) {
    ui.separator();
    ui.text_colored(ACCENT, "Commands");
    if visible_indices.is_empty() {
        ui.text_disabled(if commands.is_empty() {
            "No content-derived debug commands are available."
        } else {
            "No commands match the search."
        });
    } else {
        draw_command_groups(ui, session, commands, visible_indices, search_active);
    }
}

fn command_for_name<'a>(commands: &'a [DebugCommand], name: &str) -> Option<&'a DebugCommand> {
    commands.iter().find(|command| command.name == name)
}

fn catalog_key(commands: &[DebugCommand]) -> CatalogKey {
    (commands.as_ptr() as usize, commands.len())
}
