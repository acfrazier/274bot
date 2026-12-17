//! The `Session` type itself and its product/test composition: every field
//! the panel adapter keeps, and the constructors that build it from the
//! shared operator core, the local-state service and the launch profile.

use super::*;

use std::collections::{HashMap, HashSet};
use std::env;
#[cfg(any(feature = "js", feature = "luau", feature = "live-harness"))]
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::nav_settings::NavSettings;
use crate::wall::Wall;
use client_adapter::sound::output::AudioOut;
use frontend_core::frames::AudioGate;
use frontend_core::launch::{Passphrase, ProfileLauncher};
use frontend_core::prefs::UiPreferences;
use frontend_core::scripts::{LoadoutForm, ScriptChoice};
use frontend_core::OperatorSession;

pub struct Session {
    /// Shared focus policy; slot threads read it every frame (observe) to
    /// apply `client.set_draw(draw_for_slot(&focus, name))`, so only the
    /// focused slot rasters.
    pub focus: Arc<Mutex<crate::focus::Focus>>,
    /// Each slot's frame mailbox, read by the frame hook to see which frames
    /// the renderer painted (File nav-paint evidence).
    #[cfg(feature = "scenario-luau")]
    pub(crate) slot_frames: Arc<Mutex<HashMap<String, Arc<FrameBuf>>>>,
    /// Shared operator lifecycle: vault, play, fleet membership and latch,
    /// the selected bot (mirrored into `focus.focused` for slot threads),
    /// per-slot [`SlotIo`], removals and operation results.
    pub core: OperatorSession<SlotIo>,
    /// Terminal Quit was submitted; Drop must not submit it a second time.
    pub(crate) play_retired: bool,
    /// Last vault/connection error shown in the banner.
    pub error: Option<String>,
    /// The banner message's expiry clock ([`Self::expire_error`]).
    pub(crate) error_expiry: frontend_core::ErrorExpiry<ErrorNeed>,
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
    /// Whether the process writer has published the first readable cache.
    pub(crate) preferences_ready: bool,
    /// Automatic unlock or saved-profile focus deferred to a preference poll
    /// after cache adoption. Explicit selection cancels it.
    pub(crate) startup_focus_pending: Option<StartupFocus>,
    /// Service-owned writes remain watched by the panel even when the
    /// settings surface that submitted them is closed.
    pub(crate) panel_preference_writes: Vec<PanelPreferenceWrite>,
    /// The panel-owned writes accepted and not yet settled, oldest first:
    /// each previews its value until its own result arrives.
    pub(crate) pending_panel_members: Vec<PanelPreferenceMember>,
    /// The last request identity handed out.
    pub(crate) panel_request_seq: u64,
    /// The durable version the panel-owned members last followed, and
    /// whether a bot was focused then. The raster and memory controls show
    /// the focused bot's modes or, with no bot focused, the saved document:
    /// a change of either part rebases them.
    pub(crate) panel_rebased: (Option<api::local_state::StoreVersion>, bool),
    /// What the launch controls show while their save is pending.
    pub(crate) launch_previews: LaunchPreviews,
    /// Shared Nav values changed by an accepted command but not yet durable.
    pub(crate) pending_nav_members: HashMap<&'static str, bool>,
    /// Failed panel-owned writes, one per member path, each kept at its
    /// setting until a later write of it lands or the error timeout passes.
    pub(crate) preference_write_errors: Vec<PanelWriteError>,
    /// Panel-owned setting transitions retained for the headed recorder.
    pub(crate) setting_events: Vec<frontend_core::SettingEvent>,
    /// Set when the bounded event queue drops at least one transition.
    pub(crate) setting_events_overflowed: bool,
    /// Whether setting transitions are recorded.
    pub(crate) record_setting_events: bool,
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
    pub(crate) capture_devices: Option<bool>,
    /// Shared Quester Paths settings and reload lifecycle.
    pub(crate) quester_paths: frontend_core::QuesterPathsController,
    pub(crate) quester_paths_folder_edit: String,
    /// Preserve uncommitted text while the durable controller is adopted.
    pub(crate) quester_paths_folder_dirty: bool,
    /// The folder text the last committed write carries while it is pending;
    /// the field keeps it until the write ends.
    pub(crate) quester_folder_submitted: Option<String>,
    /// A pending special-areas preview was dropped (its write ended).
    pub(crate) special_areas_dropped: bool,
    /// The durable version the shared Nav members last followed.
    pub(crate) nav_rebased: Option<api::local_state::StoreVersion>,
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
    pub(crate) map_catalogue_named: bool,
    pub(crate) map_catalogue_unavailable: bool,
    pub(crate) map_catalogue_failed_inputs:
        Option<frontend_core::walk_map::WalkCatalogueBuildInputs>,
    /// Last published-catalogue probe or retry after a failed bind.
    /// The cadence prevents work on every frame.
    pub(crate) map_catalogue_probe: Option<Instant>,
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
    pub(crate) file_owned: bool,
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
    pub(crate) nav_paints_override: Option<bool>,
    /// Optional headed/live memory override; never persisted with operator UI.
    pub(crate) memory_override: Option<bool>,
    /// Per-frame nav-paint mirror the slot threads publish from each frame;
    /// `pump_status` re-copies it from `ui.nav` / [`Session::nav_overlay`]
    /// every UI frame.
    pub(crate) nav_publish: Arc<Mutex<NavPublishCfg>>,
    /// Overlay generation: bumped whenever the focused traveller's route
    /// can change (a new arm, or the focused profile switching). The path
    /// overlay rebuilds immediately on a bump instead of waiting for its
    /// 1 s raster cadence.
    pub(crate) route_gen: u64,
    pub(crate) mainland_sent: Arc<Mutex<HashSet<String>>>,
    /// Flat-model scatter: after scene 2, `::tele` each slot to a shuffled
    /// walkable tile (every slot is a full Client and seeds itself).
    pub(crate) scatter: Arc<AtomicBool>,
    /// The server-profile binding: launch inputs, prepared template and its
    /// validation, and the play connection derived from the profile.
    pub(crate) launcher: ProfileLauncher,
    pub(crate) state_root: frontend_core::launch::StateRoot,
    /// Interactive Unlock clicked before preparation/final validation finished.
    pub(crate) requested_unlock: Option<Passphrase>,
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
    /// Questionable-style floating Quester window (non-modal).
    pub quester_open: bool,
    /// Per-account isolated Quester window UI state (zero cross-account bleed).
    pub quester_ui: frontend_core::scripts::QuesterUiStore,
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
    #[cfg(feature = "live-harness")]
    pub(crate) catalog_core_enabled: bool,
    #[cfg(feature = "live-harness")]
    pub(crate) pair_core_enabled: bool,
    #[cfg(feature = "live-harness")]
    pub(crate) live_script_stop_wait_started: Option<Instant>,
    #[cfg(all(test, feature = "live-harness"))]
    pub(crate) catalog_core_watch: Arc<Mutex<Option<host::catalog_core::CoreWatch>>>,
    #[cfg(all(test, feature = "live-harness"))]
    pub(crate) paired_core_watch: Arc<Mutex<Option<host::paired_core::PairWatch>>>,
    #[cfg(all(test, feature = "js", feature = "live-harness"))]
    pub(crate) external_core_watch: Arc<Mutex<Option<host::external_loader::ExternalWatch>>>,
    #[cfg(all(feature = "js", feature = "live-harness"))]
    pub(crate) external_core_enabled: bool,
    #[cfg(all(feature = "js", feature = "live-harness"))]
    pub(crate) external_ts: Option<PathBuf>,
    /// Focused-slot speaker, reconciled from the client's applied memory mode,
    /// never from the queued setting.
    pub(crate) audio: Arc<AudioGate<AudioOut>>,
    /// First-run background SoundFont fetch-and-preload worker, reaped once finished.
    pub(crate) soundfont_fetch: Option<std::thread::JoinHandle<()>>,
    /// Mem-popup Relog-now armed for this bot: the first click only arms
    /// (a running script would be interrupted), the second click relogs.
    /// Cleared when the relog starts or the button targets another bot.
    pub(crate) mem_relog_armed: Option<String>,
    /// Whether focus/multibox writes land on disk prefs. `true` in
    /// `Session::new`; every `live_prepare_*` flips it off so an ephemeral
    /// live boot never touches the operator's `last_focus`.
    pub persist_ui: bool,
    /// One-time notice that other profiles keep running after MultiBox off
    /// or a single-mode switch.
    pub background_ack_open: bool,
    /// Explicit PREPARE / RUN-PREPARED fixture path (default live is unchanged).
    #[cfg(feature = "live-harness")]
    pub fixture_mode: frontend_core::live::FixtureMode,
    /// Optional identity receipt path; default `~/.274bot/fixtures/<scenario>.json`.
    #[cfg(feature = "live-harness")]
    pub fixture_path: Option<PathBuf>,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionStartupError {
    #[error(transparent)]
    PanelPreferences(#[from] crate::ui_state::PanelUiStateError),
}

impl Session {
    /// Empty session for tests. Product startup uses [`Self::with_local_state`].
    #[cfg(test)]
    pub fn new() -> Self {
        Self::open().expect("isolated saved data is readable")
    }

    /// Open a session against the current bot home's state root.
    pub fn open() -> Result<Self, SessionStartupError> {
        #[cfg(test)]
        frontend_core::test_support::IsolatedStores::ensure_thread();
        let mut core = OperatorSession::open();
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
        state_root: frontend_core::launch::StateRoot,
        service: Arc<frontend_core::launch::LocalStateService>,
    ) -> Result<Self, SessionStartupError> {
        #[cfg(test)]
        frontend_core::test_support::IsolatedStores::ensure_thread();
        let mut core = OperatorSession::open();
        core.bind_local_state(Arc::clone(&service));
        Self::with_core(core, state_root, service)
    }

    fn with_core(
        mut core: OperatorSession<SlotIo>,
        state_root: frontend_core::launch::StateRoot,
        service: Arc<frontend_core::launch::LocalStateService>,
    ) -> Result<Self, SessionStartupError> {
        let boot = boot_inputs(&mut core, service)?;
        let (nav_publish, mainland_sent, scatter) = initial_shared_state();
        let audio = initial_audio_gate();
        let defaults = initial_ui_defaults();
        Ok(Self {
            #[cfg(feature = "scenario-luau")]
            slot_frames: initial_slot_frames(),
            focus: initial_focus(&boot.ui),
            core,
            play_retired: false,
            error: boot.error,
            error_expiry: frontend_core::ErrorExpiry::default(),
            mainland: initial_mainland_flag(),
            log_pane: defaults.log_pane,
            log_window_open: false,
            log_window_body_drawn: false,
            pass_scratch: Passphrase::with_capacity(256),
            statuses: defaults.statuses,
            profile_editor: defaults.profile_editor,
            window_focus: None,
            #[cfg(feature = "js")]
            profile_import_open: false,
            #[cfg(feature = "js")]
            profile_import: frontend_core::rs2b0t_import::ProfileImport::new(),
            #[cfg(feature = "js")]
            profile_import_lines: vec![],
            #[cfg(feature = "js")]
            profile_import_settled: false,
            #[cfg(feature = "js")]
            import_delete_understood: false,
            profiles_split: [0.4, 0.35],
            fleet_open: false,
            fleet_model: defaults.fleet_model,
            draw: frontend_core::DrawPolicy::new(frontend_core::DrawSettings {
                capture: boot.capture_pref,
                sidecar_50: boot.sidecar_50_pref,
                focused_50: boot.focused_50_pref,
                persist: true,
            }),
            fleet_card_filter: None,
            fleet_filter_edit: defaults.fleet_filter_edit,
            fleet_labels: defaults.fleet_labels,
            world_picker: defaults.world_picker,
            walkto_open: false,
            route_through_zones: false,
            walk_permissions: boot.walk_permissions,
            pvp_start_fights: boot.pvp_start_fights,
            preferences: boot.preferences,
            preferences_ready: boot.preferences_ready,
            startup_focus_pending: None,
            panel_preference_writes: vec![],
            pending_panel_members: vec![],
            panel_request_seq: 0,
            pending_nav_members: boot.pending_nav_members,
            preference_write_errors: vec![],
            setting_events: vec![],
            setting_events_overflowed: false,
            record_setting_events: false,
            feedback_scratch: defaults.feedback_scratch,
            setting_drafts: defaults.setting_drafts,
            capture_devices: Some(boot.capture_pref),
            quester_paths: boot.quester_paths,
            quester_paths_folder_edit: boot.quester_paths_folder_edit,
            quester_paths_folder_dirty: false,
            quester_folder_submitted: None,
            panel_rebased: (None, false),
            launch_previews: defaults.launch_previews,
            special_areas_dropped: false,
            nav_rebased: None,
            map_desk: boot.map_desk,
            map_model: frontend_core::walk_map::WalkMap::new(),
            map_catalogue: None,
            map_images: None,
            observed_map_services: vec![],
            map_catalogue_named: false,
            map_catalogue_unavailable: false,
            map_catalogue_failed_inputs: None,
            map_catalogue_probe: None,
            walk_send: defaults.walk_send,
            nav_settings_open: false,
            global_settings_open: false,
            debug_panel: defaults.debug_panel,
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
            nav_publish,
            route_gen: 0,
            mainland_sent,
            scatter,
            wall: Wall::default(),
            multibox: false,
            ui: boot.ui,
            script_sel: None,
            scripts: boot.scripts,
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
            browse_text_filter: defaults.browse_text_filter,
            script_prefs_open: false,
            script_parameter_filter: defaults.script_parameter_filter,
            script_parameter_filter_id: None,
            script_param_schema: frontend_core::scripts::OwnedSchema::default(),
            script_parameter_label: defaults.script_parameter_label,
            loadouts_open: false,
            quester_open: false,
            quester_ui: frontend_core::scripts::QuesterUiStore::default(),
            loadouts_search: defaults.loadouts_search,
            loadouts_search_slot: None,
            loadouts_search_supply: None,
            loadouts_search_cache_key: None,
            loadouts_search_hits: vec![],
            loadouts_picker_rows: crate::name_picker::PickerRows::default(),
            loadouts_qty_bufs: vec![],
            loadouts: boot.loadouts,
            servers_open: false,
            servers_ui: defaults.servers_ui,
            #[cfg(feature = "live-harness")]
            live_script_stop_wait_started: None,
            #[cfg(feature = "live-harness")]
            catalog_core_enabled: false,
            #[cfg(feature = "live-harness")]
            pair_core_enabled: false,
            #[cfg(all(test, feature = "live-harness"))]
            catalog_core_watch: initial_core_watches().0,
            #[cfg(all(test, feature = "live-harness"))]
            paired_core_watch: initial_core_watches().1,
            #[cfg(all(test, feature = "js", feature = "live-harness"))]
            external_core_watch: initial_external_watch(),
            #[cfg(all(feature = "js", feature = "live-harness"))]
            external_core_enabled: false,
            #[cfg(all(feature = "js", feature = "live-harness"))]
            external_ts: None,
            audio,
            soundfont_fetch: None,
            mem_relog_armed: None,
            persist_ui: true,
            background_ack_open: false,
            #[cfg(feature = "live-harness")]
            fixture_mode: frontend_core::live::FixtureMode::Default,
            #[cfg(feature = "live-harness")]
            fixture_path: None,
            state_root,
            launcher: boot.launcher,
            requested_unlock: None,
        })
    }
}

/// Launch inputs and persisted state every session boots from: the launcher,
/// scripts, preferences, walk permissions, quester paths, map desk, loadouts
/// and the projected startup error.
struct BootInputs {
    launcher: ProfileLauncher,
    scripts: frontend_core::Scripts,
    preferences: UiPreferences,
    preferences_ready: bool,
    ui: crate::ui_state::PanelUiState,
    walk_permissions: frontend_core::WalkGlobalsView,
    pvp_start_fights: frontend_core::PvpSettingView,
    quester_paths: frontend_core::QuesterPathsController,
    quester_paths_folder_edit: String,
    pending_nav_members: HashMap<&'static str, bool>,
    capture_pref: bool,
    sidecar_50_pref: bool,
    focused_50_pref: bool,
    map_desk: frontend_core::MapDesk,
    loadouts: LoadoutForm,
    error: Option<String>,
}

/// Load the launcher, scripts, preferences and walk permissions the session
/// boots with; a refused library source is reported through the core banner.
fn boot_inputs(
    core: &mut OperatorSession<SlotIo>,
    service: Arc<frontend_core::launch::LocalStateService>,
) -> Result<BootInputs, SessionStartupError> {
    let mut launcher = ProfileLauncher::legacy_local();
    launcher.bind_local_state(service);
    let (scripts, library_error) = frontend_core::Scripts::open_default(core);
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

    let loadouts = LoadoutForm::operator_of(core);
    if let Some(error) = library_error {
        core.report_library_error(error);
    }
    let mut error = None;
    core.project_startup_error(&mut error);
    Ok(BootInputs {
        launcher,
        scripts,
        preferences,
        preferences_ready,
        capture_pref: ui.capture,
        sidecar_50_pref: ui.sidecar_50,
        focused_50_pref: ui.focused_50,
        walk_permissions,
        pvp_start_fights,
        quester_paths,
        quester_paths_folder_edit,
        pending_nav_members,
        map_desk: frontend_core::MapDesk::new(ui.map_bake),
        loadouts,
        error,
        ui,
    })
}

/// Shared focus policy seeded from the persisted capture/sidecar prefs; slot
/// threads read it every frame (observe) to apply `client.set_draw(draw_for_slot(&focus, name))`.
fn initial_focus(ui: &crate::ui_state::PanelUiState) -> Arc<Mutex<crate::focus::Focus>> {
    let mut focus = crate::focus::Focus::with_residency(ui.viewport_residency);
    focus.capture = ui.capture;
    focus.sidecar_50 = ui.sidecar_50;
    focus.focused_50 = ui.focused_50;
    Arc::new(Mutex::new(focus))
}

/// BOT_MAINLAND=1 / host-play --mainland; not a panel checkbox.
fn initial_mainland_flag() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(
        env::var("BOT_MAINLAND").as_deref() == Ok("1"),
    ))
}

/// Session-wide publish/selection state shared with slot threads.
type SharedSessionState = (
    Arc<Mutex<NavPublishCfg>>,
    Arc<Mutex<HashSet<String>>>,
    Arc<AtomicBool>,
);

/// Session-wide publish/selection state shared with slot threads.
fn initial_shared_state() -> SharedSessionState {
    (
        Arc::new(Mutex::new(NavPublishCfg::default())),
        Arc::new(Mutex::new(HashSet::new())),
        Arc::new(AtomicBool::new(false)),
    )
}

/// Vault audio gate; the slot threads pull through it.
fn initial_audio_gate() -> Arc<AudioGate<AudioOut>> {
    Arc::new(AudioGate::default())
}

/// Each slot's frame mailbox, read by the frame hook to see which frames
/// the renderer painted (File nav-paint evidence).
#[cfg(feature = "scenario-luau")]
fn initial_slot_frames() -> Arc<Mutex<HashMap<String, Arc<FrameBuf>>>> {
    Arc::new(Mutex::new(HashMap::new()))
}

/// Test-only watches the catalog and pair core loaders report through.
#[cfg(all(test, feature = "live-harness"))]
type CoreWatches = (
    Arc<Mutex<Option<host::catalog_core::CoreWatch>>>,
    Arc<Mutex<Option<host::paired_core::PairWatch>>>,
);

/// Test-only watches the catalog and pair core loaders report through.
#[cfg(all(test, feature = "live-harness"))]
fn initial_core_watches() -> CoreWatches {
    (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)))
}

/// Default-constructed UI state the session starts with: display widgets,
/// Fleet window widgets, preference bookkeeping, window state and the
/// scratch text buffers the frame composes.
struct UiDefaults {
    log_pane: crate::log_pane::LogPane,
    statuses: frontend_core::StatusBuf,
    profile_editor: frontend_core::ProfileEditor,
    fleet_model: frontend_core::FleetModel,
    fleet_filter_edit: dear_imgui_rs::ImString,
    fleet_labels: crate::fleet_toolbar::FleetLabels,
    world_picker: crate::world_picker::WorldPicker,
    setting_drafts: SettingDrafts,
    launch_previews: LaunchPreviews,
    walk_send: WalkSendState,
    debug_panel: crate::debug_panel::DebugPanelState,
    servers_ui: crate::servers::ServerEditorUi,
    feedback_scratch: String,
    browse_text_filter: String,
    script_parameter_filter: String,
    script_parameter_label: String,
    loadouts_search: String,
}

fn initial_ui_defaults() -> UiDefaults {
    UiDefaults {
        log_pane: crate::log_pane::LogPane::default(),
        statuses: frontend_core::StatusBuf::default(),
        profile_editor: frontend_core::ProfileEditor::new(),
        fleet_model: frontend_core::FleetModel::new(),
        fleet_filter_edit: dear_imgui_rs::ImString::with_capacity(64),
        fleet_labels: crate::fleet_toolbar::FleetLabels::default(),
        world_picker: crate::world_picker::WorldPicker::default(),
        setting_drafts: SettingDrafts::default(),
        launch_previews: LaunchPreviews::default(),
        walk_send: WalkSendState::default(),
        debug_panel: crate::debug_panel::DebugPanelState::default(),
        servers_ui: crate::servers::ServerEditorUi::default(),
        feedback_scratch: String::new(),
        browse_text_filter: String::new(),
        script_parameter_filter: String::new(),
        script_parameter_label: String::new(),
        loadouts_search: String::new(),
    }
}

/// Test-only watch the external (JS) core loader reports through.
#[cfg(all(test, feature = "js", feature = "live-harness"))]
fn initial_external_watch() -> Arc<Mutex<Option<host::external_loader::ExternalWatch>>> {
    Arc::new(Mutex::new(None))
}
