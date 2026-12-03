//! Panel run entry points: init, fixture preparation, the event loop and GPU shutdown.

use super::*;

/// Offline prepare: mint isolated identity, write server-native `.sav` via
/// `tools/harness`, write durable fixture identity — no live engine/window.
fn run_offline_prepare_fixture(args: &PanelArgs, scenario: &str) -> Result<(), String> {
    let scenario_value = frontend_core::live::Scenario::get(scenario)
        .ok_or_else(|| format!("unknown scenario {scenario}"))?;
    let view = scenario_value.view();
    let profile_count = view.profile_count();
    if profile_count == 0 {
        return Err(format!("scenario {scenario} has zero seed profiles"));
    }
    let server_root = args
        .server_root
        .clone()
        .or_else(|| std::env::var_os("BOT_SERVER_ROOT").map(PathBuf::from))
        .ok_or("offline fixture preparation requires --server-root or BOT_SERVER_ROOT")?;
    if !server_root.join("data/pack/server/obj.dat").is_file() {
        return Err(format!(
            "server root missing pack data: {} (pass --server-root or BOT_SERVER_ROOT)",
            server_root.display()
        ));
    }
    let identity_path = args
        .fixture_path
        .clone()
        .unwrap_or_else(|| scenario_value.default_fixture_path());
    let sav_dir = identity_path
        .parent()
        .map(|path| path.join(view.name()))
        .unwrap_or_else(|| scenario_value.default_fixture_sav_dir());
    let profiles = frontend_core::live::LiveProfiles::mint(profile_count);
    let passwords = profiles
        .entries()
        .iter()
        .map(|(_, password)| password.clone())
        .collect();
    let identity = scenario_value.prepare_offline_fixture(
        server_root,
        identity_path.clone(),
        sav_dir,
        profiles.names().to_vec(),
        passwords,
        profiles.passphrase().to_owned(),
    )?;
    let accounts = identity.accounts();
    println!(
        "[panel] offline fixture prepared: scenario={} identity={} accounts={}",
        identity.scenario_name(),
        identity_path.display(),
        accounts.len()
    );
    for (username, sav_path, sha256, bytes) in accounts {
        println!("[panel]   {username} sav={sav_path} sha256={sha256} bytes={bytes}");
    }
    println!("PASS: offline prepare fixture {scenario}");
    Ok(())
}

fn init_panel_running(
    args: &mut PanelArgs,
    shot_state: Arc<Mutex<crate::window::ShotState>>,
    permit: InstancePermit,
    root: frontend_core::launch::StateRoot,
    service: Arc<frontend_core::launch::LocalStateService>,
) -> Result<(PanelState, StartupPreparation), window::PanelError> {
    let session = Session::with_local_state(permit, root, service).map_err(|error| {
        let message = error.to_string();
        api::host_log!(stderr; api::hostlog::Category::Lifecycle, api::hostlog::Level::Error, "panel startup: {message}");
        window::PanelError::StartupFailure(message)
    })?;
    let mut state = PanelState::with_session(session, shot_state);
    state.session.set_memory_override(args.memory_override);
    state.session.set_nav_paints_override(args.nav_paints);
    state.session.set_catalog_core_enabled(args.catalog_core);
    state.session.set_pair_core_enabled(args.pair_core);
    #[cfg(feature = "js")]
    state.session.set_external_core_enabled(args.external_core);
    #[cfg(feature = "js")]
    state.session.set_external_ts(args.external_ts.clone());
    let fixture_mode = if args.run_prepared {
        frontend_core::live::FixtureMode::RunPrepared
    } else {
        frontend_core::live::FixtureMode::Default
    };
    state
        .session
        .set_fixture_boot(fixture_mode, args.fixture_path.clone());
    state
        .session
        .configure_profile(args.profile.duplicate())
        .map_err(|error| window::PanelError::ServerProfile(error.to_string()))?;
    let vault_pass = if args.vault_pass_stdin && matches!(args.mode, RunMode::Interactive) {
        let exists = state
            .session
            .default_vault_exists()
            .map_err(|error| window::PanelError::ServerProfile(error.to_string()))?;
        match frontend_core::launch::obtain_passphrase("panel-play", true, exists) {
            Ok(pass) => Some(pass),
            Err(msg) => {
                eprintln!("FAIL: {msg}");
                exit_after_work_shutdown(1);
            }
        }
    } else {
        None
    };
    let boot = boot_for(&args.mode, vault_pass);
    #[cfg(feature = "memory-profile")]
    let boot = match frontend_core::bench::BenchConfig::from_env() {
        Ok(Some(config)) => {
            client::profiling::enable();
            // The profile is not bound yet (an unbound session reads as
            // Remote), so check the class of the profile it will bind.
            let class = state
                .session
                .launcher
                .configured_class(state.session.ui.server_revision);
            let live = class.map_err(|error| error.to_string()).and_then(|class| {
                frontend_core::bench::require_live_benchmark(class)
                    .map_err(|error| error.to_string())
            });
            if let Err(error) = live {
                eprintln!("FAIL: {error}");
                exit_after_work_shutdown(1);
            }
            Some(Boot::Memory(config))
        }
        Ok(None) => boot,
        Err(error) => {
            eprintln!("FAIL: {error}");
            exit_after_work_shutdown(1);
        }
    };
    Ok((state, StartupPreparation::new(boot)))
}

const STATE_ROOT_LOCK_WINDOW_TITLE: &str = "Another 274bot is running";

const STATE_ROOT_LOCK_EXIT_LABEL: &str = "Exit";

#[derive(Debug)]
struct StateRootLockPresentation {
    title: &'static str,
    message: String,
    exit_label: &'static str,
}

fn show_state_root_lock_refusal(
    presentation: StateRootLockPresentation,
) -> Result<(), window::PanelError> {
    let cfg = window::PanelConfig {
        window_title: presentation.title.to_owned(),
        window_size: ((DIALOG_W + 32.0) as f64, 176.0),
        clear_color: BG,
        ini_filename: None,
        restore_previous_geometry: false,
        // `Wait` paints only on resize or scale change, so a click on Exit
        // would never reach a frame. A low frame cap keeps the window live.
        redraw: RedrawMode::WaitUntil { fps: 30.0 },
        theme: Some(Theme::Dark),
        ..Default::default()
    };
    let shots = Arc::new(Mutex::new(window::ShotState::default()));
    window::run(
        cfg,
        amber_style,
        |_, _, _, _| {},
        |_| {},
        shots,
        move |ui, _gpu| {
            let mut open = true;
            let mut exit_requested = false;
            ui.window(presentation.title)
                .opened(&mut open)
                // ImGui's default (60, 60) places the dialog partly outside
                // this small OS window at scales below 1.5.
                .position([0.0, 0.0], Condition::Always)
                .flags(WindowFlags::NO_COLLAPSE | WindowFlags::ALWAYS_AUTO_RESIZE)
                .size_constraints(
                    scale_size(ui, [DIALOG_W, 80.0]),
                    [scale_px(ui, DIALOG_W), scale_px(ui, 720.0)],
                )
                .build(|| {
                    let _wrap = ui.push_text_wrap_pos(scale_px(ui, DIALOG_W - 16.0));
                    ui.text_wrapped(&presentation.message);
                    ui.spacing();
                    let width = ui.content_region_avail()[0];
                    if ui.button_with_size(presentation.exit_label, [width, 0.0]) {
                        exit_requested = true;
                    }
                });
            !open || exit_requested
        },
    )
}

/// Resolve a normal event-loop return against a failure latched by a terminal
/// frame. The failure remains fatal if the window closes during that frame.
fn finish_panel_run(
    result: Result<(), window::PanelError>,
    failure: Option<window::PanelError>,
) -> Result<(), window::PanelError> {
    result.and_then(|()| failure.map_or(Ok(()), Err))
}

/// Exit status for a live terminal decision; failure takes precedence.
pub(super) fn live_exit_code(live: &LiveHarness, failure: Option<&str>) -> Option<i32> {
    if failure.is_some() || live.failure().is_some() {
        Some(1)
    } else if live.exit_pass() {
        Some(0)
    } else {
        None
    }
}

/// Wait only from the panel's startup/control thread; regular UI and play
/// callbacks use the nonblocking roster snapshot.
fn wait_for_server_roster(
    service: &frontend_core::launch::LocalStateService,
) -> Result<frontend_core::launch::ServerRoster, frontend_core::launch::ServerRosterError> {
    match service.server_roster() {
        Err(frontend_core::launch::ServerRosterError::NotReady) => {
            api::host_log!(stderr; api::hostlog::Category::Lifecycle, api::hostlog::Level::Info, "panel startup: loading server profiles");
            service.wait_server_roster(std::time::Duration::from_secs(30))
        }
        result => result,
    }
}

/// Start the panel. Refuses an occupied root before opening saved state. `args.mode` picks the
/// interactive panel, `--live`, `--smoke` or `--qualify`; `--prepare-fixture` is offline-only.
pub fn run_panel(args: PanelArgs) -> Result<(), window::PanelError> {
    run_panel_with_refusal(args, show_state_root_lock_refusal)
}

fn run_panel_with_refusal(
    args: PanelArgs,
    present_refusal: impl FnOnce(StateRootLockPresentation) -> Result<(), window::PanelError>,
) -> Result<(), window::PanelError> {
    let Some(config) = args.mode.qualify_config().cloned() else {
        return run_panel_inner(args, present_refusal, None);
    };
    crate::qualify::arm(
        config,
        crate::qualify::Timing {
            settle: SMOKE_SETTLE,
            deadline: QUALIFY_DEADLINE,
            shot_drain: TERMINAL_SHOT_DRAIN,
        },
    );
    let result = run_panel_inner(args, present_refusal, None);
    // The live tick seals the run on its own verdict; anything else (a
    // boot, GPU or window failure, or a window closed early) fails it here.
    match &result {
        Err(error) => crate::qualify::fail(&error.to_string()),
        Ok(()) if !crate::qualify::has_verdict() => {
            let reason = "the panel window closed before the qualify run finished";
            crate::qualify::fail(reason);
            return Err(window::PanelError::LiveHarnessFailure(reason.to_owned()));
        }
        Ok(()) => {}
    }
    result
}

/// Run an explicitly configured renderer with the selected UI pump.
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub fn run_panel_calibrated(args: PanelArgs, redraw: RedrawMode) -> Result<(), window::PanelError> {
    if !frontend_core::surface::render_calibration_configured() {
        return Err(window::PanelError::LiveHarnessFailure(
            "render calibration process is not configured".into(),
        ));
    }
    run_panel_inner(args, show_state_root_lock_refusal, Some(redraw))
}

fn inject_client_gpu(device: &wgpu::Device, queue: &wgpu::Queue) {
    frontend_core::surface::with_process_render_budget(|| {
        client::render::backend::inject_device(device.clone(), queue.clone());
    });
}

fn run_panel_inner(
    mut args: PanelArgs,
    present_refusal: impl FnOnce(StateRootLockPresentation) -> Result<(), window::PanelError>,
    redraw_override: Option<RedrawMode>,
) -> Result<(), window::PanelError> {
    let non_interactive = !matches!(args.mode, RunMode::Interactive);
    #[cfg(feature = "scenario-luau")]
    let file_mode = args.mode.is_file();
    #[cfg(feature = "memory-profile")]
    let non_interactive = non_interactive
        || frontend_core::bench::BenchConfig::from_env()
            .ok()
            .flatten()
            .is_some();
    let root = frontend_core::launch::StateRoot::new(
        frontend_core::scripts::paths::bot_home().join(".274bot"),
    );
    let permit = match frontend_core::launch::acquire_instance_for(&root) {
        Ok(permit) => permit,
        Err(error) => {
            if !non_interactive {
                let presentation = StateRootLockPresentation {
                    title: match &error {
                        frontend_core::launch::StateRootLockError::InUse { .. } => {
                            STATE_ROOT_LOCK_WINDOW_TITLE
                        }
                        frontend_core::launch::StateRootLockError::Io { .. } => {
                            "Cannot lock 274bot state"
                        }
                    },
                    message: error.to_string(),
                    exit_label: STATE_ROOT_LOCK_EXIT_LABEL,
                };
                if let Err(presentation_error) = present_refusal(presentation) {
                    api::host_log!(stderr; api::hostlog::Category::Lifecycle, api::hostlog::Level::Error, "panel startup refusal could not be shown: {presentation_error}");
                }
            }
            return Err(window::PanelError::StateRootLock(error));
        }
    };
    if let Some(scenario) = args.mode.prepare_fixture_name() {
        return run_offline_prepare_fixture(&args, scenario).map_err(|e| {
            eprintln!("FAIL: {e}");
            exit_after_work_shutdown(1);
        });
    }
    let service = permit.open_local_state(&root, frontend_core::prefs::StateFrontend::Panel);
    wait_for_server_roster(&service)
        .map_err(|error| window::PanelError::StartupFailure(error.to_string()))?;
    let shot_state = new_shot_state();
    let ready = init_panel_running(&mut args, Arc::clone(&shot_state), permit, root, service)?;
    let running = Rc::new(RefCell::new(ready));
    let mut presented = false;

    let mut cfg = match redraw_override {
        Some(redraw) => render_fixture_config(redraw),
        None => runner_config(),
    };
    let mut window_title = running.borrow().0.session.app_title();
    cfg.window_title.clone_from(&window_title);
    let os_window: Arc<Mutex<Option<Arc<winit::window::Window>>>> = Arc::new(Mutex::new(None));
    let os_window_init = Arc::clone(&os_window);
    let terminal_failure = Arc::new(Mutex::new(None));
    let terminal_failure_frame = Arc::clone(&terminal_failure);
    let frame_running = Rc::clone(&running);
    let result = window::run(
        cfg,
        amber_style,
        move |window, device, queue, _| {
            inject_client_gpu(device, queue);
            *os_window_init
                .lock()
                .expect("os_window_init lock is never poisoned") = Some(Arc::clone(window));
        },
        panel_gpu_shutdown(Rc::clone(&running)),
        Arc::clone(&shot_state),
        move |ui, gpu| {
            let _profile_draw = client::profiling::UI_DRAW.start();
            let (state, startup) = &mut *frame_running.borrow_mut();
            let first_frame = !presented;
            if !first_frame {
                if let Some(error) = drive_startup(state, startup) {
                    *terminal_failure_frame
                        .lock()
                        .expect("terminal_failure_frame lock is never poisoned") = Some(error);
                    return true;
                }
            }
            presented = true;
            if state.os_window.is_none() {
                let bound_window = os_window
                    .lock()
                    .expect("os_window lock is never poisoned")
                    .clone();
                if let Some(window) = bound_window {
                    state.os_window = Some(window);
                    state.last_fit_need = None;
                }
            }
            let title = state.session.app_title();
            if title != window_title {
                if let Some(window) = state.os_window.as_ref() {
                    window.set_title(&title);
                    window_title = title;
                }
            }
            if startup.needs_redraw(first_frame) {
                if let Some(w) = state.os_window.as_ref() {
                    w.request_redraw();
                }
            }
            let progress = startup_progress(startup, state.session.profile_generation());
            ui_frame(ui, gpu, state, progress, &terminal_failure_frame)
        },
    );
    let failure = terminal_failure
        .lock()
        .expect("terminal_failure lock is never poisoned")
        .take();
    #[cfg(feature = "scenario-luau")]
    let failure = failure.or_else(|| {
        (file_mode
            && !matches!(&running.borrow().0.live, Some(LiveHarness::File(file)) if file.passed))
        .then(|| window::PanelError::StartupFailure("File scenario closed before it passed".into()))
    });
    finish_panel_run(result, failure)
}

/// Release textures before their renderer drops, so a new renderer never reuses old
/// registrations.
fn panel_gpu_shutdown(
    running: Rc<RefCell<(PanelState, StartupPreparation)>>,
) -> impl FnMut(&mut Gpu) + 'static {
    move |gpu| {
        let state = &mut running.borrow_mut().0;
        if let Some(view) = state.game_view.take() {
            view.dispose(gpu);
        }
        for (_, tile) in state.views.drain() {
            tile.view.dispose(gpu);
        }
        state.paint.release_canvas(gpu);
        state.walk_map.release(Some(gpu));
        state.last_upload = None;
    }
}
