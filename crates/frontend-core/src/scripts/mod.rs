//! Script coordination shared by the panel and the TUI: card library, catalog,
//! per-profile assignment and parameter bags, Start / Start all / Stop all, the
//! JS reload transaction, and bulk parameter sync ([`sync`]).
//!
//! Every operation takes the [`OperatorSession`] that owns the vault, play and
//! profile writer; the host owns isolate lifecycle. Operator text is one
//! [`Notice`] per call, the last one wins.

#[cfg(feature = "js")]
mod card_status;
#[cfg(feature = "js")]
pub use card_status::CardStatus;
/// Test seam: a thread-local verified catalog in place of the build's.
#[cfg(all(feature = "js", any(test, feature = "test-support")))]
pub use card_status::VerifiedCatalogOverride;
mod card_details;
pub use card_details::{
    CardDetails, DETAIL_API, DETAIL_AUTHOR, DETAIL_DECLARES, DETAIL_PATH, DETAIL_SOURCE,
    DETAIL_VERIFIED, DETAIL_VERSION,
};
mod loadouts;
#[cfg(feature = "luau")]
mod luau;
mod native;
mod paint;
mod paint_layout;
pub mod paint_style;
pub mod paths;
mod prestart_zones;
pub mod quester_ui;
mod vocab;
pub(crate) use loadouts::Refused;
pub use loadouts::{
    worn_slot_label, LoadoutForm, Loadouts, LoadoutsError, LoadoutsErrorKind, WORN_LAYOUT,
};
pub use native::{NativeDetail, SchemaView};
pub(crate) use paint::{
    advertises_any_control, advertises_control, is_host_control, ControlActivation, PaintRun,
    RunToken,
};
pub use paint::{
    map_applet_rect, CanvasCache, CanvasOps, CanvasRaster, ChromeBandView, PaintButtonView,
    PaintControl, PaintFrame, PaintView,
};
pub use paint_layout::{
    clipped_prefix, ButtonItem, ChromeItem, FooterLayout, PaintLayout, PaintRect, PaintSlot,
    RowItem, TabItem,
};
pub use prestart_zones::{
    QuesterStartZone, QuesterStartZoneCache, QuesterStartZoneScope, QuesterStartZones,
    START_ZONE_PANEL_SCROLL_HINT, START_ZONE_SCOPE_TITLE, START_ZONE_TUI_SCROLL_HINT,
    START_ZONE_UNAVAILABLE_NOTICE,
};
pub use quester_ui::{
    available_quester_v2_quests, live_quester_view, truncate_task_label, QuesterAccountUi,
    QuesterLiveView, QuesterUiStore,
};
pub use vocab::{
    format_setting_value, source_badge, CardRuntime, CardSource, CompiledCardId, OwnedSchema,
    SchemaRef, ScriptChoice, ScriptRunState, SettingView, StatusView,
};
#[cfg(any(feature = "js", feature = "luau"))]
pub use vocab::{LoadFailureView, LoadStage};
#[cfg(feature = "js")]
pub use vocab::{LoadShape, LoadedCard};

mod marked;
mod parameter_edit;
#[cfg(feature = "js")]
mod reload;
mod start_admit;
mod start_tally;
use parameter_edit::ParameterEdit;
pub use parameter_edit::{
    array_editor_enabled, parse_parameter_text, resolve_parameter_options, OptionsSource,
    ParamType, ParameterCommit, ParameterEditKey, ParameterOptions, INHERITED_WALK_PERMISSION,
    WALK_PERMISSION_GROUP, WALK_PERMISSION_HINT,
};

mod sync;

mod assignment;
mod browse;
mod browse_details;
mod catalogue;
mod library;
mod live;
mod notice;
mod poll;
mod quester;
mod settings;
mod staged;
mod staging;
mod staging2;
mod starts;
mod starts2;
mod util;

pub(crate) use assignment::{AssignmentCommandResult, PendingAssignmentWrite};
pub use browse::BrowseCard;
pub(crate) use live::ScriptSettingsLog;
pub use live::{LiveDelivery, LiveSettings, SettingsResult, SettingsWrite};
pub use notice::Notice;
#[cfg(feature = "js")]
pub use reload::{
    CatalogError, PendingReload, PendingReloadKind, ReloadOutcome, ReloadWarning, TranspileError,
    CATALOG_IMPORT_CANCELLED_NOTICE, RELOAD_CONTEXT_CHANGED_NOTICE,
};
#[cfg(feature = "js")]
pub use staged::CatalogActionKind;
pub use staged::PaintInput;
pub(crate) use staged::{
    PaintAction, StagedParameterDiscard, StagedParameterValidation, StagedSetting, SyncCommandInput,
};
pub(crate) use staging::PendingApplicationWait;
pub use start_admit::START_ADMIT_PER_FRAME;
pub use starts::{ScriptStartError, ScriptStartErrorKind};
pub use sync::{RestartPrompt, SyncReport, SyncScope};
pub(crate) use util::{assignment_has_sel, sel_from_assignment};

use std::collections::HashMap;
#[cfg(feature = "js")]
use std::collections::VecDeque;
use std::path::PathBuf;

use serde_json::{Map, Value};

use crate::operations::OperationId;
use crate::session::OperatorSession;

#[cfg(feature = "js")]
use assignment::PendingCatalogAssignmentCommand;
#[cfg(feature = "js")]
use catalogue::{PendingCatalogDeferredSave, PendingFileCardsPersist, TranspileEntry};
use live::LiveDeliveryKind;
use staged::StagedSyncCommand;
#[cfg(feature = "js")]
use staged::{StagedCatalogAction, StagedReloadTarget};
use staging::{PendingApplicationCommand, PendingStartCommand};
use start_admit::{QueuedStart, StartAdmit};
use start_tally::{Outcome, StartTally};
use starts::{LogTo, PendingCard, PendingStart, SettingsCard, StartAttempt, StartKind};
#[cfg(feature = "luau")]
use util::is_luau_identity;
use util::{arm_flags, live_fence, wall_member};

#[cfg(feature = "luau")]
use crate::session::ScriptStart;
#[cfg(feature = "js")]
use catalogue::expected_for_explicit_write;
#[cfg(any(feature = "js", feature = "luau"))]
pub(crate) use settings::SettingRef;
#[cfg(any(feature = "js", feature = "luau"))]
use util::lookup_name;
#[cfg(any(feature = "js", feature = "luau"))]
use util::script_active;
#[cfg(feature = "js")]
use util::slot_names;

pub struct Scripts {
    /// The Browse card both surfaces display.
    browse_selection: Option<ScriptChoice>,
    staged_browse_pick: Option<Option<ScriptChoice>>,
    staged_cancel_reason: Option<&'static str>,
    #[cfg(any(feature = "js", feature = "luau"))]
    staged_file_path: Option<PathBuf>,
    staged_paint_input: Option<PaintInput>,
    staged_setting: Option<StagedSetting>,
    staged_parameter_validation: Option<StagedParameterValidation>,
    #[cfg(feature = "js")]
    staged_catalog_action: Option<StagedCatalogAction>,
    #[cfg(feature = "js")]
    staged_defer_catalog: Option<bool>,
    staged_sync: Option<StagedSyncCommand>,
    staged_start_catalog_root: Option<PathBuf>,
    #[cfg(feature = "js")]
    staged_reload_target: Option<StagedReloadTarget>,
    #[cfg(feature = "js")]
    staged_transpile_target: Option<(CardSource, String)>,
    #[cfg(feature = "js")]
    pending_catalog_assignment_commands: Vec<PendingCatalogAssignmentCommand>,
    pending_assignment_writes: HashMap<OperationId, Vec<PendingAssignmentWrite>>,
    restart_settings_failure: Option<String>,
    staged_parameter_discard: Option<StagedParameterDiscard>,
    #[cfg(feature = "js")]
    transpile_queue: VecDeque<TranspileEntry>,
    #[cfg(feature = "js")]
    transpile_armed: bool,
    #[cfg(feature = "js")]
    transpile_done: usize,
    #[cfg(feature = "js")]
    transpile_total: usize,
    #[cfg(feature = "js")]
    transpile_all_request: Option<api::identity::RequestId>,
    #[cfg(feature = "js")]
    transpile_all_failure: Option<String>,
    pending_start_commands: HashMap<String, Vec<PendingStartCommand>>,
    pending_application_commands: Vec<PendingApplicationCommand>,
    #[cfg(feature = "js")]
    catalog_fill_update: Option<Result<(), String>>,
    #[cfg(feature = "js")]
    catalog_import_update: Option<(PathBuf, Result<usize, String>)>,
    #[cfg(feature = "js")]
    catalog_import_command_result: Option<Result<usize, String>>,
    start_command_failures: Vec<(String, String)>,
    /// Queued Starts that left the queue skipped: their commands settle
    /// on the next poll ([`Self::settle_start_command_failures`]).
    start_command_skips: Vec<(String, String)>,
    /// Assign & restart commands whose restart was withdrawn before it
    /// started, with the reason: they settle on the next poll.
    withdrawn_restart_commands: Vec<(PendingStartCommand, String)>,
    #[cfg(feature = "js")]
    /// The card library: catalog, loaded files, transpile cache.
    js: script_js::JsLibrary,
    #[cfg(any(feature = "js", feature = "luau"))]
    /// The root-wide operator settings handle, bound after local-state startup.
    operator_settings: Option<host::local_state::OperatorScriptSettings>,
    #[cfg(any(feature = "js", feature = "luau"))]
    /// A settings-load failure shown once until readiness recovers.
    operator_settings_error: Option<String>,
    #[cfg(any(feature = "js", feature = "luau"))]
    /// In-flight durable edits to root-wide operator settings.
    operator_setting_saves: HashMap<ParameterEditKey, parameter_edit::OperatorSave>,
    #[cfg(feature = "luau")]
    /// Shipped and imported Luau scripts and their no-VM manifest reader.
    luau: luau::LuauLibrary,
    #[cfg(feature = "luau")]
    luau_import_updates: Vec<host::local_state::QueuedUpdate>,
    #[cfg(feature = "luau")]
    /// Shared file preparation for the profiles starting the same Luau card.
    luau_start_work: Vec<luau::StartPreparation>,
    /// Scenario/live inject merged last on Start.
    inject: Option<Map<String, Value>>,
    #[cfg(feature = "js")]
    /// The path of the last File Load that was refused.
    last_refused_load: Option<PathBuf>,
    /// Per-profile Browse selection, never treated as a successful Start.
    pending_browse: HashMap<String, ScriptChoice>,
    /// Shared cached pre-start disclosure for the effective Quester queue.
    quester_start_zone_cache: QuesterStartZoneCache,
    /// Reused editor keys for the currently displayed profile and card.
    parameter_key_cache: Vec<ParameterEditKey>,
    parameter_key_scope: Option<(Option<String>, script::ScriptSel)>,
    parameter_edits: HashMap<ParameterEditKey, ParameterEdit>,
    settings_cards: HashMap<OperationId, SettingsCard>,
    starts: HashMap<String, PendingStart>,
    /// Paced Start-all / marked-Start places. Empty in the idle path.
    admit: StartAdmit,
    /// Catalog root for grants that settle after the click frame.
    admit_catalog: Option<PathBuf>,
    /// The running Start all / marked-Start report (see [`start_tally`]).
    tally: Option<StartTally>,
    last_bulk_report: Option<String>,
    /// A planned fleet action ([`crate::Targets::Plan`]) is being
    /// dispatched: the tally or sync report it opens reports through the
    /// plan's one result line, not the banner.
    planned_run: bool,
    #[cfg(feature = "js")]
    catalog_filled: bool,
    #[cfg(feature = "js")]
    /// Root of the most recent catalog registry scan.
    catalog_root: Option<PathBuf>,
    #[cfg(feature = "js")]
    /// Hydrated at library binding (value + durable version), never read from SQL by frame projection.
    stored_catalog_root: Result<
        api::local_state::CatalogueComponent<Option<PathBuf>>,
        api::local_state::CatalogueReferenceError,
    >,
    #[cfg(feature = "js")]
    stored_catalog_deferred: Result<
        api::local_state::CatalogueComponent<bool>,
        api::local_state::CatalogueReferenceError,
    >,
    #[cfg(feature = "js")]
    pending_catalog_deferred_save: Option<PendingCatalogDeferredSave>,
    #[cfg(feature = "js")]
    pending_file_cards_persist: Option<PendingFileCardsPersist>,
    #[cfg(feature = "js")]
    /// Bounded WorkAdmission jobs for catalog scans, loaded Starts, and warmup.
    async_work: reload::ScriptWorkState,
    #[cfg(feature = "js")]
    reload: reload::ReloadState,
    sync: sync::SyncState,
    notice: Option<Notice>,
    /// The text of the last notice shown (`None` once cleared): a settled
    /// Start only replaces the banner when it still shows the load-failure
    /// list it changes.
    shown: Option<String>,
    /// `(identity key, fingerprint)` of every load failure already written
    /// to the log, so one failure is logged once however often a banner
    /// shows the list again.
    #[cfg(feature = "js")]
    logged_load_failures: std::collections::HashSet<(String, String)>,
    start_failures: Vec<(String, String)>,
    #[cfg(feature = "js")]
    /// Test-only: fail the replacement Start for this profile after it
    /// passed eligibility and was stopped.
    #[cfg(any(test, feature = "test-support"))]
    fail_reload_start_for: Option<String>,
}

#[cfg(not(feature = "js"))]
impl Default for Scripts {
    fn default() -> Self {
        Self::new()
    }
}

impl Scripts {
    pub fn new(#[cfg(feature = "js")] js: script_js::JsLibrary) -> Self {
        #[cfg(feature = "js")]
        let stored_catalog_root = js.references().saved_root();
        #[cfg(feature = "js")]
        let stored_catalog_deferred = js.references().import_deferred();
        Self {
            browse_selection: None,
            staged_browse_pick: None,
            staged_cancel_reason: None,
            #[cfg(any(feature = "js", feature = "luau"))]
            staged_file_path: None,
            staged_paint_input: None,
            staged_setting: None,
            staged_parameter_validation: None,
            #[cfg(feature = "js")]
            staged_catalog_action: None,
            #[cfg(feature = "js")]
            staged_defer_catalog: None,
            staged_sync: None,
            staged_start_catalog_root: None,
            staged_parameter_discard: None,
            #[cfg(feature = "js")]
            transpile_queue: VecDeque::new(),
            #[cfg(feature = "js")]
            staged_reload_target: None,
            #[cfg(feature = "js")]
            staged_transpile_target: None,
            #[cfg(feature = "js")]
            pending_catalog_assignment_commands: Vec::new(),
            pending_assignment_writes: HashMap::new(),
            restart_settings_failure: None,
            #[cfg(feature = "js")]
            transpile_armed: false,
            #[cfg(feature = "js")]
            transpile_done: 0,
            #[cfg(feature = "js")]
            transpile_total: 0,
            #[cfg(feature = "js")]
            transpile_all_request: None,
            #[cfg(feature = "js")]
            transpile_all_failure: None,
            pending_start_commands: HashMap::new(),
            pending_application_commands: Vec::new(),
            #[cfg(feature = "js")]
            catalog_import_update: None,
            #[cfg(feature = "js")]
            catalog_import_command_result: None,
            #[cfg(feature = "js")]
            catalog_fill_update: None,
            start_command_failures: Vec::new(),
            start_command_skips: Vec::new(),
            withdrawn_restart_commands: Vec::new(),
            #[cfg(feature = "js")]
            js,
            #[cfg(any(feature = "js", feature = "luau"))]
            operator_settings: None,
            #[cfg(any(feature = "js", feature = "luau"))]
            operator_settings_error: None,
            #[cfg(any(feature = "js", feature = "luau"))]
            operator_setting_saves: HashMap::new(),
            #[cfg(feature = "luau")]
            luau: luau::LuauLibrary::new(),
            #[cfg(feature = "luau")]
            luau_import_updates: Vec::new(),
            #[cfg(feature = "luau")]
            luau_start_work: Vec::new(),
            inject: None,
            #[cfg(feature = "js")]
            last_refused_load: None,
            pending_browse: HashMap::new(),
            quester_start_zone_cache: QuesterStartZoneCache::default(),
            parameter_key_cache: Vec::new(),
            parameter_key_scope: None,
            parameter_edits: HashMap::new(),
            settings_cards: HashMap::new(),
            starts: HashMap::new(),
            admit: StartAdmit::default(),
            admit_catalog: None,
            tally: None,
            last_bulk_report: None,
            planned_run: false,
            #[cfg(feature = "js")]
            catalog_filled: false,
            #[cfg(feature = "js")]
            catalog_root: None,
            #[cfg(feature = "js")]
            stored_catalog_root,
            #[cfg(feature = "js")]
            stored_catalog_deferred,
            #[cfg(feature = "js")]
            pending_catalog_deferred_save: None,
            #[cfg(feature = "js")]
            pending_file_cards_persist: None,
            #[cfg(feature = "js")]
            async_work: reload::ScriptWorkState::default(),
            #[cfg(feature = "js")]
            reload: reload::ReloadState::default(),
            sync: sync::SyncState::default(),
            notice: None,
            shown: None,
            #[cfg(feature = "js")]
            logged_load_failures: std::collections::HashSet::new(),
            start_failures: Vec::new(),
            #[cfg(feature = "js")]
            #[cfg(any(test, feature = "test-support"))]
            fail_reload_start_for: None,
        }
    }

    /// Initialize shared script coordination and restore the card library.
    pub fn open_default<Io>(core: &OperatorSession<Io>) -> (Self, Option<String>) {
        #[cfg(feature = "js")]
        {
            let references = core
                .local_state()
                .expect("script library requires bound local state")
                .catalogue_references();
            let mut js = script_js::JsLibrary::new(references);
            let restore_error = js.restore().err();
            let mut scripts = Self::new(js);
            #[cfg(any(feature = "js", feature = "luau"))]
            scripts.bind_operator_settings(core);
            #[cfg(feature = "luau")]
            scripts.restore_luau_from_preferences(core);
            (scripts, restore_error)
        }
        #[cfg(not(feature = "js"))]
        {
            #[cfg(not(feature = "luau"))]
            let _ = core;
            #[cfg(feature = "luau")]
            {
                let mut scripts = Self::new();
                scripts.bind_operator_settings(core);
                scripts.restore_luau_from_preferences(core);
                (scripts, None)
            }
            #[cfg(not(feature = "luau"))]
            {
                (Self::new(), None)
            }
        }
    }
}
