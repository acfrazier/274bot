//! TUI run entry: app construction, interactive landing and the run function.

use super::*;

/// The chat pane's owned data, copied from the focused snapshot each pump.
pub(super) fn chat_data_from(s: &api::snapshot::GameSnapshot) -> ChatData {
    ChatData {
        lines: s.chat_lines().to_vec(),
        modal_texts: s.chat_modal_texts().to_vec(),
        options: s.chat_options().to_vec(),
        has_continue: s.chat_continue_component_id() != -1,
        script_paint: None,
        show_game_chat: false,
    }
}

/// Run the interactive (or `--live`) TUI: unlock, load + log in, event loop.
fn new_app(title: impl Into<String>, preferences: &UiPreferences) -> TuiApp {
    let mut app = TuiApp::new(title);
    app.restore_preferences(preferences.share());
    app.scene.glyphs = crate::vector::widget::Glyphs::detect();
    app
}

/// Build the interactive landing that `run` opens after it unlocks the vault.
fn interactive_landing(session: &mut TuiSession, args: &Args) -> Result<TuiApp, String> {
    let focus = session.bootstrap_interactive_profiles(&args.users)?;
    if let Some(focus) = &focus {
        session.focus(focus);
        session.queue_startup_focus(focus);
    } else if !session.names.is_empty() {
        session.startup_default_pending = true;
    }
    let mut app = new_app(
        format!(
            "{} headless · {}",
            session.app_title(),
            session.profile_label()
        ),
        &session.preferences,
    );
    app.names = session.names.clone();
    app.focused = focused_position(&session.names, focus.as_deref());
    if let Some(glyphs) = args.glyphs {
        app.scene.glyphs = glyphs;
    }
    if session.names.is_empty() {
        app.open_modal(Modal::NewProfile(crate::new_profile::NewProfileView {
            first_run: true,
            ..Default::default()
        }));
        session.open_new_profile(&mut app);
    }
    Ok(app)
}

fn focused_position(names: &[String], focus: Option<&str>) -> Option<usize> {
    let focus = focus?;
    names.iter().position(|entry| entry == focus)
}

fn unknown_profile_error(name: &str) -> String {
    format!(
        "no profile named {name} in the vault: --user only selects existing \
         profiles and creates none (start tui-play without --user and add \
         it with New profile: press N or click [+New N] in the Fleet pane, \
         then type its username and password)"
    )
}

pub(super) fn wait_for_server_roster(
    service: &frontend_core::launch::LocalStateService,
) -> Result<frontend_core::launch::ServerRoster, frontend_core::launch::ServerRosterError> {
    match service.server_roster() {
        Err(frontend_core::launch::ServerRosterError::NotReady) => {
            eprintln!("tui-play: loading server profiles…");
            service.wait_server_roster(Duration::from_secs(30))
        }
        result => result,
    }
}

pub(super) fn run(args: &Args, mode: RunMode) -> Result<i32, String> {
    #[cfg(feature = "memory-profile")]
    let memory = frontend_core::bench::BenchConfig::from_env()
        .ok()
        .flatten()
        .is_some();
    #[cfg(not(feature = "memory-profile"))]
    let memory = false;
    #[cfg(feature = "scenario-luau")]
    if memory && matches!(&mode, RunMode::File) {
        return Err("tui-play: --live-file cannot combine with memory-profile mode".into());
    }
    #[cfg(feature = "memory-profile")]
    let mut session = open_launch_session(args, &mode, memory)?;
    #[cfg(not(feature = "memory-profile"))]
    let session = open_launch_session(args, &mode, memory)?;
    #[cfg(feature = "memory-profile")]
    if let Some(app) = memory_bench_app(&mut session)? {
        return run_loop(session, app);
    }
    match mode {
        RunMode::Live(name) => run_live(session, args, &name),
        #[cfg(feature = "scenario-luau")]
        RunMode::File => run_file(session, args),
        RunMode::Interactive => run_interactive(session, args),
    }
}

/// Open the root, permit, roster and launcher, then bind and check the
/// world. A missing vault cannot contain the requested profile: it is
/// refused before binding, which reads the engine key and prepares the game
/// cache, and so before any passphrase prompt; the interactive branch checks
/// again before opening the vault.
fn open_launch_session(args: &Args, mode: &RunMode, memory: bool) -> Result<TuiSession, String> {
    let root = frontend_core::launch::StateRoot::new(
        frontend_core::scripts::paths::bot_home().join(".274bot"),
    );
    let permit =
        frontend_core::launch::acquire_instance_for(&root).map_err(|error| error.to_string())?;
    let service = permit.open_local_state(&root, frontend_core::prefs::StateFrontend::Tui);
    wait_for_server_roster(&service).map_err(|error| error.to_string())?;
    let mut launcher = configure_launcher(args, root)?;
    launcher.bind_local_state(Arc::clone(&service));
    if !memory && matches!(mode, RunMode::Interactive) {
        check_interactive_vault(args, &launcher)?;
    }
    launcher
        .bind_with(None)
        .map_err(|error| error.to_string())?;
    check_world(args, &launcher)?;
    let mut session = TuiSession::with_local_state(launcher, permit, service);
    session.auto_world = args.world;
    require_bot_ready(&session)?;
    Ok(session)
}

fn configure_launcher(
    args: &Args,
    root: frontend_core::launch::StateRoot,
) -> Result<frontend_core::launch::ProfileLauncher, String> {
    let mut launcher = frontend_core::launch::ProfileLauncher::legacy_local();
    launcher
        .configure(
            args.profile.duplicate(),
            frontend_core::launch::ProfileEnv::capture_with_root(root),
        )
        .map_err(|error| error.to_string())?;
    Ok(launcher)
}

fn check_interactive_vault(
    args: &Args,
    launcher: &frontend_core::launch::ProfileLauncher,
) -> Result<(), String> {
    let Some(name) = args.users.first() else {
        return Ok(());
    };
    let vault_path = launcher
        .unbound_vault_path(None)
        .map_err(|error| error.to_string())?;
    if !vault_path.is_file() {
        return Err(unknown_profile_error(name));
    }
    Ok(())
}

fn check_world(
    args: &Args,
    launcher: &frontend_core::launch::ProfileLauncher,
) -> Result<(), String> {
    let Some(number) = args.world else {
        return Ok(());
    };
    let mut worlds = launcher
        .bound()
        .and_then(|profile| profile.public_world_numbers())
        .ok_or("--world requires a public WSS server profile")?;
    if !worlds.any(|world| world == number) {
        return Err(format!(
            "world {number} is not in the configured public worlds"
        ));
    }
    Ok(())
}

fn require_bot_ready(session: &TuiSession) -> Result<(), String> {
    session
        .bound()
        .expect("bound session")
        .require_bot_operation()
        .map_err(|error| error.to_string())
}

#[cfg(feature = "memory-profile")]
fn bench_config_checked(
    session: &TuiSession,
) -> Result<Option<frontend_core::bench::BenchConfig>, String> {
    let Some(config) =
        frontend_core::bench::BenchConfig::from_env().map_err(|error| error.to_string())?
    else {
        return Ok(None);
    };
    frontend_core::bench::require_live_benchmark(session.profile_class())
        .map_err(|error| error.to_string())?;
    Ok(Some(config))
}

#[cfg(feature = "memory-profile")]
fn memory_bench_app(session: &mut TuiSession) -> Result<Option<TuiApp>, String> {
    let Some(config) = bench_config_checked(session)? else {
        return Ok(None);
    };
    session.persist_ui = false;
    let server = session.launcher.launch_vault_server();
    let run = frontend_core::bench::BenchRun::prepare_in(&session.core, config, "tui", &server)
        .map_err(|error| error.to_string())?;
    session.mainland = true;
    session.unlock_at(run.vault(), run.passphrase())?;
    run.bind_seed_nav(&session.core)
        .map_err(|error| error.to_string())?;
    session.names = run.names().to_vec();
    session.load_and_login_all();
    session.focus(&run.names()[0]);
    let mut app = new_app(
        format!(
            "{} memory benchmark · {}",
            session.app_title(),
            session.profile_label()
        ),
        &session.preferences,
    );
    app.names = run.names().to_vec();
    app.focused = Some(0);
    session.memory = Some(run);
    Ok(Some(app))
}

fn run_live(session: TuiSession, args: &Args, name: &str) -> Result<i32, String> {
    let mut session = session;
    let scenario = live_scenario(name)?;
    session.mainland = scenario.view().mainland();
    session.live_catalog_core = args.catalog_core;
    session.live_pair_core = args.pair_core;
    if let Err(error) = session.live_prepare_script(scenario) {
        if session.live_name.is_some() {
            let mut app = new_app(
                format!("tui-play --live {name} · {}", session.profile_label()),
                &session.preferences,
            );
            app.names = session.names.clone();
            app.focused = (!app.names.is_empty()).then_some(0);
            return session.finish_live_exit(&mut app, Err(error));
        }
        return Err(error);
    }
    let mut app = new_app(
        format!("tui-play --live {name} · {}", session.profile_label()),
        &session.preferences,
    );
    app.names.clone_from(&session.names);
    app.focused = Some(0);
    run_loop(session, app)
}

#[cfg(feature = "scenario-luau")]
fn run_file(session: TuiSession, args: &Args) -> Result<i32, String> {
    let mut session = session;
    let options = args
        .file
        .clone()
        .ok_or("tui-play: --live-file arguments are unavailable")?;
    if let Err(error) = session.live_prepare_file(options) {
        if session.is_live_mode() {
            let name = session
                .file_run
                .as_ref()
                .map_or("file", |file| file.name.as_str());
            let mut app = new_app(
                format!("tui-play --live-file {name} · {}", session.profile_label()),
                &session.preferences,
            );
            app.names = session.names.clone();
            app.focused = (!app.names.is_empty()).then_some(0);
            return session.finish_live_exit(&mut app, Err(error));
        }
        return Err(error);
    }
    let name = session
        .file_run
        .as_ref()
        .map_or("file", |file| file.name.as_str());
    let mut app = new_app(
        format!("tui-play --live-file {name} · {}", session.profile_label()),
        &session.preferences,
    );
    app.names.clone_from(&session.names);
    app.focused = (!app.names.is_empty()).then_some(0);
    run_loop(session, app)
}

fn run_interactive(session: TuiSession, args: &Args) -> Result<i32, String> {
    let mut session = session;
    let vault_path = session
        .bound()
        .expect("bound session")
        .vault_path()
        .to_path_buf();
    let vault_exists = vault_path.is_file();
    if !vault_exists {
        if let Some(name) = args.users.first() {
            return Err(unknown_profile_error(name));
        }
    }
    let pass = frontend_core::launch::obtain_passphrase(
        "tui-play",
        frontend_core::launch::PassphraseMode {
            from_stdin: args.pass_stdin,
            vault_exists,
        },
    )
    .map_err(|error| error.to_string())?;
    session
        .unlock_at(&vault_path, &pass)
        .map_err(|error| format!("vault {}: {error}", vault_path.display()))?;
    drop(pass);
    let app = interactive_landing(&mut session, args)?;
    run_interactive_loop(session, app, args)
}

impl TuiSession {
    /// Validate explicit `--user` profiles before the event loop; the
    /// default startup target waits for shared preparation to reconcile
    /// saved order.
    fn bootstrap_interactive_profiles(
        &mut self,
        users: &[String],
    ) -> Result<Option<String>, String> {
        self.names = self
            .core
            .profiles()
            .map(|p| p.username().to_string())
            .collect();
        for user in users {
            if !self.names.contains(user) {
                return Err(unknown_profile_error(user));
            }
        }
        Ok(users.first().cloned())
    }
}
