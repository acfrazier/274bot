//! Operator session shared by the native panel and the TUI.
//!
//! [`OperatorSession`] owns the production operator lifecycle above
//! `host-play`: the unlocked vault and [`host::Play`], fleet
//! membership and the logout latch, the selected bot, per-slot surface IO,
//! non-blocking removals, polled status rows and operation results. Front
//! ends supply a small [`SlotSurface`] (the panel's input/framebuffer
//! adapter, or [`HeadlessSurface`]) and render what the session exposes:
//! the fleet rows and selected-slot detail ([`FleetView`]) and the process
//! resource meter ([`ResourceView`]), both refreshed by its poll.
//! [`Scripts`] coordinates scripts over that session: the card library,
//! per-profile assignment and parameters, Start all / Stop all, reload and
//! Apply to all.
//!
//! Slot, connection, login-queue, script-execution and navigation ownership
//! stay in `host-play`; this crate adds no second world or script runtime
//! and never copies a `GameSnapshot`.
#![cfg_attr(not(test), deny(clippy::disallowed_macros))]

#[cfg(feature = "memory-profile")]
pub mod bench;
pub mod bot_projection;
pub mod brief;
pub mod bulk;
pub mod capacity;
pub mod combat_engine_prefs;
pub mod command;
pub mod driver;
pub mod error_expiry;
pub mod fleet;
pub mod fleet_plan;
pub mod frame_watch;
pub mod frames;
pub mod friendly_prefs;
pub mod group_walk;
pub mod launch;
#[cfg(feature = "live-harness")]
pub mod live;

/// Front-end facade for generic Luau scenario files.
#[cfg(feature = "scenario-luau")]
pub mod scenario_luau {
    pub use crate::launch::{
        FileLaunch, FileOptions, FilePlan, FileRun, FileShotRequest, FileSource,
    };
    pub use scenario::RunnerStatus;
}
pub mod lock_order;
pub mod log;
pub mod log_file;
mod login_notice;
pub mod map_bake;
pub mod map_decode;
pub mod marked;
pub mod models;
pub mod nav_prefs;
pub mod operations;
pub mod prefs;
pub mod process;
pub mod process_status;
pub mod profile_draft;
pub mod profile_editor;
pub mod profile_form;
pub mod profile_order;
pub mod profile_saves;
mod profiles;
pub mod progress;
pub mod pvp_prefs;
pub mod quester_paths;
pub mod resources;
pub mod rs2b0t_import;
pub mod scripts;
pub mod selection;
pub mod server_roster;
pub mod session;
pub mod setting;
pub mod setting_registry;
pub mod slot_view;
pub mod surface;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod theme;
pub mod tui_prefs;
pub mod views;
pub mod walk_map;
pub mod walk_permissions;
pub mod world_picker;

pub use bot_projection::{BotProjection, LogoutEligibility, StopEligibility};
pub use brief::{notice_line, Brief, LogTarget, LINE_MAX, LOG_POINTER, SUMMARY_MAX};
pub use bulk::{BulkOutcome, BulkReport, BulkRow};
pub use capacity::{CapacityNotice, CapacityWarning, RenderPolicyLabel};
pub use combat_engine_prefs::{
    combat_engine_preference, engine_mode_label, load_combat_engine_preference,
    neural_combat_available, CombatEngineMode, CombatEnginePreference, BUNDLED_PVE_LABEL,
    BUNDLED_PVE_POLICY, BUNDLED_PVP_LABEL, BUNDLED_PVP_POLICY, COMBAT_ENGINE_KEY,
    COMBAT_ENGINE_LABEL, COMBAT_ENGINE_NOTE, LEGACY_ENGINE_LABEL, NEURAL_ENGINE_LABEL,
    NEURAL_POLICY_PATH_HINT, NEURAL_POLICY_PATH_LABEL, NEURAL_UNAVAILABLE_NOTE,
};
pub use command::{CommandBook, CommandReport, FleetOrder, OperatorCommand};
pub use driver::HeadlessDriver;
pub use error_expiry::{ErrorExpiry, ERROR_MESSAGE_TIMEOUT};
pub use fleet::{
    contains_ci, fill_visible_row_indices, fleet_row_matches, state_label, Fleet, FleetCard,
    FleetFilter, FleetMarkCounts, FleetModel, MarkOp, MarkPredicate, ShownMarks,
    FOCUSED_CARD_LABEL, NOT_LOADED, OWN_CARD_LABEL,
};
pub use fleet_plan::{FleetAction, FleetPlan, FleetResult, PlanScope, ResultCounts};
pub use friendly_prefs::{
    friendly_target_config, load_friendly_target_config, normalize_config_name, FriendlyNameError,
    FriendlyTargetConfig, EXTRA_FRIENDLY_LABEL, EXTRA_FRIENDLY_NOTE, FRIENDLY_TARGETS_KEY,
    MAX_EXTRA_FRIENDLY_NAMES, MAX_FRIENDLY_NAME_CHARS, TREAT_VAULT_FRIENDLY_LABEL,
    TREAT_VAULT_FRIENDLY_NOTE,
};
pub use group_walk::{MarkedWalk, WalkInputs};
pub use map_bake::{
    load_map_bake_choice, MapBakeChoice, MapBakeGate, MapBakePrompt, MAP_BAKE_TITLE,
    MAP_BAKE_WARNING,
};
pub use map_decode::{WalkMapDecodeController, WalkMapDecodeError, WalkMapDecodeResult};
pub use marked::{
    assign_and_restart_marked, assign_marked, bounded_names, combined_bulk_scope,
    marked_availability, prepare_apply_settings_marked, restart_scope, run_marked_command,
    BulkScope, MarkedAction, MarkedBlock, MarkedCommandReport, MarkedFacts, RestartScope,
    ASSIGN_NO_CARD, ASSIGN_RESTART_NO_CARD, PROMPT_NAMES_SHOWN,
};
pub use models::Models;
pub use nav_prefs::{nav_preference, NavInterface, NavPreference, NavWalk};
pub use operations::{ActionKind, MemberOutcome, OperationId, OperationReport, Outcome};
pub use prefs::{
    load_viewport_residency, UiPreferences, ViewportResidency, VIEWPORT_RESIDENCY_KEY,
};
pub use profile_draft::{
    guardian_event_help, guardian_fight_applies, CurePoison, GuardianPolicy, ProfileDraft,
    ProfileView, SettingsDraft, SurvivalDraft, SurvivalSettings, GUARDIAN_EVENTS,
    GUARDIAN_FIGHT_HELP, SURVIVAL_FIELDS,
};
pub use profile_editor::{FormLeave, FormOpen, LeavePrompt, ProfileEditor, SaveRefused};
pub use profile_form::{
    FailedSave, FormNotice, FormSettled, ProfileFormSave, SavedProfile, NOTHING_SAVED,
};
pub use profile_order::{Placement, ProfileOrder, ReorderOp, ReorderSurface, PROFILE_ORDER_KEY};
pub use profile_saves::{SaveRecord, SaveResult, SaveSettled, WriteFailure};
pub use pvp_prefs::{
    is_start_fights_error, pvp_start_fights, PvpSettingView, PvpWrite, START_FIGHTS_LABEL,
    START_FIGHTS_NOTE,
};
pub use quester_paths::{
    QuesterPathsController, QuesterPathsView, LOAD_PATHS_LABEL, QUESTER_HEADING,
    QUEST_PATHS_HEADING, RELOAD_PATHS_LABEL,
};
pub use resources::{Metric, ResourceView};
pub use script::survival::{
    cure::CureWhy as SurvivalCureWhy,
    math::{NeedWhy as SurvivalNeedWhy, SurvivalNeed},
    Decision as SurvivalDecision, Owner as SurvivalOwner, SurvivalReport,
};
pub use scripts::{Notice, Scripts};
pub use theme::{Rgb, ThemePreset, ThemeTokens};
pub use tui_prefs::{
    load_tui_simple_mode, load_tui_theme, persist_tui_simple_mode, persist_tui_theme,
    TUI_SIMPLE_MODE_KEY, TUI_THEME_KEY,
};

#[cfg(feature = "neural-combat")]
pub use host::neural_combat::{
    NeuralCombatArgs, NeuralCombatConfig, NeuralCombatError, NeuralCombatSlotStatus,
    NeuralCombatStopReason,
};
pub use host::OpRef;
pub use selection::{
    marked_startable, profile_id_at, profile_id_for_name, stop_marked, BulkSkip, MarkedSelection,
    ProfileIdentity, StopReport, EMPTY_MARKS_HINT,
};
pub use server_roster::{find_profile, ServerEditorDraft};
pub use session::{
    pick_focus, ArmMirror, DrawPolicy, DrawSettings, GameInputEvent, GuardianEdit, GuardianRandom,
    MapDesk, MemoryNotice, Notice as OperatorNotice, OperatorSession, Removal, ScriptStart,
    Selection, SettingEvent, SettingEventState, SlotTransition, StartSettled, SubmitError,
    Submitted, SurvivalEdit, Targets, Transition, TutorialSkipRefusal, SLOT_REMOVE_TIMEOUT,
    TUTORIAL_SKIP_CHEAT, TUTORIAL_SKIP_LABEL,
};
pub use setting::{Setting, SettingStatus};
pub use setting_registry::{
    lamp_skill_names, PendingSettingMap, SettingSpec, SETTING_COUNT, SETTING_SPECS,
};
pub use slot_view::{SlotView, StatusBuf};
pub use surface::{HeadlessSurface, SlotAttach, SlotSurface, SpawnProfile};
pub use views::{
    write_random_response, FleetCounts, FleetRow, FleetView, Light, OpBrief, Phase, QueuePlace,
    ReasonLine, SlotDetail,
};
pub use walk_permissions::{
    danger_routing_tooltip, DangerLevel, WalkGlobals, WalkGlobalsView, BANK_FETCH_PERMISSION_SCOPE,
    DANGER_ROUTING_LEVELS, DANGER_THIS_WALK_LABEL, GLOBAL_DANGER_WARNING, GLOBAL_PERMISSION_LABELS,
    NEVER_DANGER_NOTE, PREREQ_PERMISSION_LABELS, PREREQ_SCOPE_NOTE, ROUTING_SCOPE_NOTE,
};
pub use world_picker::{is_current_world, switch_world_heading, world_row_label};

#[cfg(test)]
mod pref_test_session;
#[cfg(test)]
mod survival_live_tests;
