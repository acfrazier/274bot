//! `tui-play`: the headless operator panel binary, sharing the flag spirit
//! of `host-play` / `panel-play`. The operator lifecycle (vault, play,
//! fleet, selection, script Start/Stop, status polling) lives in the shared
//! [`frontend_core::OperatorSession`]; this binary adds mainland seeding
//! and the `--live` runner through a per-frame hook, and the UI loop polls
//! the core, refreshes [`TuiApp`], and dispatches its [`AppAction`]s.
//!
//! **Raster Off:** every profile spawns with `RasterMode::Off` and the TUI
//! never attaches a `Renderer`. `--live script_<name>` mints per-run
//! usernames into an ephemeral vault; PASS/FAIL comes from the scenario
//! runner, not a screenshot.

use std::collections::HashSet;
use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use client::client::Client;
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use nav_planner::tile::Tile;
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use frontend_core::resources::background_ack_text;
#[cfg(feature = "js")]
use frontend_core::scripts::{CardSource, CatalogActionKind, OwnedSchema};
use frontend_core::scripts::{CompiledCardId, LoadoutForm, PaintFrame, ScriptChoice};
use frontend_core::selection::ProfileIdentity;
use frontend_core::walk_map::{
    peek_walk_catalogue, WalkMapDemand, WalkMapJobState, WalkMapStage, WalkReadyCatalogue,
};
use frontend_core::UiPreferences;
use frontend_core::{
    load_map_bake_choice, GuardianEdit, MapDesk, OperatorCommand, OperatorSession, Setting,
    SubmitError, SurvivalEdit, Targets,
};

use crate::app::{AppAction, ChatData, ErrorNeed, MapCatalogueStatus, SettingFeedback, TuiApp};
use crate::chat::ChatAction;
use crate::commands::Unavailable;
use crate::loadouts::LoadoutsIntent;
use crate::overlay::{ConfirmKind, Modal};
#[cfg(feature = "js")]
use crate::profile_import::ImportAction;
#[cfg(feature = "js")]
use crate::script_shape::rs2b0t_root_has_index;
use crate::script_shape::{card_selection, categories_present, BrowseCard};
use crate::servers::ServersIntent;
#[cfg(feature = "js")]
use frontend_core::rs2b0t_import::Stage;
use frontend_core::scripts::paths::resolve_category_order;

mod action_dispatch;
mod args;
mod duel_arena;
mod duel_logout;
mod duel_probe;
mod duel_teardown;
mod fleet_ops;
mod live;
mod map_catalogue;
mod operator_actions;
mod params_ui;
mod profile_creation;
mod pump;
#[cfg(feature = "js")]
mod rs2b0t_import;
mod runner;
mod scripts;
mod settings_persist;
mod surface;
pub(crate) mod terminal;
mod vector_models;
use self::action_dispatch::*;
pub use self::args::*;
use self::duel_arena::*;
use self::duel_logout::*;
use self::duel_probe::*;
use self::duel_teardown::*;
use self::live::*;
use self::runner::*;
use self::surface::*;
use self::terminal::*;
use self::vector_models::*;

/// The stage of the session file the log pane's status line follows.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum SessionFileKey {
    /// Nothing to say: no file was ever on, or a failure has left.
    #[default]
    Quiet,
    /// The saved choice is being written.
    Saving,
    /// The core holds a failure at the setting.
    Failure,
    /// The file is being opened.
    Opening,
    /// Lines are written to the file.
    Writing,
    /// The file is closed.
    Off,
}

/// What the log pane's status line last said about the session file, so a
/// frame rebuilds its text only when the stage or failure text moved.
#[derive(Debug, Default)]
struct SessionFileShown {
    key: SessionFileKey,
    text: Option<String>,
    was_open: bool,
}

#[cfg(feature = "scenario-luau")]
struct TuiFileRun {
    name: String,
    run: frontend_core::launch::FileRun,
    last_step: Option<(usize, usize)>,
}

/// The TUI session: the running play, the vault and the per-username walk
/// arms (the core owns the per-slot snapshot publication).
pub struct TuiSession {
    #[cfg(feature = "memory-profile")]
    memory: Option<frontend_core::bench::BenchRun>,
    /// Shared operator lifecycle (vault, play, fleet, selection, removals,
    /// status polling and operation results). Headless: no per-slot IO.
    core: OperatorSession<()>,
    auto_world: Option<u16>,
    pub error: Option<String>,
    /// The banner message's expiry clock ([`Self::expire_error`]).
    error_expiry: frontend_core::ErrorExpiry<ErrorNeed>,
    /// All profile names (for the strip's slot list), in vault order.
    names: Vec<String>,
    /// Hop a fresh slot to the mainland once in a loaded scene (the TUI's own
    /// seed; the host never sees it).
    mainland: bool,
    /// The server-profile binding: its prepared template, connection
    /// settings and the launch the next play session uses.
    launcher: frontend_core::launch::ProfileLauncher,
    /// Core-owned map demand, bake consent and accepted walk destination.
    map_desk: MapDesk,
    map_catalogue_named: bool,
    map_catalogue_unavailable: bool,
    map_catalogue_failed_inputs: Option<frontend_core::walk_map::WalkCatalogueBuildInputs>,
    /// Retry a failed catalogue bind at a coarse cadence, not every frame.
    map_catalogue_probe: Option<Instant>,
    /// The username the settings popup currently edits; reload
    /// `ProfileSettings` into the app when it changes.
    last_focused: Option<String>,
    /// A slot lifetime reset ended an armed walk: the picked walk
    /// destination clears on the next pump.
    walk_reset: bool,

    /// The `--live` run's scenario name, for the PASS/FAIL label.
    live_name: Option<String>,
    #[cfg(feature = "scenario-luau")]
    file_run: Option<TuiFileRun>,
    live_logout: Option<LiveLogoutAccounts>,
    /// Only the resolved `duel_arena` pair-core cell may forfeit during
    /// the TUI-owned clean logout path.
    live_duel_arena_teardown: bool,
    live_duel_receipt: Option<DuelTeardownReceipt>,
    /// `--catalog-core` / `--pair-core`: the shared witness the next
    /// `--live` prepare arms.
    live_catalog_core: bool,
    live_pair_core: bool,
    /// The armed witness's own ceiling (`None` without a core gate).
    live_core_deadline: Option<Instant>,
    /// `BUDGET_S` soak: keep pumping after proof PASS until this instant.
    live_soak_until: Option<Instant>,
    live_announced_pass: bool,
    live_stop_wait_started: Option<Instant>,
    /// The Browse-selected card (catalog Start after seed, or operator Start).
    script_sel: Option<ScriptChoice>,
    /// Shared script coordination (card library and catalog, assignment,
    /// per-profile parameters, Start/Stop fleet, reload, Apply to all): the
    /// same owner the panel uses.
    scripts: frontend_core::Scripts,
    /// First-run rs2b0t clone-root folder browser.
    #[cfg(feature = "js")]
    rs2b0t_catalog_open: bool,
    #[cfg(feature = "js")]
    rs2b0t_catalog_dir: PathBuf,
    /// The rs2b0t profile import shown by [`Modal::ProfileImport`].
    #[cfg(feature = "js")]
    profile_import: frontend_core::rs2b0t_import::ProfileImport,
    /// Preview waiting for the first asynchronous catalog scan.
    #[cfg(feature = "js")]
    profile_import_preview_pending: bool,
    /// The shared profile form behind [`Modal::NewProfile`], lent only to
    /// the New profile rows; the settings popup keeps its own form-save
    /// model.
    profile_editor: frontend_core::ProfileEditor,
    /// The username a New profile Save is still writing, while its
    /// overlay waits for the write to settle.
    new_profile_pending: Option<String>,
    /// Browse category order keys (in-memory; panel persists to panel-ui.json).
    script_category_order: Vec<String>,
    /// The process local-state service's shared operator preferences
    /// (`panel-ui.json`): every preference read/write goes through this
    /// clone.
    preferences: UiPreferences,
    /// Process-wide loadout presets: the form's editor over the process
    /// local-state service (slots read the same file through it).
    loadouts: LoadoutForm,
    /// Last directory visited in the out-of-tree Load file browser.
    #[cfg(feature = "js")]
    script_load_last_dir: Option<PathBuf>,
    /// Core projection generations last copied here (rows, view, meter,
    /// capacity): a pump copies only what moved.
    copied_rows: Option<u64>,
    copied_view: Option<u64>,
    copied_meter: Option<u64>,
    copied_capacity: Option<u64>,
    /// The fleet result last shown on the message line: its command and its
    /// text, so a result is copied there only when it changed.
    shown_result: Option<(Option<api::identity::RequestId>, String)>,
    persist_ui: bool,
    /// The Load-order failure last put on the message line.
    shown_order_failure: Option<String>,
    /// The preference wait cause last put on the message line (a reader
    /// holding the WAL, another process's lock), so it shows once per wait.
    shown_wait: Option<&'static str>,
    /// What the log pane's status line last said about the session file
    /// ([`TuiSession::refresh_session_log_status`]).
    session_file_shown: SessionFileShown,
    /// Unique profiles queued for startup Load + Login, keyed by vault UID.
    startup_profiles: Vec<ProfileIdentity>,
    /// The last queued profile that should receive automatic startup focus.
    startup_focus: Option<ProfileIdentity>,
    /// Defer the default boot choice until shared startup preparation orders profiles.
    startup_default_pending: bool,
    /// The operator superseded only startup focus. Queued loads remain.
    startup_focus_cancelled: bool,
    background_bots_acked: bool,
    ack_checked_at: Option<Instant>,
    /// Background count and resource generation the notice was built for.
    notice_sig: Option<(usize, u64)>,
    /// The acknowledgement state the notice text was built with.
    notice_feedback: Option<SettingFeedback>,
    /// Keep test sessions from replacing the process-wide Quester folder
    /// registry while another test is using its snapshot.
    #[cfg(test)]
    _quester_paths_test_guard: seam::QuesterPathsTestGuard,
}

#[cfg(test)]
pub(crate) mod seam {
    static QUESTER_PATHS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    std::thread_local! {
        static QUESTER_PATHS_TEST_LOCK_DEPTH: std::cell::Cell<usize> =
            const { std::cell::Cell::new(0) };
        static QUESTER_PATHS_TEST_MUTEX_GUARD: std::cell::RefCell<
            Option<std::sync::MutexGuard<'static, ()>>,
        > = const { std::cell::RefCell::new(None) };
    }

    pub(crate) struct QuesterPathsTestGuard {
        _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl Drop for QuesterPathsTestGuard {
        fn drop(&mut self) {
            let last_guard = QUESTER_PATHS_TEST_LOCK_DEPTH.with(|depth| {
                let next = depth
                    .get()
                    .checked_sub(1)
                    .expect("the Quester test lock depth is positive");
                depth.set(next);
                next == 0
            });
            if last_guard {
                QUESTER_PATHS_TEST_MUTEX_GUARD.with(|slot| {
                    let guard = slot.borrow_mut().take();
                    debug_assert!(guard.is_some());
                    drop(guard);
                });
            }
        }
    }

    /// Isolated stores do not isolate the process-global Quester registry, so
    /// test sessions hold this lock for their lifetime. Helpers may acquire it
    /// while a session owns it, so the per-thread guard is reentrant.
    pub(crate) fn lock_quester_paths_test_state() -> QuesterPathsTestGuard {
        let nested = QUESTER_PATHS_TEST_LOCK_DEPTH.with(|depth| depth.get() != 0);
        if !nested {
            let guard = QUESTER_PATHS_TEST_LOCK
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            QUESTER_PATHS_TEST_MUTEX_GUARD.with(|slot| {
                assert!(slot.borrow().is_none());
                *slot.borrow_mut() = Some(guard);
            });
        }
        QUESTER_PATHS_TEST_LOCK_DEPTH.with(|depth| {
            depth.set(
                depth
                    .get()
                    .checked_add(1)
                    .expect("the Quester test lock depth fits in usize"),
            );
        });
        QuesterPathsTestGuard {
            _not_send: std::marker::PhantomData,
        }
    }
}

impl TuiSession {
    /// A session bound to the prepared host `template`.
    #[cfg(test)]
    fn new_bound(template: Arc<host_play::SharedClientTemplate>) -> Self {
        let mut launcher = frontend_core::launch::ProfileLauncher::legacy_local();
        launcher.install_template(frontend_core::launch::ProfileTemplate::from_host(template));
        Self::test_session(launcher)
    }

    #[cfg(test)]
    fn test_session(launcher: frontend_core::launch::ProfileLauncher) -> Self {
        let session = Self::with_launcher(launcher, frontend_core::launch::InstancePermit::skip());
        #[cfg(feature = "js")]
        session
            .core
            .local_state_for_test()
            .unwrap()
            .operator_script_settings()
            .wait_ready(std::time::Duration::from_secs(5))
            .unwrap();
        session
    }

    #[cfg(test)]
    fn with_launcher(
        launcher: frontend_core::launch::ProfileLauncher,
        permit: frontend_core::launch::InstancePermit,
    ) -> Self {
        frontend_core::test_support::IsolatedStores::ensure_thread();
        let root = frontend_core::launch::StateRoot::new(
            frontend_core::scripts::paths::bot_home().join(".274bot"),
        );
        let mut core = OperatorSession::open(permit);
        let service = core.open_process_state(root, frontend_core::prefs::StateFrontend::Tui);
        Self::with_core(launcher, core, service)
    }

    fn with_local_state(
        launcher: frontend_core::launch::ProfileLauncher,
        permit: frontend_core::launch::InstancePermit,
        service: Arc<frontend_core::launch::LocalStateService>,
    ) -> Self {
        #[cfg(test)]
        frontend_core::test_support::IsolatedStores::ensure_thread();
        let mut core = OperatorSession::open(permit);
        core.bind_local_state(Arc::clone(&service));
        Self::with_core(launcher, core, service)
    }

    fn with_core(
        mut launcher: frontend_core::launch::ProfileLauncher,
        mut core: OperatorSession<()>,
        service: Arc<frontend_core::launch::LocalStateService>,
    ) -> Self {
        #[cfg(test)]
        let _quester_paths_test_guard = seam::lock_quester_paths_test_state();
        launcher.bind_local_state(service);
        let (scripts, restore_error) = frontend_core::Scripts::open_default(&core);
        if let Some(error) = restore_error {
            core.report_library_error(error);
        }
        let loadouts = LoadoutForm::operator_of(&core);
        let preferences = core
            .preferences()
            .expect("the session's local state was bound just now");
        // The bound operator preferences (the durable walk globals and
        // their store, the manual-movement pause) become the session's;
        // the app reads its walk-permission view itself when it binds them.
        core.adopt_operator_preferences();
        // This front end draws no game image: the capacity warning says so.
        core.declare_headless_render();
        let background_ack = frontend_core::resources::background_bots_acked(&preferences);
        Self {
            #[cfg(feature = "memory-profile")]
            memory: None,
            core,
            auto_world: None,
            error: None,
            error_expiry: frontend_core::ErrorExpiry::default(),
            names: Vec::new(),
            mainland: false,
            launcher,
            map_desk: MapDesk::new(load_map_bake_choice(&preferences)),
            map_catalogue_named: false,
            map_catalogue_unavailable: false,
            map_catalogue_failed_inputs: None,
            map_catalogue_probe: None,
            last_focused: None,
            walk_reset: false,
            live_name: None,
            #[cfg(feature = "scenario-luau")]
            file_run: None,
            live_logout: None,
            live_duel_arena_teardown: false,
            live_duel_receipt: None,
            live_catalog_core: false,
            live_pair_core: false,
            live_core_deadline: None,
            live_soak_until: None,
            live_announced_pass: false,
            live_stop_wait_started: None,
            script_sel: None,
            scripts,
            #[cfg(feature = "js")]
            rs2b0t_catalog_open: false,
            #[cfg(feature = "js")]
            rs2b0t_catalog_dir: Self::default_catalog_browse_dir(),
            #[cfg(feature = "js")]
            profile_import: frontend_core::rs2b0t_import::ProfileImport::new(),
            #[cfg(feature = "js")]
            profile_import_preview_pending: false,
            profile_editor: frontend_core::ProfileEditor::new(),
            new_profile_pending: None,
            script_category_order: Vec::new(),
            preferences: preferences.share(),
            loadouts,
            #[cfg(feature = "js")]
            script_load_last_dir: None,
            copied_rows: None,
            copied_view: None,
            copied_meter: None,
            shown_result: None,
            copied_capacity: None,
            persist_ui: true,
            shown_order_failure: None,
            shown_wait: None,
            session_file_shown: SessionFileShown::default(),
            startup_profiles: Vec::new(),
            startup_focus: None,
            startup_default_pending: false,
            startup_focus_cancelled: false,
            background_bots_acked: background_ack,
            ack_checked_at: Some(Instant::now()),
            notice_sig: None,
            notice_feedback: None,
            #[cfg(test)]
            _quester_paths_test_guard,
        }
    }

    /// The server profile this session is bound to, once bound.
    fn bound(&self) -> Option<&frontend_core::launch::BoundProfile> {
        self.launcher.bound()
    }

    #[cfg(feature = "memory-profile")]
    fn profile_class(&self) -> frontend_core::launch::ProfileClass {
        self.bound()
            .map_or(frontend_core::launch::ProfileClass::Remote, |profile| {
                profile.class()
            })
    }

    fn app_title(&self) -> String {
        let revision = self.bound().map_or(274, |profile| profile.revision());
        format!("{revision}bot")
    }

    fn profile_label(&self) -> String {
        self.bound().map_or_else(
            || "legacy local-274 · revision 274".into(),
            |profile| profile.label(),
        )
    }

    /// Unlock the vault at `path`, or create it when the file is missing
    /// (`CreateVault`), and start the play.
    fn unlock_at(&mut self, path: &Path, pass: &str) -> Result<(), String> {
        let (launch, hook) = self.play_launch();
        let command = if path.is_file() {
            self.core
                .stage_vault_unlock(path.to_path_buf(), pass, launch);
            OperatorCommand::UnlockVault
        } else {
            self.core
                .stage_vault_create(path.to_path_buf(), pass, launch);
            OperatorCommand::CreateVault
        };
        let (core, mut surface) = self.core_and_surface();
        surface.frame_hook = Some(hook);
        let submitted = core
            .submit(command, Targets::Application, &mut surface)
            .map_err(|error| error.to_string())?;
        let request = submitted.request();
        let failure = self.core.command_failure(request).map(str::to_owned);
        if let Some(reason) = failure {
            return Err(reason);
        }
        self.play_started();
        Ok(())
    }

    /// What the next `Play` launches from, and the per-frame hook every slot
    /// runs. The boot loads and logs in the focused profile; the rest follow.
    fn play_launch(&mut self) -> (frontend_core::launch::PlayLaunch, Arc<TuiFrameHook>) {
        let hook = Arc::new(TuiFrameHook {
            mainland: self.mainland,
            mainland_sent: Mutex::new(HashSet::new()),
            live_logout: self.live_logout.clone(),
        });
        let mut launch = self.launcher.take_launch();
        if let Some(number) = self.auto_world {
            launch = launch.with_auto_world(number);
        }
        (launch, hook)
    }

    /// Log the started play's debug trace when requested.
    fn play_started(&mut self) {
        if !self.core.has_play() {
            return;
        }
        if std::env::var_os("BOT_DEBUG").is_some() {
            let game_data = self.core.game_data();
            let lobster_heal = game_data
                .as_deref()
                .and_then(|data| data.fixed_food_heal("Lobster"));
            eprintln!(
                "[tui-play] script-start handle profile={:?} game_data={} lobster_fixed_heal={lobster_heal:?}",
                self.profile_label(),
                if game_data.is_some() {
                    "attached"
                } else {
                    "absent"
                }
            );
        }
    }

    /// Load `name` into the fleet and log it in (the TUI boot and `--live`
    /// intent). After a DC the slot re-handshakes only when `auto_login` is
    /// on.
    fn load_and_login(&mut self, name: &str) -> bool {
        let failure = self
            .submit(OperatorCommand::Load, Targets::Profile(name))
            .err()
            .or_else(|| {
                self.submit(OperatorCommand::Login, Targets::Profile(name))
                    .err()
            });
        match failure {
            Some(error) => {
                self.error = Some(error);
                false
            }
            None => true,
        }
    }

    /// Issue one operator command through the core's command seam; `Err` is
    /// a refused command or the opened operation's failure.
    fn submit(
        &mut self,
        command: OperatorCommand,
        targets: Targets<'_>,
    ) -> Result<frontend_core::Submitted, String> {
        let submitted = self
            .submit_raw(command, targets)
            .map_err(|error| error.to_string())?;
        match submitted.operation().and_then(|op| self.core.failure(op)) {
            Some(failure) => Err(failure),
            None => Ok(submitted),
        }
    }

    /// [`Self::submit`] without reading the operation's failure.
    fn submit_raw(
        &mut self,
        command: OperatorCommand,
        targets: Targets<'_>,
    ) -> Result<frontend_core::Submitted, SubmitError> {
        let (core, mut surface) = self.core_and_surface();
        core.submit(command, targets, &mut surface)
    }

    /// Split borrow: the core plus the headless surface, whose lifetime
    /// reset flags the picked walk destination when it ended an armed walk.
    fn core_and_surface(&mut self) -> (&mut OperatorSession<()>, TuiSurface<'_>) {
        (
            &mut self.core,
            TuiSurface {
                walk_cleared: &mut self.walk_reset,
                map_desk: &mut self.map_desk,
                models: {
                    let models = frontend_core::Models::none().with_scripts(&mut self.scripts);
                    #[cfg(feature = "js")]
                    let models = models.with_import(&mut self.profile_import);
                    models.with_loadouts(&mut self.loadouts)
                },
                frame_hook: None,
            },
        )
    }

    /// [`Self::core_and_surface`] lending the app's models: the fleet marks
    /// and filter, Quester Paths, walk permissions and the settings form.
    /// Handlers that submit rows over them build their surface here.
    fn core_and_surface_with<'a>(
        &'a mut self,
        app: &'a mut TuiApp,
    ) -> (&'a mut OperatorSession<()>, TuiSurface<'a>) {
        (
            &mut self.core,
            TuiSurface {
                walk_cleared: &mut self.walk_reset,
                map_desk: &mut self.map_desk,
                models: {
                    let models = frontend_core::Models::none().with_scripts(&mut self.scripts);
                    #[cfg(feature = "js")]
                    let models = models.with_import(&mut self.profile_import);
                    models
                        .with_loadouts(&mut self.loadouts)
                        .with_fleet(&mut app.fleet_model)
                        .with_quester(&mut app.quester_paths_controller)
                        .with_walk_globals(&mut app.walk_permissions)
                        .with_form_save(&mut app.settings_save)
                },
                frame_hook: None,
            },
        )
    }

    /// Submit `command` for `targets` over the app's lent models. `Err` is
    /// a refused command, the owner's refusal or failure text of the first
    /// failed member, or the failure of the operation it opened.
    fn submit_with(
        &mut self,
        app: &mut TuiApp,
        command: OperatorCommand,
        targets: Targets<'_>,
    ) -> Result<frontend_core::Submitted, String> {
        let (core, mut surface) = self.core_and_surface_with(app);
        let submitted =
            core.submit(command, targets, &mut surface)
                .map_err(|error| match error {
                    frontend_core::SubmitError::NoTarget(OperatorCommand::GroupWalk) => {
                        "no bots selected".to_string()
                    }
                    error => error.to_string(),
                })?;

        if let Some(reason) = core.command_failure(submitted.request()) {
            return Err(reason.to_string());
        }
        match submitted.operation().and_then(|op| core.failure(op)) {
            Some(failure) => Err(failure),
            None => Ok(submitted),
        }
    }
    /// Submit with app-owned models without collapsing a bulk report into
    /// its first failed member.
    fn submit_raw_with(
        &mut self,
        app: &mut TuiApp,
        command: OperatorCommand,
        targets: Targets<'_>,
    ) -> Result<frontend_core::Submitted, String> {
        let (core, mut surface) = self.core_and_surface_with(app);
        core.submit(command, targets, &mut surface)
            .map_err(|error| error.to_string())
    }

    /// [`Self::core_and_surface_with`] lending the shared profile editor
    /// instead of the settings popup's form-save model; only New profile
    /// rows submit over it, so it is open exactly while its overlay is.
    fn core_and_surface_with_editor<'a>(
        &'a mut self,
        app: &'a mut TuiApp,
    ) -> (&'a mut OperatorSession<()>, TuiSurface<'a>) {
        (
            &mut self.core,
            TuiSurface {
                walk_cleared: &mut self.walk_reset,
                map_desk: &mut self.map_desk,
                models: {
                    let models = frontend_core::Models::none().with_scripts(&mut self.scripts);
                    #[cfg(feature = "js")]
                    let models = models.with_import(&mut self.profile_import);
                    models
                        .with_loadouts(&mut self.loadouts)
                        .with_fleet(&mut app.fleet_model)
                        .with_quester(&mut app.quester_paths_controller)
                        .with_walk_globals(&mut app.walk_permissions)
                        .with_editor(&mut self.profile_editor)
                },
                frame_hook: None,
            },
        )
    }

    /// Submit one New profile row over the editor surface without
    /// collapsing its result: the form's own notice is what the overlay
    /// shows.
    fn submit_raw_editor(
        &mut self,
        app: &mut TuiApp,
        command: OperatorCommand,
        targets: Targets<'_>,
    ) -> Result<frontend_core::Submitted, String> {
        let (core, mut surface) = self.core_and_surface_with_editor(app);
        core.submit(command, targets, &mut surface)
            .map_err(|error| error.to_string())
    }

    /// Log in the focused member (explicit handshake; recreates a terminal
    /// worker).
    fn login(&mut self, app: &mut TuiApp) {
        let Some(name) = app.focused_name() else {
            return;
        };
        app.error = self
            .submit(OperatorCommand::Login, Targets::Profile(&name))
            .err();
    }

    /// Log out the focused member; the slot stays loaded and latched.
    fn logout(&mut self, app: &mut TuiApp) {
        if let Some(name) = app.focused_name() {
            self.scripts.stage_cancel_queued("logged out");
            if let Err(error) = self.submit_with(
                app,
                OperatorCommand::CancelQueuedStart,
                Targets::Profile(&name),
            ) {
                app.error = Some(error);
            }
            self.apply_script_notice(app);
            if let Err(error) = self.submit(OperatorCommand::Logout, Targets::Profile(&name)) {
                app.error = Some(error);
            }
        }
    }

    /// Settings-popup `r`: Relog-now for a memory-mode switch. Confirms
    /// first when running script work would be interrupted or a queued Start
    /// would be cancelled; otherwise relogs directly.
    fn memory_relog_request(&mut self, app: &mut TuiApp, name: &str) {
        let script_work = self.core.memory_relog_warning(name) || self.scripts.start_waiting(name);
        if script_work {
            app.confirm(ConfirmKind::MemoryRelog(name.to_string()));
        } else {
            self.memory_relog_now(app, name);
        }
    }

    /// Relog through the login FIFO to apply the entire queued memory mode.
    fn memory_relog_now(&mut self, app: &mut TuiApp, name: &str) {
        self.scripts.stage_cancel_queued("logged out");
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::CancelQueuedStart,
            Targets::Profile(name),
        ) {
            app.error = Some(error);
        }
        self.apply_script_notice(app);
        app.error = self
            .submit(OperatorCommand::RelogNow, Targets::Profile(name))
            .err();
    }

    /// Remove `name` (frozen when the operator confirmed): clean logout,
    /// then its worker stops. The neighbour becomes selected when it was.
    fn remove(&mut self, app: &mut TuiApp, name: &str) {
        self.scripts.stage_cancel_queued("removed");
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::CancelQueuedStart,
            Targets::Profile(name),
        ) {
            app.error = Some(error);
        }
        self.apply_script_notice(app);
        let startup_identity = self.core.profile_identity(name);
        let submitted = match self.submit(OperatorCommand::Remove, Targets::Profile(name)) {
            Ok(submitted) => submitted,
            Err(error) => {
                app.error = Some(error);
                return;
            }
        };
        if let Some(removal) = submitted.removal() {
            // An explicit removal cancels an automatic default not yet chosen.
            self.startup_default_pending = false;
            let cancelled_startup_target =
                startup_identity.is_some_and(|identity| self.cancel_startup_target(identity));
            if !cancelled_startup_target
                && (removal.reselected().is_some() || removal.selection_cleared())
            {
                self.cancel_startup_focus();
            }
            if let Some(next) = removal.reselected() {
                app.focused = app.names.iter().position(|n| n == next);
            } else if removal.selection_cleared() {
                app.focused = None;
            }
        }
        // The fleet table drops the member on the next pump.
    }

    /// Load+login all vault profiles: re-arms loaded logged-out members and
    /// recreates terminal workers. Returns how many were newly loaded.
    #[cfg(feature = "memory-profile")]
    fn load_and_login_all(&mut self) -> usize {
        let last = self.last_focused.clone();
        self.core.set_focus_hint(last.as_deref());
        let mut added = 0;
        let failure = match self.submit_raw(OperatorCommand::Load, Targets::Everyone) {
            Ok(load) => {
                added = load.added();
                load.operation().and_then(|op| self.core.failure(op))
            }
            Err(SubmitError::NoTarget(_)) => None,
            Err(error) => Some(error.to_string()),
        };
        let failure =
            failure.or_else(
                || match self.submit_raw(OperatorCommand::Login, Targets::Everyone) {
                    Ok(login) => login.operation().and_then(|op| self.core.failure(op)),
                    Err(SubmitError::NoTarget(_)) => None,
                    Err(error) => Some(error.to_string()),
                },
            );
        if failure.is_some() {
            self.error = failure;
        }
        added
    }

    fn startup_profile_name(&self, identity: ProfileIdentity) -> Option<&str> {
        self.core
            .profiles()
            .find(|profile| ProfileIdentity::uid(profile.uid()) == identity)
            .map(|profile| profile.username())
    }

    /// Remove deleted profiles without cancelling other startup targets.
    fn prune_startup_targets(&mut self) {
        let core = &self.core;
        self.startup_profiles.retain(|identity| {
            core.profiles()
                .any(|profile| ProfileIdentity::uid(profile.uid()) == *identity)
        });
        if self
            .startup_focus
            .is_some_and(|identity| !self.startup_profiles.contains(&identity))
        {
            self.startup_focus = self.startup_profiles.last().copied();
        }
        if self.startup_profiles.is_empty() && !self.startup_default_pending {
            self.startup_focus = None;
            self.startup_focus_cancelled = false;
        }
    }

    /// Cancel only `identity` from the deferred startup work.
    fn cancel_startup_target(&mut self, identity: ProfileIdentity) -> bool {
        let before = self.startup_profiles.len();
        self.startup_profiles.retain(|queued| *queued != identity);
        let cancelled = self.startup_profiles.len() != before;
        if cancelled && self.startup_focus == Some(identity) {
            self.startup_focus = self.startup_profiles.last().copied();
        }
        if self.startup_profiles.is_empty() && !self.startup_default_pending {
            self.startup_focus = None;
            self.startup_focus_cancelled = false;
        }
        cancelled
    }

    /// Supersede only focus; the deferred startup loads and logins remain.
    fn cancel_startup_focus(&mut self) {
        if self.startup_default_pending
            || !self.startup_profiles.is_empty()
            || self.startup_focus.is_some()
        {
            self.startup_focus_cancelled = true;
        }
    }

    fn queue_startup_profile(&mut self, identity: ProfileIdentity) {
        if !self.startup_profiles.contains(&identity) {
            self.startup_profiles.push(identity);
        }
    }

    fn queue_startup_focus(&mut self, name: &str) {
        let Some(identity) = self.core.profile_identity(name) else {
            return;
        };
        self.queue_startup_profile(identity);
        self.startup_focus = Some(identity);
        self.startup_focus_cancelled = false;
    }

    /// Choose the default only after shared preparation reconciles profile order.
    fn queue_default_startup(&mut self) {
        self.startup_default_pending = false;
        let Some(name) = self.core.profile_order().names().first() else {
            return;
        };
        let Some(identity) = self.core.profile_identity(name) else {
            return;
        };
        self.queue_startup_profile(identity);
        if self.startup_focus.is_none() && !self.startup_focus_cancelled {
            self.startup_focus = Some(identity);
        }
    }

    /// Load and log in each unique startup target in the reconciled saved order.
    fn apply_startup_requests(&mut self) {
        self.prune_startup_targets();
        let core = &self.core;
        self.startup_profiles.sort_unstable_by_key(|identity| {
            core.profiles()
                .find(|profile| ProfileIdentity::uid(profile.uid()) == *identity)
                .and_then(|profile| core.profile_order().position(profile.username()))
                .unwrap_or(usize::MAX)
        });
        let queued = std::mem::take(&mut self.startup_profiles);
        let focus = self.startup_focus.take();
        let cancel_focus = std::mem::take(&mut self.startup_focus_cancelled);
        self.startup_default_pending = false;
        for identity in queued {
            if let Some(name) = self.startup_profile_name(identity).map(str::to_owned) {
                self.load_and_login(&name);
            }
        }
        if !cancel_focus {
            if let Some(name) =
                focus.and_then(|identity| self.startup_profile_name(identity).map(str::to_owned))
            {
                self.focus(&name);
            }
        }
    }

    /// Select `name` (pure bookkeeping: never a spawn or login).
    fn focus(&mut self, name: &str) {
        // Fleet, keyboard, and saved-profile selection share this boundary.
        // An operator choice supersedes startup focus without dropping its
        // readiness-gated load and login.
        self.cancel_startup_focus();
        if let Err(error) = self.submit(OperatorCommand::Select, Targets::Profile(name)) {
            self.error = Some(error);
        }
    }

    fn submit_wire(&mut self, app: &mut TuiApp, name: &str, event: frontend_core::GameInputEvent) {
        self.map_desk.begin_game_input_frame();
        if !self.map_desk.stage_game_input(event) {
            app.error = Some("game input frame is full".into());
            return;
        }
        app.error = match self.submit(OperatorCommand::GameInput, Targets::Profile(name)) {
            Err(error) => Some(error),
            Ok(submitted) => self
                .core
                .command_failure(submitted.request())
                .map(|error| error.to_string()),
        };
    }

    /// Chat modal advance: queue `continue_dialog` / `answer_choice` on
    /// the focused slot (the guardian's hold still lets chat through).
    fn chat_send(&mut self, app: &mut TuiApp, action: ChatAction) {
        let Some(name) = app.focused_name() else {
            return;
        };
        match action {
            ChatAction::Continue => {
                self.submit_wire(
                    app,
                    &name,
                    frontend_core::GameInputEvent::continue_dialogue(),
                );
            }
            ChatAction::Answer(option) => {
                self.submit_wire(
                    app,
                    &name,
                    frontend_core::GameInputEvent::answer(option as i32),
                );
            }
            ChatAction::PaintButton(index) => {
                // The core decides what the button does: a script click, or
                // a host control bound to the profile and run the frame was
                // read for (refused, not retargeted, if focus moved).
                let input = app
                    .chat_data
                    .script_paint
                    .as_ref()
                    .and_then(|paint| paint.view().activate(index));
                if let Some(input) = input {
                    self.scripts.stage_paint_input(input);
                    app.error = self
                        .submit_with(
                            app,
                            OperatorCommand::ScriptPaintInput,
                            Targets::Profile(&name),
                        )
                        .err();
                }
            }
            ChatAction::PaintChrome(index) => {
                let selection = app
                    .chat_data
                    .script_paint
                    .as_ref()
                    .map(PaintFrame::view)
                    .and_then(|paint| {
                        super::chat::paint_chrome_rows(paint).get(index).map(
                            |(key, select_name, _)| {
                                (key.to_owned(), select_name.to_owned(), paint.generation())
                            },
                        )
                    });
                if let Some((key, select_name, generation)) = selection {
                    self.scripts
                        .stage_paint_input(frontend_core::scripts::PaintInput::select(
                            key,
                            select_name,
                            generation,
                        ));
                    app.error = self
                        .submit_with(
                            app,
                            OperatorCommand::ScriptPaintInput,
                            Targets::Profile(&name),
                        )
                        .err();
                }
            }
            ChatAction::None => {}
        }
    }

    /// Return a producer-marked terminal asset-init failure for a slot owned
    /// by this scenario. Retryable login errors intentionally remain pending.
    fn terminal_startup_failure(&self) -> Option<String> {
        self.core.live_terminal_startup_failure()
    }

    /// The class of the profile this session plays: the bound profile's, else
    /// the legacy play connection's while playing (the panel's rule).
    fn play_class(&self) -> frontend_core::launch::ProfileClass {
        self.launcher.class(self.core.has_play())
    }

    /// Whether a File scenario owns the role accounts' game effects: the
    /// core then sends no tutorial probe for them.
    fn file_owned(&self) -> bool {
        #[cfg(feature = "scenario-luau")]
        {
            self.file_run.is_some()
        }
        #[cfg(not(feature = "scenario-luau"))]
        {
            false
        }
    }
}

pub(super) fn install_tui_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let main = std::thread::current().id();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if std::thread::current().id() == main {
                restore_terminal();
            }
            previous(info);
        }));
    });
}

pub fn main() -> ExitCode {
    let args = parse_args();
    frontend_core::launch::warn_legacy_passphrase_env("tui-play");
    if args.vector_demo {
        let result = if args.vector_models {
            run_vector_models(&args)
        } else {
            crate::vector::run_demo(args.vector_scene)
        };
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("tui-play: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if let Some(out) = &args.map_bundle {
        return map_bundle(&args.profile, out);
    }
    #[cfg(feature = "scenario-luau")]
    let mode = if args.file.is_some() {
        RunMode::File
    } else {
        match args.live.clone() {
            Some(name) => RunMode::Live(name),
            None => RunMode::Interactive,
        }
    };
    #[cfg(not(feature = "scenario-luau"))]
    let mode = match args.live.clone() {
        Some(name) => RunMode::Live(name),
        None => RunMode::Interactive,
    };
    match run(&args, mode) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(code) => ExitCode::from(code as u8),
        Err(e) => {
            eprintln!("tui-play: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `--map-bundle OUT` (release packaging, `tools/release/package.py`): bake
/// the shipped WalkTo map bundle (catalogue and terrain) for the pinned
/// client cache into `OUT/map/<revision>/` and print its JSON descriptions
/// on stdout; progress goes to stderr at most once a second.
fn map_bundle(profile: &frontend_core::launch::ProfileArgs, out: &Path) -> ExitCode {
    let revision = match profile.revision_number() {
        Ok(Some(revision)) => revision,
        Ok(None) => usage(),
        Err(error) => {
            eprintln!("tui-play: {error}");
            return ExitCode::from(2);
        }
    };
    let (Some(cache), Some(unpack)) = (profile.cache_dir(), profile.unpack_dir()) else {
        usage();
    };
    let mut reported: Option<(Instant, WalkMapStage)> = None;
    let result = frontend_core::map_bake::bake_shipped_map_bundle(
        revision,
        cache,
        unpack,
        out,
        |stage, message| {
            if reported.is_none_or(|(at, previous)| {
                previous != stage || at.elapsed() >= Duration::from_secs(1)
            }) {
                eprintln!("tui-play: map bundle: {message}");
                reported = Some((Instant::now(), stage));
            }
        },
    );
    match result {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("tui-play: map bundle: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
#[path = "manual_click_live_tests.rs"]
mod manual_click_live_tests;

#[cfg(test)]
#[path = "tutorial_skip_live_tests.rs"]
mod tutorial_skip_live_tests;
