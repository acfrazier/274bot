//! Panel session: the native adapter over the shared operator core
//! ([`frontend_core::OperatorSession`]). The panel keeps the render `Focus`
//! mirror, per-slot frame/input channels ([`SlotIo`] via [`PanelSurface`]),
//! audio, nav paint, WalkTo and proof-harness state.
//!
//! Every wall member is its own `Client` on its own slot thread; clicking one
//! is [`Session::select`]. Unlock spawns one Client (the focused profile);
//! MultiBox spawns the rest.

use std::collections::{HashMap, HashSet};
use std::env;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use api::hostlog::{Level, Source};
use api::snapshot::WorldTile;
use client::client::Client;
use client::render::budget::{BudgetCharge, RenderLimit};
use client::render::nav_debug::{
    NavDebugCell, NavDebugColors, NavDebugHull, NavDebugPaint, NavDebugPaintBuilder, CORNER_NE,
    CORNER_NW, CORNER_SE, CORNER_SW, FACE_E, FACE_N, FACE_S, FACE_W,
};
use client::sound::output::AudioOut;
use frontend_core::command::{DrawSwitch, RasterMode};
use frontend_core::frames::{AudioChange, AudioGate};
use frontend_core::launch::{
    BoundProfile, Passphrase, PlayConfig, PreparationCompletion, ProfileArgs, ProfileClass,
    ProfileEnv, ProfileError, ProfileLauncher, ProfilePreparation, ProfileTemplate, UnlockStage,
    ValidatedProfile,
};
use frontend_core::prefs::{PreferenceError, PreferencePatch, UiPreferences, Update};
#[cfg(feature = "js")]
use frontend_core::scripts::{CardSource, SchemaRef};
use frontend_core::scripts::{LoadoutForm, PaintFrame, ScriptChoice, ScriptRunState};
use frontend_core::surface::{FrameBuf, InputSender, SlotInput};
use frontend_core::walk_map::{
    select_walk_route_source, RouteProjectionView, WalkMapDemand, WalkMapJobState, WalkMapStage,
    WalkRoutePath, WalkRouteSource, WalkSlotStatus, WalkSourceStatus,
};
use frontend_core::MapBakeChoice;
use frontend_core::{CurePoison, SurvivalEdit};
#[cfg(test)]
use host_play::SlotStatus;
use nav_planner::contract::{LegView, RouteView};
use nav_planner::paint::{collision_at_with, reached, MAX_DRAW_TILES, NEAR_FULL_DENSITY};
use nav_planner::router::{FindOptions, Route};
use nav_planner::tile::Tile;
use nav_planner::transport::TransportKind;
use nav_planner::world::NavWorld;

use crate::focus::{draw_for_slot, full_rate_for, render_focused_for};
use crate::nav_settings::{from_scenario, parse_html_color, NavSettings};
use crate::wall::Wall;
use frontend_core::{
    GuardianEdit, GuardianPolicy, OperatorCommand, OperatorSession, SlotAttach, SlotSurface,
    Targets,
};

/// Maximum panel-owned setting events retained between drains.
const PANEL_SETTING_EVENTS_CAP: usize = 256;

/// Refusal for a card only the JS runtime can run: the core's own text
/// (`SurfaceError::NoFactory(SurfaceKind::Js)`), so both refuse identically.
#[cfg(not(feature = "js"))]
const JS_SURFACE_REFUSAL: &str = "no surface factory for Js";

/// Scatter / mainland hop only on a cold world, not after a `lostCon`
/// reconnect (that would tele the re-handshaked slot on every DC).
fn seed_on_first_world(last_login_reconnect: Option<bool>) -> bool {
    last_login_reconnect != Some(true)
}

/// Cooldown between cpal open retries after a device failure: a machine
/// without an audio device must not re-open (and re-log) every 20 ms frame.
const AUDIO_OPEN_RETRY: Duration = Duration::from_secs(5);
/// Cadence for published-catalogue probes and failed-bind retries.
const MAP_CATALOGUE_PROBE: Duration = Duration::from_secs(1);

fn probe_published_catalogue<T>(
    probe: &mut Option<Instant>,
    now: Instant,
    read: impl FnOnce() -> T,
) -> Option<T> {
    if probe.is_none_or(|at| now.duration_since(at) >= MAP_CATALOGUE_PROBE) {
        *probe = Some(now);
        Some(read())
    } else {
        None
    }
}

/// Legacy local vault path used before a profile has been resolved.
pub fn default_vault_path() -> PathBuf {
    frontend_core::scripts::paths::bot_file("vault")
}

/// Combo highlight: `None` when nothing is focused so the widget cannot
/// display index 0 as selected.
pub fn combo_index(focused: Option<&str>, names: &[String]) -> Option<usize> {
    focused.and_then(|n| names.iter().position(|x| x == n))
}

pub use crate::input_capture::{maybe_send_click, stream_capture};

/// rs2b0t disable rule: a script is active while it holds the slot, so
/// Start and Browse (and Load) are disabled for those states.
pub fn script_active(state: ScriptRunState) -> bool {
    matches!(
        state,
        ScriptRunState::Starting
            | ScriptRunState::Running
            | ScriptRunState::Paused
            | ScriptRunState::Stopping
    )
}

/// Pause/Resume enable rule: enabled only while Running (Pause) or Paused
/// (Resume); the button label switches to "Resume" when paused.
pub fn script_pause_enabled(state: ScriptRunState) -> bool {
    matches!(
        state,
        ScriptRunState::Starting | ScriptRunState::Running | ScriptRunState::Paused
    )
}

/// Stop enable rule: enabled while active, but not while already Stopping.
pub fn script_stop_enabled(state: ScriptRunState) -> bool {
    script_active(state) && state != ScriptRunState::Stopping
}

enum StartupFocus {
    Restore,
    SavedProfile(String),
}

/// What a refusal on the banner waits for: the action that supplies it
/// clears the message at once ([`Session::clear_resolved_error`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ErrorNeed {
    /// A bot has the focus.
    FocusedBot,
    /// The focused bot has a script card.
    FocusedBotCard,
    /// The first save of the profile called this has finished.
    ProfileSaved(String),
}

pub struct Session {
    /// Shared focus policy; slot threads read it every frame (observe) to
    /// apply `client.set_draw(draw_for_slot(&focus, name))`, so only the
    /// focused slot rasters.
    pub focus: Arc<Mutex<crate::focus::Focus>>,
    /// Each slot's frame mailbox, read by the frame hook to see which frames
    /// the renderer painted (File nav-paint evidence).
    #[cfg(feature = "scenario-luau")]
    slot_frames: Arc<Mutex<HashMap<String, Arc<FrameBuf>>>>,
    /// Shared operator lifecycle: vault, play, fleet membership and latch,
    /// the selected bot (mirrored into `focus.focused` for slot threads),
    /// per-slot [`SlotIo`], removals and operation results.
    pub core: OperatorSession<SlotIo>,
    /// Terminal Quit was submitted; Drop must not submit it a second time.
    play_retired: bool,
    /// Last vault/connection error shown in the banner.
    pub error: Option<String>,
    /// The banner message's expiry clock ([`Self::expire_error`]).
    error_expiry: frontend_core::ErrorExpiry<ErrorNeed>,
    /// BOT_MAINLAND=1 / host-play --mainland; not a panel checkbox.
    pub mainland: Arc<AtomicBool>,
    /// The log section's filtered view and controls over the shared
    /// `frontend_core::log` store.
    pub log_pane: crate::log_pane::LogPane,
    /// Whether the dockable Log window is open; this is session-local.
    pub log_window_open: bool,
    /// Whether the Log body ran this frame; transient and not serialized.
    pub log_window_body_drawn: bool,
    /// Vault passphrase scratch buffer for the in-panel unlock prompt
    /// (zeroed when cleared or dropped).
    pub pass_scratch: Passphrase,
    /// Display copy of the core's last status poll, with queued walk
    /// destinations applied.
    pub statuses: frontend_core::StatusBuf,
    /// The Profiles edit form (core-owned): its target (`Some("")` a new
    /// profile), its staged draft (the password is zeroed when cleared or
    /// dropped), the Discard / Keep editing prompt and the save feedback.
    /// An existing profile's auto-login, random and lamp settings write
    /// through the vault at once; the form's generation keys its widgets.
    pub profile_editor: frontend_core::ProfileEditor,
    /// One-shot focus request from [`Session::open_window`] (or a staged
    /// Profiles leave prompt, which must come to the front even from a
    /// hidden tab): the named window's next `Begin` takes it once.
    pub window_focus: Option<PanelWindow>,
    /// WalkTo picker open flag.
    pub walkto_open: bool,
    /// WalkTo-only opt-out, reset when the picker opens; never persisted.
    pub route_through_zones: bool,
    /// Shared durable walk-policy projection; `ui.nav` is only an edit/render buffer.
    pub(crate) walk_permissions: frontend_core::WalkGlobalsView,
    /// The global "Start fights with players" setting (`pvp.start_fights`), as
    /// the Settings window shows it; a click waits for its saved value.
    pub(crate) pvp_start_fights: frontend_core::PvpSettingView,
    /// The operator preferences (`panel-ui.json`) through the process
    /// local-state service this session opened: the one handle every reader
    /// and writer of the panel's preferences goes through.
    pub(crate) preferences: UiPreferences,
    #[cfg(feature = "luau")]
    pub(crate) luau_setting: frontend_core::luau_prefs::LuauSettingView,
    #[cfg(feature = "luau")]
    pub(crate) luau_confirmation_submitted: bool,
    /// Whether the process writer has published the first readable cache.
    preferences_ready: bool,
    /// Automatic unlock or saved-profile focus deferred to a preference poll
    /// after cache adoption. Explicit selection cancels it.
    startup_focus_pending: Option<StartupFocus>,
    /// Service-owned writes remain watched by the panel even when the
    /// settings surface that submitted them is closed.
    panel_preference_writes: Vec<PanelPreferenceWrite>,
    /// The panel-owned writes accepted and not yet settled, oldest first:
    /// each previews its value until its own result arrives.
    pending_panel_members: Vec<PanelPreferenceMember>,
    /// The last request identity handed out.
    panel_request_seq: u64,
    /// The durable version the panel-owned members last followed, and
    /// whether a bot was focused then. The raster and memory controls show
    /// the focused bot's modes or, with no bot focused, the saved document:
    /// a change of either part rebases them.
    panel_rebased: (Option<api::local_state::StoreVersion>, bool),
    /// What the launch controls show while their save is pending.
    launch_previews: LaunchPreviews,
    /// Shared Nav values changed by an accepted command but not yet durable.
    pending_nav_members: HashMap<&'static str, bool>,
    /// Failed panel-owned writes, one per member path, each kept at its
    /// setting until a later write of it lands or the error timeout passes.
    preference_write_errors: Vec<PanelWriteError>,
    /// Panel-owned setting transitions retained for the headed recorder.
    setting_events: Vec<frontend_core::SettingEvent>,
    /// Set when the bounded event queue drops at least one transition.
    setting_events_overflowed: bool,
    /// Whether setting transitions are recorded.
    record_setting_events: bool,
    /// Scratch the frame composes a labelled feedback line in (`label:
    /// text`), kept so a pending or failed row builds no string per frame.
    pub(crate) feedback_scratch: String,
    /// The operator's unsettled change of a saved operational setting: what
    /// its control shows while the write is pending. The saved value (the
    /// draw mirror, the Quester controller, the bake gate) follows the
    /// durable snapshot only, so a failed write shows the saved value again.
    pub(crate) setting_drafts: SettingDrafts,
    /// What the capture-input devices were last set up for; they follow the
    /// saved capture preference ([`Self::sync_capture_devices`]).
    capture_devices: Option<bool>,
    /// Shared Quester Paths settings and reload lifecycle.
    pub(crate) quester_paths: frontend_core::QuesterPathsController,
    pub(crate) quester_paths_folder_edit: String,
    /// Preserve uncommitted text while the durable controller is adopted.
    pub(crate) quester_paths_folder_dirty: bool,
    /// The folder text the last committed write carries while it is pending;
    /// the field keeps it until the write ends.
    quester_folder_submitted: Option<String>,
    /// A pending special-areas preview was dropped (its write ended).
    special_areas_dropped: bool,
    /// The durable version the shared Nav members last followed.
    nav_rebased: Option<api::local_state::StoreVersion>,
    /// Separate Fleet window open.
    pub fleet_open: bool,
    /// The one fleet model (rows, marks, filter, order) the Fleet window,
    /// the MultiBox rail and the Grid all read; changed by commands only.
    pub fleet_model: frontend_core::FleetModel,
    /// The draw policy the render mirror (`focus`) follows; changed by
    /// `SetDraw` only.
    pub(crate) draw: frontend_core::DrawPolicy,
    /// The open card drop-down: the toolbar site that owns it, its search
    /// text and the entries the search narrows (`None` while every
    /// drop-down is closed, so each opening starts with an empty search).
    pub(crate) fleet_card_filter:
        Option<(crate::fleet_toolbar::Site, crate::fleet_toolbar::CardSearch)>,
    /// The fleet toolbar's filter field buffer, shared by every toolbar on
    /// screen and edited in place by ImGui (no allocation per frame).
    pub(crate) fleet_filter_edit: dear_imgui_rs::ImString,
    /// The fleet toolbar's count-bearing labels (one set for every site that
    /// draws the toolbar), rebuilt only when the fleet model's generation
    /// moves.
    pub(crate) fleet_labels: crate::fleet_toolbar::FleetLabels,
    /// The one world picker every Switch world entry opens (a world marker,
    /// the Fleet window's World / login cell and the toolbar's Switch world
    /// button); closed until one asks.
    pub(crate) world_picker: crate::world_picker::WorldPicker,
    /// Core-owned map custody: staged actions, selected destination, cache
    /// demand, bake consent and panel input channel.
    pub(crate) map_desk: frontend_core::MapDesk,
    /// One application-owned map view/catalogue, never a copy on each bot.
    pub map_model: frontend_core::walk_map::WalkMap,
    pub map_catalogue: Option<Arc<frontend_core::walk_map::WalkCatalogue>>,
    pub map_images: Option<Arc<frontend_core::walk_map::WalkReadyImages>>,
    pub observed_map_services: Vec<frontend_core::walk_map::WalkObservedService>,
    map_catalogue_named: bool,
    map_catalogue_unavailable: bool,
    map_catalogue_failed_inputs: Option<frontend_core::walk_map::WalkCatalogueBuildInputs>,
    /// Last published-catalogue probe or retry after a failed bind.
    /// The cadence prevents work on every frame.
    map_catalogue_probe: Option<Instant>,
    /// WalkTo Send: focused vs group checklist. Recomputed on open/refresh.
    pub walk_send: WalkSendState,
    /// Nav config window open flag (non-modal, same as General config).
    pub nav_settings_open: bool,
    /// Non-modal settings window (renderer / capture / mem).
    pub global_settings_open: bool,
    pub debug_panel: crate::debug_panel::DebugPanelState,
    pub debug_panel_open: bool,
    pub debug_open_teleports: bool,
    /// A File scenario owns every game effect of the role accounts, so the
    /// core sends no tutorial probe and clicks no reply box for them.
    file_owned: bool,
    /// Forgotten-password confirm: delete the vault file (locked only).
    pub vault_reset_open: bool,
    pub vault_reset_understood: bool,
    /// Chooser ✕ waiting on the same confirm popup; `None` not pending.
    pub pending_profile_delete: Option<String>,
    pub delete_understood: bool,
    #[cfg(feature = "js")]
    /// The rs2b0t profile import in the Profiles window: whether it is
    /// open, its flow, the text it shows while writes settle, and the
    /// delete-file confirm.
    pub profile_import_open: bool,
    #[cfg(feature = "js")]
    pub profile_import: frontend_core::rs2b0t_import::ProfileImport,
    #[cfg(feature = "js")]
    pub profile_import_lines: Vec<String>,
    #[cfg(feature = "js")]
    pub profile_import_settled: bool,
    #[cfg(feature = "js")]
    pub import_delete_understood: bool,
    /// Where the Profiles divider sits, as a fraction of the split region:
    /// `[0]` the list's width side by side, `[1]` its height stacked.
    pub profiles_split: [f32; 2],
    /// Live-harness overlay: the scenario's `NavSettings` for this session
    /// without writing prefs. `None` = operator `ui.nav`.
    pub nav_overlay: Option<NavSettings>,
    /// Optional headed live paint override; never persisted with operator UI.
    nav_paints_override: Option<bool>,
    /// Optional headed/live memory override; never persisted with operator UI.
    memory_override: Option<bool>,
    /// Per-frame nav-paint mirror the slot threads publish from each frame;
    /// `pump_status` re-copies it from `ui.nav` / [`Session::nav_overlay`]
    /// every UI frame.
    nav_publish: Arc<Mutex<NavPublishCfg>>,
    /// Overlay generation: bumped whenever the focused traveller's route
    /// can change (a new arm, or the focused profile switching). The path
    /// overlay rebuilds immediately on a bump instead of waiting for its
    /// 1 s raster cadence.
    route_gen: u64,
    mainland_sent: Arc<Mutex<HashSet<String>>>,
    /// Flat-model scatter: after scene 2, `::tele` each slot to a shuffled
    /// walkable tile (every slot is a full Client and seeds itself).
    scatter: Arc<AtomicBool>,
    /// The server-profile binding: launch inputs, prepared template and its
    /// validation, and the play connection derived from the profile.
    pub(crate) launcher: ProfileLauncher,
    state_root: frontend_core::launch::StateRoot,
    /// Interactive Unlock clicked before preparation/final validation finished.
    requested_unlock: Option<Passphrase>,
    /// Multibox wall membership (chooser / latch / bulk ops). The UI reads
    /// it for the chooser and rail; [`Session`] methods drive it.
    pub wall: Wall,
    /// MultiBox toggle: rail (or grid) policy is up. `Focus.wall_open`
    /// mirrors this so extra rasters only run while the wall is visible.
    pub multibox: bool,
    /// Persisted panel prefs (last focus + per-profile collapsed sections).
    pub ui: crate::ui_state::PanelUiState,
    /// The script picked in Browse (compiled id or loaded script card);
    /// `None` until one is selected. Selecting never Starts — Start is the
    /// section button. This is the focused heading; per-profile pending
    /// Browse lives in the shared [`frontend_core::Scripts`].
    pub script_sel: Option<ScriptChoice>,
    /// Shared script coordination (card library and catalog, assignment,
    /// per-profile parameters, Start/Stop all, reload, Apply to all).
    pub scripts: frontend_core::Scripts,
    /// Browse picker open flag (the Scripts window in `app.rs`).
    pub script_browse_open: bool,
    #[cfg(any(feature = "js", feature = "luau"))]
    /// Load file browser open flag (the Load window in `app.rs`).
    pub script_load_open: bool,
    #[cfg(any(feature = "js", feature = "luau"))]
    /// Current directory in the out-of-tree Load file browser.
    pub script_load_dir: PathBuf,
    #[cfg(any(feature = "js", feature = "luau"))]
    /// Selected row in the Load file browser.
    pub script_load_sel: usize,
    #[cfg(any(feature = "js", feature = "luau"))]
    /// Search box in the shared file dialog (Load or Import catalog).
    pub script_dialog_search: String,
    #[cfg(any(feature = "js", feature = "luau"))]
    /// Shared file-dialog sort column.
    pub script_dialog_sort: crate::script_picker::DialogSort,
    #[cfg(any(feature = "js", feature = "luau"))]
    pub script_dialog_sort_desc: bool,
    #[cfg(feature = "js")]
    /// First-run rs2b0t clone-root folder picker (when `$RS2B0T` unset).
    pub rs2b0t_catalog_open: bool,
    #[cfg(feature = "js")]
    /// Show **Not now** (first-run only; later Import catalog… does not defer).
    pub rs2b0t_catalog_defer_ok: bool,
    #[cfg(feature = "js")]
    /// Browse already asked for a clone root this session (no root known):
    /// a later Browse only brings its window forward.
    pub(crate) rs2b0t_browse_prompted: bool,
    #[cfg(feature = "js")]
    /// Current directory in the rs2b0t folder picker.
    pub rs2b0t_catalog_dir: PathBuf,
    /// Script Browse category filter (`None` = all categories).
    pub browse_category_filter: Option<String>,
    /// Script Browse text filter: every term must appear in a card's name,
    /// description, category or tags (empty lists every card).
    pub browse_text_filter: String,
    /// Script prefs window open flag.
    pub script_prefs_open: bool,
    /// Search input for a searchable script-parameter combo while it is open.
    pub script_parameter_filter: String,
    /// Setting id that owns `script_parameter_filter` while its combo is open.
    pub script_parameter_filter_id: Option<String>,
    /// Retained copy of the selected card's schema the parameter editors
    /// walk while they change the session (copied only when it changes).
    pub(crate) script_param_schema: frontend_core::scripts::OwnedSchema,
    /// Reused range and draft-detail text, so warm prefs frames do not allocate it.
    pub(crate) script_parameter_label: String,
    /// Loadouts CRUD window (non-modal).
    pub loadouts_open: bool,
    /// Item search box for the active slot or supply row.
    pub loadouts_search: String,
    /// Equipment slot currently picking an item.
    pub loadouts_search_slot: Option<api::loadout::WornSlot>,
    /// Supply row currently picking an item.
    pub loadouts_search_supply: Option<usize>,
    /// Weak selected-data/query key for cached loadout search results.
    pub(crate) loadouts_search_cache_key: Option<(
        Option<std::sync::Weak<api::game_data::SelectedGameData>>,
        String,
        Option<api::loadout::WornSlot>,
    )>,
    /// Search results and formatted rows stay stable between query/data changes.
    pub(crate) loadouts_search_hits: Vec<api::game_data::ItemSearchHit>,
    pub(crate) loadouts_picker_rows: crate::name_picker::PickerRows,
    /// Per-supply quantity text buffers (stable across frames while editing).
    pub loadouts_qty_bufs: Vec<String>,
    /// Process-wide equipment/inventory presets: the rows, the selected
    /// one, its draft and the status line the loadout rows of the command
    /// seam act on.
    pub loadouts: LoadoutForm,
    /// Server roster window (non-modal).
    pub servers_open: bool,
    /// Form buffers for the panel Servers window.
    pub servers_ui: crate::servers::ServerEditorUi,
    catalog_core_enabled: bool,
    pair_core_enabled: bool,
    pub(super) live_script_stop_wait_started: Option<Instant>,
    #[cfg(test)]
    catalog_core_watch: Arc<Mutex<Option<host_play::catalog_core::CoreWatch>>>,
    #[cfg(test)]
    paired_core_watch: Arc<Mutex<Option<host_play::paired_core::PairWatch>>>,
    #[cfg(all(test, feature = "js"))]
    external_core_watch: Arc<Mutex<Option<host_play::external_loader::ExternalWatch>>>,
    #[cfg(feature = "js")]
    external_core_enabled: bool,
    #[cfg(feature = "js")]
    external_ts: Option<PathBuf>,
    /// Focused-slot speaker, reconciled from the client's applied memory mode,
    /// never from the queued setting.
    audio: Arc<AudioGate<AudioOut>>,
    /// Mem-popup Relog-now armed for this bot: the first click only arms
    /// (a running script would be interrupted), the second click relogs.
    /// Cleared when the relog starts or the button targets another bot.
    mem_relog_armed: Option<String>,
    /// Whether focus/multibox writes land on disk prefs. `true` in
    /// `Session::new`; every `live_prepare_*` flips it off so an ephemeral
    /// live boot never touches the operator's `last_focus`.
    pub persist_ui: bool,
    /// One-time notice that other profiles keep running after MultiBox off
    /// or a single-mode switch.
    pub background_ack_open: bool,
    /// Explicit PREPARE / RUN-PREPARED fixture path (default live is unchanged).
    pub fixture_mode: frontend_core::live::FixtureMode,
    /// Optional identity receipt path; default `~/.274bot/fixtures/<scenario>.json`.
    pub fixture_path: Option<PathBuf>,
}

/// A panel-owned line (audio, seeding) for `name` on the shared log.
fn slot_log(name: &str, level: Level, message: &str) {
    frontend_core::log::global().slot_line(name, Source::Host, level, message);
}

/// A panel-owned line no slot owns (vault, profile binding).
fn process_log(level: Level, message: &str) {
    frontend_core::log::global().process_line(Source::Host, level, message);
}

#[cfg(test)]
impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SessionStartupError {
    #[error(transparent)]
    PanelPreferences(#[from] crate::ui_state::PanelUiStateError),
}

impl Session {
    /// Empty session for tests. Product startup uses [`Self::with_instance`].
    #[cfg(test)]
    pub fn new() -> Self {
        Self::with_instance(frontend_core::launch::InstancePermit::skip())
            .expect("isolated saved data is readable")
    }

    /// Product startup passes the exclusive root permit before loading saved
    /// state. Isolated library tests can pass `InstancePermit::skip()`.
    pub fn with_instance(
        instance: frontend_core::launch::InstancePermit,
    ) -> Result<Self, SessionStartupError> {
        #[cfg(test)]
        frontend_core::test_support::IsolatedStores::ensure_thread();
        let mut core = OperatorSession::open(instance);
        let state_root = frontend_core::launch::StateRoot::new(
            frontend_core::scripts::paths::bot_home().join(".274bot"),
        );
        let service = core.open_process_state(
            state_root.clone(),
            frontend_core::prefs::StateFrontend::Panel,
        );
        Self::with_core(core, state_root, service)
    }

    /// Product composition passes the same service and state root used for
    /// startup selection into the session and its eventual Play.
    pub(crate) fn with_local_state(
        instance: frontend_core::launch::InstancePermit,
        state_root: frontend_core::launch::StateRoot,
        service: Arc<frontend_core::launch::LocalStateService>,
    ) -> Result<Self, SessionStartupError> {
        #[cfg(test)]
        frontend_core::test_support::IsolatedStores::ensure_thread();
        let mut core = OperatorSession::open(instance);
        core.bind_local_state(Arc::clone(&service));
        Self::with_core(core, state_root, service)
    }

    fn with_core(
        mut core: OperatorSession<SlotIo>,
        state_root: frontend_core::launch::StateRoot,
        service: Arc<frontend_core::launch::LocalStateService>,
    ) -> Result<Self, SessionStartupError> {
        let mut launcher = ProfileLauncher::legacy_local();
        launcher.bind_local_state(service);
        let (scripts, library_error) = frontend_core::Scripts::open_default(&core);
        let preferences = core
            .preferences()
            .expect("the session's local state was bound just now");
        let preferences_ready = preferences.ready();
        let mut ui = crate::ui_state::load(&preferences)?;
        let walk_permissions = core.adopt_operator_preferences();
        let pvp_start_fights =
            frontend_core::PvpSettingView::new(core.pvp_start_fights().unwrap_or(false));
        let mut quester_paths = frontend_core::QuesterPathsController::default();
        quester_paths.restore(&preferences);
        let quester_paths_folder_edit = quester_paths
            .settings()
            .folder()
            .to_string_lossy()
            .into_owned();
        let mut pending_nav_members = HashMap::new();
        apply_walk_permissions_to_nav(&mut ui.nav, walk_permissions, &mut pending_nav_members);
        let capture_pref = ui.capture;
        let (sidecar_50_pref, focused_50_pref) = (ui.sidecar_50, ui.focused_50);
        let map_desk = frontend_core::MapDesk::new(ui.map_bake);

        // Loaded now through the service. A file it refused leaves the form
        // empty with the reason, which the Loadouts window shows as its status.
        let loadouts = LoadoutForm::operator_of(&core);
        // A missing catalogue-reference source is a first run; a refused or
        // corrupt source is said out loud (and nothing is saved over it):
        // logged once and shown on the banner by `follow_core_preferences`.
        if let Some(error) = library_error {
            core.report_library_error(error);
        }
        let mut error = None;
        core.project_startup_error(&mut error);
        Ok(Self {
            #[cfg(feature = "scenario-luau")]
            slot_frames: Arc::new(Mutex::new(HashMap::new())),
            focus: Arc::new(Mutex::new(crate::focus::Focus {
                focused: None,
                renderer: true,
                game_pane_open: true,
                capture: capture_pref,
                only_render_selected: true,
                sidecar_50: sidecar_50_pref,
                live_full_rate: false,
                focused_50: focused_50_pref,
                wall_open: false,
                wall: Vec::new(),
                renderer_by: HashMap::new(),
            })),
            core,
            play_retired: false,
            error,
            error_expiry: frontend_core::ErrorExpiry::default(),
            mainland: Arc::new(AtomicBool::new(
                env::var("BOT_MAINLAND").as_deref() == Ok("1"),
            )),
            log_pane: crate::log_pane::LogPane::default(),
            log_window_open: false,
            log_window_body_drawn: false,
            pass_scratch: Passphrase::with_capacity(256),
            statuses: frontend_core::StatusBuf::default(),
            profile_editor: frontend_core::ProfileEditor::new(),
            window_focus: None,
            #[cfg(feature = "js")]
            profile_import_open: false,
            #[cfg(feature = "js")]
            profile_import: frontend_core::rs2b0t_import::ProfileImport::new(),
            #[cfg(feature = "js")]
            profile_import_lines: Vec::new(),
            #[cfg(feature = "js")]
            profile_import_settled: false,
            #[cfg(feature = "js")]
            import_delete_understood: false,
            profiles_split: [0.4, 0.35],
            fleet_open: false,
            fleet_model: frontend_core::FleetModel::new(),
            draw: frontend_core::DrawPolicy::new(
                capture_pref,
                sidecar_50_pref,
                focused_50_pref,
                true,
            ),
            fleet_card_filter: None,
            fleet_filter_edit: dear_imgui_rs::ImString::with_capacity(64),
            fleet_labels: crate::fleet_toolbar::FleetLabels::default(),
            world_picker: crate::world_picker::WorldPicker::default(),
            walkto_open: false,
            route_through_zones: false,
            walk_permissions,
            pvp_start_fights,
            preferences,
            #[cfg(feature = "luau")]
            luau_setting: frontend_core::luau_prefs::LuauSettingView::default(),
            #[cfg(feature = "luau")]
            luau_confirmation_submitted: false,
            preferences_ready,
            startup_focus_pending: None,
            panel_preference_writes: Vec::new(),
            pending_panel_members: Vec::new(),
            panel_request_seq: 0,
            pending_nav_members,
            preference_write_errors: Vec::new(),
            setting_events: Vec::new(),
            setting_events_overflowed: false,
            record_setting_events: false,
            feedback_scratch: String::new(),
            setting_drafts: SettingDrafts::default(),
            capture_devices: Some(capture_pref),
            quester_paths,
            quester_paths_folder_edit,
            quester_paths_folder_dirty: false,
            quester_folder_submitted: None,
            panel_rebased: (None, false),
            launch_previews: LaunchPreviews::default(),
            special_areas_dropped: false,
            nav_rebased: None,
            map_desk,
            map_model: frontend_core::walk_map::WalkMap::new(),
            map_catalogue: None,
            map_images: None,
            observed_map_services: Vec::new(),
            map_catalogue_named: false,
            map_catalogue_unavailable: false,
            map_catalogue_failed_inputs: None,
            map_catalogue_probe: None,
            walk_send: WalkSendState::default(),
            nav_settings_open: false,
            global_settings_open: false,
            debug_panel: crate::debug_panel::DebugPanelState::default(),
            debug_panel_open: false,
            debug_open_teleports: false,
            file_owned: false,
            vault_reset_open: false,
            vault_reset_understood: false,
            pending_profile_delete: None,
            delete_understood: false,
            nav_overlay: None,
            nav_paints_override: None,
            memory_override: None,
            nav_publish: Arc::new(Mutex::new(NavPublishCfg::default())),
            route_gen: 0,
            mainland_sent: Arc::new(Mutex::new(HashSet::new())),
            scatter: Arc::new(AtomicBool::new(false)),
            wall: Wall::default(),
            multibox: false,
            ui,
            script_sel: None,
            scripts,
            script_browse_open: false,
            #[cfg(any(feature = "js", feature = "luau"))]
            script_load_open: false,
            #[cfg(any(feature = "js", feature = "luau"))]
            script_load_dir: crate::script_picker::default_load_browse_dir(None),
            #[cfg(any(feature = "js", feature = "luau"))]
            script_load_sel: 0,
            #[cfg(any(feature = "js", feature = "luau"))]
            script_dialog_search: String::new(),
            #[cfg(any(feature = "js", feature = "luau"))]
            script_dialog_sort: crate::script_picker::DialogSort::Name,
            #[cfg(any(feature = "js", feature = "luau"))]
            script_dialog_sort_desc: false,
            #[cfg(feature = "js")]
            rs2b0t_catalog_open: false,
            #[cfg(feature = "js")]
            rs2b0t_catalog_defer_ok: false,
            #[cfg(feature = "js")]
            rs2b0t_browse_prompted: false,
            #[cfg(feature = "js")]
            rs2b0t_catalog_dir: crate::script_picker::default_load_browse_dir(None),
            browse_category_filter: None,
            browse_text_filter: String::new(),
            script_prefs_open: false,
            script_parameter_filter: String::new(),
            script_parameter_filter_id: None,
            script_param_schema: frontend_core::scripts::OwnedSchema::default(),
            script_parameter_label: String::new(),
            loadouts_open: false,
            loadouts_search: String::new(),
            loadouts_search_slot: None,
            loadouts_search_supply: None,
            loadouts_search_cache_key: None,
            loadouts_search_hits: Vec::new(),
            loadouts_picker_rows: crate::name_picker::PickerRows::default(),
            loadouts_qty_bufs: Vec::new(),
            loadouts,
            servers_open: false,
            servers_ui: crate::servers::ServerEditorUi::default(),
            live_script_stop_wait_started: None,
            catalog_core_enabled: false,
            pair_core_enabled: false,
            #[cfg(test)]
            catalog_core_watch: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            paired_core_watch: Arc::new(Mutex::new(None)),
            #[cfg(all(test, feature = "js"))]
            external_core_watch: Arc::new(Mutex::new(None)),
            #[cfg(feature = "js")]
            external_core_enabled: false,
            #[cfg(feature = "js")]
            external_ts: None,
            audio: Arc::new(AudioGate::default()),
            mem_relog_armed: None,
            persist_ui: true,
            background_ack_open: false,
            fixture_mode: frontend_core::live::FixtureMode::Default,
            fixture_path: None,
            state_root,
            launcher,
            requested_unlock: None,
        })
    }
}

impl Session {
    /// Retire every slot through Quit before the window releases its GPU driver.
    pub(crate) fn retire_play(&mut self) {
        if self.play_retired {
            return;
        }
        self.play_retired = true;
        let (core, mut surface) = self.core_and_surface();
        let _ = core.submit(OperatorCommand::Quit, Targets::Everyone, &mut surface);
    }
}

/// Detach the nav world only after slot threads join, so no live observe reads a cleared `pack()`.
impl Drop for Session {
    fn drop(&mut self) {
        self.release_walk_map();
        // Window close is Quit. Terminal frames retire_play while the GPU window is still open.
        self.retire_play();
        crate::picker::set_pack(None);
    }
}

mod chooser;
mod windows;
pub use frontend_core::{FormLeave, LeavePrompt};
pub use windows::PanelWindow;

mod commands;
mod debug_cheats;
mod debug_tools;
mod frame_hook;
mod live_prepare;
mod map_ops;
mod nav_paint;
mod preference_adoption;
mod preference_types;
mod preferences;
mod profile;
mod render_settings;
mod scripts;
mod selection;
mod setting_drafts;
mod startup;
mod status;
mod surface;
mod walk_send;
mod wall_rail;
pub use self::debug_cheats::*;
use self::frame_hook::*;
use self::nav_paint::*;
pub(crate) use self::preference_types::*;
pub use self::surface::*;
pub use self::walk_send::*;
