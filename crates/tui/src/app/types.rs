//! View-model enums and the headless [`TuiApp`] panel state.

use std::collections::HashSet;
use std::sync::Arc;

use crossterm::event::KeyEvent;
use ratatui::layout::Rect;

use api::snapshot::{ChatLineView, ChatOptionView, WorldTile};
use frontend_core::ResourceView;
use nav_planner::map::poi::PoiRecord;
use nav_planner::router::Route;
use nav_planner::tile::Tile;
use nav_planner::world::NavWorld;

use crate::arrange::Arrangement;
use crate::chat::{chat_modal_open, ChatAction, ChatState, ChatView};
use crate::commands::Unavailable;
use crate::fleet::FleetState;
use crate::layout::{Pane, Regions, Screen};
use crate::loadouts::LoadoutsState;
use crate::map::MapView;
use crate::overlay::Modal;
use crate::script_params::ParamsState;
use crate::script_shape::BrowseCard;
use crate::servers::ServersState;
use crate::settings::{SettingsEdit, SettingsState};
use crate::vector::radar::RadarState;

/// What the WalkTo pane shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MapMode {
    /// The walkable-tile cell map.
    #[default]
    Cells,
    /// The phosphor radar in the map pane.
    Radar,
    /// The radar without the map buttons/legend, and with status hidden.
    RadarFull,
}

impl MapMode {
    /// `v`: cells → radar → full-body radar → cells.
    pub fn next(self) -> Self {
        match self {
            MapMode::Cells => MapMode::Radar,
            MapMode::Radar => MapMode::RadarFull,
            MapMode::RadarFull => MapMode::Cells,
        }
    }

    pub fn is_radar(self) -> bool {
        self != MapMode::Cells
    }
}

/// Catalogue demand state. Drawing an inactive map never changes this state;
/// only the explicit Map pane transition may request the catalogue-only stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MapCatalogueStatus {
    #[default]
    Inactive,
    ReadingCache,
    DerivingPois,
    Ready,
    Unavailable,
}

/// WalkTo Send: focused bot or a Group checklist of fleet members.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkSendMode {
    Focused,
    Group,
}

/// One Walk-send checklist row: a loaded member and its host eligibility.
/// Checked state is not stored here; see [`WalkSendRow::checked`].
#[derive(Debug, Clone)]
pub struct WalkSendRow {
    pub name: String,
    pub(crate) identity: frontend_core::ProfileIdentity,
    pub status: frontend_core::walk_map::WalkSlotStatus,
}

impl WalkSendRow {
    /// Profile name for this send row.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Marked and able to walk.
    pub fn checked(&self, marks: &frontend_core::MarkedSelection) -> bool {
        self.status.is_eligible() && marks.contains(self.identity)
    }
}

#[derive(Debug, Clone)]
pub struct WalkSendState {
    pub mode: WalkSendMode,
    pub(crate) rows: Vec<WalkSendRow>,
    /// Moves whenever `rows` is replaced, so the label knows the
    /// eligibility changed.
    rows_version: u64,
    /// The Walk button label, rebuilt in place only when the mode, the
    /// rows or the marks moved ([`Self::sync_label`]); a draw borrows it.
    label: String,
    /// The mode, rows version and marks generation `label` was built from.
    label_key: Option<(WalkSendMode, u64, u64)>,
}

impl Default for WalkSendState {
    fn default() -> Self {
        Self {
            mode: WalkSendMode::Focused,
            rows: Vec::new(),
            rows_version: 0,
            label: String::new(),
            label_key: None,
        }
    }
}

impl WalkSendState {
    pub fn rows(&self) -> &[WalkSendRow] {
        &self.rows
    }

    /// Replace the Group rows (their eligibility moved).
    pub(crate) fn set_rows(&mut self, rows: Vec<WalkSendRow>) {
        self.rows = rows;
        self.rows_version = self.rows_version.wrapping_add(1);
    }

    /// Bring the Walk button label up to date (`Walk`, or `Walk N bots` in
    /// Group mode), rebuilding only when the mode, rows or marks moved.
    pub fn sync_label(&mut self, marks: &frontend_core::MarkedSelection, marks_generation: u64) {
        let key = (self.mode, self.rows_version, marks_generation);
        if self.label_key == Some(key) {
            return;
        }
        self.label_key = Some(key);
        self.label.clear();
        match self.mode {
            WalkSendMode::Focused => self.label.push_str("Walk"),
            WalkSendMode::Group => {
                use std::fmt::Write as _;
                let _ = write!(self.label, "Walk {} bots", self.checked_count(marks));
            }
        }
    }

    /// The Walk button label as of the last [`Self::sync_label`].
    pub fn walk_label(&self) -> &str {
        &self.label
    }

    /// Rows that are marked and eligible.
    pub fn checked_count(&self, marks: &frontend_core::MarkedSelection) -> usize {
        self.rows.iter().filter(|row| row.checked(marks)).count()
    }
}

/// What a refusal on the message line waits for: the action that supplies
/// it clears the line at once (`TuiSession::clear_resolved_error`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorNeed {
    /// The precondition the reason names holds again
    /// ([`Unavailable::missing`] is false).
    Precondition(Unavailable),
    /// The profile called this is loaded (logged in).
    Loaded(String),
}

impl ErrorNeed {
    /// Whether the need holds in `app`.
    pub fn met(&self, app: &TuiApp) -> bool {
        match self {
            ErrorNeed::Precondition(reason) => !reason.missing(app),
            ErrorNeed::Loaded(name) => app
                .fleet_model
                .rows()
                .iter()
                .any(|row| row.name() == name && row.loaded()),
        }
    }
}

/// A command the app refuses before any submission: the session shows
/// `reason`, which clears when `need` holds, and logs the refusal at the
/// command boundary (the command, `bot` and `reason`). `command` is `None`
/// for a command that only changes the screen ([`Command::refusal`]): no
/// operator command is refused, so nothing is logged.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    pub command: Option<frontend_core::OperatorCommand>,
    /// The bot the refused command named, if it named one.
    pub bot: Option<String>,
    pub reason: std::borrow::Cow<'static, str>,
    pub need: Option<ErrorNeed>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AppAction {
    /// Quit the app.
    Quit,
    /// The app refuses a command before any submission; the session shows
    /// the reason and logs it at the command boundary.
    Refused(Refusal),
    /// Select `name` (mirrored onto the core `select`); never a spawn or
    /// login. Only fleet rows, context menus and the palette produce it.
    Focus(String),
    /// Activate the focused Map pane and request catalogue-only demand.
    MapOpen,
    /// Leave the Map pane and release map-owned resident state.
    MapClose,
    /// Map Walk-confirm: route `from` → tile and arm via `arm_walk_on`.
    ArmWalk(Tile),
    /// Group Walk-confirm: consume one destination plan for checked bots.
    MapWalkGroup,
    /// WASD one-tile walk: a direct one-step move on the focused slot.
    WalkTile(Tile),
    /// The client's ground click on the focused slot: a scene walk to the
    /// nearest reachable tile.
    WalkNearest(Tile),
    /// Run the 1-based menu slot of an entity on the focused slot; the slot
    /// resolves it against its own snapshot and says why it refuses.
    Op(frontend_core::OpRef, u8),
    /// The operator orbited the 3D viewport: write this orbit yaw (0-2047)
    /// and pitch (128-383) to the focused slot's client, whose camera the
    /// viewport follows.
    Camera { yaw: i32, pitch: i32 },
    /// Local debug teleport is intentionally a separate named action. The
    /// binary/host must authorize it; the TUI never treats a pin as proof.
    MapTeleport(Tile),
    /// Reload the shared Quester Path registry without starting a Path.
    ReloadPaths,
    /// Dismiss the Quester Paths status line (`AcknowledgeNotice`).
    DismissPathsNotice,
    /// Mark or unmark `name`'s fleet row (`SetMark`): the row selection and
    /// the Walk-send group checklist.
    SetMark(String, bool),
    /// Mark these members' fleet rows (`MarkAll`): the eligible Walk-send
    /// rows.
    MarkAll(Vec<frontend_core::ProfileIdentity>),
    /// Clear every row mark (`ClearMarks`).
    ClearMarks,
    /// Mark, unmark or invert the shown rows, or mark the shown rows in a
    /// status (`MarkFleet`).
    MarkFleet(frontend_core::MarkOp),
    /// Make this the card the fleet actions use (`SetFleetCard`). Changes
    /// no Browse pick, form or run.
    PickFleetCard(frontend_core::FleetCard),
    /// Show this fleet order (`SetFleetSort`). The shown rows follow it and
    /// the cursor stays on its profile.
    SetFleetSort(frontend_core::FleetOrder),
    /// Open the world picker: `Some(name)` moves that profile, `None` the
    /// marked rows; the dispatcher reads the worlds from the core.
    PickWorld(Option<String>),
    /// Plan moving `profile` (`None`: the marked rows) to this public world
    /// through the fleet plan flow.
    PlanSwitchWorld(Option<String>, u16),
    /// Move profiles in the saved Load order (`ReorderProfiles`): the
    /// dispatcher stages the op and submits it with the fleet model lent.
    ReorderProfiles(frontend_core::ReorderOp),
    /// Edit the fleet filter text and commit it (`SetFleetFilter`).
    FleetFilter(crate::fleet::FilterEdit),
    /// Save the rows the log view shows (`SaveLog`).
    SaveLog,
    /// Turn the session log file on or off (`SetSessionLog`).
    SetSessionLog(bool),
    /// Save the map's special-areas overlay choice (`SetNavPreference`).
    MapWilderness(bool),
    /// Chat modal advance: Continue / Answer on the focused slot.
    Chat(ChatAction),
    /// Log in the selected member (explicit handshake).
    Login,
    /// Log out the selected member (it stays loaded, latched).
    Logout,
    /// Relog the settings-bound member for a memory-mode switch (the
    /// settings popup's `r` key): the binary confirms first when a
    /// running script would be interrupted.
    MemoryRelog(String),
    /// Confirmed memory Relog-now: log out and back in through the FIFO.
    MemoryRelogNow(String),
    /// Remove this member from the fleet (clean logout, then stop). The
    /// name was frozen when the operator confirmed.
    Remove(String),
    /// Start the Browse-selected script on the focused slot.
    ScriptStart(frontend_core::scripts::ScriptChoice),
    /// Toggle pause/resume on the focused slot's script (`Play::script_pause`
    /// / [`Play::script_resume`], like the panel's `script_toggle_pause`).
    ScriptPause,
    /// Stop the focused slot's script (`Play::script_stop`).
    ScriptStop,
    /// Open the script Browse picker (registry cards).
    ScriptBrowse,
    /// Open the script params popup for the selected card.
    ScriptParams,
    /// Freeze a fleet action into a core plan (`PlanFleetAction`): it runs
    /// at once when it needs no confirmation, otherwise the confirm
    /// overlay shows the plan's prompt.
    PlanFleet(frontend_core::FleetAction),
    /// Confirm: run the waiting fleet plan for this action (`Targets::Plan`).
    RunFleetPlan(frontend_core::FleetAction),
    /// Cancel: drop the waiting fleet plan (`CancelFleetPlan`).
    CancelFleetPlan,
    /// Reload the focused heading's card, or confirm a shown warning.
    #[cfg(feature = "js")]
    ScriptReload,
    /// Discard a prepared reload without touching any run.
    #[cfg(feature = "js")]
    ScriptReloadCancel,
    /// Prepare Apply to all for the params popup's card.
    ScriptSyncPrepare,
    /// Apply the prepared Apply to all.
    ScriptSyncApply,
    /// Drop the prepared Apply to all.
    ScriptSyncCancel,
    /// Restart only profiles whose saved settings need a new script run.
    ScriptRestartSettings,
    /// Leave the current runs active and defer these settings.
    ScriptRestartLater,
    /// Open the first-run rs2b0t catalog folder browser.
    #[cfg(feature = "js")]
    ScriptImportCatalog,
    /// Hide the catalog popup; a running import continues.
    #[cfg(feature = "js")]
    ScriptHideCatalog,
    /// Defer the rs2b0t catalog import (Not now).
    #[cfg(feature = "js")]
    ScriptDeferCatalog,
    /// Import catalog from the chosen clone root.
    #[cfg(feature = "js")]
    ScriptUseCatalog,
    /// Load a local script file into the library and select it.
    #[cfg(any(feature = "js", feature = "luau"))]
    ScriptLoad(std::path::PathBuf),
    /// Change the experimental Luau runtime preference.
    Luau(frontend_core::luau_prefs::LuauAction),
    /// Persist the background-bots notice ("Got it, don't show again").
    AckBackground,
    /// Skip the focused bot's tutorial (`OperatorSession::skip_tutorial`).
    SkipTutorial,
    /// Commit a changed TUI settings draft to the shared form-save model.
    SettingsDraftEdited(SettingsEdit),
    /// One step of the rs2b0t profile import; the binary owns the flow.
    #[cfg(feature = "js")]
    ProfileImport(crate::profile_import::ImportAction),
    /// Open the shared New profile form (`OpenNewProfileForm`); the
    /// overlay is already open, the binary opens the editor behind it.
    OpenNewProfile,
    /// A key for the New profile overlay: the binary owns the editor.
    NewProfileKey(KeyEvent),
    /// A key for the parameters popup: the binary owns the commit path.
    ParamsKey(KeyEvent),
    /// A key for the loadouts popup: the binary owns the form.
    LoadoutsKey(KeyEvent),
    /// A key for the servers popup: the binary submits to frontend-core.
    ServersKey(KeyEvent),
    /// Turn terminal mouse capture on or off (off lets the terminal
    /// select and copy text).
    MouseCapture(bool),
    /// Two actions from one input, in order (for example leaving the Map
    /// and opening Browse).
    Batch(Vec<AppAction>),
    /// Nothing to dispatch.
    None,
}

impl AppAction {
    /// `first` then `second`, dropping `None`s.
    pub fn batch(first: AppAction, second: AppAction) -> AppAction {
        match (first, second) {
            (AppAction::None, second) => second,
            (first, AppAction::None) => first,
            (first, second) => AppAction::Batch(vec![first, second]),
        }
    }
}

/// Parse the explicit `x,z,plane` form used by Map search/coordinate entry.
/// It is deliberately the same selection path as a centre/POI target.
pub(crate) fn parse_coordinate(value: &str) -> Option<Tile> {
    let mut fields = value.split(',').map(str::trim);
    let x = fields.next()?.parse().ok()?;
    let z = fields.next()?.parse().ok()?;
    let level = fields.next()?.parse().ok()?;
    if fields.next().is_some() {
        return None;
    }
    Some(Tile { x, z, level })
}

/// A catalog folder row, in popup order.
#[cfg(feature = "js")]
pub(crate) enum CatalogEntry {
    UseFolder,
    Up,
    Subdir(String),
    NotNow,
}

/// The first-run catalog import.
#[cfg(feature = "js")]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CatalogImport {
    /// Choosing a clone root.
    #[default]
    Choosing,
    /// Importing from this root: the popup says so and ignores Enter.
    Importing(std::path::PathBuf),
}

/// The chat pane's owned data, copied from the focused snapshot each pump
/// (the ring is capped at 100 lines, so the copy is small).
#[derive(Debug, Default)]
pub struct ChatData {
    /// The public chat ring, newest first.
    pub lines: Vec<ChatLineView>,
    /// The chat modal's text pages.
    pub modal_texts: Vec<String>,
    /// The chat modal's BUTTON_OK choices.
    pub options: Vec<ChatOptionView>,
    /// A BUTTON_CONTINUE component is up.
    pub has_continue: bool,
    /// The focused slot's script paint frame (shared with the status row);
    /// the pane shows it instead of the ring while it is non-empty.
    pub script_paint: Option<frontend_core::scripts::PaintFrame>,
    /// Operator toggle (`p`): show the game chat even while the script
    /// paints; preserved across pumps (operator state, not a snapshot view).
    pub show_game_chat: bool,
}

impl ChatData {
    /// A chat modal is open when the snapshot shows dialog text, choices,
    /// or a Continue button.
    pub fn is_modal_open(&self) -> bool {
        chat_modal_open(&self.view())
    }

    pub(crate) fn view(&self) -> ChatView<'_> {
        ChatView {
            lines: &self.lines,
            modal_texts: &self.modal_texts,
            options: &self.options,
            has_continue: self.has_continue,
            script_paint: self
                .script_paint
                .as_ref()
                .map(frontend_core::scripts::PaintFrame::view),
            show_game_chat: self.show_game_chat,
        }
    }
}

/// What the settings popup and the notices show beside a saved setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingFeedback {
    /// An accepted write has not reached its terminal result.
    Pending,
    /// The retained failure the core holds for the setting.
    Failed(String),
}

/// The saved settings whose write the core holds pending. `all` stands for
/// a run that saves nothing (a live harness run): every draft stays.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PendingSettings {
    pub(crate) all: bool,
    pub(crate) teleports: bool,
    pub(crate) wilderness: bool,
    pub(crate) bank_fetch: bool,
    pub(crate) prereq_dialogue: bool,
    pub(crate) quest_start: bool,
    pub(crate) danger: bool,
    pub(crate) scope_ack: bool,
    pub(crate) pause: bool,
    pub(crate) special_areas: bool,
    pub(crate) map_bake: bool,
    pub(crate) viewport_residency: bool,
    pub(crate) quester: bool,
    /// The saved Load order (it has no popup row: the message line says so).
    pub(crate) load_order: bool,
    pub(crate) luau_runtime: bool,
    pub(crate) luau_notice: bool,
    pub(crate) friendly_targets: bool,
}

/// Staged settings-popup mutation for `friendly_targets`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FriendlySettingsRequest {
    TreatVault(bool),
    AddExtra(String),
    RemoveExtra(String),
}

pub(crate) enum ZoneScroll {
    Rows(i32),
    Page(i32),
}

/// Headless panel view model.
pub struct TuiApp {
    pub(crate) title: String,
    /// Fleet members (load order) and the selected bot's index: the core
    /// `select`, not where the keyboard points (that is `key_focus`).
    pub names: Vec<String>,
    /// Stable vault identities parallel to `names`; fixture-only rows fall
    /// back to a deterministic synthetic identity in the fleet table.
    pub profile_ids: Vec<frontend_core::ProfileIdentity>,
    pub focused: Option<usize>,
    /// The fleet model: every profile (loaded members, then unloaded vault
    /// profiles), the marks, the filter and the shown rows. The binary
    /// refreshes it from the core; the table and the inputs only read it.
    pub fleet_model: frontend_core::FleetModel,
    /// Profile identities whose saved script settings still need a restart.
    pub restart_badges: HashSet<frontend_core::ProfileIdentity>,
    /// Core badge generation used to refresh this set only when state moves.
    pub restart_badge_generation: u64,
    pub counts: frontend_core::FleetCounts,
    /// The selected slot's projected detail (the panel's status section
    /// shows the same).
    pub detail: Option<frontend_core::SlotDetail>,
    /// The focused slot's chat ring / dialogue, from the snapshot.
    pub chat_data: ChatData,
    /// The focused slot's inventory (name, count), from the snapshot.
    pub inv_items: Vec<(String, i32)>,
    /// The same slots' item ids and counts, for the vector grid.
    pub inv_objs: Vec<(i32, i32)>,
    /// The model wireframes the viewport and the inventory grid share,
    /// capped at 8 MiB; empty until one is first drawn.
    pub wires: crate::vector::wire_cache::WireCache,
    /// The inventory grid's retained buffers.
    pub inventory_grid: crate::vector::inventory::InventoryGrid,
    /// What a draw keeps from frame to frame to format and lay out text.
    pub(crate) frame_text: super::FrameText,
    /// A model source standing in for the process-wide config cache.
    #[cfg(test)]
    pub(crate) model_source: Option<std::sync::Arc<dyn crate::vector::scene::models::WireSource>>,
    /// The focused slot's used skill rows (name, level).
    pub stats_rows: Vec<(String, i32)>,
    /// The nearest named locs (Chebyshev from here, name).
    pub locs_near: Vec<(i32, String)>,
    /// The shared nav world the map routes and paints over.
    pub world: Option<Arc<NavWorld>>,
    /// Paint-reach bits, requested only with the map reach layer enabled.
    pub map_reach: Option<Arc<[u64]>>,
    /// Drawing state for the map widget (pan, plane and optional layers).
    pub map: MapView,
    /// Cell map, pane radar, or full-body radar (`v` in the Map pane).
    pub map_mode: MapMode,
    /// Phosphor, outline cache, and actor samples for radar mode. Allocated
    /// lazily on the first radar paint.
    pub radar: RadarState,
    /// The Large minimap's own radar buffers (the View pane's radar is
    /// [`Self::radar`]); allocated on the first minimap paint.
    pub minimap_radar: RadarState,
    /// The 3D viewport of the View pane: the scene copied from the selected
    /// bot's snapshot, the client-synced camera and the frame governor. The
    /// phosphor is allocated on the first paint.
    pub scene: crate::vector::scene::SceneState,
    /// What the pointer names in the viewport, WATCH or CONTROL, and the
    /// agreed prompts; reset when the BOT changes.
    pub interact: super::Interaction,
    /// Shared host selection/action model. The TUI owns only this one
    /// application view, never a model per bot.
    pub map_model: frontend_core::walk_map::WalkMap,
    pub map_active: bool,
    /// Search editor and bounded result indices into `map_pois`.
    pub map_search_open: bool,
    pub map_search: String,
    pub map_search_results: Vec<usize>,
    pub map_search_sel: usize,
    /// The shared compact catalogue projection. It is application-owned,
    /// never copied into each bot slot.
    pub map_pois: Vec<PoiRecord>,
    pub map_catalogue: Option<Arc<frontend_core::walk_map::WalkCatalogue>>,
    pub(crate) map_search_index: frontend_core::walk_map::WalkSearch,
    pub map_poi_sel: Option<usize>,
    pub map_catalogue_status: MapCatalogueStatus,
    pub map_coverage: String,
    /// Focused-bot observed NPC services while the map is open.
    pub map_observed: Vec<frontend_core::walk_map::WalkObservedService>,
    /// Fleet Walk send: Focused vs Group checklist.
    pub walk_send: WalkSendState,
    /// The focused slot's observed world tile.
    pub here: Option<WorldTile>,
    /// The armed walk route whose remaining tiles paint `*`. Shared with the
    /// arm, so each observe is a reference-count bump, not a route copy.
    pub route: Option<Arc<Route>>,
    /// Armed Walk dest after the host accepts. Refused Walks leave this unset.
    pub walk_dest: Option<Tile>,
    /// Chat pane state (focused option row).
    pub chat: ChatState,
    /// Settings popup over the settings of the profile it is bound to
    /// ([`TuiApp::settings_profile`]); the binary persists
    /// [`TuiApp::settings`] back to the vault when
    /// [`TuiApp::settings_dirty`] flips.
    pub settings: frontend_core::SettingsDraft,
    /// Editable settings buffer; durable reads are rendered from `walk_permissions`.
    pub nav: frontend_core::WalkGlobals,
    /// Current durable projection shared with admission and inherited script rows.
    pub walk_permissions: frontend_core::WalkGlobalsView,
    /// Per-Map-open danger permission; never persisted.
    pub map_route_through_zones: bool,
    /// The shared one-time script-scope notice was dismissed.
    pub script_scope_notice_ack: bool,
    /// Shared settings writes queued one nested nav preference at a time.
    pub nav_preferences_dirty: Vec<frontend_core::NavPreference>,
    pub settings_state: SettingsState,
    pub settings_dirty: bool,
    /// The profile the settings popup is bound to; the pump binds it when
    /// the popup opens.
    pub settings_profile: Option<String>,
    /// The popup's title, naming its bound profile: built when it binds, so
    /// drawing only borrows it.
    pub settings_title: String,
    /// The popup's save feedback: an inline refusal, or `Saved <name>.`
    /// once its last persist is durable.
    pub settings_save: frontend_core::ProfileFormSave,
    /// Login-time vs effective mode for the focused slot; the status pane
    /// reads it. Copied from the core each pump.
    pub memory: Option<frontend_core::MemoryNotice>,
    /// Login-time vs effective mode for [`Self::settings_profile`]. The
    /// popup stays bound across focus changes, so this is deliberately
    /// separate from [`Self::memory`].
    pub settings_memory: Option<frontend_core::MemoryNotice>,
    /// Remembered WalkTo terrain-bake choice (shared `panel-ui.json` key).
    pub map_bake: frontend_core::MapBakeChoice,
    /// Shared 3D viewport and world residency across slots.
    pub viewport_residency: frontend_core::ViewportResidency,
    /// Shared host/folder source settings for Quester Paths.
    pub quester_paths: frontend_core::quester_paths::QuesterPathsView,
    /// Shared settings persistence, reload worker, and user-visible notice.
    pub(crate) quester_paths_controller: frontend_core::QuesterPathsController,
    /// The folder gate or path changed; the session persists it on pump.
    pub(crate) quester_paths_dirty: bool,
    /// The settings popup changed [`Self::map_bake`]; the binary persists it.
    pub map_bake_dirty: bool,
    /// The settings popup changed [`Self::viewport_residency`]; the binary persists it.
    pub viewport_residency_dirty: bool,
    /// Global nav preference: pause a script after its owned walk is
    /// cancelled by manual movement.
    pub pause_script_on_manual_walk_abort: bool,
    /// The global manual-movement pause preference changed; the session persists it.
    pub pause_script_on_manual_walk_abort_dirty: bool,
    /// The global "Start fights with players" setting (`pvp.start_fights`):
    /// what the popup row shows, with a click waiting for its saved value.
    pub pvp_start_fights: frontend_core::PvpSettingView,
    /// The popup set the row; the session submits this value (`SetPvpStartFights`).
    pub pvp_start_fights_request: Option<bool>,
    /// Shared friend-or-foe combat target lockout config.
    pub friendly_targets: frontend_core::FriendlyTargetConfig,
    /// Draft buffer for typing a new external friendly player name in the popup.
    pub friendly_edit_buf: String,
    /// Queued friend-or-foe mutation from the settings popup.
    pub friendly_request: Option<FriendlySettingsRequest>,
    /// Durable experimental Luau preference and first-run acknowledgement.
    pub luau_setting: frontend_core::luau_prefs::LuauSettingView,
    /// The TUI's saved look: colour theme and simple-layout choice.
    pub look: super::Look,
    pub(crate) shared_preferences: Option<frontend_core::UiPreferences>,
    /// Which saved settings have a write the core still holds pending
    /// (copied from the core each pump): their drafts stay the operator's.
    pub(crate) pending: PendingSettings,
    /// What the popup and the notices show beside a saved setting: pending
    /// or the retained failure (copied from the core each pump).
    pub(crate) setting_feedback: Vec<(frontend_core::Setting, SettingFeedback)>,
    /// Why the preferences are refused (path, cause, remedy; copied from
    /// the core each pump): the settings popup shows it in full.
    pub(crate) preferences_refused: Option<String>,
    pub(crate) preferences_adopted: bool,
    pub loadouts_state: LoadoutsState,
    pub servers_state: ServersState,
    /// The focused slot's script lifecycle (shape display only).
    pub script_state: frontend_core::scripts::ScriptRunState,
    /// Focused member has a Start still waiting (a paced place, a card
    /// preparation or an Assign & restart); Stop still applies.
    pub script_queued: bool,
    /// The focused profile's script heading; Start keys on `(source, name)`.
    pub script_sel: Option<frontend_core::scripts::ScriptChoice>,
    /// Immutable versioned disclosure received from frontend-core.
    pub(crate) quester_start_zones:
        Option<Arc<Result<frontend_core::scripts::QuesterStartZones, String>>>,
    /// Vertical scroll through the complete pre-start disclosure.
    pub(crate) quester_start_zone_scroll: u16,
    /// The operator picked a card in Browse since the last pump: the
    /// binary records it as the focused profile's pending selection.
    pub browse_changed: bool,
    /// A reload warning awaits confirmation: Reload reads "Confirm".
    #[cfg(feature = "js")]
    pub reload_confirm: bool,
    /// Registry cards the Browse picker lists (copied from the session each pump).
    pub script_cards: Vec<BrowseCard>,
    /// The core picker choice of each of `script_cards` (same order): a
    /// card's choice names its identity, not only its display name.
    pub script_card_choices: Vec<frontend_core::scripts::ScriptChoice>,
    /// The Browse filter text: every term must appear in a card's name,
    /// description, category or tags (frontend-core matches the cards).
    pub browse_filter: String,
    /// The Browse filter is being typed (`/` starts it, Enter ends it, Esc
    /// clears it).
    pub browse_filter_editing: bool,
    /// Persisted category order keys for Browse grouping.
    pub script_category_order: Vec<String>,
    /// The Browse picker is open.
    pub script_browse_open: bool,
    /// The Browse cursor: the row Enter runs. The pick is `script_sel`.
    pub browse_cursor: Option<crate::script_shape::BrowseStop>,
    /// The first Browse list row drawn (kept so the cursor stays in view).
    pub browse_scroll: u16,
    /// First-run rs2b0t clone-root folder browser.
    #[cfg(feature = "js")]
    pub rs2b0t_catalog_open: bool,
    #[cfg(feature = "js")]
    pub rs2b0t_catalog_dir: std::path::PathBuf,
    #[cfg(feature = "js")]
    pub catalog_import_deferred: bool,
    /// Cursor and scroll of the catalog folder picker.
    #[cfg(feature = "js")]
    pub catalog_list: crate::picker::ListCursor,
    /// The catalog import: choosing a folder, or running from one.
    #[cfg(feature = "js")]
    pub catalog_import: CatalogImport,
    /// Why the last import could not start or failed; shown in the popup.
    #[cfg(feature = "js")]
    pub catalog_error: Option<String>,
    /// The cards listed when the import started.
    #[cfg(feature = "js")]
    pub catalog_known: HashSet<String>,
    /// Open Browse on the first new card once the cards are listed.
    #[cfg(feature = "js")]
    pub browse_after_import: Option<HashSet<String>>,
    /// The load-failure list is open (the Script tab's fourth popup).
    #[cfg(feature = "js")]
    pub script_failures_open: bool,
    /// Script cards that failed to load, copied from the session each pump.
    #[cfg(feature = "js")]
    pub script_failures: Vec<crate::script_failures::LoadFailureRow>,
    /// The failure the list has selected.
    #[cfg(feature = "js")]
    pub failure_sel: usize,
    /// How far the selected failure's text is scrolled.
    #[cfg(feature = "js")]
    pub failure_scroll: u16,
    /// The Load file browser is open.
    #[cfg(any(feature = "js", feature = "luau"))]
    pub script_load_open: bool,
    #[cfg(any(feature = "js", feature = "luau"))]
    pub script_load_dir: std::path::PathBuf,
    #[cfg(any(feature = "js", feature = "luau"))]
    pub load_list: crate::picker::ListCursor,
    #[cfg(any(feature = "js", feature = "luau"))]
    pub script_load_last_dir: Option<std::path::PathBuf>,
    /// Selected card's settings schema (refreshed each pump from the library).
    pub params_schema: frontend_core::scripts::OwnedSchema,
    /// Missing metadata or an unsupported saved native schema is not empty.
    pub params_unavailable: Option<&'static str>,
    /// Working bag while the params popup is open.
    pub params_bag: serde_json::Map<String, serde_json::Value>,
    pub params_state: ParamsState,
    pub quit: bool,
    /// The last report or error, shown on the message line.
    pub error: Option<String>,
    /// The process resource meter (the core's one sampler, as the panel's
    /// resource card shows it).
    pub resources: ResourceView,
    /// One-line background-bots notice until the operator acks it.
    pub background_notice: Option<String>,
    /// The core's tutorial-skip enablement for the focused bot
    /// (`OperatorSession::tutorial_skip`), copied each pump.
    pub tutorial_skip: Result<(), frontend_core::TutorialSkipRefusal>,
    /// Shared host-capacity warning from frontend-core, drawn as a wrapped
    /// banner above the header on every screen.
    pub capacity: Option<String>,
    /// The shared structured log (Logs tab and the log drawer).
    pub log: crate::log_pane::LogPaneState,
    /// The detail tab shown for the selected bot.
    pub screen: Screen,
    /// Where keys go: the fleet, the View pane, the Inspector tab or the log
    /// drawer.
    pub key_focus: Pane,
    /// The operator's pane choices: View mode, hidden side panes, zoom.
    pub arrange: Arrangement,
    /// Fleet table cursor, scroll and filter-edit flag (renderer-local).
    pub table: FleetState,
    /// The open app overlay (help, palette, confirmation, menu, message,
    /// manual walk); it takes every key and click while open.
    pub modal: Option<Modal>,
    /// Terminal mouse capture is on (the binary applies changes).
    pub mouse_capture: bool,
    /// Hit regions of the last draw.
    pub regions: Regions,
    /// Last draw rects for chat and script clicks (empty when not drawn).
    pub chat_area: Rect,
    pub script_area: Rect,
}
