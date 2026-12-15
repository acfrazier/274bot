use std::collections::HashSet;

use frontend_core::quester_paths::QuesterPathsView;
use frontend_core::scripts::{OwnedSchema, ScriptRunState};
use frontend_core::walk_map::{WalkMap, WalkSearch};
use frontend_core::{FleetCounts, MapBakeChoice, ResourceView, ViewportResidency, WalkGlobalsView};
use ratatui::layout::Rect;

use crate::arrange::Arrangement;
use crate::chat::ChatState;
use crate::fleet::FleetState;
use crate::layout::{Pane, Regions, Screen};
use crate::loadouts::LoadoutsState;
use crate::map::MapView;
use crate::script_params::ParamsState;
use crate::servers::ServersState;
use crate::settings::SettingsState;
use crate::vector::radar::RadarState;

use super::types::{ChatData, MapCatalogueStatus, MapMode, PendingSettings, TuiApp, WalkSendState};
use super::FrameText;

impl TuiApp {
    /// New app showing `title`; no slots, no map, no snapshot.
    pub fn new(title: impl Into<String>) -> Self {
        let state = default_state();
        TuiApp {
            title: title.into(),
            map_coverage: "coverage: unavailable until Map is opened".into(),
            settings_title: crate::settings::TITLE.to_string(),
            mouse_capture: true,
            pause_script_on_manual_walk_abort: true,
            tutorial_skip: Err(frontend_core::TutorialSkipRefusal::NotLocal),
            #[cfg(feature = "js")]
            rs2b0t_catalog_dir: default_catalog_browse_dir(),
            #[cfg(any(feature = "js", feature = "luau"))]
            script_load_dir: default_load_browse_dir(None),
            fleet_model: state.fleet_model,
            counts: state.counts,
            restart_badges: state.restart_badges,
            chat_data: state.chat_data,
            map: state.map,
            radar: state.radar,
            minimap_radar: RadarState::default(),
            scene: Default::default(),
            interact: Default::default(),
            map_model: state.map_model,
            map_search_index: state.map_search_index,
            walk_send: state.walk_send,
            chat: state.chat,
            settings: state.settings,
            nav: state.nav,
            walk_permissions: state.walk_permissions,
            settings_state: state.settings_state,
            settings_save: state.settings_save,
            quester_paths: state.quester_paths,
            quester_paths_controller: state.quester_paths_controller,
            pvp_start_fights: state.pvp_start_fights,
            combat_engine: state.combat_engine,
            combat_engine_dirty: false,
            pending: state.pending,
            loadouts_state: state.loadouts_state,
            servers_state: state.servers_state,
            names: vec![],
            profile_ids: vec![],
            focused: None,
            restart_badge_generation: 0,
            detail: None,
            inv_items: vec![],
            inv_objs: vec![],
            wires: Default::default(),
            inventory_grid: Default::default(),
            frame_text: FrameText::default(),
            #[cfg(test)]
            model_source: None,
            stats_rows: vec![],
            locs_near: vec![],
            world: None,
            map_reach: None,
            map_mode: MapMode::Cells,
            map_active: false,
            here: None,
            map_search_open: false,
            map_search: String::new(),
            map_search_results: vec![],
            map_search_sel: 0,
            map_pois: vec![],
            map_catalogue: None,
            map_poi_sel: None,
            map_catalogue_status: MapCatalogueStatus::Inactive,
            map_observed: vec![],
            route: None,
            walk_dest: None,
            map_route_through_zones: false,
            nav_preferences_dirty: vec![],
            settings_dirty: false,
            settings_profile: None,
            memory: None,
            settings_memory: None,
            map_bake: MapBakeChoice::Ask,
            viewport_residency: ViewportResidency::ActiveOnly,
            quester_paths_dirty: false,
            pause_script_on_manual_walk_abort_dirty: false,
            pvp_start_fights_request: None,
            friendly_targets: state.friendly_targets,
            friendly_edit_buf: state.friendly_edit_buf,
            friendly_request: None,
            look: super::Look::default(),
            shared_preferences: None,
            setting_feedback: vec![],
            preferences_refused: None,
            preferences_adopted: false,
            map_bake_dirty: false,
            viewport_residency_dirty: false,
            script_state: ScriptRunState::Idle,
            script_queued: false,
            script_sel: None,
            browse_changed: false,
            #[cfg(feature = "js")]
            reload_confirm: false,
            script_cards: vec![],
            script_card_choices: vec![],
            browse_filter: String::new(),
            browse_filter_editing: false,
            script_category_order: vec![],
            script_browse_open: false,
            browse_cursor: None,
            browse_scroll: 0,
            #[cfg(feature = "js")]
            rs2b0t_catalog_open: false,
            #[cfg(feature = "js")]
            catalog_list: crate::picker::ListCursor::default(),
            #[cfg(feature = "js")]
            catalog_import: super::types::CatalogImport::Choosing,
            #[cfg(feature = "js")]
            catalog_error: None,
            #[cfg(feature = "js")]
            catalog_known: HashSet::new(),
            #[cfg(feature = "js")]
            browse_after_import: None,
            #[cfg(feature = "js")]
            catalog_import_deferred: false,
            #[cfg(feature = "js")]
            script_failures_open: false,
            #[cfg(feature = "js")]
            script_failures: vec![],
            #[cfg(feature = "js")]
            failure_sel: 0,
            #[cfg(feature = "js")]
            failure_scroll: 0,
            #[cfg(any(feature = "js", feature = "luau"))]
            script_load_open: false,
            #[cfg(any(feature = "js", feature = "luau"))]
            load_list: crate::picker::ListCursor::default(),
            #[cfg(any(feature = "js", feature = "luau"))]
            script_load_last_dir: None,
            quester_start_zones: None,
            quester_start_zone_scroll: 0,
            quester_live: None,
            params_schema: OwnedSchema::default(),
            params_unavailable: None,
            params_bag: serde_json::Map::new(),
            params_state: ParamsState::default(),
            resources: ResourceView::default(),
            quit: false,
            error: None,
            background_notice: None,
            capacity: None,
            log: crate::log_pane::LogPaneState::default(),
            screen: Screen::Bot,
            key_focus: Pane::Fleet,
            arrange: Arrangement::default(),
            table: FleetState::default(),
            modal: None,
            regions: Regions::default(),
            chat_area: Rect::default(),
            script_area: Rect::default(),
        }
    }
}

/// The state objects every new app starts with, each at its type default;
/// bundled so [`TuiApp::new`] stays one exhaustive literal.
struct DefaultState {
    fleet_model: frontend_core::FleetModel,
    counts: FleetCounts,
    restart_badges: HashSet<frontend_core::ProfileIdentity>,
    chat_data: ChatData,
    map: MapView,
    radar: RadarState,
    map_model: WalkMap,
    map_search_index: WalkSearch,
    walk_send: WalkSendState,
    chat: ChatState,
    settings: frontend_core::SettingsDraft,
    nav: frontend_core::WalkGlobals,
    walk_permissions: WalkGlobalsView,
    settings_state: SettingsState,
    settings_save: frontend_core::ProfileFormSave,
    quester_paths: QuesterPathsView,
    quester_paths_controller: frontend_core::QuesterPathsController,
    pvp_start_fights: frontend_core::PvpSettingView,
    friendly_targets: frontend_core::FriendlyTargetConfig,
    friendly_edit_buf: String,
    combat_engine: frontend_core::CombatEnginePreference,
    pending: PendingSettings,
    loadouts_state: LoadoutsState,
    servers_state: ServersState,
}

fn default_state() -> DefaultState {
    DefaultState {
        fleet_model: frontend_core::FleetModel::new(),
        counts: FleetCounts::default(),
        restart_badges: HashSet::new(),
        chat_data: ChatData::default(),
        map: MapView::new(),
        radar: RadarState::default(),
        map_model: WalkMap::new(),
        map_search_index: WalkSearch::default(),
        walk_send: WalkSendState::default(),
        chat: ChatState::default(),
        settings: frontend_core::SettingsDraft::default(),
        nav: frontend_core::WalkGlobals::default(),
        walk_permissions: WalkGlobalsView::default(),
        settings_state: SettingsState::default(),
        settings_save: frontend_core::ProfileFormSave::default(),
        quester_paths: QuesterPathsView::default(),
        quester_paths_controller: frontend_core::QuesterPathsController::default(),
        pvp_start_fights: frontend_core::PvpSettingView::default(),
        friendly_targets: frontend_core::FriendlyTargetConfig::default(),
        friendly_edit_buf: String::new(),
        combat_engine: frontend_core::CombatEnginePreference::default(),
        pending: PendingSettings::default(),
        loadouts_state: LoadoutsState::default(),
        servers_state: ServersState::default(),
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
fn default_catalog_browse_dir() -> std::path::PathBuf {
    let home = frontend_core::scripts::paths::bot_home();
    if home.as_os_str() == "." {
        std::path::PathBuf::from("/")
    } else {
        home
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn default_load_browse_dir(last: Option<&std::path::Path>) -> std::path::PathBuf {
    last.filter(|p| p.is_dir())
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(default_catalog_browse_dir)
}
