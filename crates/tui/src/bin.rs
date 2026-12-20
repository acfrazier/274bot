//! `tui-play`: the headless operator panel binary, sharing the flag spirit
//! of `host-play` / `panel-play`. The operator lifecycle (vault, play,
//! fleet, selection, script Start/Stop, status polling) lives in the shared
//! [`frontend_core::OperatorSession`]; this binary adds mainland seeding
//! through a per-frame hook, and the UI loop polls the core, refreshes
//! [`TuiApp`], and dispatches its [`AppAction`]s.
//!
//! **Raster Off:** every profile spawns with `RasterMode::Off` and the TUI
//! never attaches a `Renderer`.
//!
//! **Proof harness:** with the `live-harness` feature, `tui-harness` adds
//! the `--live` / `--live-file` runners. `--live script_<name>` mints
//! per-run usernames into an ephemeral vault; PASS/FAIL comes from the
//! scenario runner, not a screenshot. `tui-play` builds none of it.

use std::path::Path;
use std::process::ExitCode;

use frontend_core::scripts::LoadoutForm;

pub use std::collections::HashSet;
pub use std::env;
pub use std::io::Write;
pub use std::path::PathBuf;
pub use std::sync::atomic::{AtomicBool, Ordering};
pub use std::sync::{Arc, Mutex};
pub use std::time::{Duration, Instant};

pub use client_adapter::Client;
pub use crossterm::event;
pub use crossterm::event::{Event, KeyEventKind};
pub use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
pub use nav_planner::tile::Tile;
pub use ratatui::backend::CrosstermBackend;
pub use ratatui::Terminal;

pub use frontend_core::resources::background_ack_text;
#[cfg(feature = "js")]
pub use frontend_core::rs2b0t_import::Stage;
pub use frontend_core::scripts::paths::resolve_category_order;
#[cfg(feature = "js")]
pub use frontend_core::scripts::{CardSource, CatalogActionKind, OwnedSchema};
pub use frontend_core::scripts::{CompiledCardId, ScriptChoice};
pub use frontend_core::selection::ProfileIdentity;
pub use frontend_core::walk_map::{
    walk_map_stage_label, WalkMapController, WalkMapDemand, WalkMapJobState, WalkMapStage,
};
pub use frontend_core::UiPreferences;
pub use frontend_core::{
    GuardianEdit, MapDesk, OperatorCommand, OperatorSession, Setting, SubmitError, SurvivalEdit,
    Targets,
};

pub use crate::app::{AppAction, ChatData, ErrorNeed, MapCatalogueStatus, SettingFeedback, TuiApp};
pub use crate::commands::Unavailable;
pub use crate::loadouts::LoadoutsIntent;
pub use crate::overlay::{ConfirmKind, Modal};
#[cfg(feature = "js")]
pub use crate::profile_import::ImportAction;
#[cfg(feature = "js")]
pub use crate::script_shape::rs2b0t_root_has_index;
pub use crate::script_shape::{card_selection, categories_present, BrowseCard};
pub use crate::servers::ServersIntent;

/// Which member of the TUI's look a pending save writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LookKind {
    Theme,
    SimpleMode,
}

mod action_dispatch;
mod args;
#[cfg(feature = "live-harness")]
mod duel_arena;
#[cfg(feature = "live-harness")]
mod duel_logout;
#[cfg(feature = "live-harness")]
mod duel_probe;
#[cfg(feature = "live-harness")]
mod duel_teardown;
mod fleet_ops;
#[cfg(feature = "live-harness")]
mod live;
#[cfg(feature = "live-harness")]
mod live_proof;
mod map_catalogue;
mod operator_actions;
mod params_ui;
mod profile_creation;
mod pump;
#[cfg(feature = "js")]
mod rs2b0t_import;
mod runner;
mod scripts;
mod session;
mod session_ops;
mod settings_persist;
mod startup;
mod surface;
pub(crate) mod terminal;
#[cfg(feature = "tern")]
#[path = "tern/loop_run.rs"]
mod tern_loop;
mod vector_models;
use self::action_dispatch::*;
pub use self::args::*;
#[cfg(feature = "live-harness")]
use self::duel_arena::*;
#[cfg(feature = "live-harness")]
use self::duel_logout::*;
#[cfg(feature = "live-harness")]
use self::duel_probe::*;
#[cfg(feature = "live-harness")]
use self::duel_teardown::*;
#[cfg(feature = "live-harness")]
use self::live::*;
#[cfg(feature = "live-harness")]
use self::live_proof::*;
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

#[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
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
    map_desk: WalkMapController,
    /// The username the settings popup currently edits; reload
    /// `ProfileSettings` into the app when it changes.
    last_focused: Option<String>,
    /// The focused name copied once per pump, so the pump holds it without
    /// borrowing the app; kept to reuse its buffer.
    focus_scratch: String,
    /// A slot lifetime reset ended an armed walk: the picked walk
    /// destination clears on the next pump.
    walk_reset: bool,

    /// The `--live` run's scenario name, for the PASS/FAIL label.
    #[cfg(feature = "live-harness")]
    live_name: Option<String>,
    #[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
    file_run: Option<TuiFileRun>,
    #[cfg(feature = "live-harness")]
    live_logout: Option<LiveLogoutAccounts>,
    /// Only the resolved `duel_arena` pair-core cell may forfeit during
    /// the TUI-owned clean logout path.
    #[cfg(feature = "live-harness")]
    live_duel_arena_teardown: bool,
    #[cfg(feature = "live-harness")]
    live_duel_receipt: Option<DuelTeardownReceipt>,
    /// `--catalog-core` / `--pair-core`: the shared witness the next
    /// `--live` prepare arms.
    #[cfg(feature = "live-harness")]
    live_catalog_core: bool,
    #[cfg(feature = "live-harness")]
    live_pair_core: bool,
    /// The armed witness's own ceiling (`None` without a core gate).
    #[cfg(feature = "live-harness")]
    live_core_deadline: Option<Instant>,
    /// `BUDGET_S` soak: keep pumping after proof PASS until this instant.
    #[cfg(feature = "live-harness")]
    live_soak_until: Option<Instant>,
    #[cfg(feature = "live-harness")]
    live_announced_pass: bool,
    #[cfg(feature = "live-harness")]
    live_stop_wait_started: Option<Instant>,
    /// The card a `--live` run staged its Start with.
    #[cfg(feature = "live-harness")]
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
    /// Saves of the TUI's look (theme, simple layout) the process writer
    /// has accepted and not yet settled.
    look_writes: Vec<(LookKind, frontend_core::prefs::Update)>,
    /// The Load-order failure last put on the message line.
    shown_order_failure: Option<String>,
    /// The snapshot key the last `project_slot_view` ran for; a repeat with
    /// the same gens, tile, chat flag and focus skips the projection.
    slot_projection_key: Option<(
        api::ClientGens,
        Option<api::snapshot::WorldTile>,
        bool,
        Option<String>,
    )>,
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

#[cfg(all(test, feature = "live-harness"))]
impl TuiSession {
    /// A session bound to the prepared host `template`.
    fn new_bound(template: Arc<host::SharedClientTemplate>) -> Self {
        let mut launcher = frontend_core::launch::ProfileLauncher::legacy_local();
        launcher.install_template(frontend_core::launch::ProfileTemplate::from_host(template));
        Self::test_session(launcher)
    }

    #[cfg(test)]
    fn test_session(launcher: frontend_core::launch::ProfileLauncher) -> Self {
        let session = Self::with_launcher(launcher);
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
    fn with_launcher(launcher: frontend_core::launch::ProfileLauncher) -> Self {
        frontend_core::test_support::IsolatedStores::ensure_thread();
        let root = frontend_core::launch::StateRoot::new(
            frontend_core::scripts::paths::bot_home().join(".274bot"),
        );
        let mut core = OperatorSession::open();
        let service = core.open_process_state(root, frontend_core::prefs::StateFrontend::Tui);
        Self::with_core(launcher, core, service)
    }
}

pub(super) fn install_tui_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(setup_panic_hook);
}

fn setup_panic_hook() {
    let main = std::thread::current().id();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == main {
            restore_terminal();
        }
        previous(info);
    }));
}

/// The process bracket both binaries share around `entry`: bootstrap, the
/// descriptor limit and the frame watch before it, background-work
/// shutdown after it.
pub fn run_process(entry: fn() -> ExitCode) -> ExitCode {
    let _drain = api::hostlog::stderr_drain();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) =
        frontend_core::prefs::maintenance_command(frontend_core::prefs::StateFrontend::Tui, &argv)
    {
        return ExitCode::from(code as u8);
    }
    if let Err(error) = frontend_core::process::bootstrap() {
        api::host_log!(stderr; api::hostlog::Category::Lifecycle, api::hostlog::Level::Error, "{error}");
        return ExitCode::FAILURE;
    }
    frontend_core::process::raise_fd_limit();
    frontend_core::frame_watch::arm("tui");
    let result = entry();
    if let Err(error) = frontend_core::process::shutdown_background_work() {
        api::host_log!(stderr; api::hostlog::Category::Lifecycle, api::hostlog::Level::Error, "background work shutdown: {error}");
        ExitCode::FAILURE
    } else {
        result
    }
}

/// `tui-play`: the interactive panel, the vector demo or map packaging.
pub fn main() -> ExitCode {
    let args = parse_args();
    launch(&args, RunMode::Interactive)
}

/// `tui-harness`: every `tui-play` mode plus the `--live` / `--live-file`
/// proof runs.
#[cfg(feature = "live-harness")]
pub fn harness_main() -> ExitCode {
    let args = parse_harness_args();
    let mode = run_mode(&args);
    launch(&args, mode)
}

fn launch(args: &Args, mode: RunMode) -> ExitCode {
    frontend_core::launch::warn_legacy_passphrase_env("tui-play");
    if args.vector_demo {
        return vector_demo_exit(args);
    }
    if let Some(out) = &args.map_bundle {
        return map_bundle(&args.profile, out);
    }
    run_exit(args, mode)
}

#[cfg(feature = "live-harness")]
fn run_mode(args: &Args) -> RunMode {
    #[cfg(feature = "scenario-luau")]
    if args.file.is_some() {
        return RunMode::File;
    }
    match args.live.clone() {
        Some(name) => RunMode::Live(name),
        None => RunMode::Interactive,
    }
}

fn vector_demo_exit(args: &Args) -> ExitCode {
    let result = if args.vector_models {
        run_vector_models(args)
    } else {
        play_demo(args, crate::vector::DemoShow::scenes(args.vector_scene))
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tui-play: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The notice before the terminal app starts when `--tern` finds no Tern.
#[cfg(feature = "tern")]
const TERN_FALLBACK: &str = "tui-play: --tern: Tern did not answer (this terminal is not Tern, or its shell integration is off); starting the terminal app";

/// Run a vector demo: in Tern with `--tern` when Tern answers, else headed
/// in this terminal.
fn play_demo(args: &Args, show: crate::vector::DemoShow) -> Result<(), String> {
    if args.tern {
        return tern_demo(show);
    }
    crate::vector::demo::run(show)
}

#[cfg(feature = "tern")]
fn tern_demo(show: crate::vector::DemoShow) -> Result<(), String> {
    match crate::tern::demo::connect() {
        Ok(Some(session)) => crate::tern::demo::run(session, show),
        Ok(None) => {
            eprintln!("{TERN_FALLBACK}");
            crate::vector::demo::run(show)
        }
        Err(error) => {
            eprintln!("{TERN_FALLBACK} ({error})");
            crate::vector::demo::run(show)
        }
    }
}

#[cfg(not(feature = "tern"))]
fn tern_demo(show: crate::vector::DemoShow) -> Result<(), String> {
    eprintln!("{TERN_UNBUILT}");
    crate::vector::demo::run(show)
}

/// The notice when `--tern` is asked of a build without the `tern` feature.
#[cfg(not(feature = "tern"))]
const TERN_UNBUILT: &str = "tui-play: --tern: this build has no Tern support (build with `--features tern` on Rust 1.99 or newer); starting the terminal app";

/// The interactive loop: the Tern cockpit with `--tern`, else Ratatui.
fn run_interactive_loop(session: TuiSession, app: TuiApp, args: &Args) -> Result<i32, String> {
    if !args.tern {
        return run_loop(session, app);
    }
    run_tern_cockpit(session, app)
}

#[cfg(feature = "tern")]
fn run_tern_cockpit(session: TuiSession, app: TuiApp) -> Result<i32, String> {
    tern_loop::run_tern(session, app)
}

#[cfg(not(feature = "tern"))]
fn run_tern_cockpit(session: TuiSession, app: TuiApp) -> Result<i32, String> {
    eprintln!("{TERN_UNBUILT}");
    run_loop(session, app)
}

fn run_exit(args: &Args, mode: RunMode) -> ExitCode {
    match run(args, mode) {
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
    let mut reported: Option<(Instant, frontend_core::walk_map::WalkMapStage)> = None;
    let result = frontend_core::map_bake::bake_shipped_map_bundle(
        revision,
        cache,
        unpack,
        out,
        |stage, message| report_bundle_progress(&mut reported, stage, message),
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

fn report_bundle_progress(
    reported: &mut Option<(Instant, frontend_core::walk_map::WalkMapStage)>,
    stage: frontend_core::walk_map::WalkMapStage,
    message: &str,
) {
    if reported
        .is_none_or(|(at, previous)| previous != stage || at.elapsed() >= Duration::from_secs(1))
    {
        eprintln!("tui-play: map bundle: {message}");
        *reported = Some((Instant::now(), stage));
    }
}

#[cfg(all(test, feature = "live-harness"))]
#[path = "manual_click_live_tests.rs"]
mod manual_click_live_tests;

#[cfg(all(test, feature = "live-harness"))]
#[path = "tutorial_skip_live_tests.rs"]
mod tutorial_skip_live_tests;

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
