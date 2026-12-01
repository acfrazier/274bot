use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use super::{
    apply_only_render_selected, apply_ui_scale, boot_failure_is_fatal, boot_for,
    clamp_hop_label_px, debug_caption, drive_startup, edit_parameters_enabled, finish_panel_run,
    game_window_flags, hold_script_terminal_shot, live_exit_code, live_null_tick, live_script_tick,
    live_stress_tick, loading_text, login_logout_row, logout_enabled, manual_shot_label,
    parse_args, parse_live_args, render_fault_banner_with, render_fixture_config,
    request_clean_stop_capture, request_native_failure_capture, runner_config,
    script_failure_scenario, startup_progress, status_value_visible, Boot, LiveBoot, LiveHarness,
    LiveNull, LiveScript, LiveStress, PanelState, ProgressPhase, RunMode, ShotStatus, SoakCapture,
    StartupPreparation, BASE_WINDOW_H, BASE_WINDOW_W, LIVE_USAGE, RAIL_W, TERMINAL_SHOT_DRAIN,
};
#[cfg(feature = "scenario-luau")]
use super::{smoke_settled, SMOKE_SETTLE};
use crate::log_pane::log_follow_bottom;
use crate::test_support::{patiently, TestDir};
use crate::theme::{
    applet_offset, fit_applet, game_window_title, native_applet, panel_split_ratio, PANEL_WIDTH,
};
use crate::window::RedrawMode;
use client::io::{Packet, ServerProt};
use dear_imgui_rs::{BackendFlags, ConfigFlags, Id, WindowFlags};
use frontend_core::lock_order::Mutex;
use frontend_core::scripts::{CardSource, ScriptChoice, ScriptRunState};
use frontend_core::test_support::live::tick_scenario_runner_for_test;
use host_play::profile::ProfileEnvironment;
use host_play::SharedClientTemplate;

fn await_preference(session: &mut crate::session::Session, key: &str, expected: serde_json::Value) {
    patiently(|| {
        session.pump_status();
        session.poll_panel_preferences();
        if !session.preferences_pending()
            && session.preferences.value(key) == Some(expected.clone())
        {
            Ok(())
        } else {
            Err("not durable within the panel preference wait".into())
        }
    })
    .unwrap();
}

fn hydrate_panel_preferences(session: &mut crate::session::Session) {
    session.preferences.reload().unwrap();
    session.poll_panel_preferences();
    assert!(session.panel_preferences_ready());
}

#[cfg(all(feature = "render-test-hooks", unix))]
pub(crate) fn recording_exit_with_retired_play(record: crate::headed_record::HeadedRecord) {
    let mut state = PanelState::default();
    assert!(!state.session.core.has_play());
    assert!(record.is_finalizing());
    state.record = record;
    let mut ctx = crate::test_support::imgui_context();
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([800.0, 600.0], 1.0 / 60.0).renderer_has_textures(),
    );
    let _ui = ctx.frame();
    let failure = frontend_core::lock_order::Mutex::new(None);
    assert!(
        super::frame_pumps(&mut state, &failure),
        "a completed recorder must end the UI run after Play retirement"
    );
    assert!(failure.lock().unwrap().is_none());
    assert!(!state.record.is_finalizing(), "the supervisor was joined");
    ctx.render();
}

#[test]
fn held_state_root_refusal_is_interactive_only_and_precedes_store_preflight() {
    let iso = frontend_core::test_support::IsolatedStores::enter("panel-instance-refusal");
    let root = host_play::local_state::StateRoot::new(iso.home().join(".274bot"));
    let _lock = host_play::local_state::RootUse::acquire(&root).unwrap();
    // A preflight would read this invalid saved store and return another error.
    let loadouts = root.path().join("loadouts.json");
    std::fs::write(&loadouts, b"not JSON").unwrap();

    let mut presentation = None;
    let error = super::run_panel_with_refusal(
        parse_args(Vec::<String>::new(), None).unwrap(),
        |requested| {
            presentation = Some(requested);
            Ok(())
        },
    )
    .expect_err("an interactive held root refuses startup");
    assert!(matches!(
        &error,
        crate::window::PanelError::StateRootLock(
            frontend_core::launch::StateRootLockError::InUse { root: held }
        ) if held == root.path()
    ));
    let presentation = presentation.expect("interactive refusal is presented");
    assert_eq!(presentation.title, "Another 274bot is running");
    assert_eq!(presentation.exit_label, "Exit");
    assert_eq!(
        presentation.message,
        frontend_core::launch::StateRootLockError::InUse {
            root: root.path().to_path_buf(),
        }
        .to_string()
    );
    assert!(presentation.message.contains(root.path().to_str().unwrap()));
    assert_eq!(std::fs::read(&loadouts).unwrap(), b"not JSON");
    assert!(!root.database_file().exists());

    for argv in [
        vec!["--live".to_string(), "script_rock_crab".to_string()],
        vec!["--live".to_string(), "null_raster".to_string()],
        vec!["--prepare-fixture".to_string(), "thiever".to_string()],
    ] {
        let args = parse_args(argv, None).unwrap();
        let mut presented = false;
        let error = super::run_panel_with_refusal(args, |_| {
            presented = true;
            Ok(())
        })
        .expect_err("a noninteractive held root refuses startup");
        assert!(matches!(
            &error,
            crate::window::PanelError::StateRootLock(
                frontend_core::launch::StateRootLockError::InUse { root: held }
            ) if held == root.path()
        ));
        assert!(!presented, "noninteractive refusal must not open a window");
        assert_eq!(std::fs::read(&loadouts).unwrap(), b"not JSON");
        assert!(!root.database_file().exists());
    }
}

#[test]
fn old_format_refusal_preserves_sources_and_the_first_roster_import() {
    for roster_present in [false, true] {
        let iso = frontend_core::test_support::IsolatedStores::enter(&format!(
            "panel-old-format-before-state-{roster_present}"
        ));
        let root = host_play::local_state::StateRoot::new(iso.home().join(".274bot"));
        let preferences = root.path().join("panel-ui.json");
        let preference_bytes = br#"{"capture":false}"#;
        crate::test_support::write_private_fixture(&preferences, preference_bytes).unwrap();
        let hint = root.path().join("bank-hints/alice/alice.json");
        let hint_bytes = br#"{"profile":"alice","account":"alice","observed_at_unix":1,"rows":[]}"#;
        crate::test_support::write_private_fixture(&hint, hint_bytes).unwrap();
        let mut servers = host_play::Servers::builtins();
        servers.servers.truncate(1);
        servers.servers[0].name = "retained-roster".into();
        let server_bytes = serde_json::to_vec(&servers).unwrap();
        let server_source = root.path().join("servers.json");
        if roster_present {
            crate::test_support::write_private_fixture(&server_source, &server_bytes).unwrap();
        }

        let error = super::run_panel_with_refusal(
            parse_args(["--live", "null_raster"], None).unwrap(),
            |_| panic!("noninteractive startup must not open a refusal window"),
        )
        .expect_err("old-format data must refuse before normal startup");
        assert!(error.to_string().contains("before 0.2.8"), "{error}");
        assert_eq!(std::fs::read(&preferences).unwrap(), preference_bytes);
        assert_eq!(std::fs::read(&hint).unwrap(), hint_bytes);
        assert!(!root.path().join("panel-ui.json.migrated").exists());
        assert!(
            !root.database_file().exists(),
            "no import ledger may be created"
        );
        assert!(!root.path().join("servers.json.migrated").exists());
        if roster_present {
            assert_eq!(std::fs::read(&server_source).unwrap(), server_bytes);
        } else {
            assert!(!server_source.exists());
        }

        // After repairing the old store, the first roster import is still open.
        std::fs::remove_file(&hint).unwrap();
        if !roster_present {
            crate::test_support::write_private_fixture(&server_source, &server_bytes).unwrap();
        }
        let service = host_play::local_state::LocalStateService::open_process(root);
        let roster = service.wait_server_roster(Duration::from_secs(5)).unwrap();
        assert_eq!(roster.servers().servers[0].name, "retained-roster");
        assert!(
            roster.servers().servers[1..]
                .iter()
                .all(|entry| host_play::Servers::shipped_preset(&entry.name).is_some()),
            "only non-colliding shipped presets may be appended after the imported roster"
        );
    }
}

#[test]
fn state_root_io_refusal_survives_a_failed_presenter() {
    let iso = frontend_core::test_support::IsolatedStores::enter("panel-instance-io-refusal");
    let root = host_play::local_state::StateRoot::new(iso.home().join(".274bot"));
    std::fs::create_dir_all(root.instance_lock_file()).unwrap();
    let loadouts = root.loadouts_file();
    std::fs::write(&loadouts, b"not JSON").unwrap();
    let mut presentation = None;
    let error = super::run_panel_with_refusal(
        parse_args(Vec::<String>::new(), None).unwrap(),
        |requested| {
            presentation = Some(requested);
            Err(crate::window::PanelError::StartupFailure(
                "test display failure".into(),
            ))
        },
    )
    .expect_err("a failed presenter must not replace the root-lock refusal");
    assert!(matches!(
        &error,
        crate::window::PanelError::StateRootLock(
            frontend_core::launch::StateRootLockError::Io { root: held, .. }
        ) if held == root.path()
    ));
    let presentation = presentation.expect("the I/O refusal is presented");
    assert_eq!(presentation.title, "Cannot lock 274bot state");
    assert_eq!(presentation.exit_label, "Exit");
    assert!(presentation
        .message
        .starts_with("Cannot lock 274bot state root "));
    assert!(presentation.message.contains(root.path().to_str().unwrap()));
    assert_eq!(std::fs::read(loadouts).unwrap(), b"not JSON");
    assert!(!root.database_file().exists());
}

#[test]
#[ignore]
fn panel_exit_status_child() {
    match std::env::var("PANEL_EXIT_CHILD").as_deref() {
        Ok("fail") => {
            let (mut session, live, first_failure) = failed_live_script();
            let mut live = LiveHarness::Script(live);
            assert_eq!(live_exit_code(&live, Some(&first_failure)), Some(1));

            let repeated_failure = live.tick(&mut session, &ShotStatus::Missing, None, 0);
            assert!(repeated_failure.is_none());
            assert_eq!(live_exit_code(&live, repeated_failure.as_deref()), Some(1));
            let result = finish_panel_run(
                Ok(()),
                live.failure()
                    .map(|failure| crate::window::PanelError::LiveHarnessFailure(failure.into())),
            );
            std::process::exit(if result.is_ok() { 0 } else { 1 });
        }
        Ok("pass") => {
            let null = LiveHarness::Null(LiveNull {
                started: Instant::now(),
                saw_scene2: true,
                passed: true,
            });
            let stress = LiveHarness::Stress(LiveStress {
                started: Instant::now(),
                last_announced: 50,
                passed: true,
                name: "stress50",
                host: "127.0.0.1".into(),
                port: 0,
            });
            assert_eq!(live_exit_code(&null, None), Some(0));
            assert_eq!(live_exit_code(&stress, None), Some(0));
            let live = LiveHarness::Script(LiveScript {
                name: "script_exit_pass".into(),
                passed: true,
                failed: None,
                last_step: None,
                drain_started: None,
                soak: false,
                soak_until: None,
                announced_pass: true,
                native_failure_capture_requested: false,
                clean_stop_capture_requested: false,
                core_deadline: None,
                soak_capture: SoakCapture::NotNeeded,
            });
            std::process::exit(live_exit_code(&live, None).expect("PASS exits immediately"));
        }
        Ok("startup_fail") => {
            let mut session = crate::session::Session::new();
            let mut play = frontend_core::test_support::empty_play(&host_play::PlayOptions {
                host: "127.0.0.1".into(),
                transport: client::Transport::Tcp,
                port: 1,
                cache_dir: std::env::temp_dir().to_string_lossy().into_owned(),
                lowmem: true,
                mainland: false,
            });
            let exited = play
                .attach_stop_observed_worker_for_test("startup", host_play::SlotArm::new(1, false));
            session.core.fleet_mut().add("startup");
            session.core.set_play(Some(play));
            let error = super::fail_startup(&mut session, true, "synthetic boot error".into())
                .expect("fatal boot must report its error to the event loop");
            assert!(matches!(
                &error,
                crate::window::PanelError::StartupFailure(_)
            ));
            assert!(!session.core.has_play(), "fatal startup must retire Play");
            assert!(
                exited.try_recv().is_ok(),
                "fatal startup must join its worker"
            );
            assert!(
                session.core.commands().reports().any(|report| {
                    report.command() == frontend_core::OperatorCommand::Quit && report.is_settled()
                }),
                "fatal startup must settle Quit before window teardown"
            );
            assert!(finish_panel_run(Ok(()), Some(error)).is_err());
            eprintln!("startup worker retired before window teardown");
        }
        #[cfg(feature = "memory-profile")]
        Ok("memory_pass") => {
            let mut state = PanelState::default();
            let config = frontend_core::bench::BenchConfig::from_env()
                .expect("benchmark configuration")
                .expect("memory benchmark enabled");
            let mut run = state
                .session
                .prepare_memory_run(config)
                .expect("benchmark run");
            let name = run.names()[0].clone();
            run.finish_for_test();
            let mut play = frontend_core::test_support::empty_play(&host_play::PlayOptions {
                host: "127.0.0.1".into(),
                transport: client::Transport::Tcp,
                port: 1,
                cache_dir: std::env::temp_dir().to_string_lossy().into_owned(),
                lowmem: true,
                mainland: false,
            });
            let exited =
                play.attach_stop_observed_worker_for_test(&name, host_play::SlotArm::new(1, false));
            state.session.core.fleet_mut().add(&name);
            state.session.core.set_play(Some(play));
            state.memory = Some(run);
            let mut ctx = crate::test_support::imgui_context();
            ctx.prepare_frame(
                dear_imgui_rs::FramePrepareOptions::new([800.0, 600.0], 1.0 / 60.0)
                    .renderer_has_textures(),
            );
            let _ui = ctx.frame();
            let failure = Mutex::new(None);
            assert!(super::frame_pumps(&mut state, &failure));
            assert!(!state.session.core.has_play(), "PASS must retire Play");
            assert!(
                exited.try_recv().is_ok(),
                "PASS must join its worker before frame_pumps returns"
            );
            assert!(
                failure.lock().unwrap().is_none(),
                "PASS must exit successfully"
            );
            assert!(
                state
                    .session
                    .core
                    .commands()
                    .reports()
                    .any(
                        |report| report.command() == frontend_core::OperatorCommand::Quit
                            && report.is_settled()
                    ),
                "PASS must use the Quit settlement before window teardown"
            );
            ctx.render();
            eprintln!("PASS worker joined before window teardown");
        }
        #[cfg(feature = "memory-profile")]
        Ok("memory_fail") => {
            let mut state = PanelState::default();
            let mut play = frontend_core::test_support::empty_play(&host_play::PlayOptions {
                host: "127.0.0.1".into(),
                transport: client::Transport::Tcp,
                port: 1,
                cache_dir: std::env::temp_dir().to_string_lossy().into_owned(),
                lowmem: true,
                mainland: false,
            });
            // A worker without a fleet or status row has no Quit target.
            let exited = play.attach_stop_observed_worker_for_test(
                "unreported",
                host_play::SlotArm::new(1, false),
            );
            state.session.core.set_play(Some(play));
            let config = frontend_core::bench::BenchConfig::from_env()
                .expect("benchmark configuration")
                .expect("memory benchmark enabled");
            let run = state
                .session
                .prepare_memory_run(config)
                .expect("unseeded benchmark");
            state.memory = Some(run);
            let mut ctx = crate::test_support::imgui_context();
            ctx.prepare_frame(
                dear_imgui_rs::FramePrepareOptions::new([800.0, 600.0], 1.0 / 60.0)
                    .renderer_has_textures(),
            );
            let _ui = ctx.frame();
            let failure = Mutex::new(None);
            assert!(super::frame_pumps(&mut state, &failure));
            assert!(
                !state.session.core.has_play(),
                "slot threads must retire before the window GPU is released"
            );
            assert!(
                exited.try_recv().is_ok(),
                "FAIL must join workers even if Quit has no targets"
            );
            let failure = failure
                .lock()
                .unwrap()
                .take()
                .expect("memory error latched");
            assert!(
                matches!(
                    &failure,
                    crate::window::PanelError::MemoryRunFailure(error)
                        if error.contains("missing seed for")
                ),
                "benchmark errors must remain typed memory failures"
            );
            assert!(finish_panel_run(Ok(()), Some(failure)).is_err());
            ctx.render();
            eprintln!("memory workers retired before window teardown");
        }
        other => panic!("unknown child mode {other:?}"),
    }
}

#[test]
fn latched_live_failure_exits_the_process_nonzero() {
    let output = live_exit_child("fail");
    assert_eq!(
        output.status.code(),
        Some(1),
        "FAIL child stdout:\n{}\nFAIL child stderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("FAIL: live script_live_failure"),
        "the child drove the real live-harness failure path"
    );
}

#[test]
fn live_pass_exits_the_process_successfully() {
    let output = live_exit_child("pass");
    assert_eq!(
        output.status.code(),
        Some(0),
        "PASS child stdout:\n{}\nPASS child stderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

#[test]
fn normal_interactive_window_close_remains_successful() {
    assert!(finish_panel_run(Ok(()), None).is_ok());
}

#[test]
fn fatal_startup_retires_play_before_the_gpu_window_is_released() {
    let output = live_exit_child("startup_fail");
    assert!(
        output.status.success(),
        "fatal startup must return to the frame before process exit:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("startup worker retired before window teardown"),
        "the worker must finish before the window closes"
    );
}

#[cfg(feature = "memory-profile")]
#[test]
fn successful_memory_run_joins_worker_before_frame_returns() {
    let dir = TestDir::new("memory-panel-pass");
    let output =
        std::process::Command::new(std::env::current_exe().expect("current test executable"))
            .args([
                "--ignored",
                "--exact",
                "--nocapture",
                "app::tests::panel_exit_status_child",
            ])
            .env("PANEL_EXIT_CHILD", "memory_pass")
            .env("BOT_MEMORY_N", "1")
            .env("BOT_MEMORY_WORKLOAD", "idle")
            .env("BOT_MEMORY_OUTPUT", dir.join("samples.jsonl"))
            .env("BOT_LIVE_NAME_PREFIX", "pex")
            .env_remove("RS2B0T")
            .output()
            .expect("run memory pass child");
    assert!(
        output.status.success(),
        "PASS must join its worker and settle Quit:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("PASS worker joined before window teardown"),
        "the worker must finish before the window closes"
    );
}

#[cfg(feature = "memory-profile")]
#[test]
fn failed_memory_run_retires_play_before_the_gpu_window_is_released() {
    let dir = TestDir::new("memory-panel-exit");
    let output =
        std::process::Command::new(std::env::current_exe().expect("current test executable"))
            .args([
                "--ignored",
                "--exact",
                "--nocapture",
                "app::tests::panel_exit_status_child",
            ])
            .env("PANEL_EXIT_CHILD", "memory_fail")
            .env("BOT_MEMORY_N", "1")
            .env("BOT_MEMORY_WORKLOAD", "seeded-idle")
            .env("BOT_MEMORY_OUTPUT", dir.join("samples.jsonl"))
            .env("BOT_LIVE_NAME_PREFIX", "pex")
            .env_remove("RS2B0T")
            .output()
            .expect("run memory exit child");
    assert!(
        output.status.success(),
        "terminal memory run must return to the caller before process exit:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("memory workers retired before window teardown"),
        "the child must observe the owned Play retire before window teardown"
    );
}

fn live_exit_child(mode: &str) -> std::process::Output {
    std::process::Command::new(std::env::current_exe().expect("current test executable"))
        .args([
            "--ignored",
            "--exact",
            "--nocapture",
            "app::tests::panel_exit_status_child",
        ])
        .env("PANEL_EXIT_CHILD", mode)
        .output()
        .expect("run live exit child")
}

fn failed_live_script() -> (crate::session::Session, LiveScript, String) {
    let mut runner =
        frontend_core::test_support::live::failing_runner_for_test("live_failure_exit", None);
    let mut client = script_client();
    tick_scenario_runner_for_test(&mut runner, &mut client);
    client.bump_gens(ServerProt::PLAYER_INFO);
    tick_scenario_runner_for_test(&mut runner, &mut client);

    let mut session = crate::session::Session::new();
    session.core.live_runner().install(runner);
    assert_eq!(
        session.core.live_runner().status(),
        Some(frontend_core::live::RunnerStatus::Failed)
    );
    let mut live = LiveScript {
        name: "script_live_failure".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: None,
        soak: false,
        soak_until: None,
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: None,
        soak_capture: SoakCapture::NotNeeded,
    };
    let message = live_script_tick(&mut live, &mut session, &ShotStatus::Missing, None)
        .expect("a failed scenario must FAIL the live harness");
    (session, live, message)
}

#[test]
fn empty_walk_queue_and_modal_values_are_not_status_rows() {
    for value in ["", "—", "-1"] {
        assert!(
            !status_value_visible("walk", value),
            "walk placeholder {value:?} is hidden"
        );
        assert!(
            !status_value_visible("queue", value),
            "queue placeholder {value:?} is hidden"
        );
        assert!(
            !status_value_visible("modals", value),
            "modal placeholder {value:?} is hidden"
        );
    }
    assert!(status_value_visible("walk", "2659 3292 0"));
    assert!(status_value_visible("queue", "1 of 2"));
    assert!(status_value_visible("modals", "0"));
    assert!(status_value_visible("state", "idle"));
}

#[test]
fn status_rows_render_only_meaningful_values_for_the_selected_phase() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut logged_out = frontend_core::SlotDetail::default();
    logged_out
        .row_mut()
        .set_phase(frontend_core::Phase::LoggedOut);
    logged_out.set_state("logged out");
    logged_out.set_modal(7);
    let hidden = draw_status_detail(&logged_out, "—", "lowmem");
    assert!(
        !hidden.contains("walk"),
        "empty walk row is visible: {hidden}"
    );
    assert!(
        !hidden.contains("queue"),
        "empty queue row is visible: {hidden}"
    );
    assert!(
        !hidden.contains("modals"),
        "logged-out modal row is visible: {hidden}"
    );
    assert!(hidden.contains("state") && hidden.contains("logged out"));

    let mut ready = frontend_core::SlotDetail::default();
    ready.row_mut().set_phase(frontend_core::Phase::Ready);
    ready.set_state("ingame scene 2");
    ready.set_modal(0);
    let shown = draw_status_detail(&ready, "2659 3292 0", "lowmem");
    assert!(shown.contains("walk") && shown.contains("2659 3292 0"));
    assert!(shown.contains("modals") && shown.contains("0"));
}

/// A parked Quester shows its script phase and the reason it waits on the
/// status card; a slot with no script shows neither row.
#[test]
fn a_parked_quester_shows_its_phase_and_reason_on_the_status_card() {
    let _guard = crate::test_support::imgui_context_guard();
    let status = frontend_core::test_support::scripts::NativeStatus::working(
        frontend_core::scripts::CompiledCardId::lookup("Quester").unwrap(),
    )
    .with_text_field("action_state", "Action", "blocked")
    .with_text_field("block_reason", "Blocked", "no step for stage");
    let mut parked = frontend_core::SlotDetail::default();
    parked.row_mut().set_phase(frontend_core::Phase::Ready);
    parked.row_mut().set_script(ScriptRunState::Running);
    parked.set_state("ingame scene 2");
    let parked = status.attach_to(parked);
    let shown = draw_status_detail(&parked, "—", "lowmem");
    assert!(
        shown.contains("script") && shown.contains("blocked"),
        "{shown}"
    );
    assert!(
        shown.contains("reason") && shown.contains("no step for stage"),
        "{shown}"
    );

    let bare = draw_status_detail(&frontend_core::SlotDetail::default(), "—", "lowmem");
    assert!(
        !bare.contains("script") && !bare.contains("reason"),
        "{bare}"
    );
}

#[test]
fn status_card_shows_poison_survival_need() {
    let _guard = crate::test_support::imgui_context_guard();
    use frontend_core::{
        SurvivalCureWhy as CureWhy, SurvivalDecision as Decision, SurvivalNeed,
        SurvivalNeedWhy as NeedWhy, SurvivalOwner as Owner, SurvivalReport,
    };

    let mut detail = frontend_core::SlotDetail::default();
    detail.set_survival(SurvivalReport {
        decision: Decision::Needed,
        why: Some(CureWhy::Lethal),
        need: Some(SurvivalNeed::Cure {
            or_food: 0,
            ref_heal: 12,
            why: NeedWhy::Lethal,
        }),
        tried: 0,
        owner: Owner::Step,
    });

    let shown = draw_status_detail(&detail, "—", "lowmem");
    assert!(
        shown.contains("survival")
            && shown.contains("Needed: poisoned: would die; needs antipoison"),
        "{shown}"
    );
}

#[test]
fn status_card_shows_guard_drink_and_combat_bite_actions() {
    let _guard = crate::test_support::imgui_context_guard();
    use frontend_core::{
        SurvivalCureWhy as CureWhy, SurvivalDecision as Decision, SurvivalNeed,
        SurvivalNeedWhy as NeedWhy, SurvivalOwner as Owner, SurvivalReport,
    };

    let mut detail = frontend_core::SlotDetail::default();
    for (decision, owner, expected) in [
        (
            Decision::Drinking,
            Owner::Guard,
            "Drinking: poisoned: would die; needs antipoison",
        ),
        (
            Decision::Eating,
            Owner::Combat,
            "Eating: poisoned: would die; needs antipoison",
        ),
    ] {
        detail.set_survival(SurvivalReport {
            decision,
            why: Some(CureWhy::Lethal),
            need: Some(SurvivalNeed::Cure {
                or_food: 0,
                ref_heal: 12,
                why: NeedWhy::Lethal,
            }),
            tried: 0,
            owner,
        });
        let shown = draw_status_detail(&detail, "—", "lowmem");
        assert!(shown.contains(expected), "{shown}");
    }
}

/// On a 1024×768 desktop the app's client area is about 1008×580 and the
/// docked Profiles window runs past its right edge. The last row's Edit and
/// ✕, and the form's Save, Cancel and Close, all lie wholly on screen and in
/// the part of their window that shows: no list or window scrolling, and a
/// click there lands.
#[test]
fn profiles_controls_remain_reachable_when_the_dock_runs_past_1024() {
    let _guard = crate::test_support::imgui_context_guard();
    let display = [1008.0, 580.0];
    let mut ui = ProfilesUi::with_geometry(
        "profiles-narrow-controls",
        &[("alice", "apass", 42), ("bob", "bpass", 43)],
        display,
        [790.0, 0.0],
        [PANEL_WIDTH, 580.0],
    );
    ui.click(At::List, "Edit##edit-alice");
    for (at, label) in [
        (At::List, "Edit##edit-alice"),
        (At::List, "✕##alice"),
        (At::List, "Edit##edit-bob"),
        (At::List, "✕##bob"),
        (At::Form, "Save"),
        (At::Form, "Cancel"),
        (At::Window, "Close"),
    ] {
        let (item, visible) = ui.item_rect(at, label);
        for (name, area) in [("display", [[0.0, 0.0], display]), ("window", visible)] {
            assert!(
                item[0][0] >= area[0][0]
                    && item[0][1] >= area[0][1]
                    && item[1][0] <= area[1][0]
                    && item[1][1] <= area[1][1],
                "{label} at {item:?} is not wholly shown in the {name}'s {area:?}"
            );
        }
    }
    let (bob, _) = ui.item_rect(At::List, "Edit##edit-bob");
    let opened = ui.click_at(rect_center(bob));
    assert!(opened.has("Editing bob"), "{}", opened.text);
}

#[test]
fn catalog_assignment_without_catalog_has_a_distinct_prefs_hint() {
    let mut session = crate::session::Session::new();
    session.script_sel = Some(ScriptChoice::loaded(CardSource::Catalog, "Sherlock"));
    #[cfg(feature = "js")]
    assert_eq!(
        super::script_prefs_disabled_hint(&session),
        Some("script catalog unavailable")
    );
    #[cfg(not(feature = "js"))]
    assert_eq!(
        super::script_prefs_disabled_hint(&session),
        Some("JavaScript runtime unavailable")
    );
}

#[test]
fn parameters_rail_does_not_call_an_unloaded_catalog_card_parameterless() {
    let mut session = crate::session::Session::new();
    session.script_sel = Some(ScriptChoice::loaded(CardSource::Catalog, "Sherlock"));
    #[cfg(feature = "js")]
    assert_eq!(
        super::parameters_rail_placeholder(&session),
        Some("(script catalog unavailable)"),
        "0.1.9 printed '(no parameters)' for a card whose catalog was never read"
    );
    #[cfg(not(feature = "js"))]
    assert_eq!(
        super::parameters_rail_placeholder(&session),
        Some("(JavaScript runtime unavailable)")
    );
    session.script_sel = None;
    assert_eq!(
        super::parameters_rail_placeholder(&session),
        Some("(no script selected)")
    );
}

#[test]
fn logout_retry_button_is_enabled_only_for_a_focus_with_a_login_or_session_to_end() {
    use frontend_core::LogoutEligibility as E;
    for eligible in [
        E::LoggedIn,
        E::LoggingIn,
        E::RetryingLogin,
        E::Queued,
        E::GuardParked,
    ] {
        assert!(logout_enabled(true, Some(eligible)), "{eligible:?}");
        assert!(!logout_enabled(false, Some(eligible)), "vault locked");
    }
    assert!(!logout_enabled(true, Some(E::NotLoggedIn)));
    assert!(!logout_enabled(true, None), "no focused profile");
}

/// One frame of the side panel's Log in / Log out row in its own window,
/// the pointer at `point` with the left button `pressed`. Returns the Log
/// out button's rectangle (the last item the row draws).
fn logout_row_frame(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
    point: [f32; 2],
    pressed: bool,
) -> [[f32; 2]; 2] {
    let io = ctx.io_mut();
    io.add_mouse_pos_event(point);
    io.add_mouse_button_event(dear_imgui_rs::MouseButton::Left, pressed);
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([1280.0, 720.0], 1.0 / 60.0)
            .renderer_has_textures(),
    );
    let mut rect = [[0.0; 2]; 2];
    {
        let ui = ctx.frame();
        ui.window("Log out row")
            .position([0.0, 0.0], dear_imgui_rs::Condition::Always)
            .size([420.0, 140.0], dear_imgui_rs::Condition::Always)
            .build(|| {
                login_logout_row(ui, session);
                rect = [ui.item_rect_min(), ui.item_rect_max()];
            });
    }
    ctx.render();
    rect
}

/// Click the drawn Log out button of `session`'s focused bot with real
/// frames: lay the row out, hover, press, release.
fn click_drawn_logout(ctx: &mut dear_imgui_rs::Context, session: &mut crate::session::Session) {
    let mut rect = [[0.0; 2]; 2];
    for _ in 0..3 {
        rect = logout_row_frame(ctx, session, [900.0, 600.0], false);
    }
    let centre = [
        (rect[0][0] + rect[1][0]) * 0.5,
        (rect[0][1] + rect[1][1]) * 0.5,
    ];
    assert!(rect[1][0] > rect[0][0], "the Log out button is drawn");
    for pressed in [false, true, false, false] {
        logout_row_frame(ctx, session, centre, pressed);
    }
}

/// LOGOUT-RETRY-1025 r2 (Grok): the drawn side-panel button, not its helper.
/// A bot whose login is refused and retried gets a Log out button that
/// works: the click parks it, so the slot makes no further attempt. A bot
/// that never logged in gets one that does nothing. Wiring the button back to
/// the connected / queued / guard-parked rule fails the first half.
#[test]
fn logout_retry_the_drawn_side_panel_button_reaches_a_retrying_login() {
    use frontend_core::LogoutEligibility as E;
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let dir = TestDir::new("logout-retry-button");
    let mut session = crate::session::Session::new();
    let mut vault =
        frontend_core::test_support::VaultFixture::create(&dir.join("vault"), "test-passphrase-01");
    for (i, name) in ["alice", "bob"].iter().enumerate() {
        vault.put(frontend_core::test_support::FixtureProfile::new(name, "pw").uid(1 + i as i32));
    }
    session.core.set_spawn_workers(false);
    frontend_core::test_support::session::install_vault(&mut session.core, vault);
    session.persist_ui = false;
    let mut play = frontend_core::test_support::empty_play(&host_play::PlayOptions {
        host: "127.0.0.1".into(),
        transport: client::Transport::Tcp,
        port: 1,
        cache_dir: "/tmp".into(),
        lowmem: true,
        mainland: false,
    });
    for (i, name) in ["alice", "bob"].iter().enumerate() {
        play.attach_arm(name, host_play::SlotArm::new(1 + i as i32, false));
        session.core.fleet_mut().add(name);
        session.core.insert_slot_io(
            name,
            crate::session::SlotIo {
                input: frontend_core::surface::SlotInput::new(),
                pixels: frontend_core::surface::FrameBuf::new(),
            },
        );
    }
    session.core.set_play(Some(play));
    let arm = |session: &crate::session::Session, name: &str| {
        session.core.play_for_test().unwrap().arm(name).unwrap()
    };
    // bob's login is refused and the slot still wants it: the host retries.
    arm(&session, "bob").arm_explicit_login();
    session
        .core
        .play_for_test()
        .unwrap()
        .statuses
        .lock()
        .unwrap()
        .push(host_play::SlotStatus {
            username: "bob".into(),
            startup_phase: host_play::StartupPhase::Error,
            startup_phase_started: Instant::now(),
            error: Some("Error connecting to server.".into()),
            ..host_play::SlotStatus::default()
        });
    session.core.poll_host();

    session.set_focus_for_test("alice");
    session.core.poll_host();
    assert_eq!(session.focused_logout_eligibility(), Some(E::NotLoggedIn));
    click_drawn_logout(&mut ctx, &mut session);
    assert!(
        !arm(&session, "alice").login_latched(),
        "a bot that never logged in has a Log out button that does nothing"
    );

    session.set_focus_for_test("bob");
    session.core.poll_host();
    assert_eq!(session.focused_logout_eligibility(), Some(E::RetryingLogin));
    assert!(arm(&session, "bob").wants_login(), "the slot would retry");
    click_drawn_logout(&mut ctx, &mut session);
    assert!(
        arm(&session, "bob").login_latched() && !arm(&session, "bob").wants_login(),
        "the drawn Log out button parks a retrying bot"
    );
}

fn profile_fixture(revision: u16) -> (TestDir, PathBuf) {
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../host-play/tests/fixtures/profile");
    let root = TestDir::new(&format!("profile-{revision}"));
    let cache = root.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    for jag in [
        "title",
        "config",
        "interface",
        "media",
        "versionlist",
        "textures",
        "wordenc",
        "sounds",
    ] {
        std::fs::copy(fixture.join(jag), cache.join(jag)).unwrap();
    }
    (root, cache)
}

const JAG_SLOTS: [&str; 8] = [
    "title",
    "config",
    "interface",
    "media",
    "versionlist",
    "textures",
    "wordenc",
    "sounds",
];

fn identity_packs() -> Vec<(String, Vec<u8>)> {
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../host-play/tests/fixtures/profile");
    let mut tables: Vec<(String, Vec<u8>)> = Vec::new();
    for prefix in ["model", "anim", "midi", "map"] {
        tables.push((format!("{prefix}_version"), vec![0, 1]));
        tables.push((format!("{prefix}_crc"), 1u32.to_be_bytes().to_vec()));
        tables.push((format!("{prefix}_index"), vec![0]));
    }
    let refs: Vec<(&str, &[u8])> = tables
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
        .collect();
    let versionlist = client::io::synthetic_jag(&refs);
    JAG_SLOTS
        .iter()
        .map(|name| {
            let bytes = if *name == "versionlist" {
                versionlist.clone()
            } else if *name == "config" || *name == "interface" {
                std::fs::read(fixture.join(name)).unwrap()
            } else {
                client::io::synthetic_jag(&[("data", b"content".as_slice())])
            };
            ((*name).to_string(), bytes)
        })
        .collect()
}
fn crc_body(packs: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut checksums = [0i32; 9];
    for (name, bytes) in packs {
        let slot = JAG_SLOTS
            .iter()
            .position(|candidate| candidate == name)
            .unwrap()
            + 1;
        checksums[slot] = Packet::getcrc(bytes, 0, bytes.len());
    }
    let mut body = Packet::alloc(0);
    for &checksum in &checksums {
        body.p4(checksum);
    }
    let mut hash = 1234i32;
    for &checksum in &checksums {
        hash = hash.wrapping_shl(1).wrapping_add(checksum);
    }
    body.p4(hash);
    body.data()[..body.pos].to_vec()
}

fn plant_snapshot(unpack: &std::path::Path, revision: u16, packs: &[(String, Vec<u8>)]) {
    use sha2::Digest;

    struct FixtureEntries(Vec<(i32, i32)>);
    impl client::unpack::EntrySource for FixtureEntries {
        fn request_entry(&mut self, archive: i32, file: i32) -> Result<(), String> {
            self.0.push((archive, file));
            Ok(())
        }

        fn take_entries(
            &mut self,
            _until: std::time::Instant,
            out: &mut Vec<client::unpack::FetchedEntry>,
        ) -> Result<(), String> {
            out.extend(
                self.0
                    .drain(..)
                    .map(|(archive, file)| client::unpack::FetchedEntry {
                        archive,
                        file,
                        payload: b"body".to_vec(),
                    }),
            );
            Ok(())
        }
    }
    let versionlist = &packs
        .iter()
        .find(|(name, _)| name == "versionlist")
        .unwrap()
        .1;
    let transfer = format!("{:x}", sha2::Sha256::digest(versionlist));
    let negotiated = format!("{:x}", sha2::Sha256::digest(&crc_body(packs)[..36]));
    let input = unpack.join("fixture-input");
    std::fs::create_dir_all(&input).unwrap();
    for (name, bytes) in packs {
        std::fs::write(input.join(name), bytes).unwrap();
    }
    let out = unpack
        .join(format!("revision-{revision}"))
        .join(negotiated)
        .join(transfer);
    // Use the same verified retained publisher fixture as host runtime_bind.
    // Legacy size-only markers are not ordinary-launch asset candidates.
    client::unpack::fetch_snapshot(
        &input.to_string_lossy(),
        &out.to_string_lossy(),
        &mut FixtureEntries(Vec::new()),
    )
    .unwrap();
}

/// Mock update server: `/crc` matching the fixture packs, plus pack GETs if
/// a runtime refresh asks. Detached so unit tests never need a live engine.
fn serve_fixture_crc(packs: Vec<(String, Vec<u8>)>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let body = crc_body(&packs);
        while Instant::now() < deadline {
            let (mut sock, _) = match listener.accept() {
                Ok(conn) => {
                    // Accepted sockets inherit O_NONBLOCK from the listener on macOS/BSD.
                    let _ = conn.0.set_nonblocking(false);
                    conn
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(_) => break,
            };
            let _ = sock.set_read_timeout(Some(Duration::from_secs(5)));
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match sock.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            let path = String::from_utf8_lossy(&request)
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_string();
            let payload = if path == "/crc" {
                body.clone()
            } else {
                packs
                    .iter()
                    .find(|(name, _)| path.starts_with(&format!("/{name}")))
                    .map(|(_, bytes)| bytes.clone())
                    .unwrap_or_default()
            };
            let response = [
                b"HTTP/1.0 200 OK\r\nContent-Length: ".as_slice(),
                payload.len().to_string().as_bytes(),
                b"\r\n\r\n",
                &payload,
            ]
            .concat();
            let _ = sock.write_all(&response);
        }
    });
    port
}

fn ephemeral_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn runtime_profile_fixture(revision: u16) -> (TestDir, PathBuf, PathBuf, u16) {
    let (root, cache) = profile_fixture(revision);
    let packs = identity_packs();
    for (name, bytes) in &packs {
        std::fs::write(cache.join(name), bytes).unwrap();
    }
    let unpack = root.join("unpack");
    plant_snapshot(&unpack, revision, &packs);
    let port = serve_fixture_crc(packs);
    (root, cache, unpack, port)
}

#[test]
fn frontend_parser_prepares_real_clients_for_both_fixture_revisions() {
    if !api::test_support::game_data_available() {
        return;
    }
    for revision in [274_u16, 289] {
        let (root, cache) = profile_fixture(revision);
        // OnDemand hubs are keyed by (game_host, game_port); parallel panel
        // tests must not share the default local ports with different caches.
        let game_port = ephemeral_port();
        let asset_port = ephemeral_port();
        let args = parse_args(
            [
                "--live".to_string(),
                "script_rock_crab".to_string(),
                "--profile".to_string(),
                format!("local-{revision}"),
                "--cache".to_string(),
                cache.display().to_string(),
                "--port".to_string(),
                game_port.to_string(),
                "--http-port".to_string(),
                asset_port.to_string(),
            ],
            None,
        )
        .expect("frontend and shared flags parse in either order");
        let env = ProfileEnvironment {
            home: Some(root.to_path_buf()),
            working_dir: Some(root.to_path_buf()),
            engine_dir: Some(root.join("engine")),
            rsa_modulus: Some(client::JAVA_LOGIN_RSAN.into()),
            rsa_exponent: Some(client::JAVA_LOGIN_RSAE.into()),
            ..ProfileEnvironment::default()
        };
        let selection = args
            .profile
            .as_host()
            .resolve_preset_with_env(None, &env)
            .unwrap();
        assert_eq!(selection.game_host(), "127.0.0.1");
        let profile = selection.bind().unwrap();
        let template = SharedClientTemplate::load(profile).unwrap();
        let client = template.prepare_client(274_000_001, true).unwrap();
        drop(client);
    }
}

#[test]
fn boot_is_deferred_and_maps_live_modes_and_vault_pass() {
    // Every slot-spawning path is deferred (returns a Boot to run on
    // the first frame after GPU init), never executed eagerly: mapping
    // a mode to a Boot must not unlock or call live_prepare — those
    // run only in `boot_execute`, after the first frame presents and
    // `on_gpu_init` injected the panel's device.
    assert!(matches!(
        boot_for(&RunMode::Live("null_raster".into()), None),
        Some(Boot::Live(LiveBoot::NullRaster))
    ));
    assert!(matches!(
        boot_for(&RunMode::Live("stress50".into()), None),
        Some(Boot::Live(LiveBoot::Stress50))
    ));
    assert!(matches!(
        boot_for(&RunMode::Live("stress50_full".into()), None),
        Some(Boot::Live(LiveBoot::Stress50Full))
    ));
    match boot_for(
        &RunMode::Live("script_rock_crab".into()),
        Some("pass".into()),
    ) {
        Some(Boot::Live(LiveBoot::Script { name })) => assert_eq!(name, "script_rock_crab"),
        other => panic!("script_<table-id> must map to a deferred Script boot, got {other:?}"),
    }
    match boot_for(&RunMode::Interactive, Some("hunter2".into())) {
        Some(Boot::Unlock { pass }) => assert_eq!(pass.as_str(), "hunter2"),
        other => panic!("a piped passphrase must map to a deferred Unlock boot, got {other:?}"),
    }
    #[cfg(feature = "scenario-luau")]
    {
        let file = parse_args(["--live", "nav_full"], None).unwrap().mode;
        assert!(matches!(
            boot_for(&file, None),
            Some(Boot::File {
                purpose: super::FilePurpose::Standard,
                ..
            })
        ));
        let smoke = parse_args(["--smoke"], None).unwrap().mode;
        let boot = boot_for(&smoke, None).expect("--smoke has a deferred File boot");
        assert!(matches!(
            boot,
            Boot::File {
                purpose: super::FilePurpose::Smoke,
                ..
            }
        ));
        assert!(boot_failure_is_fatal(&boot));
    }
    assert!(
        boot_for(&RunMode::Interactive, None).is_none(),
        "no boot with no live arg and no pass"
    );
    assert!(!boot_failure_is_fatal(&Boot::Unlock {
        pass: "secret".into()
    }));
}

#[test]
fn deferred_startup_redraw_is_limited_to_instrumented_builds() {
    let startup = StartupPreparation::new(Some(Boot::Unlock {
        pass: "passphrase".into(),
    }));
    assert!(
        !startup.in_flight(),
        "the first frame intentionally starts no work"
    );
    assert_eq!(
        startup.needs_redraw(true),
        cfg!(any(
            feature = "render-diagnostics",
            feature = "render-test-hooks"
        )),
        "only diagnostic or test-hook builds request a second startup frame"
    );
    assert!(!StartupPreparation::new(None).needs_redraw(false));
}

#[cfg(feature = "render-test-hooks")]
#[test]
#[ignore = "requires a real GPU"]
fn injected_client_gpu_uses_the_process_render_budget() {
    const CHILD: &str = "PANEL_GPU_BUDGET_FIXTURE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "app::tests::injected_client_gpu_uses_the_process_render_budget",
                "--ignored",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .expect("run isolated shared-device budget proof");
        assert!(
            output.status.success(),
            "shared-device budget fixture failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .contains("injected client GPU charged to process budget"),
            "the exact filter must execute the real GPU proof",
        );
        return;
    }
    host::render_head::test_hooks::configure_process(
        host::render_head::test_hooks::ProcessFixture {
            grant_ttl: Duration::from_millis(100),
            quantum: Duration::from_secs(1),
        },
    )
    .expect("configure the process before GPU injection");
    let limit = 1024 * 1024 * 1024;
    host::render_head::test_hooks::configure_render_budgets(
        client::render::budget::RenderBudgetLimits::new(
            limit, limit, limit, limit, limit, limit, limit, limit, limit, limit, limit, limit,
            limit,
        ),
    )
    .expect("configure explicit finite byte ceilings before context creation");
    let (device, queue) =
        crate::test_support::headless_gpu().expect("this proof requires a real GPU");
    super::inject_client_gpu(&device, &queue);
    frontend_core::surface::with_process_render_budget(|| {
        assert!(client::render::budget::RenderBudget::current().is_some());
        client::render::backend::gpu::GpuBackend::try_new()
            .expect("the injected context must share its head's process budget");
    });
    println!("injected client GPU charged to process budget");
}

#[test]
fn the_passphrase_is_only_ever_read_from_stdin_never_an_argument() {
    assert!(
        !parse_args(["--live", "script_rock_crab"], None)
            .unwrap()
            .vault_pass_stdin
    );
    assert!(
        parse_args(["--vault-pass-stdin"], None)
            .unwrap()
            .vault_pass_stdin
    );
    for spelling in [
        &["--vault-pass", "hunter2-hunter2"][..],
        &["--vault-pass=hunter2-hunter2"][..],
        &[
            "--live",
            "script_rock_crab",
            "--vault-pass",
            "hunter2-hunter2",
        ][..],
    ] {
        let (code, message) = parse_args(spelling.iter().copied(), None).unwrap_err();
        assert_eq!(code, 2);
        assert!(message.contains("--vault-pass-stdin"), "{message}");
        assert!(
            !message.contains("hunter2"),
            "the value is never echoed: {message}"
        );
    }
}

fn startup_profile_inputs() -> (TestDir, host_play::ProfileOptions, ProfileEnvironment) {
    let (root, cache, unpack, port) = runtime_profile_fixture(274);
    let options = host_play::ProfileOptions {
        profile: Some("local-274".into()),
        cache_dir: Some(cache),
        unpack_dir: Some(unpack),
        port: Some(ephemeral_port()),
        http_port: Some(port),
        vault_path: Some(root.join("startup.vault")),
        ..host_play::ProfileOptions::default()
    };
    let env = ProfileEnvironment {
        home: Some(root.to_path_buf()),
        working_dir: Some(root.to_path_buf()),
        engine_dir: Some(root.join("engine")),
        rsa_modulus: Some(client::JAVA_LOGIN_RSAN.into()),
        rsa_exponent: Some(client::JAVA_LOGIN_RSAE.into()),
        ..ProfileEnvironment::default()
    };
    (root, options, env)
}

fn settle_startup(state: &mut PanelState, startup: &mut StartupPreparation) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        drive_startup(state, startup);
        if !startup.in_flight() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "panel startup did not settle through WorkAdmission"
        );
        thread::yield_now();
    }
}

fn prepared_startup(boot: Boot) -> (PanelState, StartupPreparation, TestDir) {
    let (root, options, env) = startup_profile_inputs();
    let template = options
        .resolve_preset_with_env(None, &env)
        .unwrap()
        .prepare_template()
        .unwrap();
    let mut state = PanelState::default();
    state
        .session
        .configure_profile_with_env(
            frontend_core::launch::ProfileArgs::from_host(options),
            frontend_core::launch::ProfileEnv::from_host(env),
        )
        .unwrap();
    let generation = state.session.profile_generation();
    state.session.finish_profile_preparation(
        generation,
        Ok(frontend_core::launch::ProfileTemplate::from_host(template)),
    );
    assert!(state.session.profile_bound());
    let startup = StartupPreparation::new(Some(boot));
    (state, startup, root)
}

#[test]
fn normal_unlock_waits_for_work_admission_validation_then_uses_prepared_profile() {
    let _work_service_guard = crate::work_service_test_lock();
    let (mut state, mut startup, _root) = prepared_startup(Boot::Unlock {
        pass: "prepared-pass".into(),
    });
    drive_startup(&mut state, &mut startup);
    let validation = startup.validate.as_ref().expect("final validation job");
    assert!(
        frontend_core::test_support::wait_for_work_admission_publication(
            Duration::from_secs(120),
            || validation.job.is_finished(),
        ),
        "WorkAdmission validation hang guard expired or service became unavailable"
    );
    drive_startup(&mut state, &mut startup);
    assert!(state.session.profile_bound());
    assert!(state.session.core.vault_open());
    assert!(state.session.core.has_play());
    assert!(state.session.core.slots().is_empty());
    assert!(startup_progress(&startup, state.session.profile_generation()).is_none());
}

/// T5.3-S4 headed check D-1: starting the final validation after the vault
/// unlock clears the banner of an earlier message, but not a startup refusal
/// that still stands (it is projected once, so clearing it lost it).
#[test]
fn startup_validation_keeps_a_standing_startup_refusal_on_the_banner() {
    let _work_service_guard = crate::work_service_test_lock();
    let (mut state, mut startup, _root) = prepared_startup(Boot::Unlock {
        pass: "prepared-pass".into(),
    });
    let refusal = "script library at /x/js-scripts.json: is writable by other users";
    state.session.core.report_library_error(refusal.into());
    state
        .session
        .core
        .project_startup_error(&mut state.session.error);
    drive_startup(&mut state, &mut startup);
    assert!(startup.validate.is_some(), "the final validation started");
    assert_eq!(state.session.error.as_deref(), Some(refusal));
    settle_startup(&mut state, &mut startup);
    assert_eq!(
        state.session.error.as_deref(),
        Some(refusal),
        "still there once the profile is bound and the vault is open"
    );
}

#[test]
fn live_boot_stays_deferred_while_final_validation_is_in_flight() {
    let _work_service_guard = crate::work_service_test_lock();
    let (mut state, mut startup, _root) = prepared_startup(Boot::Live(LiveBoot::NullRaster));
    drive_startup(&mut state, &mut startup);
    assert!(state.session.profile_bound());
    let validation = startup.validate.take().expect("final validation job");
    assert!(state.session.profile_preparing());
    assert!(!state.session.core.vault_open());
    assert!(!state.session.core.has_play());
    assert!(state.session.core.slots().is_empty());
    assert!(
        frontend_core::test_support::wait_for_work_admission_publication(
            Duration::from_secs(120),
            || validation.job.is_finished(),
        ),
        "WorkAdmission validation hang guard expired or service became unavailable"
    );
    assert!(validation.job.join().is_ok());
    assert!(matches!(validation.boot, Boot::Live(LiveBoot::NullRaster)));
}

#[test]
fn profile_selection_retries_after_work_admission_is_full() {
    let _work_service_guard = crate::work_service_test_lock();
    let (_root, options, env) = startup_profile_inputs();
    let mut state = PanelState::default();
    state
        .session
        .configure_profile_with_env(
            frontend_core::launch::ProfileArgs::from_host(options),
            frontend_core::launch::ProfileEnv::from_host(env),
        )
        .unwrap();
    let generation = state.session.profile_generation();
    let mut startup = StartupPreparation::new(None);
    let full = frontend_core::test_support::scripts::saturate_work_admission();

    drive_startup(&mut state, &mut startup);
    assert!(
        startup.prepare.is_none(),
        "Full must not start another worker"
    );
    assert!(
        startup.prepare_pending.is_some(),
        "the captured demand is retained"
    );
    assert!(state.session.profile_preparing());
    assert!(state.session.error.is_none());
    assert!(
        startup.needs_redraw(false),
        "pending admission must keep startup live"
    );
    assert!(startup_progress(&startup, generation).is_some());

    drop(full);
    settle_startup(&mut state, &mut startup);
    assert!(state.session.profile_bound());
    assert!(state.session.error.is_none());
    assert!(startup_progress(&startup, generation).is_none());
}

#[test]
fn profile_validation_retries_after_work_admission_is_full() {
    let _work_service_guard = crate::work_service_test_lock();
    let (mut state, mut startup, _root) = prepared_startup(Boot::Unlock {
        pass: "prepared-pass".into(),
    });
    let generation = state.session.profile_generation();
    let full = frontend_core::test_support::scripts::saturate_work_admission();

    drive_startup(&mut state, &mut startup);
    assert!(
        startup.validate.is_none(),
        "Full must not start another worker"
    );
    assert!(
        startup.validate_pending.is_some(),
        "the validation boot and template stay captured"
    );
    assert!(state.session.profile_preparing());
    assert!(startup_progress(&startup, generation).is_some());

    drop(full);
    settle_startup(&mut state, &mut startup);
    assert!(state.session.core.vault_open());
    assert!(state.session.core.has_play());
    assert!(state.session.core.slots().is_empty());
    assert!(startup_progress(&startup, generation).is_none());
}

#[test]
fn startup_progress_is_latest_only_and_generation_scoped() {
    use frontend_core::launch::{ProgressStage, ProgressView};

    let (_root, options, env) = startup_profile_inputs();
    let mut state = PanelState::default();
    state
        .session
        .configure_profile_with_env(
            frontend_core::launch::ProfileArgs::from_host(options),
            frontend_core::launch::ProfileEnv::from_host(env),
        )
        .unwrap();
    let generation = state.session.profile_generation();
    let preparation = state.session.profile_preparation().unwrap();
    let mut startup = StartupPreparation::new(None);
    startup.prepare_pending = Some(preparation);

    let current = startup_progress(&startup, generation).expect("matching generation progress");
    assert_eq!(current.phase, ProgressPhase::Preparing);
    // The banner renders the latest reported view: 3 of 8 steps.
    let rendered = loading_text(
        current.phase,
        &ProgressView::steps(ProgressStage::CheckingGameFiles, 3, 8),
    );
    assert_eq!(rendered.description, "Checking game files");
    assert_eq!(rendered.percent, 37);
    assert_eq!(rendered.caption, "3 of 8 steps complete");
    assert!(
        startup_progress(&startup, generation.wrapping_add(1)).is_none(),
        "stale work is hidden"
    );
    startup.prepare_pending = None;
    assert!(
        startup_progress(&startup, generation).is_none(),
        "completion clears it"
    );
}

#[test]
fn preparation_failure_clears_progress_with_partial_session_state_absent() {
    use frontend_core::launch::{PreparationJob, ProgressStage, ProgressView};
    let _work_service_guard = crate::work_service_test_lock();

    let (root, cache) = profile_fixture(274);
    let mut state = PanelState::default();
    state
        .session
        .configure_profile_with_env(
            frontend_core::launch::ProfileArgs::from_host(host_play::ProfileOptions {
                profile: Some("local-274".into()),
                cache_dir: Some(cache),
                ..host_play::ProfileOptions::default()
            }),
            frontend_core::launch::ProfileEnv::from_host(ProfileEnvironment {
                home: Some(root.to_path_buf()),
                working_dir: Some(root.to_path_buf()),
                ..ProfileEnvironment::default()
            }),
        )
        .unwrap();
    let generation = state.session.profile_generation();
    let job = PreparationJob::settled_for_test(
        generation,
        Err(
            frontend_core::launch::ProfileError::prepare_failed_for_test(
                "fixture preparation failed".into(),
            ),
        ),
        ProgressView::steps(ProgressStage::CheckingGameFiles, 3, 8),
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    while !job.is_finished() {
        assert!(
            Instant::now() < deadline,
            "WorkAdmission preparation did not settle"
        );
        std::thread::yield_now();
    }
    let mut startup = StartupPreparation::new(Some(Boot::Unlock {
        pass: "not-used".into(),
    }));
    startup.prepare = Some(job);

    drive_startup(&mut state, &mut startup);

    assert!(startup_progress(&startup, generation).is_none());
    assert!(!state.session.profile_preparing());
    assert!(!state.session.profile_bound());
    assert!(!state.session.core.vault_open());
    assert!(!state.session.core.has_play());
    assert!(state.session.core.slots().is_empty());
    assert_eq!(
        state.session.error.as_deref(),
        Some("fixture preparation failed")
    );
}

#[test]
fn loading_text_fits_the_rail_and_never_rounds_partial_work_to_complete() {
    use frontend_core::launch::{ProgressStage, ProgressView};

    let partial = loading_text(
        ProgressPhase::FinalChecks,
        &ProgressView::bytes(ProgressStage::CheckingNavigationFiles, 999, 1000),
    );

    assert!(partial.description.starts_with("Final checks"));
    assert_eq!(partial.filled.len() + partial.empty.len(), 20);
    assert_eq!(partial.percent, 99);
    assert!(partial.caption.contains("bytes checked"));
}

#[test]
fn loading_text_names_bundled_decode_and_custom_verify_passes() {
    use frontend_core::launch::{ProgressStage, ProgressView};

    let bundled = loading_text(
        ProgressPhase::Preparing,
        &ProgressView::steps(ProgressStage::PreparingNavigation, 1, 1),
    );
    assert_eq!(bundled.description, "Loading navigation");
    assert_eq!(bundled.percent, 100);

    let custom = loading_text(
        ProgressPhase::Preparing,
        &ProgressView::bytes(ProgressStage::CheckingNavigationFiles, 10, 100),
    );
    assert_eq!(custom.description, "Verifying custom navigation");
    assert_eq!(custom.percent, 10);
    assert!(custom.caption.contains("bytes checked"));
}

#[test]
fn log_follow_bottom_sticks_at_end_and_releases_when_scrolled_up() {
    assert!(log_follow_bottom(0.0, 0.0), "empty / first frame follows");
    assert!(log_follow_bottom(99.0, 100.0), "within 1 px of the bottom");
    assert!(log_follow_bottom(100.0, 100.0));
    assert!(!log_follow_bottom(50.0, 100.0), "scrolled up stays put");
}

#[test]
fn legacy_log_detached_is_ignored_without_losing_other_preferences() {
    let (_dir, preferences) = crate::test_support::scratch_with_legacy(
        "legacy-log-ui-state",
        r#"{"last_focus":"alice","collapsed":{"alice":{"status":false}},"capture":false,"log_detached":true}"#,
    );
    // The old file is imported whole at the first open.
    preferences.reload().unwrap();

    let loaded = crate::ui_state::load_from(&preferences).unwrap();
    assert_eq!(loaded.last_focus.as_deref(), Some("alice"));
    assert!(!loaded.collapsed["alice"]["status"]);
    assert!(!loaded.capture);

    crate::ui_state::save(&preferences, &loaded);
    let session = crate::session::Session::new();
    assert!(!session.log_window_open);
    assert_eq!(session.ui.last_focus.as_deref(), Some("alice"));
    assert!(!session.ui.collapsed["alice"]["status"]);
    assert!(!session.ui.capture);
}

#[test]
fn edit_parameters_enabled_for_operator_bag() {
    assert!(edit_parameters_enabled(), "parameter editors ship in 0.1.6");
}

#[test]
fn loadout_combo_lists_store_names() {
    use api::loadout::Loadout;

    let loadouts = frontend_core::scripts::Loadouts::detached(vec![
        Loadout::new("guard"),
        Loadout::new("stall"),
    ]);
    let mut schema = frontend_core::test_support::scripts::TestSchema::setting(
        "loadout",
        "string",
        None,
        None,
        &[],
    );
    schema.set_options_from("loadouts");
    let options = frontend_core::scripts::resolve_parameter_options(
        schema.schema_ref().get("loadout").unwrap(),
        &serde_json::Map::new(),
        &loadouts,
        None,
    )
    .unwrap();
    assert_eq!(
        options.values(),
        vec!["guard".to_string(), "stall".to_string()]
    );
}

#[test]
fn debug_captions_fit_the_strip() {
    assert_eq!(debug_caption("DebugPanel"), "Panel");
    assert_eq!(debug_caption("Lumbridge"), "Lumb");
    assert_eq!(debug_caption("maxme"), "maxme");
    assert_eq!(debug_caption("Teles"), "Teles");
    assert_eq!(debug_caption("TutSkip"), "TutSkip");
}

#[test]
fn hop_label_px_writes_clamp_to_8_28() {
    // The settings UI is the only writer of `hop_label_px`; it must
    // hold the NavSettings 8..=28 field invariant.
    assert_eq!(clamp_hop_label_px(0), 8);
    assert_eq!(clamp_hop_label_px(8), 8);
    assert_eq!(clamp_hop_label_px(11), 11);
    assert_eq!(clamp_hop_label_px(28), 28);
    assert_eq!(clamp_hop_label_px(100), 28);
}

#[test]
fn apply_only_render_selected_warns_before_unchecking() {
    // Checking "only render focused" on is immediate, no dialog.
    assert_eq!(
        apply_only_render_selected(false, true, false),
        (true, false)
    );
    // Unchecking does not apply: keeps the safe default, opens the
    // warning instead.
    assert_eq!(apply_only_render_selected(true, false, false), (true, true));
    // No-op rows: the box already matches the flag.
    assert_eq!(apply_only_render_selected(true, true, false), (true, false));
    assert_eq!(
        apply_only_render_selected(false, false, false),
        (false, false)
    );
    // After "Don't show again" unchecking applies at once.
    assert_eq!(
        apply_only_render_selected(true, false, true),
        (false, false)
    );
    assert_eq!(apply_only_render_selected(false, true, true), (true, false));
}

#[test]
fn runner_config_docks_without_viewports() {
    let c = runner_config();
    assert!(c.docking.enable);
    assert!(
        !c.docking.auto_dockspace,
        "we own the game-left / panel-right split"
    );
    assert!(
        c.docking
            .dockspace_flags
            .contains(dear_imgui_rs::DockNodeFlags::AUTO_HIDE_TAB_BAR),
        "single-bot hides the game/panel tab strip"
    );
    assert!(
        c.docking
            .dockspace_flags
            .contains(dear_imgui_rs::DockNodeFlags::NO_RESIZE),
        "dock splitters stay off — only grid uses OS-window resize"
    );
    assert!(c.ini_filename.is_none(), "no imgui.ini to restore");
    let flags = c.io_config_flags.expect("flags");
    assert!(flags.contains(ConfigFlags::DOCKING_ENABLE));
    assert!(!flags.contains(ConfigFlags::VIEWPORTS_ENABLE));
    assert!(matches!(c.redraw, RedrawMode::WaitUntil { fps } if (fps - 50.0).abs() < 0.01));
    assert_eq!(c.window_size, (BASE_WINDOW_W as f64, BASE_WINDOW_H as f64));
}

#[test]
fn headed_recording_fixture_starts_at_rail_open_geometry() {
    let config = render_fixture_config(RedrawMode::WaitUntil { fps: 5.0 });
    assert_eq!(
        config.window_size,
        (f64::from(BASE_WINDOW_W + RAIL_W), f64::from(BASE_WINDOW_H))
    );
    assert!(matches!(config.redraw, RedrawMode::WaitUntil { fps } if fps == 5.0));
    assert!(!config.restore_previous_geometry);
    assert_eq!(
        runner_config().window_size,
        (f64::from(BASE_WINDOW_W), f64::from(BASE_WINDOW_H)),
        "ordinary panel startup must not inherit fixture geometry"
    );
}

/// The panel's OS window for the M-003 rail-fit tests: a
/// [`FakeFrame`](crate::test_support::FakeFrame) on a fixed work area,
/// fitted through the production glue.
struct FittedFrame {
    frame: crate::test_support::FakeFrame,
    work: crate::window::WorkArea,
    fits: std::sync::atomic::AtomicU32,
}

impl FittedFrame {
    fn fits(&self) -> u32 {
        self.fits.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl super::OsWindow for FittedFrame {
    fn set_title(&self, _title: &str) {}
    fn request_redraw(&self) {}
    fn fit_to_work_area(&self, need_logical: (f64, f64)) {
        self.fits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        crate::window::fit_window_in(&self.frame, Some(self.work), need_logical);
    }
}

fn fitted_frame(work: (f64, f64), inner: (u32, u32), pos: (i32, i32)) -> Arc<FittedFrame> {
    Arc::new(FittedFrame {
        frame: crate::test_support::FakeFrame::new(1.0, (16, 39), inner, pos),
        work: crate::window::WorkArea {
            origin: (0.0, 0.0),
            size: work,
        },
        fits: std::sync::atomic::AtomicU32::new(0),
    })
}

/// One headless panel frame through `dock_host`, with ImGui's display size
/// taken from the window as winit's `Resized` would set it.
fn dock_host_frame(ctx: &mut dear_imgui_rs::Context, state: &mut PanelState, os: &FittedFrame) {
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new(os.frame.display_size(), 1.0 / 60.0)
            .renderer_has_textures(),
    );
    super::dock_host(ctx.frame(), state, "274bot");
    ctx.render();
}

fn dock_host_context() -> dear_imgui_rs::Context {
    let mut ctx = crate::test_support::imgui_context();
    ctx.io_mut()
        .set_backend_flags(BackendFlags::RENDERER_HAS_TEXTURES);
    assert!(crate::window::add_panel_font(&mut ctx));
    let _ = ctx.font_atlas_mut().build();
    apply_ui_scale(ctx.style_mut(), 1.0);
    ctx.io_mut().set_config_flags(ConfigFlags::DOCKING_ENABLE);
    ctx
}

/// M-003 on the Windows 1366x768 guest (48 px taskbar, 16x39 chrome):
/// opening MultiBox on a centered 1120 window fits the frame into the work
/// area once. The width stays short of the 1384 need, and later frames must
/// not fit again, or the operator could not drag the window (N1).
#[test]
fn rail_grow_fits_a_small_screen_once_and_the_window_stays_where_dragged() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    let os = fitted_frame((1366.0, 720.0), (1120, 580), (115, 50));
    let mut state = PanelState {
        os_window: Some(os.clone()),
        ..PanelState::default()
    };
    state.session.multibox = true;

    dock_host_frame(&mut ctx, &mut state, &os);
    assert_eq!(os.fits(), 1, "opening the rail fits the window");
    assert_eq!(
        os.frame.outer_rect(),
        (0, 50, 1366, 669),
        "clamped to the work width and moved off the right edge"
    );

    for _ in 0..3 {
        dock_host_frame(&mut ctx, &mut state, &os);
    }
    os.frame.drag_to((300, 40));
    for _ in 0..3 {
        dock_host_frame(&mut ctx, &mut state, &os);
    }
    assert_eq!(os.fits(), 1, "a clamped need is not re-fitted per frame");
    assert_eq!(os.frame.outer_rect().0, 300, "the dragged window stays put");

    state.session.multibox = false;
    dock_host_frame(&mut ctx, &mut state, &os);
    assert_eq!(os.fits(), 2, "closing the rail is a new need");
    assert_eq!(os.frame.inner(), (1120, 580));
}

/// Where the rail need fits the screen, a window the operator shrinks below
/// it while MultiBox is open grows back, as before M-003.
#[test]
fn rail_need_that_fits_regrows_a_window_shrunk_below_it() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    let os = fitted_frame((1920.0, 1040.0), (1120, 580), (400, 200));
    let mut state = PanelState {
        os_window: Some(os.clone()),
        ..PanelState::default()
    };
    state.session.multibox = true;
    dock_host_frame(&mut ctx, &mut state, &os);
    dock_host_frame(&mut ctx, &mut state, &os);
    assert_eq!(os.frame.inner(), (1384, 580));

    os.frame.user_resize((1200, 580));
    dock_host_frame(&mut ctx, &mut state, &os);
    assert_eq!(os.frame.inner(), (1384, 580));
    assert_eq!(os.fits(), 2);
}

#[test]
fn single_bot_window_class_hides_tab_bar() {
    let c = super::game_window_class();
    assert!(c
        .dock_node_flags_override_set
        .contains(dear_imgui_rs::DockNodeFlags::AUTO_HIDE_TAB_BAR));
    assert!(c
        .dock_node_flags_override_set
        .contains(dear_imgui_rs::DockNodeFlags::NO_RESIZE));
    assert!(c
        .dock_node_flags_override_set
        .contains(dear_imgui_rs::DockNodeFlags::NO_UNDOCKING));
    assert!(!c.docking_always_tab_bar);
}

#[test]
fn rail_window_class_shows_tab_x() {
    let c = super::rail_window_class();
    assert!(
        !c.dock_node_flags_override_set
            .contains(dear_imgui_rs::DockNodeFlags::AUTO_HIDE_TAB_BAR),
        "hidden tab strip has no X"
    );
    assert!(c.docking_always_tab_bar, "tab X needs a visible tab bar");
    assert!(c
        .dock_node_flags_override_set
        .contains(dear_imgui_rs::DockNodeFlags::NO_UNDOCKING));
    assert!(c
        .dock_node_flags_override_set
        .contains(dear_imgui_rs::DockNodeFlags::NO_RESIZE));
}

#[test]
fn chooser_docks_to_panel_never_rail_or_game() {
    let panel = Id::from(20u32);
    assert_eq!(super::chooser_dock_id(Some(panel)), Some(panel));
    assert_eq!(super::chooser_dock_id(None), None);
}

fn log_tab_frame(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
) -> ([f32; 2], Option<[f32; 2]>) {
    const DISPLAY_SIZE: [f32; 2] = [1440.0, 900.0];
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new(DISPLAY_SIZE, 1.0 / 60.0).renderer_has_textures(),
    );
    let mut close_button = None;
    let log_button = {
        let ui = ctx.frame();
        let (min, max) = ui
            .window("Log tab harness")
            .position([20.0, 600.0], dear_imgui_rs::Condition::Always)
            .build(|| {
                super::title_row(ui, session);
                (ui.item_rect_min(), ui.item_rect_max())
            })
            .expect("Log button harness was drawn");
        if session.log_window_open {
            super::log_window_with_body(ui, session, None, |ui, session| {
                let pos = ui.window_pos();
                let size = ui.window_size();
                let frame_padding = ui.clone_style().frame_padding();
                let font_size = ui.current_font_size();
                close_button = Some([
                    pos[0] + size[0] - frame_padding[0] - font_size * 0.5,
                    pos[1] + frame_padding[1] + font_size * 0.5,
                ]);
                crate::log_pane::log_body(ui, session, true);
            });
        }
        [(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5]
    };
    ctx.render();
    (log_button, close_button)
}

#[test]
fn log_button_opens_and_window_x_closes_without_hiding_inline_log() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut session = crate::session::Session::new();
    let mut ctx = dock_host_context();
    ctx.io_mut()
        .set_config_flags(dear_imgui_rs::ConfigFlags::empty());
    ctx.set_ini_filename::<std::path::PathBuf>(None)
        .expect("disable ImGui settings persistence");
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());

    let (log_button, _) = log_tab_frame(&mut ctx, &mut session);
    ctx.io_mut().add_mouse_pos_event(log_button);
    log_tab_frame(&mut ctx, &mut session);
    ctx.io_mut()
        .add_mouse_button_event(dear_imgui_rs::MouseButton::Left, true);
    log_tab_frame(&mut ctx, &mut session);
    ctx.io_mut()
        .add_mouse_button_event(dear_imgui_rs::MouseButton::Left, false);
    let (_, close_button) = log_tab_frame(&mut ctx, &mut session);
    assert!(session.log_window_open, "the panel button opens Log");

    let close_button = close_button.expect("the opened Log window has a close button");
    ctx.io_mut().add_mouse_pos_event(close_button);
    log_tab_frame(&mut ctx, &mut session);
    ctx.io_mut()
        .add_mouse_button_event(dear_imgui_rs::MouseButton::Left, true);
    log_tab_frame(&mut ctx, &mut session);
    ctx.io_mut()
        .add_mouse_button_event(dear_imgui_rs::MouseButton::Left, false);
    log_tab_frame(&mut ctx, &mut session);
    assert!(
        !session.log_window_open,
        "the window's X closes the Log view"
    );

    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([1440.0, 900.0], 1.0 / 60.0)
            .renderer_has_textures(),
    );
    {
        let ui = ctx.frame();
        ui.log_to_clipboard(0u32);
        ui.window("Inline log harness")
            .build(|| super::log_section(ui, &mut session, true));
        ui.log_finish();
    }
    ctx.render();
    assert!(
        drawn.0.take().contains("[ Copy ]"),
        "closing Log leaves the inline log section drawn"
    );
}

#[test]
fn log_tab_is_registered_with_panel_dock_and_can_undock() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    let os = fitted_frame((1920.0, 1080.0), (1120, 580), (400, 200));
    let mut state = PanelState {
        os_window: Some(os.clone()),
        ..PanelState::default()
    };
    dock_host_frame(&mut ctx, &mut state, &os);
    dock_host_frame(&mut ctx, &mut state, &os);
    let panel = state.panel_dock_node.expect("panel dock node was built");
    state.session.log_window_open = true;

    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new(os.frame.display_size(), 1.0 / 60.0)
            .renderer_has_textures(),
    );
    let mut docked = false;
    let mut dock = None;
    {
        let ui = ctx.frame();
        super::dock_host(ui, &mut state, "274bot");
        super::log_window_with_body(ui, &mut state.session, Some(panel), |ui, session| {
            docked = ui.is_window_docked();
            dock = Some(ui.get_window_dock_id());
            crate::log_pane::log_body(ui, session, true);
        });
    }
    ctx.render();
    assert!(docked, "Log opens as a docked panel tab");
    assert_eq!(dock, Some(panel));
    assert!(super::PANEL_TAB_WINDOWS.contains(&"Log"));

    let class = super::panel_window_class();
    assert!(class.docking_always_tab_bar, "the tab has a close X");
    assert!(
        !class
            .dock_node_flags_override_set
            .contains(dear_imgui_rs::DockNodeFlags::NO_UNDOCKING),
        "Log can be dragged out to float"
    );
}

#[test]
fn drawn_log_window_suppresses_the_inline_log_body() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut session = crate::session::Session::new();
    session.log_window_open = true;
    let mut ctx = dock_host_context();
    ctx.io_mut().set_config_flags(ConfigFlags::empty());
    ctx.set_ini_filename::<std::path::PathBuf>(None)
        .expect("disable ImGui settings persistence");
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([1440.0, 900.0], 1.0 / 60.0)
            .renderer_has_textures(),
    );
    let mut window_body_drawn = false;
    {
        let ui = ctx.frame();
        ui.log_to_clipboard(0u32);
        super::log_window_with_body(ui, &mut session, None, |ui, session| {
            window_body_drawn = true;
            crate::log_pane::log_body(ui, session, true);
        });
        ui.window("Inline log harness")
            .build(|| super::log_section(ui, &mut session, true));
        ui.log_finish();
    }
    ctx.render();

    let text = drawn.0.take();
    assert!(window_body_drawn, "the visible Log window drew its body");
    assert!(session.log_window_body_drawn);
    assert!(text.contains("Log is open in its tab"));
    assert_eq!(
        text.matches("[ Copy ]").count(),
        1,
        "only the Log window submitted its body"
    );
}

#[test]
fn unselected_docked_log_window_leaves_the_inline_body_visible() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    ctx.set_ini_filename::<std::path::PathBuf>(None)
        .expect("disable ImGui settings persistence");
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    let os = fitted_frame((1920.0, 1080.0), (1120, 580), (400, 200));
    let mut state = PanelState {
        os_window: Some(os.clone()),
        ..PanelState::default()
    };
    dock_host_frame(&mut ctx, &mut state, &os);
    dock_host_frame(&mut ctx, &mut state, &os);
    let panel = state.panel_dock_node.expect("panel dock node was built");
    let panel_title = format!(
        "{}###{}",
        state.session.app_title(),
        crate::theme::PANEL_WINDOW
    );
    state.session.log_window_open = true;

    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new(os.frame.display_size(), 1.0 / 60.0)
            .renderer_has_textures(),
    );
    {
        let ui = ctx.frame();
        super::dock_host(ui, &mut state, "274bot");
        ui.set_next_window_class(&super::panel_window_class());
        ui.set_next_window_dock_id_with_cond(panel, dear_imgui_rs::Condition::Always);
        ui.window(panel_title.as_str()).build(|| {});
        ui.set_window_focus(Some(panel_title.as_str()));
        super::log_window_with_body(ui, &mut state.session, Some(panel), |ui, session| {
            crate::log_pane::log_body(ui, session, true);
        });
        ui.set_window_focus(Some(panel_title.as_str()));
    }
    ctx.render();

    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new(os.frame.display_size(), 1.0 / 60.0)
            .renderer_has_textures(),
    );
    let mut window_body_drawn = false;
    {
        let ui = ctx.frame();
        ui.log_to_clipboard(0u32);
        super::dock_host(ui, &mut state, "274bot");
        ui.set_window_focus(Some(panel_title.as_str()));
        super::log_window_with_body(ui, &mut state.session, Some(panel), |ui, session| {
            window_body_drawn = true;
            crate::log_pane::log_body(ui, session, true);
        });
        ui.set_next_window_class(&super::panel_window_class());
        ui.set_next_window_dock_id_with_cond(panel, dear_imgui_rs::Condition::Always);
        ui.window(panel_title.as_str())
            .build(|| super::log_section(ui, &mut state.session, true));
        ui.log_finish();
    }
    ctx.render();

    let text = drawn.0.take();
    assert!(state.session.log_window_open);
    assert!(
        !window_body_drawn,
        "an open but unselected dock tab does not draw its body"
    );
    assert!(!state.session.log_window_body_drawn);
    assert!(
        text.contains("[ Copy ]"),
        "the inline log body remains visible"
    );
    assert!(!text.contains("Log is open in its tab"));
}

#[test]
fn panel_window_class_allows_config_tabs() {
    let c = super::panel_window_class();
    assert!(c
        .dock_node_flags_override_set
        .contains(dear_imgui_rs::DockNodeFlags::NO_RESIZE));
    assert!(c
        .dock_node_flags_override_set
        .contains(dear_imgui_rs::DockNodeFlags::NO_DOCKING_SPLIT));
    assert!(
        !c.dock_node_flags_override_set
            .contains(dear_imgui_rs::DockNodeFlags::NO_UNDOCKING),
        "configs must be able to tab onto 274bot and undock later"
    );
    assert!(
        c.docking_allow_unclassed,
        "General/Nav are unclassed and must merge with the panel"
    );
    assert!(
        c.docking_always_tab_bar,
        "panel tab bar is the drop target for configs"
    );
}

#[test]
fn dockspace_does_not_lock_undock_on_every_node() {
    let f = super::dock_flags();
    assert!(f.contains(dear_imgui_rs::DockNodeFlags::NO_DOCKING_SPLIT));
    assert!(f.contains(dear_imgui_rs::DockNodeFlags::NO_RESIZE));
    assert!(
        !f.contains(dear_imgui_rs::DockNodeFlags::NO_UNDOCKING),
        "NO_UNDOCKING on the dockspace would lock the panel against config tabs"
    );
}

#[test]
fn apply_ui_scale_scales_padding_for_retina() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = crate::test_support::imgui_context();
    let before = ctx.style().window_padding();
    apply_ui_scale(ctx.style_mut(), 2.0);
    let after = ctx.style().window_padding();
    assert_eq!(before, [8.0, 8.0]);
    assert_eq!(after, [16.0, 16.0]);
}

#[test]
fn amber_palette_preserves_scaled_scrollbars_across_monitor_changes() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let base_style = ctx.style().clone();
    for (scale, size, rounding) in [(2.0, 12.0, 6.0), (1.5, 9.0, 4.0), (1.0, 6.0, 3.0)] {
        *ctx.style_mut() = base_style.clone();
        apply_ui_scale(ctx.style_mut(), scale);
        ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new([800.0, 600.0], 1.0 / 60.0)
                .renderer_has_textures(),
        );
        let _ui = ctx.frame();
        crate::theme::apply_amber_current(&crate::theme::ChromeColors::default());
        ctx.render();
        assert_eq!(
            ctx.style().scrollbar_size(),
            size,
            "scrollbar width at {scale}×"
        );
        assert_eq!(
            ctx.style().scrollbar_rounding(),
            rounding,
            "scrollbar rounding at {scale}×",
        );
    }
}

#[test]
fn fit_applet_keeps_aspect_and_does_not_dpi_double() {
    assert_eq!(native_applet(), [765.0, 503.0]);
    assert_eq!(fit_applet([765.0, 503.0]), [765.0, 503.0]);
    let off = applet_offset([1200.0, 700.0], [765.0, 503.0]);
    assert!(
        (off[0] - (1200.0 - 765.0) * 0.5).abs() < 0.01,
        "centred in the pane"
    );
    assert!((off[1] - (700.0 - 503.0) * 0.5).abs() < 0.01);
    // Grid cells downscale or enlarge to fit; single-bot Game stays native.
    assert_eq!(fit_applet([382.5, 251.5]), [382.5, 251.5]);
    let wide = fit_applet([2000.0, 503.0]);
    assert!((wide[1] - 503.0).abs() < 0.01);
    assert!(wide[0] <= 2000.0);
    let tall = fit_applet([2000.0, 900.0]);
    assert!((tall[1] - 900.0).abs() < 0.01);
    assert!(tall[0] > 765.0);
}

#[test]
fn game_window_flags_have_no_scrollbar() {
    let f = game_window_flags();
    assert!(f.contains(WindowFlags::NO_SCROLLBAR));
    assert!(f.contains(WindowFlags::NO_SCROLL_WITH_MOUSE));
    assert!(f.contains(WindowFlags::NO_RESIZE));
    assert!(!f.contains(WindowFlags::HORIZONTAL_SCROLLBAR));
}

#[test]
fn game_window_title_is_the_profile_name() {
    assert_eq!(game_window_title(Some("test")), "test");
    assert_eq!(game_window_title(None), "Game");
    assert_eq!(game_window_title(Some("")), "Game");
}

#[test]
fn panel_split_keeps_its_logical_width_at_every_scale() {
    for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
        for base_width in [1120.0, 2000.0] {
            let width = base_width * scale;
            let ratio = panel_split_ratio(width, scale);
            assert!(
                (ratio * width - PANEL_WIDTH * scale).abs() < 0.01,
                "panel stays {} physical px at {scale}× in a {width}px window, got {}",
                PANEL_WIDTH * scale,
                ratio * width
            );
        }
    }
}

#[test]
fn parse_live_args_none_without_flag_or_env() {
    assert_eq!(
        parse_live_args([] as [&str; 0], None),
        Ok(RunMode::Interactive)
    );
    assert_eq!(
        parse_live_args([] as [&str; 0], Some("")),
        Ok(RunMode::Interactive)
    );
}
#[cfg(feature = "scenario-luau")]
#[test]
fn parse_args_accepts_file_scenario_options() {
    let parsed = parse_args(
        [
            "--live-file",
            "examples/custom.luau",
            "--case",
            "two-roles",
            "--evidence",
            "run.json",
            "--expect",
            "engine=engine-sha",
            "--expect",
            "content=content-sha",
            "--expect",
            "crc=crc-sha",
            "--seed-pack",
            "seed.pack",
            "--seed-pack-grant",
            "operator-review-17",
        ],
        None,
    )
    .unwrap();
    let RunMode::File(file) = parsed.mode else {
        panic!("--live-file must select the File mode");
    };
    assert_eq!(
        file.source,
        frontend_core::launch::FileSource::Path(PathBuf::from("examples/custom.luau"))
    );
    assert_eq!(file.case.as_deref(), Some("two-roles"));
    assert_eq!(file.evidence, Some(PathBuf::from("run.json")));
    assert_eq!(file.expect_engine.as_deref(), Some("engine-sha"));
    assert_eq!(file.expect_content.as_deref(), Some("content-sha"));
    assert_eq!(file.expect_crc.as_deref(), Some("crc-sha"));
    assert_eq!(file.seed_pack, Some(PathBuf::from("seed.pack")));
    assert_eq!(file.seed_pack_grant.as_deref(), Some("operator-review-17"));
}

// A File registry id must reach the File runner with its case and evidence,
// never the table runner; a table id keeps the table path; mixing a File id
// with a second source, or a table id with File-only flags, is refused.
#[cfg(feature = "scenario-luau")]
#[test]
fn parse_args_dispatches_file_registry_ids_to_the_file_runner() {
    let parsed = parse_args(
        [
            "--live",
            "script_file_seams_r289",
            "--case",
            "walk-and-subject",
            "--evidence",
            "run",
        ],
        None,
    )
    .unwrap();
    let RunMode::File(file) = parsed.mode else {
        panic!("registered File id must select the File mode");
    };
    assert!(matches!(
        file.source,
        frontend_core::launch::FileSource::Registered(entry) if entry.name == "file_seams_r289"
    ));
    assert_eq!(file.case.as_deref(), Some("walk-and-subject"));

    for selector in ["walk", "script_walk"] {
        let parsed = parse_args(["--live", selector], None).unwrap();
        let RunMode::File(file) = parsed.mode else {
            panic!("{selector} must select the File mode");
        };
        assert!(matches!(
            file.source,
            frontend_core::launch::FileSource::Registered(entry) if entry.name == "walk"
        ));
    }
    let table = parse_args(["--live", "script_rock_crab"], None).unwrap();
    assert!(matches!(
        &table.mode,
        RunMode::Live(name) if name == "script_rock_crab"
    ));
    for args in [
        &["--live", "script_rock_crab", "--case", "x"][..],
        &["--live", "script_walk", "--live-file", "x.luau"][..],
    ] {
        assert!(
            matches!(parse_args(args.iter().copied(), None), Err((2, _))),
            "accepted: {args:?}"
        );
    }
}

#[cfg(feature = "scenario-luau")]
#[test]
fn parse_args_rejects_file_scenario_conflicts_and_orphan_flags() {
    for args in [
        &["--case", "test"][..],
        &["--live-file"][..],
        &["--live-file", "x.luau", "--live", "script_walk"][..],
        &["--live-file", "x.luau", "--smoke"][..],
        &["--live-file", "x.luau", "--run-prepared"][..],
        &["--live-file", "x.luau", "--expect", "unknown=value"][..],
        &[
            "--live-file",
            "x.luau",
            "--expect",
            "engine=one",
            "--expect",
            "engine=two",
        ][..],
    ] {
        assert!(
            matches!(parse_args(args.iter().copied(), None), Err((2, _))),
            "accepted conflicting arguments: {args:?}"
        );
    }
}

#[cfg(not(feature = "scenario-luau"))]
#[test]
fn parse_args_rejects_file_scenario_modes_when_feature_is_unavailable() {
    for args in [
        &["--live-file", "custom.luau"][..],
        &["--live", "walk"][..],
        &["--live", "script_walk"][..],
        &["--smoke"][..],
        &["--qualify"][..],
    ] {
        assert!(
            matches!(parse_args(args.iter().copied(), None), Err((2, _))),
            "accepted without scenario-luau: {args:?}"
        );
    }
}

#[test]
fn parse_args_accepts_session_nav_paint_choice() {
    let parsed = parse_args(["--nav-paints", "on", "--live", "script_rock_crab"], None).unwrap();
    assert_eq!(parsed.nav_paints, Some(true));
    assert_eq!(parsed.mode, RunMode::Live("script_rock_crab".into()));

    let parsed = parse_args(["--nav-paints", "off", "--live", "script_rock_crab"], None).unwrap();
    assert_eq!(parsed.nav_paints, Some(false));
}

#[test]
fn parse_args_accepts_session_memory_choice_and_rejects_conflicts() {
    let parsed = parse_args(["--lowmem", "--live", "script_rock_crab"], None).unwrap();
    assert_eq!(parsed.memory_override, Some(true));
    let parsed = parse_args(["--highmem", "--live", "script_rock_crab"], None).unwrap();
    assert_eq!(parsed.memory_override, Some(false));
    let parsed = parse_args(["--live", "script_rock_crab"], None).unwrap();
    assert_eq!(parsed.memory_override, None);
    assert!(matches!(
        parse_args(["--lowmem", "--highmem"], None),
        Err((2, message)) if message.contains("conflict")
    ));
}

#[test]
fn parse_args_rejects_malformed_session_nav_paint_choice() {
    assert!(matches!(
        parse_args(["--nav-paints", "maybe"], None),
        Err((2, message)) if message == "panel-play: --nav-paints expects on or off, got maybe"
    ));
    assert!(matches!(
        parse_args(["--nav-paints"], None),
        Err((2, message)) if message == "panel-play: --nav-paints needs on or off"
    ));
}

#[test]
fn parse_live_args_env_and_flag_null_raster() {
    assert_eq!(
        parse_live_args([] as [&str; 0], Some("null_raster")),
        Ok(RunMode::Live("null_raster".into()))
    );
    assert_eq!(
        parse_live_args(["--live", "null_raster"], None),
        Ok(RunMode::Live("null_raster".into()))
    );
}

#[test]
fn parse_live_args_env_and_flag_stress50() {
    assert_eq!(
        parse_live_args([] as [&str; 0], Some("stress50")),
        Ok(RunMode::Live("stress50".into()))
    );
    assert_eq!(
        parse_live_args(["--live", "stress50"], None),
        Ok(RunMode::Live("stress50".into()))
    );
    assert_eq!(
        parse_live_args(["--live", "stress50_full"], None),
        Ok(RunMode::Live("stress50_full".into()))
    );
    assert_eq!(
        parse_live_args([] as [&str; 0], Some("stress50_full")),
        Ok(RunMode::Live("stress50_full".into()))
    );
}

#[cfg(feature = "scenario-luau")]
#[test]
fn parse_args_routes_nav_full_to_the_file_runner() {
    for selector in ["nav_full", "script_nav_full"] {
        let parsed = parse_args(["--live", selector], None).unwrap();
        let RunMode::File(file) = parsed.mode else {
            panic!("{selector} must select the File mode");
        };
        assert!(matches!(
            file.source,
            frontend_core::launch::FileSource::Registered(entry) if entry.name == "nav_full"
        ));
    }
}

#[test]
fn parse_live_args_accepts_runtime_catalog_scenarios_without_building_them() {
    assert_eq!(
        parse_live_args(["--live", "script_quester_path"], None),
        Ok(RunMode::Live("script_quester_path".into()))
    );
}

#[test]
fn parse_live_args_flag_wins_over_env() {
    assert_eq!(
        parse_live_args(["--live", "null_raster"], Some("other")),
        Ok(RunMode::Live("null_raster".into()))
    );
}

#[cfg(feature = "scenario-luau")]
#[test]
fn qualify_flags_select_qualify_file_mode_with_hold_and_receipt() {
    let smoke_file = || match parse_args(["--smoke"], None).unwrap().mode {
        RunMode::Smoke(file) => file,
        other => panic!("--smoke must select a File scenario, got {other:?}"),
    };
    let config = |hold_s, receipt: Option<&str>| RunMode::Qualify {
        file: smoke_file(),
        config: crate::qualify::QualifyConfig {
            hold_s,
            receipt: receipt.map(PathBuf::from),
        },
    };
    assert_eq!(
        parse_args(["--qualify"], None).unwrap().mode,
        config(5, None)
    );
    assert_eq!(
        parse_args(
            [
                "--qualify-hold",
                "0",
                "--qualify",
                "--qualify-receipt",
                "out/r.json"
            ],
            None
        )
        .unwrap()
        .mode,
        config(0, Some("out/r.json"))
    );
    assert_eq!(
        parse_args(["--qualify", "--qualify-hold", "60"], None)
            .unwrap()
            .mode,
        config(60, None)
    );
    // A stray BOT_LIVE does not conflict, as with --smoke.
    assert_eq!(
        parse_args(["--qualify"], Some("stress50")).unwrap().mode,
        config(5, None)
    );
    assert!(matches!(
        parse_args(["--smoke"], None).unwrap().mode,
        RunMode::Smoke(_)
    ));
    assert_eq!(
        parse_args(Vec::<String>::new(), None).unwrap().mode,
        RunMode::Interactive
    );
}
#[cfg(not(feature = "scenario-luau"))]
#[test]
fn qualify_and_smoke_require_scenario_luau() {
    for args in [&["--smoke"][..], &["--qualify"][..]] {
        assert!(
            matches!(parse_args(args.iter().copied(), None), Err((2, _))),
            "accepted without scenario-luau: {args:?}"
        );
    }
}

#[cfg(feature = "scenario-luau")]
#[test]
fn qualify_flags_refuse_conflicts_bad_values_and_stray_options_with_exit_2() {
    for argv in [
        &["--qualify", "--smoke"][..],
        &["--qualify", "--live", "null_raster"],
        &["--qualify", "--prepare-fixture", "thiever"],
        &["--qualify", "--run-prepared"],
    ] {
        let (code, message) = parse_args(argv.iter().copied(), None).unwrap_err();
        assert_eq!(code, 2, "{argv:?}");
        assert!(message.contains("--qualify cannot combine"), "{message}");
    }
    for argv in [
        &["--qualify", "--qualify-hold", "61"][..],
        &["--qualify", "--qualify-hold", "-1"],
        &["--qualify", "--qualify-hold", "2.5"],
        &["--qualify", "--qualify-hold", "soon"],
        &["--qualify", "--qualify-hold"],
        &["--qualify", "--qualify-receipt"],
    ] {
        let (code, message) = parse_args(argv.iter().copied(), None).unwrap_err();
        assert_eq!(code, 2, "{argv:?}");
        assert!(message.contains("--qualify-"), "{message}");
    }
    for argv in [
        &["--qualify-hold", "3"][..],
        &["--qualify-receipt", "r.json"],
        &["--smoke", "--qualify-hold", "3"],
    ] {
        let (code, message) = parse_args(argv.iter().copied(), None).unwrap_err();
        assert_eq!(code, 2, "{argv:?}");
        assert!(message.contains("need --qualify"), "{message}");
    }
}

#[cfg(feature = "scenario-luau")]
#[test]
fn file_modes_boot_with_their_purpose_and_boot_failures_are_fatal() {
    let file = frontend_core::launch::FileOptions::new(
        frontend_core::launch::FileSource::registered("walk").unwrap(),
    );
    let mode = RunMode::File(file.clone());
    assert!(matches!(
        boot_for(&mode, None),
        Some(Boot::File {
            options,
            purpose: super::FilePurpose::Standard
        }) if options == file
    ));
    assert!(boot_failure_is_fatal(&Boot::File {
        options: file,
        purpose: super::FilePurpose::Standard
    }));

    let smoke = parse_args(["--smoke"], None).unwrap().mode;
    assert!(matches!(
        boot_for(&smoke, None),
        Some(Boot::File {
            purpose: super::FilePurpose::Smoke,
            ..
        })
    ));
    let qualify = parse_args(["--qualify"], None).unwrap().mode;
    assert!(matches!(
        boot_for(&qualify, None),
        Some(Boot::File {
            purpose: super::FilePurpose::Qualify,
            ..
        })
    ));
}

#[cfg(feature = "scenario-luau")]
#[test]
fn parse_live_args_smoke_flag_maps_to_render_smoke_file_mode() {
    let smoke = || {
        RunMode::Smoke(frontend_core::launch::FileOptions::new(
            frontend_core::launch::FileSource::registered("render_smoke").unwrap(),
        ))
    };
    assert_eq!(parse_live_args(["--smoke"], None), Ok(smoke()));
    // A stray BOT_LIVE does not demote --smoke.
    assert_eq!(parse_live_args(["--smoke"], Some("stress50")), Ok(smoke()));
    // --smoke wins over --live when both are passed.
    assert_eq!(
        parse_live_args(["--smoke", "--live", "null_raster"], None),
        Ok(smoke())
    );
}

#[test]
fn parse_live_args_unknown_name_is_usage_exit_2() {
    assert_eq!(
        parse_live_args(["--live", "nope"], None),
        Err((2, LIVE_USAGE.into()))
    );
    assert_eq!(
        parse_live_args([] as [&str; 0], Some("other")),
        Err((2, LIVE_USAGE.into()))
    );
}

#[test]
fn parse_live_args_rejects_removed_prod_flag() {
    assert_eq!(
        parse_live_args(["--prod"], None),
        Err((2, "panel-play: unknown --prod".into()))
    );
}

#[test]
fn parse_live_args_unknown_flag_and_missing_name() {
    assert_eq!(
        parse_live_args(["--wat"], None),
        Err((2, "panel-play: unknown --wat".into()))
    );
    assert_eq!(
        parse_live_args(["--live"], None),
        Err((2, "panel-play: --live needs a name".into()))
    );
}

#[test]
fn parse_live_args_help_is_usage_exit_0() {
    assert_eq!(
        parse_live_args(["--help"], None),
        Err((0, LIVE_USAGE.into()))
    );
    assert_eq!(parse_live_args(["-h"], None), Err((0, LIVE_USAGE.into())));
}

#[test]
fn parse_live_args_accepts_registered_table_scenarios() {
    for name in [
        "script_nav_routes",
        "script_bone_burier_v2_ts",
        "script_bone_burier",
    ] {
        assert_eq!(
            parse_live_args(["--live", name], None),
            Ok(RunMode::Live(name.into()))
        );
    }
}

#[cfg(feature = "scenario-luau")]
#[test]
fn parse_args_routes_migrated_scenarios_to_file_runner() {
    for (selector, file_id) in [
        ("walk", "walk"),
        ("script_walk", "walk"),
        ("nav_full", "nav_full"),
        ("script_nav_full", "nav_full"),
        ("nav_paint_path", "nav_paint_path"),
        ("script_nav_paint_path", "nav_paint_path"),
        ("nav_diagonal_door", "nav_diagonal_door"),
        ("script_nav_diagonal_door", "nav_diagonal_door"),
        ("render_smoke", "render_smoke"),
        ("script_render_smoke", "render_smoke"),
        ("bone_burier_luau", "bone_burier_luau"),
        ("script_bone_burier_luau", "bone_burier_luau"),
    ] {
        let parsed = parse_args(["--live", selector], None).unwrap();
        let RunMode::File(file) = parsed.mode else {
            panic!("{selector} must select the File mode");
        };
        assert!(matches!(
            file.source,
            frontend_core::launch::FileSource::Registered(entry) if entry.name == file_id
        ));
    }
    let from_env = parse_args([] as [&str; 0], Some("script_walk")).unwrap();
    assert!(matches!(
        from_env.mode,
        RunMode::File(frontend_core::launch::FileOptions {
            source: frontend_core::launch::FileSource::Registered(entry),
            ..
        }) if entry.name == "walk"
    ));
}

#[test]
fn parse_live_args_unknown_script_rejected() {
    assert_eq!(
        parse_live_args(["--live", "script_nope"], None),
        Err((2, LIVE_USAGE.into()))
    );
    assert_eq!(
        parse_live_args(["--live", "script_"], None),
        Err((2, LIVE_USAGE.into()))
    );
}

#[test]
fn parse_args_prepare_fixture_is_offline_mode() {
    let parsed = parse_args(["--prepare-fixture", "thiever"], None).unwrap();
    assert_eq!(parsed.mode, RunMode::PrepareFixture("thiever".into()));
    assert!(!parsed.run_prepared);
}

#[test]
fn parse_args_run_prepared_requires_script_live() {
    let parsed = parse_args(
        [
            "--live",
            "script_thiever",
            "--run-prepared",
            "--fixture-path",
            "/tmp/t.json",
        ],
        None,
    )
    .unwrap();
    assert_eq!(parsed.mode, RunMode::Live("script_thiever".into()));
    assert!(parsed.run_prepared);
    assert_eq!(
        parsed.fixture_path.as_deref(),
        Some(std::path::Path::new("/tmp/t.json"))
    );
    assert!(parse_args(["--run-prepared"], None).is_err());
    assert!(parse_args(
        ["--prepare-fixture", "thiever", "--live", "script_thiever"],
        None
    )
    .is_err());
    assert!(parse_args(["--prepare-fixture", "thiever", "--run-prepared"], None).is_err());
    assert!(parse_args(["--prepare-fixture", "nope"], None).is_err());
    let ts = parse_args(["--prepare-fixture", "bone_burier_v2_ts"], None).unwrap();
    assert_eq!(ts.mode, RunMode::PrepareFixture("bone_burier_v2_ts".into()));
    assert_eq!(
        frontend_core::test_support::live::scenario("bone_burier_v2_ts")
            .unwrap()
            .fixture_preset()
            .unwrap(),
        "bone_burier_v2"
    );
    assert_eq!(
        frontend_core::test_support::live::scenario("thiever")
            .unwrap()
            .fixture_preset()
            .unwrap(),
        "thiever"
    );
    assert!(frontend_core::test_support::live::scenario("bone_burier")
        .unwrap()
        .fixture_preset()
        .is_err());
}

#[cfg(feature = "js")]
#[test]
fn parse_live_args_accepts_external_loader_without_scenario_catalog() {
    assert_eq!(
        parse_live_args(["--live", "script_external_loader"], None),
        Ok(RunMode::Live("script_external_loader".into()))
    );
    assert!(frontend_core::test_support::live::scenario("external_loader").is_none());
}

#[cfg(feature = "js")]
#[test]
fn parse_args_external_ts_refuses_relative_and_keeps_ordinary_watchers_off() {
    let err = parse_args(["--external-ts", "ExampleBot.ts"], None).unwrap_err();
    assert_eq!(err.0, 2);
    assert!(err.1.contains("relative"), "{}", err.1);
    let args = parse_args(["--live", "script_bone_burier"], None).unwrap();
    assert!(!args.external_core);
    assert!(args.external_ts.is_none());
    assert!(!args.catalog_core);
    assert!(!args.pair_core);
}

#[test]
fn pair_watch_cli_cases_resolve_two_prepared_actors_and_shared_start() {
    use host_play::paired_core::{
        AirObservation, FlaxObservation, PairCase, PairWatch, StartBarrier, AIR_RUINS, FLAX_FIELD,
        FLAX_MEET, MULE_TRADE_CAP, TRADE_CAP,
    };
    // Scenario metadata is read through frontend-core's borrowed view.

    for (cli, case, card, mode_a, mode_b) in [
        (
            "script_nature_crafter_air",
            PairCase::Air,
            "NatureCrafter",
            "Master",
            "Runner",
        ),
        (
            "script_mule_crafter_air",
            PairCase::Mule,
            "MuleCrafter",
            "Crafter",
            "Mule",
        ),
        (
            "script_flax_runner",
            PairCase::Flax,
            "FlaxRunner",
            "Runner",
            "Spinner",
        ),
    ] {
        assert_eq!(
            parse_live_args(["--live", cli], None),
            Ok(RunMode::Live(cli.into())),
            "{cli} must resolve as a headed pair_watch live name"
        );
        let name = cli.strip_prefix("script_").unwrap();
        assert_eq!(PairCase::parse(name).unwrap(), case);
        let cell = frontend_core::test_support::live::scenario(name).unwrap();
        let view = cell.view();
        assert_eq!(view.profile_count(), 2);
        let usernames = view.seed_usernames().collect::<Vec<_>>();
        assert_ne!(usernames[0], usernames[1]);
        assert_eq!(view.start_script(), Some(card));
        assert_eq!(view.companion_count(), 1);
        assert!(view.has_start_script_step());
        let a = "alice";
        let b = "bob";
        let bag_a =
            frontend_core::test_support::live::pair_settings_without_schema(case, 0, a, b).unwrap();
        let bag_b =
            frontend_core::test_support::live::pair_settings_without_schema(case, 1, b, a).unwrap();
        assert_eq!(bag_a.get("mode").and_then(|v| v.as_str()), Some(mode_a));
        assert_eq!(bag_b.get("mode").and_then(|v| v.as_str()), Some(mode_b));
        let screen_a = client::util::JString::to_screen_name(a);
        let screen_b = client::util::JString::to_screen_name(b);
        assert_eq!(
            bag_a.get("partner").and_then(|v| v.as_str()),
            Some(screen_b.as_str())
        );
        assert_eq!(
            bag_b.get("partner").and_then(|v| v.as_str()),
            Some(screen_a.as_str())
        );

        let watch = PairWatch::default();
        watch.configure(case, a, b);
        match case {
            PairCase::Air | PairCase::Mule => {
                let first = AirObservation {
                    ingame: true,
                    scene_state: 2,
                    inventory_tab_available: true,
                    player: Some(a.into()),
                    tile: Some(AIR_RUINS),
                    air_talisman: 1,
                    essence_unnoted: if case == PairCase::Mule {
                        MULE_TRADE_CAP
                    } else {
                        0
                    },
                    ..AirObservation::default()
                };
                let second = AirObservation {
                    ingame: true,
                    scene_state: 2,
                    inventory_tab_available: true,
                    player: Some(b.into()),
                    tile: Some(AIR_RUINS),
                    air_talisman: 0,
                    essence_unnoted: if case == PairCase::Mule {
                        MULE_TRADE_CAP
                    } else {
                        TRADE_CAP
                    },
                    ..AirObservation::default()
                };
                watch.observe_air(a, first, false);
                watch.observe_air(b, second, false);
                assert_eq!(watch.barrier(), StartBarrier::StartBoth, "{cli}");
                watch.begin_shared_start(a, b).unwrap();
            }
            PairCase::Flax => {
                let runner = FlaxObservation {
                    ingame: true,
                    scene_state: 2,
                    inventory_tab_available: true,
                    player: Some(a.into()),
                    tile: Some(FLAX_FIELD),
                    crafting: 1,
                    ..FlaxObservation::default()
                };
                let mut spinner = FlaxObservation {
                    ingame: true,
                    scene_state: 2,
                    inventory_tab_available: true,
                    player: Some(b.into()),
                    tile: Some(FLAX_MEET),
                    crafting: 1,
                    ..FlaxObservation::default()
                };
                watch.observe_flax(a, runner, false);
                watch.observe_flax(b, spinner.clone(), false);
                assert_eq!(
                    watch.barrier(),
                    StartBarrier::Wait,
                    "Crafting 1 cannot spin flax"
                );
                spinner.crafting = 10;
                watch.observe_flax(b, spinner, false);
                assert_eq!(watch.barrier(), StartBarrier::StartBoth, "{cli}");
                watch.begin_shared_start(a, b).unwrap();
            }
            PairCase::Duel => unreachable!("this table is Air/Mule/Flax role bags"),
        }
    }

    let cli = "script_duel_arena";
    assert_eq!(
        parse_live_args(["--live", cli], None),
        Ok(RunMode::Live(cli.into())),
        "{cli} must resolve as a headed pair_watch live name"
    );
    assert_eq!(PairCase::parse("duel_arena").unwrap(), PairCase::Duel);
    let cell = frontend_core::test_support::live::scenario("duel_arena").unwrap();
    let view = cell.view();
    assert_eq!(view.profile_count(), 2);
    let usernames = view.seed_usernames().collect::<Vec<_>>();
    assert_ne!(usernames[0], usernames[1]);
    assert_eq!(view.start_script(), Some(PairCase::Duel.card_name()));
    assert_eq!(view.companion_count(), 1);
    assert!(view.has_start_script_step());
    let bag_a = frontend_core::test_support::live::pair_settings_without_schema(
        PairCase::Duel,
        0,
        "alice",
        "bob",
    )
    .unwrap();
    let bag_b = frontend_core::test_support::live::pair_settings_without_schema(
        PairCase::Duel,
        1,
        "bob",
        "alice",
    )
    .unwrap();
    assert!(bag_a.get("partner").is_none());
    assert!(bag_b.get("partner").is_none());
    let watch = PairWatch::default();
    watch.configure(PairCase::Duel, "alice", "bob");
    let first = host_play::paired_core::DuelObservation {
        ingame: true,
        scene_state: 2,
        inventory_tab_available: true,
        player: Some("alice".into()),
        tile: Some(host_play::paired_core::DUEL_CHALLENGE_ANCHOR),
        tick: 0,
        attack_xp: 0,
        strength_xp: 0,
        defence_xp: 0,
        hitpoints_xp: 0,
        in_combat: false,
        in_challenge_area: true,
        in_fight_pen: false,
        main_modal: -1,
        duel_offer_open: false,
        duel_confirm_open: false,
        duel_win_open: false,
        duel_partner: None,
        waiting_for_other: false,
        weapon_equipped: true,
        peer_visible: true,
    };
    let second = host_play::paired_core::DuelObservation {
        player: Some("bob".into()),
        ..first.clone()
    };
    watch.observe_duel("alice", first, false);
    watch.observe_duel("bob", second, false);
    assert_eq!(watch.barrier(), StartBarrier::StartBoth, "{cli}");
    watch.begin_shared_start("alice", "bob").unwrap();
}

#[cfg(feature = "scenario-luau")]
#[test]
fn smoke_settled_table() {
    // The scene2 shot request reaches the render readback only once
    // the focused slot has held scene 2 for the full settle window and
    // is still ingame (the 1 fps renderer needs wall-clock time to
    // rasterize the world; an early capture is the title screen).
    let t0 = Instant::now();
    let cases: &[(&str, Option<Instant>, Instant, bool, bool)] = &[
        ("no scene 2 yet", None, t0, true, false),
        (
            "before the settle window",
            Some(t0),
            t0 + Duration::from_secs(1),
            true,
            false,
        ),
        (
            "at the settle boundary",
            Some(t0),
            t0 + SMOKE_SETTLE,
            true,
            true,
        ),
        (
            "after the settle window",
            Some(t0),
            t0 + Duration::from_secs(5),
            true,
            true,
        ),
        (
            "settled but logged out",
            Some(t0),
            t0 + Duration::from_secs(5),
            false,
            false,
        ),
    ];
    for (name, at, now, ingame, expect) in cases {
        assert_eq!(smoke_settled(*at, *now, *ingame), *expect, "{name}");
    }
}

#[test]
fn manual_shot_label_is_stamped_and_stays_normalized() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_787_616_000);
    let label = manual_shot_label(now);
    assert_eq!(label, "manual-2026-08-25T00-00-00");
    // The label is already in the 377 safe alphabet: the file name
    // normalizes to itself (the write path applies `safe_label`).
    assert_eq!(
        frontend_core::test_support::live::safe_shot_label(&label),
        label
    );
}

#[test]
fn manual_shot_without_a_focused_live_snapshot_is_not_enqueued() {
    let mut state = PanelState::default();
    super::enqueue_manual_shot(&mut state);
    assert!(state.shot_state.lock().unwrap().requests.is_empty());
}

#[test]
fn manual_shot_rejects_an_empty_published_snapshot() {
    let mut state = PanelState::default();
    state.session.set_focus_for_test("alice");
    state.session.core.publish_test_snapshot(
        "alice",
        api::snapshot::GameSnapshot::new(),
        nav_planner::WorldState::default(),
    );
    super::enqueue_manual_shot(&mut state);
    assert!(state.shot_state.lock().unwrap().requests.is_empty());
}

/// A synthetic client that has already seeded: ingame, scene 2, a
/// mainland build base, and bumped family gens (same trick as the live
/// runner's own tests — no live server).
fn script_client() -> client::client::Client {
    let mut c = client::client::Client::from_shared(
        client::client::ClientConfig {
            host: "127.0.0.1".into(),
            port: 43594,
            cache_dir: "/tmp".into(),
            members: true,
            lowmem: true,
        },
        Arc::new(client::config::Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    c.login_uid = 1;
    c.ingame = true;
    c.scene_state = 2;
    c.map_build_base_x = 3200;
    c.map_build_base_z = 3200;
    c.local_player = Some(client::dash3d::ClientPlayer::at(20, 20));
    for prot in [
        client::io::ServerProt::PLAYER_INFO,
        client::io::ServerProt::REBUILD_NORMAL,
        client::io::ServerProt::UPDATE_STAT,
    ] {
        c.bump_gens(prot);
    }
    c
}

#[test]
fn live_script_tick_holds_pass_until_clean_script_stop() {
    let mut s = crate::session::Session::new();
    let mut runner = frontend_core::test_support::live::passing_runner_for_test(
        "bone_stop",
        None,
        Some("confirmed loaded current-generation bank exhaustion"),
    );
    let mut client = script_client();
    tick_scenario_runner_for_test(&mut runner, &mut client);
    client.bump_gens(client::io::ServerProt::UPDATE_RUNENERGY);
    tick_scenario_runner_for_test(&mut runner, &mut client);
    tick_scenario_runner_for_test(&mut runner, &mut client);
    s.core.live_runner().install(runner);
    assert_eq!(
        s.core.live_runner().status(),
        Some(frontend_core::live::RunnerStatus::Passed)
    );
    assert_eq!(
        s.core.live_runner().wait_script_stop(),
        Some("confirmed loaded current-generation bank exhaustion")
    );
    let mut live = LiveScript {
        name: "script_bone_stop".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: None,
        soak: false,
        soak_until: None,
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: None,
        soak_capture: SoakCapture::NotNeeded,
    };
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Missing, None),
        None
    );
    assert!(!live.passed, "game-state PASS must wait for Idle + reason");
    s.live_script_stop_wait_started = Some(Instant::now() - Duration::from_secs(60));
    let error = live_script_tick(&mut live, &mut s, &ShotStatus::Missing, None)
        .expect("clean-stop wait times out");
    assert!(error.contains("clean stop reason"), "{error}");
    assert!(live.failed.is_some());
}

#[test]
fn clean_stop_rearms_written_shot_once_and_can_complete() {
    let mut session = crate::session::Session::new();
    session.set_focus_for_test("alice");
    let client = script_client();
    let mut snapshot = api::snapshot::GameSnapshot::new();
    snapshot.rebuild(&client);
    assert!(snapshot.ingame() && snapshot.scene_state() == 2);
    session
        .core
        .publish_test_snapshot("alice", snapshot, nav_planner::WorldState::default());

    let shots = Mutex::new(crate::window::ShotState::default());
    let label = "bone-stop";
    shots.lock().unwrap().mark_written(label);
    let mut live = LiveScript {
        name: "script_bone_stop".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: Some(Instant::now() - TERMINAL_SHOT_DRAIN),
        soak: false,
        soak_until: None,
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: None,
        soak_capture: SoakCapture::NotNeeded,
    };

    request_clean_stop_capture(&mut live, &session, Some(&shots), Some(label))
        .expect("scene-2 snapshot can re-arm the original Written shot");
    assert!(
        live.clean_stop_capture_requested,
        "clean-stop capture latches after the original Written shot"
    );
    assert!(
        live.drain_started.is_none(),
        "re-arm resets only the capture drain window"
    );
    assert_eq!(
        shots.lock().unwrap().status(label),
        ShotStatus::Requested,
        "the original Written label must be re-armed exactly once"
    );
    assert_eq!(
        hold_script_terminal_shot(
            &mut live,
            &session,
            Some(label),
            &ShotStatus::Written,
            Some(&shots),
        ),
        Ok(true),
        "the stale pre-Idle Written status must not complete before the new shot"
    );

    shots.lock().unwrap().mark_written(label);
    request_clean_stop_capture(&mut live, &session, Some(&shots), Some(label))
        .expect("latched clean-stop capture must not re-arm");
    assert_eq!(
        shots.lock().unwrap().status(label),
        ShotStatus::Written,
        "a later clean-stop tick must not clear Written"
    );
    assert_eq!(
        hold_script_terminal_shot(
            &mut live,
            &session,
            Some(label),
            &ShotStatus::Requested,
            Some(&shots),
        ),
        Ok(false),
        "PASS can complete after the clean-stop capture writes"
    );
    assert!(live.failed.is_none());
}

#[test]
fn clean_stop_missing_scene_cannot_reuse_prior_written_capture() {
    let mut session = crate::session::Session::new();
    session.set_focus_for_test("alice");
    let mut client = script_client();
    client.scene_state = 1;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    snapshot.rebuild(&client);
    session
        .core
        .publish_test_snapshot("alice", snapshot, nav_planner::WorldState::default());
    let shots = Mutex::new(crate::window::ShotState::default());
    shots.lock().unwrap().mark_written("bone-stop");
    let mut live = LiveScript {
        name: "script_bone_stop".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: None,
        soak: false,
        soak_until: None,
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: None,
        soak_capture: SoakCapture::NotNeeded,
    };
    let error = request_clean_stop_capture(&mut live, &session, Some(&shots), Some("bone-stop"))
        .expect_err("missing scene-2 must fail closed");
    assert!(error.contains("scene-2"), "{error}");
    assert!(live.clean_stop_capture_requested);
    assert_eq!(
        shots.lock().unwrap().status("bone-stop"),
        ShotStatus::FailedCapture(crate::window::CaptureError::InvalidScene)
    );
    assert!(shots.lock().unwrap().requests.is_empty());
}

/// Headed contract: PASS latches `passed` (the caller exits 0),
/// FAIL returns the message the caller turns into exit 1.
#[test]
fn live_script_tick_latches_pass_reports_soak_readbacks_and_fail() {
    let mut s = crate::session::Session::new();
    let mut runner = frontend_core::test_support::live::passing_runner_for_test("t", None, None);
    let mut client = script_client();
    tick_scenario_runner_for_test(&mut runner, &mut client);
    client.bump_gens(client::io::ServerProt::UPDATE_RUNENERGY);
    tick_scenario_runner_for_test(&mut runner, &mut client);
    tick_scenario_runner_for_test(&mut runner, &mut client);
    s.core.live_runner().install(runner);
    assert_eq!(
        s.core.live_runner().status(),
        Some(frontend_core::live::RunnerStatus::Passed)
    );
    let mut live = LiveScript {
        name: "script_t".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: None,
        soak: false,
        soak_until: None,
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: None,
        soak_capture: SoakCapture::NotNeeded,
    };
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Missing, None),
        None,
        "PASS latches; the caller exits 0"
    );
    assert!(live.passed);

    // Dedicated catalog_watch: scenario PASS alone waits for the shared
    // core, and an unqualified core becomes FAIL at its own deadline.
    let watch = host_play::catalog_core::CoreWatch::default();
    watch.configure(host_play::catalog_core::CoreCase::Thiever, "catalogtest");
    s.install_catalog_core_watch(Some(watch.clone()));
    live.passed = false;
    live.announced_pass = false;
    live.core_deadline = Some(Instant::now() + Duration::from_secs(60));
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Missing, None),
        None
    );
    assert!(!live.passed, "scenario-only PASS is not catalog core PASS");
    live.core_deadline = Some(Instant::now() - Duration::from_secs(1));
    let error = live_script_tick(&mut live, &mut s, &ShotStatus::Missing, None)
        .expect("unqualified core times out as FAIL");
    assert!(error.contains("catalog core did not qualify"), "{error}");

    live.failed = None;
    live.native_failure_capture_requested = false;
    live.core_deadline = Some(Instant::now() + Duration::from_secs(60));
    s.core.live_runner().set_terminal_shot_for_test("core-pass");
    s.set_focus_for_test("catalogtest");
    let mut terminal_snapshot = api::snapshot::GameSnapshot::new();
    terminal_snapshot.rebuild(&script_client());
    s.core.publish_test_snapshot(
        "catalogtest",
        terminal_snapshot,
        nav_planner::WorldState::default(),
    );
    let shots = Mutex::new(crate::window::ShotState::default());
    shots.lock().unwrap().mark_written("core-pass");
    let mut baseline = host_play::catalog_core::Observation {
        ingame: true,
        scene_state: 2,
        player: Some("catalogtest".into()),
        tile: Some((2661, 3306, 0)),
        ..host_play::catalog_core::Observation::default()
    };
    baseline.levels.insert("thieving".into(), 50);
    baseline.levels.insert("hitpoints".into(), 50);
    baseline.effective_levels.insert("thieving".into(), 50);
    baseline.effective_levels.insert("hitpoints".into(), 50);
    baseline.items.insert("Lobster".into(), 10);
    watch.configure(host_play::catalog_core::CoreCase::Thiever, "catalogtest");
    watch.observe("catalogtest", baseline.clone(), false);
    watch.begin_start("catalogtest").unwrap();
    baseline.xp.insert("thieving".into(), 1);
    baseline.items.insert("Coins".into(), 1);
    watch.observe("catalogtest", baseline, false);
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Written, Some(&shots),),
        None
    );
    assert!(!live.passed, "qualified core waits for its current capture");
    assert_eq!(
        shots.lock().unwrap().status("core-pass"),
        ShotStatus::Requested,
        "the scenario's earlier XP capture cannot discharge the terminal core proof"
    );
    shots.lock().unwrap().mark_written("core-pass");
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Requested, Some(&shots),),
        None
    );
    assert!(
        live.passed,
        "full shared core and its capture permit headed PASS"
    );
    watch.clear();

    live.passed = false;
    live.announced_pass = false;
    live.soak = true;
    live.soak_until = Some(Instant::now() + Duration::from_secs(60));
    live.soak_capture = SoakCapture::NotNeeded;
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Written, Some(&shots),),
        None,
        "BUDGET_S soak prints PASS but does not latch exit"
    );
    assert!(!live.passed, "window stays open after proof PASS");
    assert!(live.announced_pass);
    assert!(matches!(
        live.soak_capture,
        SoakCapture::PostPass { ref label, .. } if label == "core-pass-postpass"
    ));
    assert_eq!(
        shots.lock().unwrap().status("core-pass-postpass"),
        ShotStatus::Requested,
        "PASS must enqueue a fresh post-pass checkpoint"
    );
    shots.lock().unwrap().mark_written("core-pass-postpass");
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Written, Some(&shots),),
        None
    );
    assert_eq!(live.soak_capture, SoakCapture::WaitingForFinal);
    live.soak_until = Some(Instant::now() - Duration::from_secs(1));
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Written, Some(&shots),),
        None
    );
    assert!(matches!(
        live.soak_capture,
        SoakCapture::Final { ref label, .. } if label == "core-pass-soak-final"
    ));
    assert!(!live.passed, "final readback must precede exit 0");
    assert_eq!(
        shots.lock().unwrap().status("core-pass-soak-final"),
        ShotStatus::Requested,
        "deadline must enqueue a distinct final readback"
    );
    shots.lock().unwrap().mark_written("core-pass-soak-final");
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Written, Some(&shots),),
        None
    );
    assert_eq!(live.soak_capture, SoakCapture::Complete);
    assert!(live.passed, "exit 0 only after the final readback writes");

    // A failed post-pass readback is a real harness failure, not a
    // successful soak with missing evidence.
    s.core.live_runner().set_terminal_shot_for_test("fail-soak");
    shots.lock().unwrap().mark_written("fail-soak");
    let mut failed_soak = LiveScript {
        name: "script_fail_soak".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: None,
        soak: true,
        soak_until: Some(Instant::now() + Duration::from_secs(60)),
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: None,
        soak_capture: SoakCapture::NotNeeded,
    };
    assert_eq!(
        live_script_tick(&mut failed_soak, &mut s, &ShotStatus::Written, Some(&shots),),
        None
    );
    shots.lock().unwrap().fail_labels(
        &["fail-soak-postpass".to_string()],
        "synthetic readback failure",
    );
    let error = live_script_tick(&mut failed_soak, &mut s, &ShotStatus::Written, Some(&shots))
        .expect("failed post-pass readback must fail the soak");
    assert!(error.contains("soak checkpoint") && error.contains("synthetic"));
    assert!(failed_soak.failed.is_some());

    // FAIL: a never-satisfiable arm after one post-dispatch game tick.
    let mut runner = frontend_core::test_support::live::failing_runner_for_test("f", None);
    let mut client = script_client();
    tick_scenario_runner_for_test(&mut runner, &mut client);
    client.bump_gens(ServerProt::PLAYER_INFO);
    tick_scenario_runner_for_test(&mut runner, &mut client);
    s.core.live_runner().install(runner);
    assert_eq!(
        s.core.live_runner().status(),
        Some(frontend_core::live::RunnerStatus::Failed)
    );
    let mut live = LiveScript {
        name: "script_f".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: None,
        soak: false,
        soak_until: None,
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: None,
        soak_capture: SoakCapture::NotNeeded,
    };
    // No terminal shot armed: the FAIL returns immediately.
    let msg = live_script_tick(&mut live, &mut s, &ShotStatus::Missing, None)
        .expect("FAIL returns the message");
    assert!(msg.contains("not seen within 1 game tick"), "msg: {msg}");
    assert!(live.failed.is_some());
}

/// A terminal-shot FAIL holds the exit until the shot writes (or the
/// drain lapses): the first frame returns `None` (the request landed
/// after `pump_shots` ran), the write frame returns the message.
#[test]
fn live_script_tick_holds_a_terminal_shot_fail_until_the_shot_writes() {
    let mut s = crate::session::Session::new();
    let mut runner =
        frontend_core::test_support::live::failing_runner_for_test("f", Some("t-fail"));
    let mut client = script_client();
    tick_scenario_runner_for_test(&mut runner, &mut client);
    client.bump_gens(ServerProt::PLAYER_INFO);
    tick_scenario_runner_for_test(&mut runner, &mut client);
    s.core.live_runner().install(runner);
    assert_eq!(
        s.core.live_runner().status(),
        Some(frontend_core::live::RunnerStatus::Failed)
    );
    let mut live = LiveScript {
        name: "nav_full".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: None,
        soak: false,
        soak_until: None,
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: None,
        soak_capture: SoakCapture::NotNeeded,
    };
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Requested, None),
        None,
        "the first FAIL frame holds so the shot can land"
    );
    assert!(live.drain_started.is_some());
    // The shot writes on a later frame: the FAIL is returned.
    let msg = live_script_tick(&mut live, &mut s, &ShotStatus::Written, None)
        .expect("FAIL after the shot writes");
    assert!(live.failed.is_some());
    assert!(msg.contains("not seen within 1 game tick"), "msg: {msg}");
}

/// A terminal-shot PASS holds the exit until the shot writes, then
/// latches `passed` so the caller exits 0.
#[test]
fn live_script_tick_holds_a_terminal_shot_pass_until_the_shot_writes() {
    let mut s = crate::session::Session::new();
    let mut runner =
        frontend_core::test_support::live::passing_runner_for_test("t", Some("t-pass"), None);
    let mut client = script_client();
    tick_scenario_runner_for_test(&mut runner, &mut client);
    client.bump_gens(client::io::ServerProt::UPDATE_RUNENERGY);
    tick_scenario_runner_for_test(&mut runner, &mut client);
    tick_scenario_runner_for_test(&mut runner, &mut client);
    s.core.live_runner().install(runner);
    assert_eq!(
        s.core.live_runner().status(),
        Some(frontend_core::live::RunnerStatus::Passed)
    );
    let mut live = LiveScript {
        name: "script_t".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: None,
        soak: false,
        soak_until: None,
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: None,
        soak_capture: SoakCapture::NotNeeded,
    };
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Requested, None),
        None,
        "the first PASS frame holds so the shot can land"
    );
    assert!(!live.passed);
    assert!(live.drain_started.is_some());
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Written, None),
        None
    );
    assert!(live.passed, "PASS after the shot writes; caller exits 0");

    live.passed = false;
    live.failed = None;
    live.announced_pass = false;
    live.drain_started = Some(Instant::now() - TERMINAL_SHOT_DRAIN);
    let error = live_script_tick(&mut live, &mut s, &ShotStatus::Requested, None)
        .expect("PASS with a missing terminal shot must fail after the drain bound");
    assert!(error.contains("terminal shot"), "error: {error}");
    assert!(error.contains("not written"), "error: {error}");
    assert!(live.failed.is_some(), "the missing capture latches failure");
}

#[test]
fn terminal_shot_drain_accepts_a_write_from_an_earlier_core_pending_frame() {
    let mut live = LiveScript {
        name: "script_t".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: None,
        soak: false,
        soak_until: None,
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: None,
        soak_capture: SoakCapture::NotNeeded,
    };
    assert_eq!(
        super::hold_terminal_shot(
            &mut live,
            Some("t-pass"),
            &crate::window::ShotStatus::Written,
        ),
        Ok(false)
    );
    assert!(live.drain_started.is_none());
}

#[cfg(feature = "render-test-hooks")]
#[test]
fn typed_capture_refusals_fail_terminal_pair_and_soak_drains_without_waiting() {
    const CHILD: &str = "PANEL_CAPTURE_FIXTURE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(
            std::env::current_exe().expect("current panel test executable"),
        )
        .args([
            "--exact",
            "app::tests::typed_capture_refusals_fail_terminal_pair_and_soak_drains_without_waiting",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .expect("run isolated typed capture refusal test");
        assert!(
            output.status.success(),
            "typed capture fixture child failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .contains("typed capture fixture child completed"),
            "the exact filter must execute the typed refusal proof",
        );
        return;
    }
    host::render_head::test_hooks::configure_process(
        host::render_head::test_hooks::ProcessFixture {
            grant_ttl: std::time::Duration::from_millis(20),
            quantum: std::time::Duration::from_millis(40),
        },
    )
    .expect("configure this isolated process before host initialization");
    host::render_head::test_hooks::with_process_render_budget(|| ());
    let label = "typed-refusal";
    let refusal = crate::window::CaptureError::Expired;
    let mut shots = crate::window::ShotState::default();
    shots
        .configure_capture_policy(
            std::num::NonZeroUsize::new(4096).unwrap(),
            std::time::Duration::from_secs(30),
        )
        .expect("the explicit fixture enables bounded capture status");
    shots
        .mark_failed_capture(label, refusal)
        .expect("typed refusal has a bounded terminal status");
    let status = super::pair_terminal_shot_status(&shots, &[label.to_owned()]);
    assert_eq!(status, ShotStatus::FailedCapture(refusal));
    let mut live = LiveScript {
        name: "script_typed_refusal".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: None,
        soak: false,
        soak_until: None,
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: None,
        soak_capture: SoakCapture::NotNeeded,
    };
    let error = super::hold_terminal_shot(&mut live, Some(label), &status)
        .expect_err("typed capture refusal must fail before the drain timeout");
    assert!(error.contains(&refusal.to_string()), "{error}");
    assert!(live.drain_started.is_none());
    assert!(!live.passed);

    let session = crate::session::Session::new();
    let shots = frontend_core::lock_order::Mutex::new(shots);
    for final_capture in [false, true] {
        live.soak_capture = if final_capture {
            SoakCapture::Final {
                label: label.to_owned(),
                started: None,
            }
        } else {
            SoakCapture::PostPass {
                label: label.to_owned(),
                started: None,
            }
        };
        let error = super::soak_capture_tick(&mut live, &session, &shots, None)
            .expect_err("typed soak capture refusal must fail immediately");
        assert!(error.contains(&refusal.to_string()), "{error}");
        assert!(matches!(
            live.soak_capture,
            SoakCapture::PostPass { started: None, .. } | SoakCapture::Final { started: None, .. }
        ));
    }
    println!("typed capture fixture child completed");
}

#[test]
fn native_failure_rearms_written_shot_and_waits_for_current_capture() {
    let mut session = crate::session::Session::new();
    session.set_focus_for_test("alice");
    let client = script_client();
    let mut snapshot = api::snapshot::GameSnapshot::new();
    snapshot.rebuild(&client);
    assert!(snapshot.ingame() && snapshot.scene_state() == 2);
    session
        .core
        .publish_test_snapshot("alice", snapshot, nav_planner::WorldState::default());

    let shots = Mutex::new(crate::window::ShotState::default());
    let label = "thiever";
    shots.lock().unwrap().mark_written(label);
    let mut live = LiveScript {
        name: "script_thiever".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: None,
        soak: false,
        soak_until: None,
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: None,
        soak_capture: SoakCapture::NotNeeded,
    };

    live.drain_started = Some(Instant::now() - TERMINAL_SHOT_DRAIN);
    request_native_failure_capture(&mut live, &session, Some(&shots), Some(label));
    assert!(live.native_failure_capture_requested);
    assert!(live.drain_started.is_none(), "re-arm resets the old drain");
    assert_eq!(
        shots.lock().unwrap().status(label),
        ShotStatus::Requested,
        "a prior Written capture must be re-armed"
    );
    assert_eq!(
        hold_script_terminal_shot(
            &mut live,
            &session,
            Some(label),
            &ShotStatus::Written,
            Some(&shots),
        ),
        Ok(true),
        "the stale pre-tick Written status must not exit before the new shot"
    );
    assert!(live.drain_started.is_some());

    shots.lock().unwrap().mark_written(label);
    request_native_failure_capture(&mut live, &session, Some(&shots), Some(label));
    assert_eq!(
        shots.lock().unwrap().status(label),
        ShotStatus::Written,
        "a later failure tick must not re-arm the current capture"
    );
    assert_eq!(
        hold_script_terminal_shot(
            &mut live,
            &session,
            Some(label),
            &ShotStatus::Requested,
            Some(&shots),
        ),
        Ok(false),
        "exit is released only after the current capture is written"
    );
}

#[test]
fn native_failure_missing_scene_cannot_reuse_prior_written_capture() {
    let mut session = crate::session::Session::new();
    session.set_focus_for_test("alice");
    let mut client = script_client();
    client.scene_state = 1;
    let mut snapshot = api::snapshot::GameSnapshot::new();
    snapshot.rebuild(&client);
    session
        .core
        .publish_test_snapshot("alice", snapshot, nav_planner::WorldState::default());
    let shots = Mutex::new(crate::window::ShotState::default());
    shots.lock().unwrap().mark_written("thiever");
    super::enqueue_current_terminal_shot(&session, &shots, "thiever");
    assert_eq!(
        shots.lock().unwrap().status("thiever"),
        ShotStatus::FailedCapture(crate::window::CaptureError::InvalidScene)
    );
    assert!(shots.lock().unwrap().requests.is_empty());
}

#[test]
fn native_failure_receipt_uses_inner_scenario_identity() {
    let evidence_scenario = "thiever";
    assert_eq!(
        script_failure_scenario("script_thiever", Some(evidence_scenario)),
        "thiever"
    );
    assert_eq!(script_failure_scenario("script_thiever", None), "thiever");
}

#[test]
fn pair_terminal_decision_requests_scene2_snapshots_for_both_actors() {
    use std::collections::HashSet;

    let mut s = crate::session::Session::new();
    let cell =
        frontend_core::test_support::live::scenario("nature_crafter_air").expect("paired cell");
    frontend_core::test_support::live::install_scenario_for_test(
        s.core.live_runner(),
        cell,
        &["alice".to_string(), "bob".to_string()],
    );

    let watch = host_play::paired_core::PairWatch::default();
    watch.configure(host_play::paired_core::PairCase::Air, "alice", "bob");
    s.install_paired_core_watch(Some(watch));

    let mut alice_client = script_client();
    let mut alice_player = client::dash3d::ClientPlayer::at(20, 20);
    alice_player.name = Some("NatureMaster".into());
    alice_client.local_player = Some(alice_player);
    let mut snap_a = api::snapshot::GameSnapshot::new();
    snap_a.rebuild(&alice_client);

    let mut bob_client = script_client();
    bob_client.local_player = None;
    let mut snap_b = api::snapshot::GameSnapshot::new();
    snap_b.rebuild(&bob_client);

    assert!(snap_a.ingame() && snap_a.scene_state() == 2);
    assert!(snap_b.ingame() && snap_b.scene_state() == 2);
    s.core
        .publish_test_snapshot("alice", snap_a, nav_planner::WorldState::default());
    s.core
        .publish_test_snapshot("bob", snap_b, nav_planner::WorldState::default());

    let shots = Mutex::new(crate::window::ShotState::default());
    let mut live = LiveScript {
        name: "script_nature_crafter_air".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: None,
        soak: false,
        soak_until: None,
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: Some(Instant::now() - Duration::from_secs(1)),
        soak_capture: SoakCapture::NotNeeded,
    };
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Missing, Some(&shots)),
        None,
        "pair terminal FAIL holds until both actor shots are requested"
    );
    let guard = shots.lock().unwrap();
    assert_eq!(guard.requests.len(), 2, "both actors must be captured");
    let mut actors = HashSet::new();
    let mut payloads = HashSet::new();
    for request in &guard.requests {
        let label = &request.label;
        let actor = request.actor.as_deref().expect("queued actor identity");
        assert!(
            request.snapshot_json.is_empty(),
            "enqueue must defer the scene sidecar until frame acceptance"
        );
        let json = s
            .core
            .with_slot_snapshot(actor, |snapshot| {
                super::bounded_actor_snapshot_json(actor, snapshot, 64 * 1024 * 1024)
            })
            .expect("the actor retains its current snapshot")
            .expect("the accepted sidecar fits the default metadata bound");
        let value: serde_json::Value = serde_json::from_str(&json).expect("snapshot json");
        assert_eq!(value.get("ingame"), Some(&serde_json::Value::Bool(true)));
        assert_eq!(value.get("scene_state"), Some(&serde_json::json!(2)));
        assert_eq!(
            value.get("actor").and_then(|value| value.as_str()),
            Some(actor),
            "accepted sidecar metadata must retain the queued actor identity"
        );
        assert!(
            label.contains(actor),
            "label {label} must name actor {actor}"
        );
        match actor {
            "alice" => {
                assert_eq!(
                    value.pointer("/player/player/actor/name"),
                    Some(&serde_json::json!("NatureMaster")),
                    "observed player name must be retained"
                );
                assert!(
                    value
                        .get("player")
                        .and_then(|player| player.get("name"))
                        .is_none(),
                    "actor metadata must not overwrite or synthesize player.name"
                );
            }
            "bob" => {
                assert_eq!(
                    value.get("player"),
                    Some(&serde_json::Value::Null),
                    "missing-player stays missing"
                );
            }
            other => panic!("unexpected actor {other}"),
        }
        actors.insert(actor.to_string());
        payloads.insert(json);
    }
    assert_eq!(
        actors.len(),
        2,
        "paired headed snapshots must identify two distinct actors"
    );
    assert_eq!(
        payloads.len(),
        2,
        "paired headed snapshots must retain distinct observed payloads"
    );
}

fn dummy_slot() -> crate::session::SlotIo {
    crate::session::SlotIo {
        input: frontend_core::surface::SlotInput::new(),
        pixels: frontend_core::surface::FrameBuf::new(),
    }
}

fn insert_named_scene2(session: &mut crate::session::Session, name: &str, player: Option<&str>) {
    let mut client = script_client();
    match player {
        Some(player_name) => {
            let mut player = client::dash3d::ClientPlayer::at(20, 20);
            player.name = Some(player_name.into());
            client.local_player = Some(player);
        }
        None => client.local_player = None,
    }
    let mut snap = api::snapshot::GameSnapshot::new();
    snap.rebuild(&client);
    assert!(snap.ingame() && snap.scene_state() == 2);
    session
        .core
        .publish_test_snapshot(name, snap, nav_planner::WorldState::default());
}

#[test]
fn accepted_actor_snapshot_json_refuses_before_copy_and_preserves_fields() {
    let snapshot = api::snapshot::GameSnapshot::new();
    let json = super::bounded_actor_snapshot_json("alice", &snapshot, usize::MAX)
        .expect("borrowed snapshot serializes");
    let legacy = super::actor_snapshot_json("alice", &snapshot).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).unwrap(),
        serde_json::from_str::<serde_json::Value>(&legacy).unwrap(),
    );
    let exact = super::bounded_actor_snapshot_json("alice", &snapshot, json.len())
        .expect("exact JSON byte envelope is admitted");
    assert_eq!(exact, json);
    assert!(exact.capacity() <= exact.len());
    assert_eq!(
        super::bounded_actor_snapshot_json("alice", &snapshot, json.len() - 1),
        Err(crate::window::CaptureError::TooLarge),
    );
    assert_eq!(
        super::bounded_actor_snapshot_json(&"a".repeat(257), &snapshot, usize::MAX),
        Err(crate::window::CaptureError::TooLarge),
    );
}

#[test]
fn pump_shots_requires_a_stamped_frame_for_each_pair_actor() {
    let mut state = PanelState::default();
    state.session.core.insert_slot_io("alice", dummy_slot());
    state.session.core.insert_slot_io("bob", dummy_slot());
    state.session.set_focus_for_test("alice");
    insert_named_scene2(&mut state.session, "alice", Some("NatureMaster"));
    insert_named_scene2(&mut state.session, "bob", None);
    {
        let mut shots = state.shot_state.lock().unwrap();
        shots
            .enqueue_bounded_actor_request("air-alice", "alice")
            .expect("first actor request is accepted");
        shots
            .enqueue_bounded_actor_request("air-bob", "bob")
            .expect("second actor request is accepted");
    }

    let serializations = actor_snapshot_serialization_count();
    for upload in [None, Some(("alice".into(), 1)), Some(("bob".into(), 2))] {
        state.last_upload = upload;
        assert_eq!(super::pump_shots(&mut state), 0);
        let shots = state.shot_state.lock().unwrap();
        assert!(
            shots.wanted.is_empty(),
            "a matching legacy upload counter cannot replace a genuine accepted frame"
        );
        assert_eq!(shots.requests.len(), 2);
        assert_eq!(shots.requests[0].actor.as_deref(), Some("alice"));
        assert_eq!(shots.requests[1].actor.as_deref(), Some("bob"));
        assert_eq!(shots.status("air-alice"), ShotStatus::Requested);
        assert_eq!(shots.status("air-bob"), ShotStatus::Requested);
        assert_eq!(
            actor_snapshot_serialization_count(),
            serializations,
            "sidecars cannot be serialized before frame acceptance"
        );
    }
    assert_eq!(
        state.session.focused_name().as_deref(),
        Some("alice"),
        "the second actor cannot overtake the first queued capture"
    );
}

#[test]
fn pump_shots_fails_a_missing_pair_actor_without_deadlocking() {
    let mut state = PanelState::default();
    state
        .shot_state
        .lock()
        .unwrap()
        .enqueue_for_actor(
            "air-ghost".into(),
            "{\"actor\":\"ghost\"}".into(),
            "ghost".into(),
        )
        .expect("missing actor is diagnosed after admission");
    assert_eq!(super::pump_shots(&mut state), 0);
    let shots = state.shot_state.lock().unwrap();
    match shots.status("air-ghost") {
        ShotStatus::Failed(error) => {
            assert!(
                error.contains("not a live slot"),
                "missing actor must fail closed: {error}"
            );
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(shots.requests.is_empty());
    assert!(shots.wanted.is_empty());
}

#[test]
fn pump_shots_does_not_promote_a_presented_actor_that_left_scene2() {
    let mut state = PanelState::default();
    state.session.core.insert_slot_io("alice", dummy_slot());
    state.session.set_focus_for_test("alice");
    state.last_upload = Some(("alice".into(), 1));
    state.session.core.publish_test_snapshot(
        "alice",
        api::snapshot::GameSnapshot::new(),
        nav_planner::WorldState::default(),
    );
    state
        .shot_state
        .lock()
        .unwrap()
        .enqueue_for_actor(
            "air-alice".into(),
            "{\"actor\":\"alice\",\"ingame\":true,\"scene_state\":2}".into(),
            "alice".into(),
        )
        .expect("actor request is accepted before the scene readiness check");
    assert_eq!(super::pump_shots(&mut state), 0);
    let shots = state.shot_state.lock().unwrap();
    assert!(
        shots.wanted.is_empty(),
        "stale scene2 sidecar must not prove a currently offworld actor"
    );
    assert_eq!(shots.status("air-alice"), ShotStatus::Requested);
    assert_eq!(
        shots.requests[0].snapshot_json,
        "{\"actor\":\"alice\",\"ingame\":true,\"scene_state\":2}"
    );
}

fn actor_snapshot_serialization_count() -> u64 {
    super::ACTOR_SNAPSHOT_SERIALIZATIONS.with(|count| count.get())
}

#[test]
fn pump_shots_does_not_serialize_sidecar_without_a_pending_actor_capture() {
    let mut state = PanelState::default();
    state.session.core.insert_slot_io("alice", dummy_slot());
    state.session.set_focus_for_test("alice");
    insert_named_scene2(&mut state.session, "alice", Some("NatureMaster"));
    state.last_upload = Some(("alice".into(), 1));

    let before = actor_snapshot_serialization_count();
    assert_eq!(super::pump_shots(&mut state), 0);
    assert_eq!(
        actor_snapshot_serialization_count(),
        before,
        "ordinary focused scene2 must not serialize a pair sidecar with no actor-tagged request"
    );
    assert!(state.shot_state.lock().unwrap().wanted.is_empty());
    assert!(state.shot_state.lock().unwrap().requests.is_empty());

    state
        .shot_state
        .lock()
        .unwrap()
        .enqueue("manual".into(), "{\"untagged\":true}".into())
        .expect("untagged request is accepted");
    let before = actor_snapshot_serialization_count();
    assert_eq!(super::pump_shots(&mut state), 0);
    assert_eq!(
        actor_snapshot_serialization_count(),
        before,
        "untagged promote must not require pair sidecar serialization"
    );
    {
        let shots = state.shot_state.lock().unwrap();
        assert_eq!(shots.wanted.len(), 1);
        assert_eq!(shots.wanted[0].0, "manual");
        assert_eq!(shots.wanted[0].1, "{\"untagged\":true}");
        assert!(shots.requests.is_empty());
    }
}

#[test]
fn pair_deadline_fails_remaining_queued_actors() {
    let s = crate::session::Session::new();
    let cell =
        frontend_core::test_support::live::scenario("nature_crafter_air").expect("paired cell");
    frontend_core::test_support::live::install_scenario_for_test(
        s.core.live_runner(),
        cell,
        &["alice".to_string(), "bob".to_string()],
    );
    let watch = host_play::paired_core::PairWatch::default();
    watch.configure(host_play::paired_core::PairCase::Air, "alice", "bob");
    s.install_paired_core_watch(Some(watch));

    let shots = Mutex::new(crate::window::ShotState::default());
    shots
        .lock()
        .unwrap()
        .enqueue_for_actor(
            "nature_crafter_air-alice".into(),
            "{}".into(),
            "alice".into(),
        )
        .expect("first pair capture is accepted");
    shots
        .lock()
        .unwrap()
        .enqueue_for_actor("nature_crafter_air-bob".into(), "{}".into(), "bob".into())
        .expect("second pair capture is accepted");
    let mut live = LiveScript {
        name: "script_nature_crafter_air".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: Some(Instant::now() - TERMINAL_SHOT_DRAIN),
        soak: false,
        soak_until: None,
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: None,
        soak_capture: SoakCapture::NotNeeded,
    };
    let error = super::hold_script_terminal_shot(
        &mut live,
        &s,
        Some("nature_crafter_air"),
        &ShotStatus::Missing,
        Some(&shots),
    )
    .expect_err("drain lapse is FAIL");
    assert!(error.contains("not written"), "{error}");
    let guard = shots.lock().unwrap();
    assert!(matches!(
        guard.status("nature_crafter_air-alice"),
        ShotStatus::Failed(_)
    ));
    assert!(matches!(
        guard.status("nature_crafter_air-bob"),
        ShotStatus::Failed(_)
    ));
    assert!(guard.requests.is_empty());
    assert!(guard.wanted.is_empty());
}

#[test]
fn record_presented_upload_ignores_a_failed_take_after_focus_switch() {
    let mut last = Some(("alice".into(), 3));
    super::record_presented_upload(&mut last, "bob".into(), 4, false);
    assert_eq!(last, Some(("alice".into(), 3)));
    super::record_presented_upload(&mut last, "bob".into(), 4, true);
    assert_eq!(last, Some(("bob".into(), 4)));
}

#[cfg(feature = "js")]
fn passed_prereq_runner() -> frontend_core::live::Runner {
    let mut runner = frontend_core::test_support::live::passing_runner_for_test(
        "t",
        Some(host_play::external_loader::PREREQ_SHOT),
        None,
    );
    let mut client = script_client();
    tick_scenario_runner_for_test(&mut runner, &mut client);
    client.bump_gens(client::io::ServerProt::UPDATE_RUNENERGY);
    tick_scenario_runner_for_test(&mut runner, &mut client);
    tick_scenario_runner_for_test(&mut runner, &mut client);
    runner
}

#[cfg(feature = "js")]
fn drive_external_watch_to_capture(watch: &host_play::external_loader::ExternalWatch) {
    use host_play::external_loader::{BONES_COUNT, FROZEN_SHA256, NOTHING_CHANGED, SCRIPT_NAME};
    use std::path::Path;
    let t0 = Instant::now();
    watch.configure(
        "alice",
        PathBuf::from("/tmp/ExampleBot.ts"),
        FROZEN_SHA256.into(),
    );
    watch.note_scene(true, 2);
    watch.note_inventory(t0, "alice", BONES_COUNT, 0);
    watch.note_prereq_passed();
    watch.note_load(
        1,
        SCRIPT_NAME,
        Path::new("/tmp/ExampleBot.ts"),
        "file:/tmp/ExampleBot.ts",
        "compiled-a",
        true,
        false,
    );
    watch.begin_start(t0).unwrap();
    let lines: Vec<String> = (1..=10)
        .map(|i| format!("buried bones (#{i}, +{i} prayer xp total)"))
        .collect();
    watch.note_logs(t0, "alice", &lines);
    watch.note_inventory(t0, "alice", 12, 45);
    let stop = t0 + Duration::from_millis(8);
    watch.request_stop(stop);
    watch.note_logs(
        stop,
        "alice",
        &["BoneBurier stopped — 10 buried, +45 prayer xp".into()],
    );
    watch.note_stop(stop + Duration::from_millis(40), true, false);
    watch.note_reload_unchanged(NOTHING_CHANGED);
    watch.note_reload_changed(
        1,
        true,
        false,
        Path::new("/tmp/ExampleBot.ts"),
        "file:/tmp/ExampleBot.ts",
        "sha-before",
        "sha-after",
        "compiled-a",
        "compiled-b",
        true,
        false,
    );
}

#[cfg(feature = "js")]
fn alice_scene2_session() -> crate::session::Session {
    let mut s = crate::session::Session::new();
    s.core.live_runner().install(passed_prereq_runner());
    let mut client = script_client();
    let mut player = client::dash3d::ClientPlayer::at(20, 20);
    player.name = Some("Alice".into());
    client.local_player = Some(player);
    let mut snap = api::snapshot::GameSnapshot::new();
    snap.rebuild(&client);
    assert!(snap.ingame() && snap.scene_state() == 2);
    s.core
        .publish_test_snapshot("alice", snap, nav_planner::WorldState::default());
    s
}

#[cfg(feature = "js")]
#[test]
fn earlier_fixture_written_cannot_discharge_external_terminal_hold() {
    let mut s = alice_scene2_session();
    let watch = host_play::external_loader::ExternalWatch::default();
    drive_external_watch_to_capture(&watch);
    s.install_external_core_watch(Some(watch));

    let shots = Mutex::new(crate::window::ShotState::default());
    shots
        .lock()
        .unwrap()
        .mark_written(host_play::external_loader::PREREQ_SHOT);

    let mut live = LiveScript {
        name: "script_external_loader".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: None,
        soak: false,
        soak_until: None,
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: None,
        soak_capture: SoakCapture::NotNeeded,
    };
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Written, Some(&shots)),
        None,
        "prereq Written must not latch PASS before the post-run shot"
    );
    assert!(!live.passed);
    assert_eq!(
        shots
            .lock()
            .unwrap()
            .status(host_play::external_loader::TERMINAL_SHOT),
        ShotStatus::Requested
    );

    shots
        .lock()
        .unwrap()
        .mark_written(host_play::external_loader::TERMINAL_SHOT);
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Written, Some(&shots)),
        None
    );
    assert!(
        live.passed,
        "PASS only after the external terminal shot writes"
    );
}

#[cfg(feature = "js")]
#[test]
fn missing_external_terminal_shot_fails_after_drain() {
    let mut s = alice_scene2_session();
    let watch = host_play::external_loader::ExternalWatch::default();
    drive_external_watch_to_capture(&watch);
    s.install_external_core_watch(Some(watch));

    let shots = Mutex::new(crate::window::ShotState::default());
    shots
        .lock()
        .unwrap()
        .mark_written(host_play::external_loader::PREREQ_SHOT);

    let mut live = LiveScript {
        name: "script_external_loader".into(),
        passed: false,
        failed: None,
        last_step: None,
        drain_started: None,
        soak: false,
        soak_until: None,
        announced_pass: false,
        native_failure_capture_requested: false,
        clean_stop_capture_requested: false,
        core_deadline: None,
        soak_capture: SoakCapture::NotNeeded,
    };
    assert_eq!(
        live_script_tick(&mut live, &mut s, &ShotStatus::Written, Some(&shots)),
        None
    );
    live.drain_started = Some(Instant::now() - TERMINAL_SHOT_DRAIN);
    let error = live_script_tick(&mut live, &mut s, &ShotStatus::Written, Some(&shots))
        .expect("missing external shot is FAIL");
    assert!(error.contains("external_loader terminal"), "{error}");
    assert!(error.contains("not written"), "{error}");
    assert!(live.failed.is_some());
    assert!(!live.passed);
}

#[test]
fn pump_shots_marks_completion_only_after_the_png_and_snapshot_pair_write() {
    let _guard = crate::test_support::imgui_context_guard();
    let deadline = Instant::now() + Duration::from_secs(10);
    let permit = client::render::backend::ReadbackBudget::process()
        .try_acquire(
            client::render::backend::CaptureGeometry::new(1, 1),
            deadline,
        )
        .expect("the writer fixture owns the actual bounded readback permit");
    let dir = TestDir::new("shot-pump");

    let mut state = PanelState {
        shot_dir: Some(dir.to_path_buf()),
        ..PanelState::default()
    };
    state
        .shot_state
        .lock()
        .unwrap()
        .done
        .push(crate::window::ShotCapture {
            label: "gnome_chop".into(),
            snapshot_json: "{\"scene\":2}".into(),
            paint_sequence: 0,
            actor_stamp: None,
            readback_permit: Some(permit),
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 255],
            #[cfg(feature = "render-diagnostics")]
            pixel_roi: None,
        });

    assert_eq!(super::pump_shots(&mut state), 0);
    assert_eq!(
        state.shot_state.lock().unwrap().status("gnome_chop"),
        ShotStatus::WritePending,
        "queued output must not be reported as written"
    );
    let mut written = 0;
    while state.shot_write.is_some() {
        assert!(Instant::now() < deadline, "bounded output must complete");
        written += super::pump_shots(&mut state);
        std::thread::yield_now();
    }
    assert_eq!(written, 1);
    assert_eq!(
        state.shot_state.lock().unwrap().status("gnome_chop"),
        ShotStatus::Written
    );
    let mut extensions = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| {
            entry
                .unwrap()
                .path()
                .extension()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect::<Vec<_>>();
    extensions.sort();
    assert_eq!(extensions, ["json", "png"]);
}

#[cfg(feature = "scenario-luau")]
#[test]
fn file_capture_keeps_the_accepted_tick_across_readback_and_write() {
    let _guard = crate::test_support::imgui_context_guard();
    let deadline = Instant::now() + Duration::from_secs(10);
    let permit = client::render::backend::ReadbackBudget::process()
        .try_acquire(
            client::render::backend::CaptureGeometry::new(1, 1),
            deadline,
        )
        .expect("the file capture owns the bounded readback permit");
    let dir = TestDir::new("file-shot-tick");
    let mut state = PanelState {
        shot_dir: Some(dir.to_path_buf()),
        ..PanelState::default()
    };
    state.session.core.insert_slot_io("alice", dummy_slot());
    state.session.set_focus_for_test("alice");
    let publish = |state: &mut PanelState, session, tick| {
        let mut snapshot = api::snapshot::GameSnapshot::new();
        snapshot.reset_session(client::client::ClientGens {
            session,
            ..Default::default()
        });
        snapshot.seed_ingame(2);
        snapshot.seed_tick(tick);
        state.session.core.publish_test_snapshot(
            "alice",
            snapshot,
            nav_planner::WorldState::default(),
        );
    };
    publish(&mut state, 7, 10);
    let frame = super::FilePresentedFrame {
        request_id: 1,
        generation: 3,
        session: 7,
        tick: 10,
    };
    state.file_presented = Some(frame);
    state.last_upload = Some(("alice".into(), frame.generation));
    let snapshot_json = state
        .session
        .core
        .with_slot_snapshot("alice", |snapshot| {
            super::bounded_actor_snapshot_json("alice", snapshot, 64 * 1024 * 1024)
        })
        .unwrap()
        .unwrap();

    publish(&mut state, 7, 11);
    assert!(
        super::file_capture_is_current(&state, "alice", &frame),
        "a tick after acceptance must not invalidate the held readback"
    );
    state
        .shot_state
        .lock()
        .unwrap()
        .done
        .push(crate::window::ShotCapture {
            label: "file-tick".into(),
            snapshot_json,
            paint_sequence: 0,
            actor_stamp: None,
            readback_permit: Some(permit),
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 255],
            #[cfg(feature = "render-diagnostics")]
            pixel_roi: None,
        });
    assert_eq!(super::pump_async_shot_output(&mut state), 0);
    assert_eq!(
        state.shot_state.lock().unwrap().status("file-tick"),
        ShotStatus::WritePending
    );

    publish(&mut state, 7, 12);
    let mut written = 0;
    while state.shot_write.is_some() {
        assert!(Instant::now() < deadline, "bounded output must complete");
        assert!(
            super::file_capture_is_current(&state, "alice", &frame),
            "a tick during PNG writing must not invalidate the accepted frame"
        );
        written += super::pump_async_shot_output(&mut state);
        std::thread::yield_now();
    }
    assert_eq!(written, 1);
    assert_eq!(
        state.shot_state.lock().unwrap().status("file-tick"),
        ShotStatus::Written
    );
    let paths = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    assert_eq!(paths.len(), 2);
    assert!(paths
        .iter()
        .any(|path| path.extension().is_some_and(|ext| ext == "png")));
    let sidecar = paths
        .iter()
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(sidecar).unwrap()).unwrap();
    assert_eq!(saved["actor"], "alice");
    assert_eq!(saved["tick"], frame.tick);

    state.last_upload = Some(("alice".into(), frame.generation + 1));
    assert!(!super::file_capture_is_current(&state, "alice", &frame));
    state.last_upload = Some(("alice".into(), frame.generation));
    state.file_presented = None;
    assert!(!super::file_capture_is_current(&state, "alice", &frame));
    state.file_presented = Some(frame);
    publish(&mut state, 8, 12);
    assert!(!super::file_capture_is_current(&state, "alice", &frame));
}

fn st(name: &str, ingame: bool, scene: i32) -> host_play::SlotStatus {
    host_play::SlotStatus {
        username: name.into(),
        ingame,
        scene_state: scene,
        ..Default::default()
    }
}
fn status_buf(rows: impl IntoIterator<Item = host_play::SlotStatus>) -> frontend_core::StatusBuf {
    frontend_core::StatusBuf::from_rows_for_test(rows)
}

fn live_at(started: Instant) -> LiveNull {
    LiveNull {
        started,
        saw_scene2: false,
        passed: false,
    }
}

#[test]
fn live_null_tick_waits_until_two_scene2() {
    let mut live = live_at(Instant::now());
    let statuses = status_buf([st("test", true, 1), st("test2", false, 0)]);
    assert_eq!(live_null_tick(&mut live, &statuses), None);
    assert!(!live.saw_scene2);
}

#[test]
fn live_null_tick_timeout_before_scene2() {
    let mut live = live_at(Instant::now() - Duration::from_secs(120));
    let statuses = status_buf([st("test", true, 2)]);
    let err = live_null_tick(&mut live, &statuses).expect("timeout");
    assert!(err.contains("1/2"), "{err}");
    assert!(err.contains("120s"), "{err}");
}

#[test]
fn live_null_tick_passes_at_scene2_without_freeze() {
    let mut live = live_at(Instant::now());
    let scene2 = status_buf([st("test", true, 2), st("test2", true, 2)]);
    assert_eq!(live_null_tick(&mut live, &scene2), None);
    assert!(live.passed);
    assert!(live.saw_scene2);
    assert_eq!(live_null_tick(&mut live, &scene2), None, "stay passed");
}

fn stress_at(started: Instant) -> LiveStress {
    LiveStress {
        started,
        last_announced: 0,
        passed: false,
        name: "stress50",
        host: "127.0.0.1".into(),
        port: 43594,
    }
}

fn ready_n(n: usize) -> Vec<host_play::SlotStatus> {
    (0..n).map(|i| st(&format!("s{i:02}"), true, 2)).collect()
}

#[test]
fn live_stress_tick_announces_1_10_50_and_stays_passed() {
    let mut live = stress_at(Instant::now());
    assert_eq!(live_stress_tick(&mut live, &status_buf(Vec::new())), None);
    assert_eq!(live.last_announced, 0);
    assert!(!live.passed);

    assert_eq!(live_stress_tick(&mut live, &status_buf(ready_n(1))), None);
    assert_eq!(live.last_announced, 1);
    assert!(!live.passed);

    assert_eq!(live_stress_tick(&mut live, &status_buf(ready_n(10))), None);
    assert_eq!(live.last_announced, 10);
    assert!(!live.passed);

    assert_eq!(live_stress_tick(&mut live, &status_buf(ready_n(50))), None);
    assert_eq!(live.last_announced, 50);
    assert!(live.passed);
    assert_eq!(
        live_stress_tick(&mut live, &status_buf(ready_n(50))),
        None,
        "stay passed"
    );
    assert!(live.passed);
}

#[test]
fn live_stress_tick_timeout_before_50() {
    let mut live = stress_at(Instant::now() - Duration::from_secs(600));
    let err = live_stress_tick(&mut live, &status_buf(ready_n(1))).expect("timeout");
    assert_eq!(err, "live stress50: 1/50 up after 600s");
    assert!(!live.passed);
    assert_eq!(live.last_announced, 1);
}

#[test]
fn live_stress_tick_full_name_in_timeout() {
    let mut live = LiveStress {
        started: Instant::now() - Duration::from_secs(600),
        last_announced: 0,
        passed: false,
        name: "stress50_full",
        host: "127.0.0.1".into(),
        port: 43594,
    };
    let err = live_stress_tick(&mut live, &status_buf(ready_n(1))).expect("timeout");
    assert_eq!(err, "live stress50_full: 1/50 up after 600s");
}

#[test]
fn live_stress_tick_counts_full_clients_up() {
    let mut live = stress_at(Instant::now());
    // Every member is a full Client: "up" requires scene 2, so loading
    // slots do not count toward the 50.
    let mut rows = vec![st("s00", true, 2)];
    for i in 1..50 {
        rows.push(st(&format!("s{i:02}"), true, 1));
    }
    assert_eq!(
        live_stress_tick(&mut live, &status_buf(rows.iter().cloned())),
        None
    );
    assert!(!live.passed, "49 loading Clients are not 50 up");
    assert_eq!(live.last_announced, 1);
    for r in rows.iter_mut() {
        r.scene_state = 2;
    }
    assert_eq!(
        live_stress_tick(&mut live, &status_buf(rows.iter().cloned())),
        None
    );
    assert!(live.passed, "50 scene-2 Clients pass");
    assert_eq!(live.last_announced, 50);
}

#[test]
fn panel_heading_toggle_hides_status_section() {
    use crate::ui_state::{panel_section_visible, set_panel_section_visible, PanelUiState};
    let mut ui = PanelUiState::default();
    assert!(panel_section_visible(&ui, "status"));
    set_panel_section_visible(&mut ui, "status", false);
    assert!(!panel_section_visible(&ui, "status"));
}

#[test]
fn parameters_and_script_prefs_share_show_parameters_rail() {
    use crate::ui_state::{panel_section_visible, set_panel_section_visible, PanelUiState};
    let mut ui = PanelUiState::default();
    assert!(!ui.show_parameters_rail);
    set_panel_section_visible(&mut ui, "parameters", true);
    assert!(ui.show_parameters_rail);
    assert!(panel_section_visible(&ui, "parameters"));
    ui.show_parameters_rail = false;
    assert!(!panel_section_visible(&ui, "parameters"));
}

/// File-loaded cards have empty description/tags. A trailing
/// SetCursorScreenPos after the badge used to EndChild past CursorMaxPos
/// and abort ErrorCheckUsingSetCursorPosToExtendParentBoundaries
/// (panel-play SIGABRT on Browse, window `##scard-File-trade_bot`).
#[cfg(feature = "js")]
#[test]
fn browse_file_card_without_desc_does_not_assert_on_endchild() {
    let _guard = crate::test_support::imgui_context_guard();
    let iso = frontend_core::test_support::IsolatedStores::enter("browse-scard-assert");
    let path = iso.dir().join("trade_bot.js");
    std::fs::write(
        &path,
        "export default class TradeBot extends LoopingBot { loop() {} }\n",
    )
    .unwrap();
    let mut s = crate::session::Session::new();
    s.scripts.use_library_at(
        frontend_core::test_support::scripts::catalogue_references_at(&iso.dir().join("state")),
        iso.dir().join("js-cache"),
    );
    s.load_script_file(&path);
    assert_eq!(s.error, None, "load: {:?}", s.error);
    assert_eq!(
        s.scripts
            .card_snapshot(CardSource::File, "trade_bot")
            .unwrap()
            .description(),
        "",
        "File cards have no registry description — this is the abort path"
    );
    s.script_browse_open = true;
    let mut ctx = crate::test_support::imgui_context();
    // AUTO_RESIZE_Y measures on frame 1 and applies on frame 2.
    for _ in 0..3 {
        ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new([900.0, 700.0], 1.0 / 60.0)
                .renderer_has_textures(),
        );
        {
            let ui = ctx.frame();
            super::browse_window(ui, &mut s);
        }
        ctx.render();
    }
}

fn chooser_frame(ctx: &mut dear_imgui_rs::Context, session: &mut crate::session::Session) {
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([900.0, 700.0], 1.0 / 60.0).renderer_has_textures(),
    );
    {
        let ui = ctx.frame();
        super::chooser_window(ui, session, None);
    }
    ctx.render();
}

/// A profile editor text field is focused and being typed in when the
/// operator opens another profile: the switch waits for the Discard / Keep
/// prompt, and after discarding the next keystroke must not write the
/// previous profile's text into the new one's field.
#[test]
fn switching_the_edit_target_resets_a_focused_text_field() {
    let _guard = crate::test_support::imgui_context_guard();
    let dir = TestDir::new("chooser-switch-focused");
    let mut session = crate::session::Session::new();
    let mut vault =
        frontend_core::test_support::VaultFixture::create(&dir.join("vault"), "test-passphrase-01");
    for (name, pass, uid) in [("Hans", "hpass", 43), ("aindniK", "kpass", 42)] {
        vault.put(frontend_core::test_support::FixtureProfile::new(name, pass).uid(uid));
    }
    frontend_core::test_support::session::install_vault(&mut session.core, vault);
    session.begin_edit_profile(Some("Hans"));
    let mut ctx = crate::test_support::imgui_context();
    chooser_frame(&mut ctx, &mut session);
    chooser_frame(&mut ctx, &mut session);
    // Tab into the form until one of its text fields is being edited.
    for _ in 0..40 {
        if ctx.io().want_text_input() {
            break;
        }
        ctx.io_mut().add_key_event(dear_imgui_rs::Key::Tab, true);
        chooser_frame(&mut ctx, &mut session);
        ctx.io_mut().add_key_event(dear_imgui_rs::Key::Tab, false);
        chooser_frame(&mut ctx, &mut session);
    }
    ctx.io_mut().add_input_character('X');
    chooser_frame(&mut ctx, &mut session);
    assert!(
        session.profile_editor.draft().username().contains('X')
            || session
                .profile_editor
                .draft()
                .password_for_test()
                .contains('X'),
        "typing reaches a credentials field"
    );

    // The dirty draft holds the switch for the prompt.
    session.begin_edit_profile(Some("aindniK"));
    assert_eq!(
        session
            .profile_editor
            .pending()
            .map(|switch| switch.target()),
        Some("aindniK")
    );
    assert!(
        session.profile_editor.draft().username().contains('X')
            || session
                .profile_editor
                .draft()
                .password_for_test()
                .contains('X'),
        "the unconfirmed switch rewrites nothing"
    );
    chooser_frame(&mut ctx, &mut session);
    session.confirm_pending_edit_switch();
    chooser_frame(&mut ctx, &mut session);
    ctx.io_mut().add_input_character('Y');
    chooser_frame(&mut ctx, &mut session);
    chooser_frame(&mut ctx, &mut session);
    assert_eq!(
        (
            session.profile_editor.draft().username(),
            session.profile_editor.draft().password_for_test()
        ),
        ("aindniK", "kpass")
    );
}

/// The profile form draws the Survival and supplies section with the
/// Cure poison row and the saved value's label. This frame test is the
/// headless stand-in for a headed capture: it builds the real chooser
/// window through ImGui and reads back every text item it drew.
#[test]
fn profile_form_draws_the_survival_section() {
    let _guard = crate::test_support::imgui_context_guard();
    let dir = TestDir::new("chooser-survival-section");
    let mut session = crate::session::Session::new();
    let mut vault =
        frontend_core::test_support::VaultFixture::create(&dir.join("vault"), "test-passphrase-01");
    vault.put(frontend_core::test_support::FixtureProfile::new("Hans", "hpass").uid(43));
    frontend_core::test_support::session::install_vault(&mut session.core, vault);
    session.begin_edit_profile(Some("Hans"));
    let mut ctx = crate::test_support::imgui_context();
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    for _ in 0..2 {
        ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new([900.0, 700.0], 1.0 / 60.0)
                .renderer_has_textures(),
        );
        {
            let ui = ctx.frame();
            ui.log_to_clipboard(0u32);
            super::chooser_window(ui, &mut session, None);
            ui.log_finish();
        }
        ctx.render();
    }
    let text = drawn.0.take();
    assert!(
        text.contains("Survival and supplies"),
        "the section heading draws:\n{text}"
    );
    assert!(text.contains("Cure poison"), "the row draws:\n{text}");
    assert!(
        text.contains("When needed: drink for health in combat or protected walks"),
        "the saved default's label draws:\n{text}"
    );
}

/// Every text item one ImGui frame drew, read back from ImGui's own text
/// log (`LogToClipboard` finishes into this clipboard backend): one line
/// per row, same-row items joined by a space, buttons as `[ label ]`.
#[derive(Clone, Default)]
struct DrawnText(std::rc::Rc<std::cell::RefCell<String>>);

impl dear_imgui_rs::ClipboardBackend for DrawnText {
    fn get(&mut self) -> Option<String> {
        None
    }

    fn set(&mut self, value: &str) {
        value.clone_into(&mut self.0.borrow_mut());
    }
}

/// The ImGui id of the window `name`, or `None` before its first frame.
fn imgui_window_id(name: &str) -> Option<dear_imgui_rs::sys::ImGuiID> {
    use std::ffi::CString;

    let name = CString::new(name).unwrap();
    // SAFETY: the caller binds the frame's context; the name outlives the call.
    let window = unsafe { dear_imgui_rs::sys::igFindWindowByName(name.as_ptr()) };
    if window.is_null() {
        None
    } else {
        // SAFETY: `window` is alive for the bound context's frame.
        Some(unsafe { (*window).ID })
    }
}

/// The id `label` gets under `seed` (a window's or popup's id-stack top).
fn imgui_item_id(label: &str, seed: dear_imgui_rs::sys::ImGuiID) -> dear_imgui_rs::sys::ImGuiID {
    use std::ffi::CString;

    let label = CString::new(label).unwrap();
    // SAFETY: pure hashing over a NUL-terminated label.
    unsafe { dear_imgui_rs::sys::igGetIDWithSeed_Str(label.as_ptr(), std::ptr::null(), seed) }
}

/// One real frame of the panel's Guardian policy control. `activate` queues
/// an ImGui item activation (the operator's click path) before the control
/// draws; the frame's drawn text is appended to `drawn`. Returns the
/// control's own changed flag.
fn guardian_policy_frame(
    ctx: &mut dear_imgui_rs::Context,
    policy: &mut frontend_core::GuardianPolicy,
    activate: Option<dear_imgui_rs::sys::ImGuiID>,
) -> bool {
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([600.0, 320.0], 1.0 / 60.0).renderer_has_textures(),
    );
    let changed;
    {
        let ui = ctx.frame();
        ui.log_to_clipboard(0u32);
        changed = ui
            .window("guardian-policy")
            .size([420.0, 220.0], dear_imgui_rs::Condition::Always)
            .build(|| {
                if let Some(id) = activate {
                    // SAFETY: the frame's context is bound; the id names an
                    // item the control draws later this frame or the popup
                    // draws it, and Dear ImGui queues the activation for the
                    // next frame.
                    unsafe { dear_imgui_rs::sys::igActivateItemByID(id) };
                }
                super::random_event_policy_combo(ui, "river troll", policy)
            })
            .unwrap_or(false);
        ui.log_finish();
    }
    ctx.render();
    changed
}

/// The panel's policy control is the real combo widget: exactly Flee and
/// Fight are listed, a saved Fight stays visible and saved, and picking
/// either choice applies through the widget (Fight is selectable).
#[test]
fn guardian_policy_combo_offers_two_choices_and_applies_both() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = crate::test_support::imgui_context();
    ctx.io_mut()
        .set_backend_flags(BackendFlags::RENDERER_HAS_TEXTURES);
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());

    // A previously saved Fight is shown and stays saved.
    let mut policy = frontend_core::GuardianPolicy::Fight;
    assert!(!guardian_policy_frame(&mut ctx, &mut policy, None));
    let text = drawn.0.take();
    assert!(
        text.contains("Fight") && !text.contains("not available"),
        "a saved Fight stays visible and selectable:\n{text}"
    );
    assert!(!text.contains("Ignore"), "no Ignore label draws:\n{text}");
    assert_eq!(policy, frontend_core::GuardianPolicy::Fight);

    let window = imgui_window_id("guardian-policy").expect("the policy window drew");
    let combo = imgui_item_id("##random-event-policy-river troll", window);

    // Opening the combo is the control's own activation path.
    guardian_policy_frame(&mut ctx, &mut policy, Some(combo));
    guardian_policy_frame(&mut ctx, &mut policy, None);
    guardian_policy_frame(&mut ctx, &mut policy, None);
    let opened = drawn.0.take();
    assert!(
        opened.matches("Fight").count() == 2,
        "the saved preview plus exactly one Fight option:\n{opened}"
    );
    assert!(opened.contains("Flee"), "the Flee option draws:\n{opened}");
    assert!(
        !opened.contains("Ignore"),
        "no Ignore option draws:\n{opened}"
    );

    // Picking Flee applies. Dear ImGui draws a combo's open list in the
    // recycled `##Combo_<depth>` popup window; this control has one combo,
    // at depth 0.
    let popup = imgui_window_id("##Combo_00").expect("the combo popup drew");
    let flee = imgui_item_id("Flee", popup);
    guardian_policy_frame(&mut ctx, &mut policy, Some(flee));
    let changed = guardian_policy_frame(&mut ctx, &mut policy, None);
    assert!(changed, "the frame reports the applied choice");
    assert_eq!(policy, frontend_core::GuardianPolicy::Flee);
    drawn.0.take();

    // Reopening shows the current Flee; picking Fight applies too.
    guardian_policy_frame(&mut ctx, &mut policy, Some(combo));
    guardian_policy_frame(&mut ctx, &mut policy, None);
    guardian_policy_frame(&mut ctx, &mut policy, None);
    drawn.0.take();
    let popup = imgui_window_id("##Combo_00").expect("the combo popup drew again");
    let fight = imgui_item_id("Fight", popup);
    guardian_policy_frame(&mut ctx, &mut policy, Some(fight));
    let changed = guardian_policy_frame(&mut ctx, &mut policy, None);
    assert!(changed, "the Fight choice is accepted by the control");
    assert_eq!(policy, frontend_core::GuardianPolicy::Fight);
}

fn draw_status_detail(detail: &frontend_core::SlotDetail, walk: &str, mem: &str) -> String {
    let mut ctx = crate::test_support::imgui_context();
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([500.0, 400.0], 1.0 / 60.0).renderer_has_textures(),
    );
    {
        let ui = ctx.frame();
        ui.log_to_clipboard(0u32);
        ui.window("status")
            .build(|| super::status_detail_rows(ui, detail, walk, mem));
        ui.log_finish();
    }
    ctx.render();
    drawn.0.take()
}

#[test]
fn script_prefs_labels_wrap_inside_the_normal_and_narrow_window() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    let mut label_text = String::new();
    let labels = [
        "Raw fish to cook",
        "Fire ground search radius",
        "Bank stand tile",
        "Range stand tile",
        "Openable obstacles",
        "Cook surface search radius",
    ];
    for width in [360.0, 220.0] {
        for _ in 0..2 {
            ctx.prepare_frame(
                dear_imgui_rs::FramePrepareOptions::new([800.0, 900.0], 1.0 / 60.0)
                    .renderer_has_textures(),
            );
            {
                let ui = ctx.frame();
                ui.log_to_clipboard(0u32);
                ui.window("Script prefs labels")
                    .size([width, 800.0], dear_imgui_rs::Condition::Always)
                    .build(|| {
                        let left = ui.cursor_screen_pos()[0];
                        let right = left + ui.content_region_avail()[0];
                        for label in labels {
                            let schema = frontend_core::test_support::scripts::TestSchema::setting(
                                "field",
                                "string",
                                None,
                                Some(label),
                                &[],
                            );
                            super::script_parameter_label(
                                ui,
                                schema.schema_ref().get("field").unwrap(),
                                &mut label_text,
                            );
                            assert!(
                                ui.item_rect_min()[0] >= left - 0.5
                                    && ui.item_rect_max()[0] <= right + 0.5,
                                "{label} exceeds the {width}-pixel window"
                            );
                        }
                    });
                ui.log_finish();
            }
            ctx.render();
        }
        let text = drawn.0.take();
        for label in labels {
            assert!(
                text.contains(label),
                "the full label must be readable: {label}"
            );
        }
    }
}

#[test]
fn script_section_discloses_only_the_selected_quester_queue() {
    let _guard = crate::test_support::imgui_context_guard();
    let dir = TestDir::new("quester-start-zone-disclosure");
    let mut session = crate::session::Session::new();
    let mut vault =
        frontend_core::test_support::VaultFixture::create(&dir.join("vault"), "test-passphrase-01");
    let compiled_settings = serde_json::json!({
        "schema_version": 3,
        "values": {
            "quests": ["arthur"],
            "include_draft_guides": true
        }
    })
    .as_object()
    .unwrap()
    .clone();
    vault.put(frontend_core::test_support::session::with_settings_bag(
        frontend_core::test_support::FixtureProfile::new("alice", "pw").uid(1),
        &format!(
            "compiled:{}",
            frontend_core::scripts::CompiledCardId::QUESTER.as_str()
        ),
        compiled_settings,
    ));
    frontend_core::test_support::session::install_vault(&mut session.core, vault);
    session.set_focus_for_test("alice");
    session.script_sel = Some(ScriptChoice::compiled(
        frontend_core::scripts::CompiledCardId::QUESTER,
    ));
    session
        .ui
        .collapsed
        .entry("alice".into())
        .or_default()
        .insert("script".into(), false);

    let mut ctx = dock_host_context();
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([1600.0, 1600.0], 1.0 / 60.0)
            .renderer_has_textures(),
    );
    {
        let ui = ctx.frame();
        ui.log_to_clipboard(0u32);
        ui.window("Selected Quester zone disclosure")
            .size([1400.0, 1500.0], dear_imgui_rs::Condition::Always)
            .build(|| super::script_section(ui, &mut session));
        ui.log_finish();
    }
    ctx.render();

    let text = drawn.0.take();
    assert!(text.contains("Start zone scope"), "{text}");
    assert!(
        text.contains("Merlin's Crystal (arthur) · stage arthur:3"),
        "{text}"
    );
    assert!(
        text.contains("Keep Le Faye Renegade Knight (2773,3399,0)"),
        "{text}"
    );
    assert!(
        text.contains("Cross the keep's ground floor to reach Sir Mordred."),
        "{text}"
    );
    assert!(
        !text.contains("Prince Ali Rescue"),
        "only the selected Arthur queue is disclosed: {text}"
    );
    let disclosure = text.find("Start zone scope").unwrap();
    let start_button = text.rfind("[ Start ]").expect("the Start control is drawn");
    assert!(
        disclosure < start_button,
        "zone consent appears before Start: {text}"
    );
}

#[test]
fn script_prefs_draw_number_bounds_and_invalid_text_at_the_field() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    let mut session = crate::session::Session::new();
    let selection = ScriptChoice::loaded(CardSource::Catalog, "CookBot");
    let mut schema = frontend_core::test_support::scripts::TestSchema::setting(
        "leashRadius",
        "number",
        Some("12"),
        Some("Cook surface search radius"),
        &[],
    );
    schema.set_min("2").set_max("20");
    let bag = serde_json::Map::from_iter([("leashRadius".into(), serde_json::json!(12))]);
    for step in 0..5 {
        if step == 3 {
            ctx.io_mut().add_input_character('4');
            ctx.io_mut().add_input_character('0');
        }
        ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new([800.0, 700.0], 1.0 / 60.0)
                .renderer_has_textures(),
        );
        {
            let ui = ctx.frame();
            ui.log_to_clipboard(0u32);
            ui.window("Script prefs number")
                .size([360.0, 500.0], dear_imgui_rs::Condition::Always)
                .build(|| {
                    let right = ui.cursor_screen_pos()[0] + ui.content_region_avail()[0];
                    if step == 1 {
                        ui.set_keyboard_focus_here();
                    }
                    super::script_parameter_rows(
                        ui,
                        &mut session,
                        &selection,
                        None,
                        schema.schema_ref(),
                        bag.clone(),
                    );
                    assert!(ui.item_rect_max()[0] <= right + 0.5, "the error wraps");
                });
            ui.log_finish();
        }
        ctx.render();
    }
    let text = drawn.0.take();
    let error = session
        .scripts
        .parameter_text_error_for(None, &selection, "leashRadius")
        .expect("typing an out-of-range value validates before Enter or closing the form");
    assert!(text.contains("Cook surface search radius"));
    assert!(text.contains("Valid range: 2–20"), "{text}");
    assert!(
        text.contains("40"),
        "the invalid draft remains in the open form"
    );
    assert!(
        text.contains(error),
        "the field displays its validation error: {text}"
    );
}

#[test]
fn panel_parameter_rows_show_the_real_draft_priority_refusal() {
    let _guard = crate::test_support::imgui_context_guard();
    frontend_core::test_support::scripts::reset_quester_registry();
    let mut session = crate::session::Session::new();
    let mut schema = frontend_core::test_support::scripts::TestSchema::setting(
        "order_override",
        "string[]",
        None,
        Some("Order override"),
        &[],
    );
    schema.set_options_from("released-path-order");
    let selection = ScriptChoice::compiled(frontend_core::scripts::CompiledCardId::QUESTER);
    let qualified = "priest";
    let draft = "druid";
    let mut bag = serde_json::Map::new();
    bag.insert("quests".into(), serde_json::json!([qualified]));
    bag.insert("order_override".into(), serde_json::json!([draft]));
    let loadouts = frontend_core::scripts::Loadouts::default();
    let def = schema.schema_ref().get("order_override").unwrap();
    let priorities =
        frontend_core::scripts::resolve_parameter_options(def, &bag, &loadouts, None).unwrap();
    assert!(priorities
        .selectable()
        .iter()
        .any(|value| value == qualified));
    assert!(!priorities.selectable().iter().any(|value| value == draft));
    let refused_label = priorities.label_for(draft).to_owned();
    assert!(
        refused_label.contains("Path has not been qualified by live testing."),
        "{refused_label}"
    );

    let mut ctx = dock_host_context();
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([800.0, 700.0], 1.0 / 60.0).renderer_has_textures(),
    );
    {
        let ui = ctx.frame();
        ui.log_to_clipboard(0u32);
        ui.window("Draft Path parameter refusal")
            .size([360.0, 500.0], dear_imgui_rs::Condition::Always)
            .build(|| {
                super::script_parameter_rows(
                    ui,
                    &mut session,
                    &selection,
                    None,
                    schema.schema_ref(),
                    bag.clone(),
                );
            });
        ui.log_finish();
    }
    ctx.render();
    let text = drawn.0.take();
    let compact = |text: &str| {
        text.chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
    };
    assert!(
        compact(&text).contains(&compact(&refused_label)),
        "the panel's Order override row displays the stored draft refusal: {text}"
    );
}

#[test]
fn panel_parameter_rows_show_fact_errors_and_keep_saved_values() {
    let _guard = crate::test_support::imgui_context_guard();
    if api::game_data::local_game_data_available() {
        return;
    }

    let mut session = crate::session::Session::new();
    let mut schema = frontend_core::test_support::scripts::TestSchema::setting(
        "bank",
        "string",
        Some(""),
        Some("Bank"),
        &[],
    );
    schema.set_options_from("named-banks");
    let selection = ScriptChoice::compiled(frontend_core::scripts::CompiledCardId::QUESTER);
    let mut bag = serde_json::Map::new();
    bag.insert("bank".into(), serde_json::json!("saved-bank"));

    let mut ctx = dock_host_context();
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([800.0, 700.0], 1.0 / 60.0).renderer_has_textures(),
    );
    {
        let ui = ctx.frame();
        ui.log_to_clipboard(0u32);
        ui.window("Unavailable fact-backed parameter")
            .size([360.0, 500.0], dear_imgui_rs::Condition::Always)
            .build(|| {
                super::script_parameter_rows(
                    ui,
                    &mut session,
                    &selection,
                    None,
                    schema.schema_ref(),
                    bag.clone(),
                );
            });
        ui.log_finish();
    }
    ctx.render();
    let text = drawn.0.take();
    assert!(text.contains("FamilyUnavailable"), "{text}");
    assert!(text.contains("saved-bank"), "{text}");
    assert_eq!(bag.get("bank"), Some(&serde_json::json!("saved-bank")));
}

#[test]
fn panel_quester_rows_show_allow_unqualified_guides_and_let_a_draft_be_picked_when_on() {
    let _guard = crate::test_support::imgui_context_guard();
    frontend_core::test_support::scripts::reset_quester_registry();
    let mut session = crate::session::Session::new();
    let schema = frontend_core::test_support::scripts::TestSchema::quester_card();
    let selection = ScriptChoice::compiled(frontend_core::scripts::CompiledCardId::QUESTER);
    let loadouts = frontend_core::scripts::Loadouts::default();
    let quests_def = schema.schema_ref().get("quests").unwrap();
    let draft = "druid";
    let compact = |text: &str| {
        text.chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
    };
    for allowed in [false, true] {
        let mut bag = serde_json::Map::new();
        bag.insert("quests".into(), serde_json::json!(["priest", draft]));
        bag.insert("include_draft_guides".into(), serde_json::json!(allowed));
        let options =
            frontend_core::scripts::resolve_parameter_options(quests_def, &bag, &loadouts, None)
                .unwrap();
        assert_eq!(
            options.selectable().iter().any(|value| value == draft),
            allowed,
            "a draft guide is pickable only while Allow unqualified guides is on"
        );
        assert!(
            options
                .label_for(draft)
                .contains("Path has not been qualified by live testing."),
            "the picker still says the guide is unqualified: {}",
            options.label_for(draft)
        );

        let mut ctx = dock_host_context();
        let drawn = DrawnText::default();
        ctx.set_clipboard_backend(drawn.clone());
        ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new([800.0, 900.0], 1.0 / 60.0)
                .renderer_has_textures(),
        );
        {
            let ui = ctx.frame();
            ui.log_to_clipboard(0u32);
            ui.window("Allow unqualified guides row")
                .size([420.0, 800.0], dear_imgui_rs::Condition::Always)
                .build(|| {
                    super::script_parameter_rows(
                        ui,
                        &mut session,
                        &selection,
                        None,
                        schema.schema_ref(),
                        bag.clone(),
                    );
                });
            ui.log_finish();
        }
        ctx.render();
        let text = drawn.0.take();
        assert!(
            compact(&text).contains("Allowunqualifiedguides"),
            "allowed={allowed}: the panel's Quester settings list the row: {text}"
        );
    }
}

#[test]
fn discarding_invalid_script_parameter_removes_its_dock_banner() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut session = crate::session::Session::new();
    let selection = ScriptChoice::loaded(CardSource::Catalog, "CookBot");
    let mut schema = frontend_core::test_support::scripts::TestSchema::setting(
        "leashRadius",
        "number",
        Some("12"),
        Some("Cook surface search radius"),
        &[],
    );
    schema.set_min("2").set_max("20");
    let def = schema.schema_ref().get("leashRadius").unwrap();
    let key = frontend_core::scripts::ParameterEditKey::new(Some("alice"), &selection, def.id());
    *session.scripts.parameter_text_mut_for(
        Some("alice"),
        &selection,
        def.id(),
        "12",
        Some(serde_json::json!(12)),
    ) = "40".into();
    session.scripts.stage_parameter_validation(
        key,
        &selection,
        "12",
        Some(serde_json::json!(12)),
        def,
        &[],
    );
    let edit = session
        .submit_script_command(
            frontend_core::command::OperatorCommand::EditParameterText,
            frontend_core::Targets::Application,
        )
        .expect("the field validation command is submitted");
    assert!(session.core.command_failure(edit.request()).is_some());
    let error = session
        .scripts
        .parameter_text_error_for(Some("alice"), &selection, def.id())
        .expect("the field keeps its validation error")
        .to_owned();
    let mut ctx = dock_host_context();
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    let banner_text = |ctx: &mut dear_imgui_rs::Context, session: &crate::session::Session| {
        ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new([800.0, 700.0], 1.0 / 60.0)
                .renderer_has_textures(),
        );
        {
            let ui = ctx.frame();
            ui.log_to_clipboard(0u32);
            ui.window("script validation banner")
                .build(|| super::banner(ui, session, None));
            ui.log_finish();
        }
        ctx.render();
        drawn.0.take()
    };
    let invalid_banner = banner_text(&mut ctx, &session);

    session.scripts.stage_profile_parameter_discard("alice");
    let discard = session
        .submit_script_command(
            frontend_core::command::OperatorCommand::DiscardParameterText,
            frontend_core::Targets::Application,
        )
        .expect("the draft discard command is submitted");
    assert!(session.core.command_failure(discard.request()).is_none());
    assert!(session
        .scripts
        .parameter_draft_details("alice")
        .next()
        .is_none());
    let discarded_banner = banner_text(&mut ctx, &session);
    assert!(
        !discarded_banner.contains(&error),
        "discarded validation remained on the dock banner: {discarded_banner}"
    );
    assert!(
        !invalid_banner.contains(&error),
        "field validation appeared on the dock banner: {invalid_banner}"
    );
}

#[cfg(feature = "js")]
#[test]
fn main_script_recovery_names_the_hidden_card_and_field() {
    let _guard = crate::test_support::imgui_context_guard();
    let iso = frontend_core::test_support::IsolatedStores::enter("script-hidden-field");
    let path = iso.dir().join("CookBot.ts");
    std::fs::write(
        &path,
        "export const SETTINGS = { leashRadius: { type: 'number', default: 12, min: 2, max: 20, label: 'Cook surface search radius' } };\nexport default class CookBot extends LoopingBot { loop() {} }\n",
    ).unwrap();
    let mut session = crate::session::Session::new();
    let card = session.scripts.load_card(&path).unwrap();
    let selection = ScriptChoice::loaded(CardSource::File, card.identity_id());
    let mut schema = frontend_core::scripts::OwnedSchema::default();
    schema.copy_from(
        session
            .scripts
            .card(CardSource::File, card.identity_id())
            .unwrap()
            .schema(),
    );
    let def = schema.as_ref().get("leashRadius").unwrap();
    session.set_focus_for_test("alice");
    *session.scripts.parameter_text_mut_for(
        Some("alice"),
        &selection,
        def.id(),
        "12",
        Some(serde_json::json!(12)),
    ) = "40".into();
    let error = session
        .scripts
        .validate_parameter_buffer_for(
            Some("alice"),
            &selection,
            def.id(),
            def,
            ("12", Some(serde_json::json!(12))),
            &[],
        )
        .unwrap_err();
    session.script_sel = Some(ScriptChoice::compiled(
        frontend_core::scripts::CompiledCardId::lookup("Gatherer").unwrap(),
    ));
    let mut ctx = dock_host_context();
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    for _ in 0..2 {
        ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new([800.0, 700.0], 1.0 / 60.0)
                .renderer_has_textures(),
        );
        {
            let ui = ctx.frame();
            ui.log_to_clipboard(0u32);
            ui.window("main script recovery")
                .size([360.0, 500.0], dear_imgui_rs::Condition::Always)
                .build(|| super::script_parameter_draft_recovery(ui, &mut session));
            ui.log_finish();
        }
        ctx.render();
    }
    let text = drawn.0.take();
    assert!(
        text.contains(&format!("CookBot: Cook surface search radius: {error}")),
        "{text}"
    );
    assert!(text.contains("Discard unsaved settings"), "{text}");
}
#[test]
fn memory_notice_gets_its_own_readable_popup_row() {
    let _guard = crate::test_support::imgui_context_guard();
    let dir = TestDir::new("memory-popup-layout");
    let mut vault =
        frontend_core::test_support::VaultFixture::create(&dir.join("vault"), "test-passphrase-01");
    vault.put(frontend_core::test_support::FixtureProfile::new("alice", "pw").uid(1));
    let play = frontend_core::test_support::empty_play(&host_play::PlayOptions {
        host: "127.0.0.1".into(),
        transport: client::Transport::Tcp,
        port: 43594,
        cache_dir: "/tmp".into(),
        lowmem: true,
        mainland: false,
    });
    let mut session = crate::session::Session::new();
    session.core.set_spawn_workers(false);
    vault.start_session(&mut session.core, play);
    assert!(session.load("alice"));
    session.select("alice");
    session
        .core
        .play_for_test()
        .unwrap()
        .statuses
        .lock()
        .unwrap()
        .push(host_play::SlotStatus {
            username: "alice".into(),
            connected: true,
            ingame: true,
            scene_state: 2,
            login_lowmem: Some(true),
            ..host_play::SlotStatus::default()
        });
    session.core.poll();

    let mut ctx = crate::test_support::imgui_context();
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    let mut offer_rect = None;
    for frame in 0..8 {
        ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new([500.0, 400.0], 1.0 / 60.0)
                .renderer_has_textures(),
        );
        {
            let ui = ctx.frame();
            ui.log_to_clipboard(0u32);
            ui.window("memory-layout")
                .size([330.0, 350.0], dear_imgui_rs::Condition::Always)
                .build(|| {
                    if frame == 0 {
                        ui.open_popup(super::MEM_POPUP);
                    }
                    if frame == 2 {
                        ui.with_bound_context(|| {
                            use dear_imgui_rs::sys;
                            // SAFETY: the bound context owns the popup drawn
                            // by the previous frame; activate its real mode button.
                            unsafe {
                                let parent = sys::igFindWindowByName(c"memory-layout".as_ptr());
                                let popup_id = sys::igGetIDWithSeed_Str(
                                    c"mem-pick".as_ptr(),
                                    std::ptr::null(),
                                    (*parent).ID,
                                );
                                let popup =
                                    std::ffi::CString::new(format!("##Popup_{popup_id:08x}"))
                                        .unwrap();
                                let window = sys::igFindWindowByName(popup.as_ptr());
                                let id = sys::igGetIDWithSeed_Str(
                                    c"highmem".as_ptr(),
                                    std::ptr::null(),
                                    (*window).ID,
                                );
                                sys::igActivateItemByID(id);
                            }
                        });
                    }
                    // The memory mode is a remembered launch choice: it takes
                    // effect (and the offer appears) once its write is durable.
                    if frame >= 3 {
                        let deadline = Instant::now() + Duration::from_secs(30);
                        loop {
                            session.pump_status();
                            session.poll_panel_preferences();
                            if !session.preferences_pending() {
                                break;
                            }
                            assert!(Instant::now() < deadline, "the choice never settled");
                            thread::sleep(Duration::from_millis(2));
                        }
                    }
                    super::mem_popup(ui, &mut session);
                    if frame >= 5 {
                        offer_rect = Some(ui.with_bound_context(|| {
                            use dear_imgui_rs::sys;
                            // SAFETY: this frame owns the bound context and the
                            // parent window is currently drawing.
                            let popup_id = unsafe {
                                let parent = sys::igFindWindowByName(c"memory-layout".as_ptr());
                                assert!(!parent.is_null());
                                sys::igGetIDWithSeed_Str(
                                    c"mem-pick".as_ptr(),
                                    std::ptr::null(),
                                    (*parent).ID,
                                )
                            };
                            let popup =
                                std::ffi::CString::new(format!("##Popup_{popup_id:08x}")).unwrap();
                            // SAFETY: this frame owns the bound context, and the popup
                            // has just drawn; ImGui keeps its window alive.
                            unsafe {
                                let window = sys::igFindWindowByName(popup.as_ptr());
                                assert!(!window.is_null());
                                let id = sys::igGetIDWithSeed_Str(
                                    c"Relog now".as_ptr(),
                                    std::ptr::null(),
                                    (*window).ID,
                                );
                                sys::igSetFocusID(id, window);
                                focused_item_rect(window)
                            }
                        }));
                    }
                });
            ui.log_finish();
        }
        ctx.render();
    }
    let text = drawn.0.take();
    assert!(
        text.contains("Relog now"),
        "the real in-popup toggle must offer Relog now: {text:?}"
    );
    let (offer, clip) = offer_rect.unwrap();
    assert!(
        offer[0][0] >= clip[0][0] && offer[0][1] >= clip[0][1]
            && offer[1][0] <= clip[1][0] && offer[1][1] <= clip[1][1],
        "Relog now must be visible without scrolling after a logged-in toggle: offer={offer:?}, clip={clip:?}"
    );

    // Closing the picker must not hide the offer in the ordinary bot status.
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([500.0, 400.0], 1.0 / 60.0).renderer_has_textures(),
    );
    {
        let ui = ctx.frame();
        ui.log_to_clipboard(0u32);
        ui.window("memory-status")
            .build(|| super::status_section(ui, &mut session));
        ui.log_finish();
    }
    ctx.render();
    let text = drawn.0.take();
    assert!(
        text.contains("Relog now"),
        "the pending-mode offer must survive leaving the picker: {text:?}"
    );
}

#[test]
fn capacity_warning_is_on_the_panel_banner() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut session = crate::session::Session::new();
    session
        .core
        .inject_capacity_warning(frontend_core::CapacityWarning::new(
            5,
            20,
            3,
            Some(std::time::Duration::from_millis(800)),
            Some(std::time::Duration::from_millis(900)),
            frontend_core::RenderPolicyLabel::RenderAll,
        ));
    let mut ctx = crate::test_support::imgui_context();
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([500.0, 400.0], 1.0 / 60.0).renderer_has_textures(),
    );
    {
        let ui = ctx.frame();
        ui.log_to_clipboard(0u32);
        ui.window("capacity-layout")
            .build(|| super::capacity_banner(ui, &session));
        ui.log_finish();
    }
    ctx.render();
    let text = drawn.0.take();
    assert!(
        text.contains("Host is falling behind") && text.contains("5 of 20 bots late"),
        "{text:?}"
    );
    assert!(
        text.contains("Run fewer bots or turn off render-all"),
        "{text:?}"
    );
}

#[test]
fn render_fault_banner_stays_visible_until_acknowledged_and_released() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut context = crate::test_support::imgui_context();
    let drawn = DrawnText::default();
    context.set_clipboard_backend(drawn.clone());
    let acknowledged = std::cell::Cell::new(None::<u64>);

    let frame = |context: &mut dear_imgui_rs::Context,
                 active: bool,
                 acknowledged_sequence: u64,
                 mouse: [f32; 2],
                 pressed: bool| {
        context.io_mut().add_mouse_pos_event(mouse);
        context
            .io_mut()
            .add_mouse_button_event(dear_imgui_rs::MouseButton::Left, pressed);
        context.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new([500.0, 400.0], 1.0 / 60.0)
                .renderer_has_textures(),
        );
        let mut clear_bounds = [[0.0; 2]; 2];
        {
            let ui = context.frame();
            ui.log_to_clipboard(0u32);
            ui.window("render-fault")
                .position([0.0, 0.0], dear_imgui_rs::Condition::Always)
                .size([500.0, 400.0], dear_imgui_rs::Condition::Always)
                .build(|| {
                    render_fault_banner_with(
                        ui,
                        12,
                        "ConsumedOverdue",
                        active,
                        acknowledged_sequence,
                        |sequence| {
                            acknowledged.set(Some(sequence));
                            Ok(())
                        },
                    );
                    clear_bounds = [ui.item_rect_min(), ui.item_rect_max()];
                });
            ui.log_finish();
        }
        context.render();
        (drawn.0.take(), clear_bounds)
    };

    let (initial, clear_bounds) = frame(&mut context, true, 0, [-10.0, -10.0], false);
    assert!(initial.contains("Render fault #12: ConsumedOverdue"));
    assert!(initial.contains("consumed render workspace is still owned"));
    assert!(initial.contains("[ Clear render fault ]"));

    let clear_at = [
        (clear_bounds[0][0] + clear_bounds[1][0]) * 0.5,
        (clear_bounds[0][1] + clear_bounds[1][1]) * 0.5,
    ];
    frame(&mut context, true, 0, clear_at, false);
    frame(&mut context, true, 0, clear_at, true);
    frame(&mut context, true, 0, clear_at, false);
    assert_eq!(acknowledged.get(), Some(12));

    let (still_owned, _) = frame(&mut context, true, 12, [-10.0, -10.0], false);
    assert!(still_owned.contains("Render fault #12: ConsumedOverdue"));
    assert!(still_owned.contains("consumed render workspace is still owned"));
    assert!(
        !still_owned.contains("[ Clear render fault ]"),
        "the acknowledged incident cannot be cleared while it is still active"
    );

    let (cleared, _) = frame(&mut context, false, 12, [-10.0, -10.0], false);
    assert!(!cleared.contains("Render fault #12"));
}

/// What one frame of the Profiles window showed.
struct Shown {
    text: String,
    colours: Vec<u32>,
}

impl Shown {
    fn has(&self, needle: &str) -> bool {
        self.text.contains(needle)
    }

    /// The `n` lines drawn right above the Save button.
    fn above_save(&self, n: usize) -> Vec<&str> {
        let lines: Vec<&str> = self.text.lines().collect();
        let save = lines
            .iter()
            .position(|line| line.contains("[ Save ]"))
            .unwrap_or_else(|| panic!("Save is drawn: {}", self.text));
        lines[save.saturating_sub(n)..save].to_vec()
    }

    /// How many vertices drew in `colour` (ImGui packs RGBA little-endian).
    /// Text outside the window's visible area draws none.
    fn in_colour(&self, colour: [f32; 4]) -> usize {
        let packed = u32::from_le_bytes(colour.map(|c| (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8));
        self.colours.iter().filter(|&&c| c == packed).count()
    }
}

/// Where a Profiles item's id lives.
#[derive(Clone, Copy)]
enum At {
    /// The window's own scope (Close).
    Window,
    /// The edit form's per-target scope (Save, Cancel).
    Form,
    /// The profile list (a row's name, its Edit).
    List,
    /// The Discard / Keep editing prompt.
    SwitchPrompt,
    #[cfg(feature = "js")]
    /// The editor pane's scrolling body (the import's path field).
    Editor,
    #[cfg(feature = "js")]
    /// A popup the window opened in its own scope.
    Popup(&'static str),
}

/// The Profiles item `label`, whose id lives `at` (`form` is the edit
/// form's id scope): the window that lays it out, and its id. Call with the
/// frame's context bound.
fn profiles_item(
    at: At,
    form: usize,
    label: &str,
) -> (
    *mut dear_imgui_rs::sys::ImGuiWindow,
    dear_imgui_rs::sys::ImGuiID,
) {
    use dear_imgui_rs::sys;
    use std::ffi::CString;

    // SAFETY: the caller binds the frame's context; every name is a
    // NUL-terminated copy that outlives its call, and a window is read only
    // after the lookup found it.
    unsafe {
        let window = |name: &str| {
            let name = CString::new(name).unwrap();
            let window = sys::igFindWindowByName(name.as_ptr());
            assert!(!window.is_null(), "{name:?} was drawn");
            window
        };
        let id = |label: &str, seed: sys::ImGuiID| {
            let label = CString::new(label).unwrap();
            sys::igGetIDWithSeed_Str(label.as_ptr(), std::ptr::null(), seed)
        };
        let profiles = window("Profiles");
        let profiles_id = (*profiles).ID;
        let (window, seed) = match at {
            At::Window => (profiles, profiles_id),
            At::Form => (profiles, sys::igGetIDWithSeed_Int(form as i32, profiles_id)),
            At::List => {
                let list = window(&format!(
                    "Profiles/##profiles-list_{:08X}",
                    id("##profiles-list", profiles_id)
                ));
                (list, (*list).ID)
            }
            At::SwitchPrompt => {
                let prompt = window(&format!(
                    "##Popup_{:08x}",
                    id(super::PROFILE_EDIT_SWITCH_POPUP, profiles_id)
                ));
                (prompt, (*prompt).ID)
            }
            #[cfg(feature = "js")]
            At::Editor => {
                let editor = window(&format!(
                    "Profiles/##profiles-editor_{:08X}",
                    id("##profiles-editor", profiles_id)
                ));
                (editor, (*editor).ID)
            }
            #[cfg(feature = "js")]
            At::Popup(popup) => {
                let popup = window(&format!("##Popup_{:08x}", id(popup, profiles_id)));
                (popup, (*popup).ID)
            }
        };
        (window, id(label, seed))
    }
}

/// Queue ImGui's own activation of the Profiles item `label`, whose id lives
/// `at` (`form` is the edit form's id scope): it is pressed on the next
/// frame exactly as a click presses it, and never while it is disabled.
/// Call with the frame's context bound.
fn activate_profiles_item(at: At, form: usize, label: &str) {
    let (_, id) = profiles_item(at, form, label);
    // SAFETY: the caller binds the frame's context.
    unsafe { dear_imgui_rs::sys::igActivateItemByID(id) };
}

/// Give the Profiles item `label` ImGui's keyboard focus, so laying it out
/// this frame records where it went. Returns the window to read that back
/// from with [`focused_item_rect`]. Call with the frame's context bound.
fn focus_profiles_item(at: At, form: usize, label: &str) -> *mut dear_imgui_rs::sys::ImGuiWindow {
    let (window, id) = profiles_item(at, form, label);
    // SAFETY: the caller binds the frame's context and `window` is the live
    // window the lookup found.
    unsafe { dear_imgui_rs::sys::igSetFocusID(id, window) };
    window
}

/// The focused item's laid-out rectangle and the visible part of `window`
/// holding it, both as `[min, max]` on screen. Call with the frame's
/// context bound, after the window drew.
fn focused_item_rect(
    window: *mut dear_imgui_rs::sys::ImGuiWindow,
) -> ([[f32; 2]; 2], [[f32; 2]; 2]) {
    use dear_imgui_rs::sys;

    let corners = |r: sys::ImRect_c| [[r.Min.x, r.Min.y], [r.Max.x, r.Max.y]];
    // SAFETY: the caller binds the frame's context; `window` came from
    // `focus_profiles_item` this frame and ImGui keeps windows alive.
    unsafe {
        (
            corners(sys::igWindowRectRelToAbs(window, (*window).NavRectRel[0])),
            corners((*window).InnerClipRect),
        )
    }
}

fn rect_center(rect: [[f32; 2]; 2]) -> [f32; 2] {
    [
        (rect[0][0] + rect[1][0]) * 0.5,
        (rect[0][1] + rect[1][1]) * 0.5,
    ]
}

/// Pin the Profiles window to a chosen dock geometry. Call with the frame's
/// context bound.
fn pin_profiles_geometry_at(pos: [f32; 2], size: [f32; 2]) {
    use dear_imgui_rs::sys;

    let always = sys::ImGuiCond_Always;
    // SAFETY: the caller binds the frame's context; the name is a static
    // NUL-terminated string, and ImGui ignores a window it has not created.
    unsafe {
        sys::igSetWindowPos_Str(
            c"Profiles".as_ptr(),
            sys::ImVec2_c {
                x: pos[0],
                y: pos[1],
            },
            always,
        );
        sys::igSetWindowSize_Str(
            c"Profiles".as_ptr(),
            sys::ImVec2_c {
                x: size[0],
                y: size[1],
            },
            always,
        );
    }
}

/// The laid-out `(pos, size)` of the Profiles popup `popup` (the unsaved-
/// edits or the delete prompt). Call with the frame's context bound, after
/// the Profiles window drew.
fn profiles_popup_rect(popup: &str) -> ([f32; 2], [f32; 2]) {
    use dear_imgui_rs::sys;
    use std::ffi::CString;

    // SAFETY: the caller binds the frame's context; every name is a
    // NUL-terminated copy that outlives its call, and a window is read only
    // after the lookup found it.
    unsafe {
        let profiles = sys::igFindWindowByName(c"Profiles".as_ptr());
        assert!(!profiles.is_null(), "Profiles was drawn");
        let label = CString::new(popup).unwrap();
        let id = sys::igGetIDWithSeed_Str(label.as_ptr(), std::ptr::null(), (*profiles).ID);
        let name = CString::new(format!("##Popup_{id:08x}")).unwrap();
        let window = sys::igFindWindowByName(name.as_ptr());
        assert!(!window.is_null(), "{popup:?} was drawn");
        (
            [(*window).Pos.x, (*window).Pos.y],
            [(*window).Size.x, (*window).Size.y],
        )
    }
}

fn switch_prompt_width() -> f32 {
    profiles_popup_rect(super::PROFILE_EDIT_SWITCH_POPUP).1[0]
}

/// The Profiles window over a real vault, driven through real ImGui frames
/// the way the app runs them (the session pump, then the window) at the
/// default docked tab geometry: what it showed is read back from ImGui's
/// text log and vertex colours, and clicks go through ImGui's own item
/// activation.
struct ProfilesUi {
    ctx: dear_imgui_rs::Context,
    drawn: DrawnText,
    session: crate::session::Session,
    dir: TestDir,
    display_size: [f32; 2],
    window_pos: [f32; 2],
    window_size: [f32; 2],
}

impl ProfilesUi {
    /// Profiles open over a fresh vault of `(username, password, uid)`.
    fn new(label: &str, profiles: &[(&str, &str, i32)]) -> Self {
        Self::with_geometry(
            label,
            profiles,
            [900.0, 700.0],
            [0.0, 0.0],
            [PANEL_WIDTH, BASE_WINDOW_H],
        )
    }

    fn with_geometry(
        label: &str,
        profiles: &[(&str, &str, i32)],
        display_size: [f32; 2],
        window_pos: [f32; 2],
        window_size: [f32; 2],
    ) -> Self {
        let dir = TestDir::new(label);
        let mut vault = frontend_core::test_support::VaultFixture::create(
            &dir.join("vault"),
            "test-passphrase-01",
        );
        for &(username, password, uid) in profiles {
            vault
                .put(frontend_core::test_support::FixtureProfile::new(username, password).uid(uid));
        }
        let mut session = crate::session::Session::new();
        frontend_core::test_support::session::install_vault(&mut session.core, vault);
        session.wall.chooser_open = true;
        let mut ctx = crate::test_support::imgui_context();
        let drawn = DrawnText::default();
        ctx.set_clipboard_backend(drawn.clone());
        let mut ui = Self {
            ctx,
            drawn,
            session,
            dir,
            display_size,
            window_pos,
            window_size,
        };
        ui.frame();
        ui
    }

    fn frame(&mut self) -> Shown {
        self.draw(None)
    }

    /// One frame with no text log and no colour readback: for allocation
    /// counts, where the harness's own capture must not count.
    fn raw_frame(&mut self) {
        self.session.pump_status();
        self.ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new(self.display_size, 1.0 / 60.0)
                .renderer_has_textures(),
        );
        let window_pos = self.window_pos;
        let window_size = self.window_size;
        {
            let ui = self.ctx.frame();
            ui.with_bound_context(|| pin_profiles_geometry_at(window_pos, window_size));
            super::chooser_window(ui, &mut self.session, None);
        }
        self.ctx.render();
    }

    /// Click `label` (its id lives `at`): ImGui presses it on the next
    /// frame; the frame after that shows the result.
    fn click(&mut self, at: At, label: &str) -> Shown {
        self.draw(Some((at, label)));
        self.frame();
        self.frame()
    }

    fn draw(&mut self, click: Option<(At, &str)>) -> Shown {
        self.session.pump_status();
        self.ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new(self.display_size, 1.0 / 60.0)
                .renderer_has_textures(),
        );
        let form = self.session.profile_editor.generation();
        let window_pos = self.window_pos;
        let window_size = self.window_size;
        {
            let ui = self.ctx.frame();
            ui.with_bound_context(|| pin_profiles_geometry_at(window_pos, window_size));
            if let Some((at, label)) = click {
                ui.with_bound_context(|| activate_profiles_item(at, form, label));
            }
            ui.log_to_clipboard(0u32);
            super::chooser_window(ui, &mut self.session, None);
            ui.log_finish();
        }
        let colours = self
            .ctx
            .render()
            .draw_lists()
            .flat_map(|list| list.vtx_buffer().iter().map(|vertex| vertex.col))
            .collect();
        Shown {
            text: self.drawn.0.take(),
            colours,
        }
    }

    /// One frame; returns the unsaved-edits prompt's laid-out width and
    /// the width its message needs on one line.
    fn switch_prompt_width(&mut self) -> (f32, f32) {
        self.session.pump_status();
        self.ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new(self.display_size, 1.0 / 60.0)
                .renderer_has_textures(),
        );
        let window_pos = self.window_pos;
        let window_size = self.window_size;
        let width = {
            let ui = self.ctx.frame();
            ui.with_bound_context(|| pin_profiles_geometry_at(window_pos, window_size));
            super::chooser_window(ui, &mut self.session, None);
            let prompt = self.session.profile_editor.pending().unwrap().prompt();
            (
                ui.with_bound_context(switch_prompt_width),
                ui.current_font()
                    .calc_text_size(ui.current_font_size(), f32::MAX, 0.0, prompt)[0],
            )
        };
        self.ctx.render();
        width
    }

    /// One frame; returns the Profiles popup `popup`'s laid-out
    /// `(pos, size)`.
    fn popup_rect(&mut self, popup: &str) -> ([f32; 2], [f32; 2]) {
        self.session.pump_status();
        self.ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new(self.display_size, 1.0 / 60.0)
                .renderer_has_textures(),
        );
        let window_pos = self.window_pos;
        let window_size = self.window_size;
        let rect = {
            let ui = self.ctx.frame();
            ui.with_bound_context(|| pin_profiles_geometry_at(window_pos, window_size));
            super::chooser_window(ui, &mut self.session, None);
            ui.with_bound_context(|| profiles_popup_rect(popup))
        };
        self.ctx.render();
        rect
    }

    /// One frame; returns where the Profiles item `label` (its id lives
    /// `at`) was laid out on screen and the visible part of the window
    /// holding it, both as `[min, max]`.
    fn item_rect(&mut self, at: At, label: &str) -> ([[f32; 2]; 2], [[f32; 2]; 2]) {
        self.session.pump_status();
        self.ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new(self.display_size, 1.0 / 60.0)
                .renderer_has_textures(),
        );
        let form = self.session.profile_editor.generation();
        let window_pos = self.window_pos;
        let window_size = self.window_size;
        let rects = {
            let ui = self.ctx.frame();
            ui.with_bound_context(|| pin_profiles_geometry_at(window_pos, window_size));
            let window = ui.with_bound_context(|| focus_profiles_item(at, form, label));
            super::chooser_window(ui, &mut self.session, None);
            ui.with_bound_context(|| focused_item_rect(window))
        };
        self.ctx.render();
        rects
    }

    /// A left click with the pointer at `pos`, as the mouse makes it; the
    /// last frame shows the result.
    fn click_at(&mut self, pos: [f32; 2]) -> Shown {
        self.ctx.io_mut().add_mouse_pos_event(pos);
        self.frame();
        self.ctx
            .io_mut()
            .add_mouse_button_event(dear_imgui_rs::MouseButton::Left, true);
        self.frame();
        self.ctx
            .io_mut()
            .add_mouse_button_event(dear_imgui_rs::MouseButton::Left, false);
        self.frame();
        self.frame()
    }

    /// Press at `from`, move over several frames, release at `to`, as a
    /// mouse drag makes it; the last frame shows the result.
    fn drag_at(&mut self, from: [f32; 2], to: [f32; 2]) -> Shown {
        self.ctx.io_mut().add_mouse_pos_event(from);
        self.frame();
        self.ctx
            .io_mut()
            .add_mouse_button_event(dear_imgui_rs::MouseButton::Left, true);
        self.frame();
        for step in 1..=4 {
            let t = step as f32 / 4.0;
            self.ctx.io_mut().add_mouse_pos_event([
                from[0] + (to[0] - from[0]) * t,
                from[1] + (to[1] - from[1]) * t,
            ]);
            self.frame();
        }
        self.ctx
            .io_mut()
            .add_mouse_button_event(dear_imgui_rs::MouseButton::Left, false);
        self.frame();
        self.frame()
    }

    /// Type `c` into the edit form, as the keyboard would: Tab to one of
    /// its text fields, then the character.
    fn type_char(&mut self, c: char) -> Shown {
        for _ in 0..40 {
            if self.ctx.io().want_text_input() {
                break;
            }
            self.ctx
                .io_mut()
                .add_key_event(dear_imgui_rs::Key::Tab, true);
            self.frame();
            self.ctx
                .io_mut()
                .add_key_event(dear_imgui_rs::Key::Tab, false);
            self.frame();
        }
        assert!(
            self.ctx.io().want_text_input(),
            "a form text field has the keyboard"
        );
        self.ctx.io_mut().add_input_character(c);
        self.frame();
        self.frame()
    }

    #[cfg(feature = "js")]
    /// Type `text` into the text field `label` (its id lives `at`): a mouse
    /// click on the field, then the characters as the keyboard sends them.
    fn type_into(&mut self, at: At, label: &str, text: &str) -> Shown {
        let (field, _) = self.item_rect(at, label);
        self.click_at(rect_center(field));
        assert!(self.ctx.io().want_text_input(), "{label} has the keyboard");
        for c in text.chars() {
            self.ctx.io_mut().add_input_character(c);
        }
        self.frame();
        self.frame()
    }

    /// One frame; how far the Profiles window itself could scroll, and
    /// whether its list and editor regions were drawn as their own windows.
    fn window_scroll(&mut self) -> (f32, bool, bool) {
        self.frame();
        let found = |name: &str| {
            let name = std::ffi::CString::new(name).unwrap();
            // SAFETY: the context is bound by `with_bound_context` below.
            unsafe { !dear_imgui_rs::sys::igFindWindowByName(name.as_ptr()).is_null() }
        };
        self.session.pump_status();
        self.ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new(self.display_size, 1.0 / 60.0)
                .renderer_has_textures(),
        );
        let window_pos = self.window_pos;
        let window_size = self.window_size;
        let shown = {
            let ui = self.ctx.frame();
            ui.with_bound_context(|| pin_profiles_geometry_at(window_pos, window_size));
            super::chooser_window(ui, &mut self.session, None);
            ui.with_bound_context(|| {
                // SAFETY: the context is bound; the window was just drawn.
                let profiles = unsafe {
                    let profiles = dear_imgui_rs::sys::igFindWindowByName(c"Profiles".as_ptr());
                    assert!(!profiles.is_null(), "Profiles was drawn");
                    &*profiles
                };
                let child = |label: &str| {
                    let id = {
                        let label = std::ffi::CString::new(label).unwrap();
                        // SAFETY: the context is bound.
                        unsafe {
                            dear_imgui_rs::sys::igGetIDWithSeed_Str(
                                label.as_ptr(),
                                std::ptr::null(),
                                profiles.ID,
                            )
                        }
                    };
                    found(&format!("Profiles/{label}_{id:08X}"))
                };
                (
                    profiles.ScrollMax.y,
                    child("##profiles-list"),
                    child("##profiles-editor"),
                )
            })
        };
        self.ctx.render();
        shown
    }

    /// The main panel's banner line (hidden behind Profiles in the default
    /// layout) as it draws now. Its callers are the unix-only tests.
    #[cfg(unix)]
    fn banner(&mut self) -> String {
        self.ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new([900.0, 700.0], 1.0 / 60.0)
                .renderer_has_textures(),
        );
        {
            let ui = self.ctx.frame();
            ui.log_to_clipboard(0u32);
            ui.window("banner")
                .build(|| super::banner(ui, &self.session, None));
            ui.log_finish();
        }
        self.ctx.render();
        self.drawn.0.take()
    }

    /// Let every queued profile and preference write finish; the next frame's
    /// pump settles it.
    fn finish_writes(&mut self) {
        self.session.core.flush_writes();
        assert!(
            self.session
                .core
                .wait_preference_writes_for_test(std::time::Duration::from_secs(5)),
            "queued preference writes settle"
        );
    }

    /// The vault on disk as `(username, uid, password)`, by username.
    fn disk(&self) -> Vec<(String, i32, String)> {
        let vault = frontend_core::test_support::VaultFixture::unlock(
            &self.dir.join("vault"),
            "test-passphrase-01",
        );
        let mut rows: Vec<_> = vault
            .usernames()
            .into_iter()
            .map(|username| {
                let profile = vault.profile(&username).expect("stored fixture profile");
                let password = profile.draft().password_for_test().to_string();
                (username, profile.uid(), password)
            })
            .collect();
        rows.sort();
        rows
    }

    #[cfg(unix)]
    fn writable(&self, writable: bool) {
        use std::os::unix::fs::PermissionsExt;

        let mode = if writable { 0o700 } else { 0o500 };
        std::fs::set_permissions(&*self.dir, std::fs::Permissions::from_mode(mode)).unwrap();
    }
}

fn row(username: &str, uid: i32, password: &str) -> (String, i32, String) {
    (username.into(), uid, password.into())
}

/// A refused Save (renaming onto another profile's username) shows its
/// reason and "nothing was saved." right above Save, the reason in the error
/// colour, with Profiles still open on the form. Nothing is written, and
/// typing in the form clears it.
#[test]
fn a_refused_save_shows_above_save_until_the_form_is_edited() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new(
        "profiles-refused",
        &[("alice", "apass", 42), ("bob", "bpass", 43)],
    );
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().username_mut() = "bob".into();
    let unsaved = ui.frame();

    let refused = ui.click(At::Form, "Save");
    assert!(refused.has("Editing alice"), "{}", refused.text);
    assert_eq!(
        refused.above_save(2),
        [
            "credentials: a profile named bob already exists",
            frontend_core::NOTHING_SAVED,
        ],
        "{}",
        refused.text
    );
    assert!(
        refused.in_colour(super::ERROR) > unsaved.in_colour(super::ERROR),
        "the reason draws in the error colour"
    );
    assert_eq!(
        ui.disk(),
        [row("alice", 42, "apass"), row("bob", 43, "bpass")],
        "nothing was written"
    );

    let typed = ui.type_char('x');
    assert!(typed.has("Editing alice"), "{}", typed.text);
    assert!(
        !typed.has("already exists") && !typed.has(frontend_core::NOTHING_SAVED),
        "typing clears the refusal: {}",
        typed.text
    );
}

/// `Saved <name>.` shows right above Save, in green, only once the write is
/// durable, and on the form the Save came from; Profiles stays open.
#[test]
fn saved_shows_only_once_the_write_is_durable() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new("profiles-saved", &[("alice", "apass", 42)]);
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "newpass".into();
    let gate = ui.session.core.write_gate();
    let held = gate.lock().unwrap();

    let queued = ui.click(At::Form, "Save");
    assert!(queued.has("Editing alice"), "{}", queued.text);
    assert!(
        !queued.has("Saved"),
        "no Saved while the write is queued: {}",
        queued.text
    );
    assert_eq!(queued.in_colour(super::GREEN), 0);

    drop(held);
    ui.finish_writes();
    let saved = ui.frame();
    assert!(saved.has("Editing alice"), "{}", saved.text);
    assert_eq!(saved.above_save(1), ["Saved alice."], "{}", saved.text);
    assert!(saved.in_colour(super::GREEN) > 0, "Saved draws in green");
    assert_eq!(ui.disk(), [row("alice", 42, "newpass")]);
}

/// Opening another profile's form while a save is still being written asks
/// first: the save can still fail, and the draft is all that is left of it.
/// Discard opens the other form; the save lands, but its `Saved` never
/// shows there.
#[test]
fn a_save_completing_after_a_switch_shows_nothing_on_the_new_form() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new(
        "profiles-switch-pending",
        &[("alice", "apass", 42), ("bob", "bpass", 43)],
    );
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "newpass".into();
    let gate = ui.session.core.write_gate();
    let held = gate.lock().unwrap();
    ui.click(At::Form, "Save");
    let asked = ui.click(At::List, "Edit##edit-bob");
    assert!(
        asked.has("Editing alice") && asked.has("[ Discard ]") && asked.has("Saving alice"),
        "an unsettled save asks before the form is left: {}",
        asked.text
    );
    let switched = ui.click(At::SwitchPrompt, "Discard");
    assert!(switched.has("Editing bob"), "{}", switched.text);

    drop(held);
    ui.finish_writes();
    let shown = ui.frame();
    assert!(shown.has("Editing bob"), "{}", shown.text);
    assert!(
        !shown.has("Saved"),
        "alice's save never shows on bob's form: {}",
        shown.text
    );
    assert_eq!(shown.in_colour(super::GREEN), 0);
    assert_eq!(
        ui.disk(),
        [row("alice", 42, "newpass"), row("bob", 43, "bpass")],
        "the save itself landed"
    );
}

/// Closing Profiles while a save is still being written asks first, from
/// Close and from the window's ✕ alike; Keep editing leaves the form and its
/// draft alone. Discard closes; opening the same profile again never shows
/// the earlier save's `Saved`.
#[test]
fn a_save_completing_after_close_shows_nothing_on_a_reopened_form() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new("profiles-close-pending", &[("alice", "apass", 42)]);
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "newpass".into();
    let gate = ui.session.core.write_gate();
    let held = gate.lock().unwrap();
    ui.click(At::Form, "Save");

    let x = ui.click(At::Window, "#CLOSE");
    assert!(
        x.has("Editing alice") && x.has("[ Discard ]") && x.has("close Profiles"),
        "the ✕ asks while the save is unsettled: {}",
        x.text
    );
    let kept = ui.click(At::SwitchPrompt, "Keep editing");
    assert!(kept.has("Editing alice"), "{}", kept.text);
    assert_eq!(
        ui.session.profile_editor.draft().password_for_test(),
        "newpass",
        "keeping drops nothing"
    );

    let asked = ui.click(At::Window, "Close");
    assert!(
        asked.has("Editing alice") && asked.has("[ Discard ]"),
        "Close asks too: {}",
        asked.text
    );
    let closed = ui.click(At::SwitchPrompt, "Discard");
    assert!(closed.text.trim().is_empty(), "Discard shut Profiles");

    // The panel's Profiles button, then Edit on the same profile.
    ui.session.wall.chooser_open = true;
    ui.frame();
    let reopened = ui.click(At::List, "Edit##edit-alice");
    assert!(reopened.has("Editing alice"), "{}", reopened.text);

    drop(held);
    ui.finish_writes();
    let shown = ui.frame();
    assert!(shown.has("Editing alice"), "{}", shown.text);
    assert!(
        !shown.has("Saved"),
        "the closed form's save never shows on the reopened one: {}",
        shown.text
    );
    assert_eq!(ui.disk(), [row("alice", 42, "newpass")]);
}

/// With no save unsettled, Close and the ✕ close Profiles at once, as
/// before: the protection lasts only until the write settles.
#[test]
fn close_needs_no_prompt_once_the_save_settled() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new("profiles-close-settled", &[("alice", "apass", 42)]);
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "newpass".into();
    ui.click(At::Form, "Save");
    ui.finish_writes();
    let saved = ui.frame();
    assert_eq!(saved.above_save(1), ["Saved alice."], "{}", saved.text);

    let closed = ui.click(At::Window, "#CLOSE");
    assert!(closed.text.trim().is_empty(), "the ✕ shut Profiles");
}

/// The Profiles list shows the one saved order, not the vault's
/// alphabetical order: after a saved move, the rows follow it.
#[test]
fn the_profiles_list_shows_the_saved_order_not_the_vaults() {
    let _guard = crate::test_support::imgui_context_guard();
    let _iso = frontend_core::test_support::IsolatedStores::enter("profiles-saved-order");
    let mut ui = ProfilesUi::new(
        "profiles-saved-order",
        &[
            ("zed", "zpass", 1),
            ("anna", "apass", 2),
            ("mike", "mpass", 3),
        ],
    );
    ui.frame();
    assert_eq!(
        ui.session.core.profile_order().names(),
        ["anna", "mike", "zed"],
        "seeded in vault order"
    );
    let op = ui
        .session
        .core
        .profile_order()
        .drop_op(
            ui.session.core.profile_identity("zed").unwrap(),
            ui.session.core.profile_identity("anna").unwrap(),
        )
        .expect("a Profiles drop");
    ui.session
        .reorder_profiles(op, frontend_core::ReorderSurface::Profiles);
    ui.finish_writes();
    let shown = ui.frame();
    let at = |name: &str| {
        shown
            .text
            .find(name)
            .unwrap_or_else(|| panic!("{name} in {}", shown.text))
    };
    assert!(
        at("zed") < at("anna") && at("anna") < at("mike"),
        "saved order, not alphabetical:\n{}",
        shown.text
    );
    assert_eq!(
        ui.session.core.profile_order().names(),
        ["zed", "anna", "mike"]
    );
}

/// A real drag of a Profiles row's name onto another reorders the one
/// saved order (the Fleet's rows follow it), and the drop neither picks
/// or loads a profile nor opens its edit form.
#[test]
fn dragging_a_profiles_row_reorders_the_saved_order_only() {
    let _guard = crate::test_support::imgui_context_guard();
    let _iso = frontend_core::test_support::IsolatedStores::enter("profiles-drag-order");
    let mut ui = ProfilesUi::new(
        "profiles-drag-order",
        &[
            ("alice", "apass", 1),
            ("bob", "bpass", 2),
            ("carol", "cpass", 3),
        ],
    );
    ui.frame();
    assert_eq!(
        ui.session.core.profile_order().names(),
        ["alice", "bob", "carol"]
    );
    let (carol, _) = ui.item_rect(At::List, "carol");
    let (alice, _) = ui.item_rect(At::List, "alice");
    let members = ui.session.core.members().to_vec();
    let focused = ui.session.focused_name();
    let before = crate::session::reorders_submitted();
    crate::fleet::take_drop_markers();
    ui.drag_at(rect_center(carol), rect_center(alice));
    let markers = crate::fleet::take_drop_markers();
    assert!(!markers.is_empty(), "the hover showed an insertion marker");
    let (lands_before, min, max) = *markers.last().unwrap();
    assert!(
        lands_before,
        "carol lands before alice: the marker sits on alice's top edge"
    );
    assert!(
        (min[1] - alice[0][1]).abs() < 1.0 && (max[1] - alice[1][1]).abs() < 1.0,
        "the marker spans alice's row: {min:?} {max:?} vs {alice:?}"
    );
    ui.finish_writes();
    ui.frame();
    assert_eq!(
        crate::session::reorders_submitted(),
        before + 1,
        "one reorder submitted"
    );
    assert_eq!(
        ui.session.core.profile_order().names(),
        ["carol", "alice", "bob"],
        "the saved order moved"
    );
    assert_eq!(ui.session.core.members(), members, "a drop loads nothing");
    assert_eq!(ui.session.focused_name(), focused, "a drop picks nothing");
    assert!(
        !ui.session.profile_editor.is_open(),
        "a drop opens no edit form"
    );
    assert!(ui.session.error.is_none(), "{:?}", ui.session.error);
    ui.session.fleet_model.refresh(&ui.session.core);
    let rows: Vec<&str> = ui
        .session
        .fleet_model
        .rows()
        .iter()
        .map(|row| row.name())
        .collect();
    assert_eq!(rows, ["carol", "alice", "bob"], "the Fleet follows");
}

/// The Profiles window shows a Load-order save's state with the Fleet
/// window closed, read from the core's setting: "Saving…" while the
/// write waits, the failure and the durable order when it fails, and
/// nothing once a later drag saves.
#[test]
fn a_profiles_order_save_shows_saving_then_the_failure_then_clears() {
    use frontend_core::{Setting, SettingStatus};
    use std::sync::atomic::Ordering;
    let _guard = crate::test_support::imgui_context_guard();
    let _iso = frontend_core::test_support::IsolatedStores::enter("profiles-order-feedback");
    let mut ui = ProfilesUi::new(
        "profiles-order-feedback",
        &[
            ("alice", "apass", 1),
            ("bob", "bpass", 2),
            ("carol", "cpass", 3),
        ],
    );
    ui.session.persist_ui = false;
    ui.frame();
    assert_eq!(
        ui.session.core.profile_order().names(),
        ["alice", "bob", "carol"]
    );
    assert!(!ui.session.fleet_open, "the Fleet window stays closed");

    // A drag whose write waits on the disk says so in Profiles.
    let (release, failing) = hold_writes(&ui.session);
    let (carol, _) = ui.item_rect(At::List, "carol");
    let (alice, _) = ui.item_rect(At::List, "alice");
    let shown = ui.drag_at(rect_center(carol), rect_center(alice));
    assert!(
        shown.has("Saving…"),
        "the held save says so in Profiles: {}",
        shown.text
    );

    // The disk fails it: the message and the durable order show.
    drop(release);
    patiently(|| {
        ui.session.pump_status();
        ui.session.poll_panel_preferences();
        match ui.session.core.setting_status(Setting::ProfileOrder) {
            SettingStatus::Failed(_) => Ok(()),
            other => Err(format!(
                "not durable within the wait: the order setting is {other:?}, not failed"
            )),
        }
    })
    .expect("the failed write settles");
    let shown = ui.frame();
    assert!(
        shown.has("Not saved:"),
        "the failure shows in Profiles: {}",
        shown.text
    );
    assert!(!shown.has("Saving…"), "nothing still saves: {}", shown.text);
    let at = |name: &str| {
        shown
            .text
            .find(name)
            .unwrap_or_else(|| panic!("{name} in {}", shown.text))
    };
    assert!(
        at("alice") < at("bob") && at("bob") < at("carol"),
        "the rows are the durable order again:\n{}",
        shown.text
    );
    assert_eq!(
        ui.session.core.profile_order().names(),
        ["alice", "bob", "carol"]
    );

    // A later drag that saves is the action that resolves the message.
    failing.store(false, Ordering::SeqCst);
    let (carol, _) = ui.item_rect(At::List, "carol");
    let (alice, _) = ui.item_rect(At::List, "alice");
    ui.drag_at(rect_center(carol), rect_center(alice));
    patiently(|| {
        ui.session.pump_status();
        ui.session.poll_panel_preferences();
        match ui.session.core.setting_status(Setting::ProfileOrder) {
            SettingStatus::Saved => Ok(()),
            other => Err(format!(
                "not durable within the wait: the order setting is {other:?}, not saved"
            )),
        }
    })
    .expect("the retry saves");
    let shown = ui.frame();
    assert!(
        !shown.has("Not saved:") && !shown.has("Saving…"),
        "the resolved message is gone: {}",
        shown.text
    );
    assert_eq!(
        ui.session.core.profile_order().names(),
        ["carol", "alice", "bob"],
        "the later move saved"
    );
}

/// A profile name too wide for its slot shows a visible "…" where it is
/// cut (never the whole clipped name), and hovering the row shows the
/// whole name in its tooltip.
#[test]
fn a_cut_profile_name_shows_an_ellipsis_and_the_whole_name_on_hover() {
    let _guard = crate::test_support::imgui_context_guard();
    let _iso = frontend_core::test_support::IsolatedStores::enter("profiles-long-name");
    const LONG: &str = "averyverylongprofilenameindeed";
    let mut ui = ProfilesUi::with_geometry(
        "profiles-long-name",
        &[(LONG, "lpass", 1), ("bob", "bpass", 2)],
        [900.0, 700.0],
        [0.0, 0.0],
        [220.0, BASE_WINDOW_H],
    );
    let shown = ui.frame();
    assert!(shown.has("…"), "the cut is marked: {}", shown.text);
    assert!(
        !shown.has(LONG),
        "the whole name does not fit and is not drawn clipped: {}",
        shown.text
    );
    assert!(
        shown.has("aver"),
        "the visible prefix shows: {}",
        shown.text
    );

    // Hover the long row (found by its Edit button, whose rect is on the
    // same row): the tooltip carries the whole name.
    let (edit, _) = ui.item_rect(At::List, &format!("Edit##edit-{LONG}"));
    let hover = [edit[0][0] - 20.0, (edit[0][1] + edit[1][1]) / 2.0];
    ui.ctx.io_mut().add_mouse_pos_event(hover);
    let mut tooltip = false;
    for _ in 0..90 {
        if ui.frame().has(LONG) {
            tooltip = true;
            break;
        }
    }
    assert!(tooltip, "the hover tooltip shows the whole name");
}

/// Warm frames of the open Profiles window — the list's rows, one of
/// them a cut name, and a drag hovering its target with the insertion
/// marker drawn — allocate no more than the same frames with the
/// window closed: the list borrows its rows and reuses its label
/// buffer.
#[test]
fn the_profiles_list_adds_no_allocation_to_a_warm_frame() {
    let _guard = crate::test_support::imgui_context_guard();
    let _iso = frontend_core::test_support::IsolatedStores::enter("profiles-warm-frame");
    const LONG: &str = "averyverylongprofilenameindeed";
    // The 220 px window cuts LONG, as in the ellipsis test above: the
    // measured frames must run the cut-name branch.
    let mut ui = ProfilesUi::with_geometry(
        "profiles-warm-frame",
        &[
            ("alice", "apass", 1),
            (LONG, "lpass", 2),
            ("carol", "cpass", 3),
        ],
        [900.0, 700.0],
        [0.0, 0.0],
        [220.0, BASE_WINDOW_H],
    );
    ui.session.persist_ui = false;
    hydrate_panel_preferences(&mut ui.session);
    if let Some(state) = ui.session.core.local_state_for_test() {
        state
            .operator_script_settings()
            .wait_ready(std::time::Duration::from_secs(60))
            .expect("operator script settings hydrate");
    }
    let shown = ui.frame();
    assert!(
        shown.has("…") && !shown.has(LONG),
        "the drawn row cuts the long name before any counting: {}",
        shown.text
    );
    let (carol, _) = ui.item_rect(At::List, "carol");
    let (alice, _) = ui.item_rect(At::List, "alice");
    let frame_calls = |ui: &mut ProfilesUi, frames: usize, drag: bool| {
        let step = |ui: &mut ProfilesUi, i: usize| {
            if drag {
                // Held over alice without release: a hover frame, the
                // insertion marker's frame.
                let t = i as f32 / frames.max(1) as f32;
                ui.ctx.io_mut().add_mouse_pos_event([
                    rect_center(carol)[0] + (rect_center(alice)[0] - rect_center(carol)[0]) * t,
                    rect_center(carol)[1] + (rect_center(alice)[1] - rect_center(carol)[1]) * t,
                ]);
            }
            ui.raw_frame();
        };
        for i in 0..5 {
            step(ui, i);
        }
        // Markers from the warm-up steps prove nothing about the counted
        // frames: the record starts empty here, at the count.
        crate::fleet::take_drop_markers();
        let before = crate::test_alloc::alloc_calls();
        for i in 0..frames {
            step(ui, i);
        }
        crate::test_alloc::alloc_calls() - before
    };
    // Baseline: the same frames with Profiles closed.
    ui.session.wall.chooser_open = false;
    let closed = frame_calls(&mut ui, 10, false);
    ui.session.wall.chooser_open = true;
    assert_eq!(
        frame_calls(&mut ui, 10, false),
        closed,
        "the open list costs a warm frame allocations"
    );
    // Press on carol and drag toward alice, holding the button.
    ui.ctx.io_mut().add_mouse_pos_event(rect_center(carol));
    ui.raw_frame();
    ui.ctx
        .io_mut()
        .add_mouse_button_event(dear_imgui_rs::MouseButton::Left, true);
    ui.raw_frame();

    assert_eq!(
        frame_calls(&mut ui, 10, true),
        closed,
        "a drag-hover frame of the list costs allocations"
    );
    assert!(
        !crate::fleet::take_drop_markers().is_empty(),
        "the measured drag frames drew the insertion marker"
    );
    ui.ctx
        .io_mut()
        .add_mouse_button_event(dear_imgui_rs::MouseButton::Left, false);
    ui.raw_frame();
}

/// Profiles opened with no edit form (the Profiles button, the dock tab)
/// closes at once from `item` (its ✕ or Close). The close command used to be
/// refused as "not applicable" while no form was open, so nothing closed
/// (regressed in 0.2.5 by the command seam, 05658356f).
fn assert_profiles_without_a_form_closes_from(label: &str, item: &str) {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new(label, &[("alice", "apass", 42)]);
    let open = ui.frame();
    assert!(
        open.has("Close") && !open.has("Editing"),
        "Profiles is open on its list: {}",
        open.text
    );
    let closed = ui.click(At::Window, item);
    assert!(closed.text.trim().is_empty(), "{item} shut Profiles");
    assert!(!ui.session.wall.chooser_open, "{item} cleared the flag");
}

#[test]
fn the_x_closes_profiles_with_no_form() {
    assert_profiles_without_a_form_closes_from("profiles-close-noform-x", "#CLOSE");
}

#[test]
fn close_closes_profiles_with_no_form() {
    assert_profiles_without_a_form_closes_from("profiles-close-noform-button", "Close");
}

/// The same with a clean edit form open (nothing typed, nothing saving):
/// `item` shuts Profiles and the form with it, with no prompt.
fn assert_profiles_with_a_clean_form_closes_from(label: &str, item: &str) {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new(label, &[("alice", "apass", 42)]);
    let editing = ui.click(At::List, "Edit##edit-alice");
    assert!(editing.has("Editing alice"), "{}", editing.text);
    assert!(!ui.session.edit_dirty(), "the form is clean");
    let closed = ui.click(At::Window, item);
    assert!(
        closed.text.trim().is_empty(),
        "{item} shut Profiles: {}",
        closed.text
    );
    assert!(!ui.session.wall.chooser_open, "{item} cleared the flag");
    assert!(
        !ui.session.profile_editor.is_open(),
        "the form closed with the window"
    );
}

#[test]
fn the_x_closes_profiles_with_a_clean_form() {
    assert_profiles_with_a_clean_form_closes_from("profiles-close-clean-x", "#CLOSE");
}

#[test]
fn close_closes_profiles_with_a_clean_form() {
    assert_profiles_with_a_clean_form_closes_from("profiles-close-clean-button", "Close");
}

/// A save whose write fails after it was accepted shows in the form it came
/// from, as well as on the banner: the form keeps its draft and its target,
/// and Save retries.
#[test]
#[cfg(unix)]
fn a_late_write_failure_shows_in_the_form_it_came_from() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new(
        "profiles-late-failure",
        &[("alice", "apass", 42), ("bob", "bpass", 43)],
    );
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "newpass".into();
    let gate = ui.session.core.write_gate();
    let held = gate.lock().unwrap();
    ui.click(At::Form, "Save");
    ui.click(At::List, "Edit##edit-bob");
    ui.click(At::SwitchPrompt, "Keep editing");

    ui.writable(false);
    drop(held);
    ui.finish_writes();
    let shown = ui.frame();
    ui.writable(true);
    assert!(shown.has("Editing alice"), "{}", shown.text);
    assert!(shown.has("credentials:"), "the reason: {}", shown.text);
    assert_eq!(
        shown.above_save(1),
        [frontend_core::NOTHING_SAVED],
        "{}",
        shown.text
    );
    assert!(shown.in_colour(super::ERROR) > 0, "in the error colour");
    assert_eq!(
        ui.session.profile_editor.draft().password_for_test(),
        "newpass",
        "the draft is kept"
    );
    assert!(
        ui.banner().contains("credentials:"),
        "and the banner reports it too"
    );
    assert_eq!(
        ui.disk(),
        [row("alice", 42, "apass"), row("bob", 43, "bpass")],
        "nothing was saved"
    );

    // The form kept its draft and its target, so Save retries the write.
    ui.click(At::Form, "Save");
    ui.finish_writes();
    let saved = ui.frame();
    assert_eq!(saved.above_save(1), ["Saved alice."], "{}", saved.text);
    assert!(
        !saved.has("credentials:"),
        "the earlier failure is gone: {}",
        saved.text
    );
    assert_eq!(
        ui.disk(),
        [row("alice", 42, "newpass"), row("bob", 43, "bpass")],
        "the retry landed"
    );
}

/// A failure that arrives after the operator discarded the form it came from
/// shows in no form: the banner reports it, and the form showing now stays
/// clean.
#[test]
#[cfg(unix)]
fn a_late_failure_after_discarding_the_form_reaches_only_the_banner() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new(
        "profiles-late-discarded",
        &[("alice", "apass", 42), ("bob", "bpass", 43)],
    );
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "newpass".into();
    let gate = ui.session.core.write_gate();
    let held = gate.lock().unwrap();
    ui.click(At::Form, "Save");
    ui.click(At::List, "Edit##edit-bob");
    ui.click(At::SwitchPrompt, "Discard");

    ui.writable(false);
    drop(held);
    ui.finish_writes();
    let shown = ui.frame();
    ui.writable(true);
    assert!(shown.has("Editing bob"), "{}", shown.text);
    assert!(
        !shown.has("credentials:") && !shown.has(frontend_core::NOTHING_SAVED),
        "the failure never shows in bob's form: {}",
        shown.text
    );
    let banner = ui.banner();
    assert!(
        banner.contains("credentials:"),
        "the banner reports it: {banner:?}"
    );
    assert_eq!(
        ui.disk(),
        [row("alice", 42, "apass"), row("bob", 43, "bpass")],
        "nothing was saved"
    );
}

/// A failure after Profiles was closed and the same profile reopened shows
/// only on the banner, not in the new form of the same target.
#[test]
#[cfg(unix)]
fn a_late_failure_after_close_and_reopen_reaches_only_the_banner() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new("profiles-late-reopened", &[("alice", "apass", 42)]);
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "newpass".into();
    let gate = ui.session.core.write_gate();
    let held = gate.lock().unwrap();
    ui.click(At::Form, "Save");
    ui.click(At::Window, "Close");
    ui.click(At::SwitchPrompt, "Discard");
    ui.session.wall.chooser_open = true;
    ui.frame();
    ui.click(At::List, "Edit##edit-alice");

    ui.writable(false);
    drop(held);
    ui.finish_writes();
    let shown = ui.frame();
    ui.writable(true);
    assert!(shown.has("Editing alice"), "{}", shown.text);
    assert!(
        !shown.has("credentials:") && !shown.has(frontend_core::NOTHING_SAVED),
        "the earlier form's failure never shows on the reopened one: {}",
        shown.text
    );
    assert!(ui.banner().contains("credentials:"));
    assert_eq!(ui.disk(), [row("alice", 42, "apass")]);
}

/// Deleting the profile whose save is still queued asks first: the commit
/// can still fail, which puts the profile back and would leave the typed
/// draft nowhere. Keep editing deletes nothing; when the save then fails the
/// form shows the failure on its draft, and Save retries.
#[test]
#[cfg(unix)]
fn deleting_the_target_while_its_save_is_pending_keeps_the_draft_on_failure() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new(
        "profiles-delete-pending",
        &[("alice", "apass", 42), ("bob", "bpass", 43)],
    );
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "newpass".into();
    let gate = ui.session.core.write_gate();
    let held = gate.lock().unwrap();
    ui.click(At::Form, "Save");

    // The delete confirm's body.
    assert!(!ui.session.delete_profile("alice"), "the delete waits");
    let asked = ui.frame();
    assert!(
        asked.has("Editing alice")
            && asked.has("[ Discard ]")
            && asked.has("[ Keep editing ]")
            && asked.has("delete alice"),
        "an unsettled save asks before its profile is deleted: {}",
        asked.text
    );
    let kept = ui.click(At::SwitchPrompt, "Keep editing");
    assert!(kept.has("Editing alice"), "{}", kept.text);
    assert!(!kept.has("[ Discard ]"), "the prompt closed: {}", kept.text);
    assert_eq!(
        ui.session.profile_editor.draft().password_for_test(),
        "newpass",
        "keeping drops nothing"
    );

    ui.writable(false);
    drop(held);
    ui.finish_writes();
    let shown = ui.frame();
    ui.writable(true);
    assert!(shown.has("Editing alice"), "{}", shown.text);
    assert!(shown.has("credentials:"), "the reason: {}", shown.text);
    assert_eq!(
        shown.above_save(1),
        [frontend_core::NOTHING_SAVED],
        "{}",
        shown.text
    );
    assert_eq!(
        ui.session.profile_editor.draft().password_for_test(),
        "newpass",
        "the draft is still there"
    );
    assert_eq!(
        ui.disk(),
        [row("alice", 42, "apass"), row("bob", 43, "bpass")],
        "nothing was deleted or saved"
    );

    ui.click(At::Form, "Save");
    ui.finish_writes();
    let saved = ui.frame();
    assert_eq!(saved.above_save(1), ["Saved alice."], "{}", saved.text);
    assert_eq!(
        ui.disk(),
        [row("alice", 42, "newpass"), row("bob", 43, "bpass")],
        "the retry landed"
    );
}

/// Discard on that prompt is the operator's choice to lose the draft: the
/// form and the profile go, and when the commit then fails the profile is
/// back as it is on disk with only the banner reporting it.
#[test]
#[cfg(unix)]
fn discarding_a_pending_save_to_delete_its_profile_reports_only_on_the_banner() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new(
        "profiles-delete-discard",
        &[("alice", "apass", 42), ("bob", "bpass", 43)],
    );
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "newpass".into();
    let gate = ui.session.core.write_gate();
    let held = gate.lock().unwrap();
    ui.click(At::Form, "Save");
    assert!(!ui.session.delete_profile("alice"));
    ui.frame();
    let deleted = ui.click(At::SwitchPrompt, "Discard");
    assert!(!deleted.has("Editing"), "the form went: {}", deleted.text);

    ui.writable(false);
    drop(held);
    ui.finish_writes();
    let shown = ui.frame();
    ui.writable(true);
    assert!(
        !shown.has("credentials:") && !shown.has(frontend_core::NOTHING_SAVED),
        "{}",
        shown.text
    );
    assert!(ui.banner().contains("chooser:"), "the delete's failure");
    assert_eq!(
        ui.disk(),
        [row("alice", 42, "apass"), row("bob", 43, "bpass")],
        "neither the save nor the delete landed"
    );
    assert!(
        ui.session.core.profile("alice").is_some(),
        "alice is back in the list"
    );
}

/// Turning MultiBox off closes Profiles and its form, so while the form's
/// save is queued it asks first and MultiBox stays on; Keep editing leaves
/// the draft, and a later failure shows on it.
#[test]
#[cfg(unix)]
fn multibox_off_while_a_save_is_pending_asks_and_keeps_the_draft_on_failure() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new("profiles-multibox-pending", &[("alice", "apass", 42)]);
    ui.session.set_multibox(true);
    ui.session.wall.chooser_open = true;
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "newpass".into();
    let gate = ui.session.core.write_gate();
    let held = gate.lock().unwrap();
    ui.click(At::Form, "Save");

    assert!(!ui.session.set_multibox(false), "the toggle waits");
    assert!(ui.session.multibox, "MultiBox is still on");
    let asked = ui.frame();
    assert!(
        asked.has("Editing alice")
            && asked.has("[ Discard ]")
            && asked.has("[ Keep editing ]")
            && asked.has("turn MultiBox off"),
        "{}",
        asked.text
    );
    let kept = ui.click(At::SwitchPrompt, "Keep editing");
    assert!(kept.has("Editing alice") && ui.session.multibox);

    ui.writable(false);
    drop(held);
    ui.finish_writes();
    let shown = ui.frame();
    ui.writable(true);
    assert!(shown.has("Editing alice"), "{}", shown.text);
    assert!(shown.has("credentials:"), "the reason: {}", shown.text);
    assert_eq!(
        ui.session.profile_editor.draft().password_for_test(),
        "newpass",
        "the draft is kept"
    );
    assert_eq!(ui.disk(), [row("alice", 42, "apass")]);

    // Nothing is pending any more: the toggle applies at once.
    assert!(ui.session.set_multibox(false));
    assert!(!ui.session.multibox);
    assert!(!ui.session.profile_editor.is_open());
}

/// Discard on the MultiBox prompt turns it off, form and all.
#[test]
fn discarding_a_pending_save_turns_multibox_off() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new("profiles-multibox-discard", &[("alice", "apass", 42)]);
    ui.session.set_multibox(true);
    ui.session.wall.chooser_open = true;
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "newpass".into();
    let gate = ui.session.core.write_gate();
    let held = gate.lock().unwrap();
    ui.click(At::Form, "Save");
    assert!(!ui.session.set_multibox(false));
    ui.frame();

    ui.click(At::SwitchPrompt, "Discard");
    assert!(!ui.session.multibox);
    assert!(!ui.session.profile_editor.is_open());
    drop(held);
}

/// A Discard / Keep editing prompt that is already open when the save it
/// waited on settles ends with it: it must not say the save "may fail" over
/// the result, which shows on the form instead (a failure with its reason,
/// a success as `Saved`).
#[test]
#[cfg(unix)]
fn an_open_prompt_ends_when_its_save_settles() {
    for fails in [true, false] {
        let _guard = crate::test_support::imgui_context_guard();
        let mut ui = ProfilesUi::new(
            &format!("profiles-prompt-settles-{fails}"),
            &[("alice", "apass", 42)],
        );
        ui.click(At::List, "Edit##edit-alice");
        *ui.session.profile_editor.draft_mut().password_mut() = "newpass".into();
        let gate = ui.session.core.write_gate();
        let held = gate.lock().unwrap();
        ui.click(At::Form, "Save");
        let asked = ui.click(At::Window, "#CLOSE");
        assert!(
            asked.has("[ Discard ]") && asked.has("may fail"),
            "{}",
            asked.text
        );

        ui.writable(!fails);
        drop(held);
        ui.finish_writes();
        let shown = ui.frame();
        ui.writable(true);
        assert!(
            !shown.has("may fail") && !shown.has("[ Discard ]") && !shown.has("[ Keep editing ]"),
            "the prompt is gone once the save settled (fails={fails}): {}",
            shown.text
        );
        assert!(shown.has("Editing alice"), "{}", shown.text);
        if fails {
            assert!(shown.has("credentials:"), "{}", shown.text);
            assert_eq!(
                ui.session.profile_editor.draft().password_for_test(),
                "newpass",
                "the draft is kept"
            );
        } else {
            assert_eq!(shown.above_save(1), ["Saved alice."], "{}", shown.text);
        }
        // The ✕ now closes as usual when nothing is pending.
        if !fails {
            let closed = ui.click(At::Window, "#CLOSE");
            assert!(closed.text.trim().is_empty(), "{}", closed.text);
        }
    }
}

/// A second Save while the first is still being written is refused, not
/// queued: when the first then fails, the form shows the failure and the
/// second attempt never wrote anything.
#[test]
#[cfg(unix)]
fn a_refused_second_save_is_not_queued_behind_a_failing_one() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new(
        "profiles-second-refused",
        &[("alice", "apass", 42), ("bob", "bpass", 43)],
    );
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().username_mut() = "carol".into();
    let gate = ui.session.core.write_gate();
    let held = gate.lock().unwrap();
    ui.click(At::Form, "Save");
    *ui.session.profile_editor.draft_mut().username_mut() = "dave".into();
    assert!(
        !ui.session.save_credentials(),
        "the second attempt is refused while the first is unsettled"
    );

    ui.writable(false);
    drop(held);
    ui.finish_writes();
    let failed = ui.frame();
    ui.writable(true);
    assert!(failed.has("Editing alice"), "{}", failed.text);
    assert_eq!(
        failed.above_save(1),
        [frontend_core::NOTHING_SAVED],
        "{}",
        failed.text
    );
    assert_eq!(
        ui.disk(),
        [row("alice", 42, "apass"), row("bob", 43, "bpass")],
        "neither attempt wrote anything"
    );

    // The form still holds the second draft, so Save now writes that one.
    ui.click(At::Form, "Save");
    ui.finish_writes();
    let saved = ui.frame();
    assert_eq!(saved.above_save(1), ["Saved dave."], "{}", saved.text);
    assert_eq!(
        ui.disk(),
        [row("bob", 43, "bpass"), row("dave", 42, "apass")]
    );
}

/// A save a later save of the same profile superseded in the writer's queue
/// (the operator discarded its form and saved from the next one): the
/// commit fails, and the form showing, the later save's, shows the failure.
#[test]
#[cfg(unix)]
fn a_failure_of_a_superseding_save_shows_in_the_form_that_superseded() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new(
        "profiles-superseded",
        &[("alice", "apass", 42), ("bob", "bpass", 43)],
    );
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "first".into();
    let gate = ui.session.core.write_gate();
    let held = gate.lock().unwrap();
    ui.click(At::Form, "Save");
    ui.click(At::List, "Edit##edit-bob");
    ui.click(At::SwitchPrompt, "Discard");
    // Alice again, from a new form that loads the staged row.
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "second".into();
    ui.click(At::Form, "Save");

    ui.writable(false);
    drop(held);
    ui.finish_writes();
    let shown = ui.frame();
    ui.writable(true);
    assert!(shown.has("Editing alice"), "{}", shown.text);
    assert_eq!(
        shown.above_save(1),
        [frontend_core::NOTHING_SAVED],
        "{}",
        shown.text
    );
    assert_eq!(
        ui.session.profile_editor.draft().password_for_test(),
        "second",
        "the draft is kept"
    );
    assert_eq!(
        ui.disk(),
        [row("alice", 42, "apass"), row("bob", 43, "bpass")]
    );
}

/// A rename whose write fails leaves the form on the old profile, so Save
/// retries the same rename: the profile keeps its uid under the new name
/// and no second profile appears.
#[test]
#[cfg(unix)]
fn a_failed_rename_retries_as_the_same_rename() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new(
        "profiles-rename-retry",
        &[("alice", "apass", 42), ("bob", "bpass", 43)],
    );
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().username_mut() = "carol".into();

    ui.writable(false);
    ui.click(At::Form, "Save");
    ui.finish_writes();
    let failed = ui.frame();
    ui.writable(true);
    assert!(
        failed.has("Editing alice"),
        "the failed rename leaves the form on alice: {}",
        failed.text
    );
    assert!(!failed.has("Saved"), "{}", failed.text);
    assert!(ui.banner().contains("credentials:"));
    assert_eq!(
        ui.disk(),
        [row("alice", 42, "apass"), row("bob", 43, "bpass")]
    );

    ui.click(At::Form, "Save");
    ui.finish_writes();
    let saved = ui.frame();
    assert!(saved.has("Editing carol"), "{}", saved.text);
    assert_eq!(saved.above_save(1), ["Saved carol."], "{}", saved.text);
    assert_eq!(
        ui.disk(),
        [row("bob", 43, "bpass"), row("carol", 42, "apass")],
        "alice renamed in place, no second profile"
    );
}

/// While a rename is being written the form keeps its old target, so Save
/// is disabled until it settles: a second Save (after typing yet another
/// name) is not taken, and no second profile appears.
#[test]
fn save_waits_for_the_forms_save_in_flight() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new("profiles-save-once", &[("alice", "apass", 42)]);
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().username_mut() = "carol".into();
    let gate = ui.session.core.write_gate();
    let held = gate.lock().unwrap();
    let queued = ui.click(At::Form, "Save");
    assert!(
        queued.has("Editing alice"),
        "the form follows the rename only once it is durable: {}",
        queued.text
    );
    *ui.session.profile_editor.draft_mut().username_mut() = "dave".into();
    ui.click(At::Form, "Save");

    drop(held);
    ui.finish_writes();
    let saved = ui.frame();
    assert!(saved.has("Editing carol"), "{}", saved.text);
    assert_eq!(saved.above_save(1), ["Saved carol."], "{}", saved.text);
    assert_eq!(
        ui.disk(),
        [row("carol", 42, "apass")],
        "one rename, no second profile"
    );
}

/// Picking a profile row only moves focus: Profiles stays open with the
/// edit form on its profile and its unsaved draft.
#[test]
fn picking_a_row_keeps_profiles_open_on_the_form() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new(
        "profiles-pick",
        &[("alice", "apass", 42), ("bob", "bpass", 43)],
    );
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "typed".into();

    let picked = ui.click(At::List, "bob");
    assert_eq!(ui.session.focused_name().as_deref(), Some("bob"));
    assert!(
        picked.has("Editing alice"),
        "Profiles stays open on the form: {}",
        picked.text
    );
    assert_eq!(
        ui.session.profile_editor.draft().password_for_test(),
        "typed",
        "the draft is kept"
    );
}

/// Opening another profile over unsaved edits asks first: Keep editing
/// leaves the form and its draft alone, Discard opens the other profile.
#[test]
fn opening_another_profile_over_unsaved_edits_asks_first() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new(
        "profiles-switch-prompt",
        &[("alice", "apass", 42), ("bob", "bpass", 43)],
    );
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "typed".into();

    let asked = ui.click(At::List, "Edit##edit-bob");
    assert!(asked.has("Editing alice"), "{}", asked.text);
    assert!(
        asked.has("[ Discard ]") && asked.has("[ Keep editing ]"),
        "{}",
        asked.text
    );
    // Readable, not a one-character sliver: a short message fits on one
    // line (the 0.1.9.1 RC drew the prompt about 20 px wide).
    let (width, message) = ui.switch_prompt_width();
    assert!(width >= message, "prompt width {width} < message {message}");
    let kept = ui.click(At::SwitchPrompt, "Keep editing");
    assert!(kept.has("Editing alice"), "{}", kept.text);
    assert!(!kept.has("[ Discard ]"), "{}", kept.text);
    assert_eq!(
        ui.session.profile_editor.draft().password_for_test(),
        "typed",
        "keeping drops nothing"
    );

    ui.click(At::List, "Edit##edit-bob");
    let discarded = ui.click(At::SwitchPrompt, "Discard");
    assert!(discarded.has("Editing bob"), "{}", discarded.text);
    assert_eq!(
        ui.session.profile_editor.draft().password_for_test(),
        "bpass",
        "bob's own row loads"
    );
}

/// A Profiles prompt opened from a control at the display's right edge:
/// ImGui places it inside the display, and it keeps that place and width
/// however long it stays open, so both its buttons stay on screen.
fn assert_prompt_holds_on_screen(ui: &mut ProfilesUi, popup: &str) {
    let display = ui.display_size;
    let rects: Vec<_> = (0..60).map(|_| ui.popup_rect(popup)).collect();
    let (pos, size) = rects[2];
    for (frame, &rect) in rects.iter().enumerate().skip(2) {
        assert_eq!(
            rect,
            (pos, size),
            "{popup:?} at frame {frame} is {rect:?}, was {:?}",
            (pos, size)
        );
    }
    assert!(
        pos[0] >= 0.0
            && pos[1] >= 0.0
            && pos[0] + size[0] <= display[0]
            && pos[1] + size[1] <= display[1],
        "{popup:?} at {pos:?} {size:?} leaves the {display:?} display"
    );
    assert!(
        size[0] <= 2.0 * super::DIALOG_W,
        "{popup:?} stays a dialog, not the window's width: {size:?}"
    );
}

/// Profiles docked flush against the right edge of a 1024×768 display.
fn far_right_profiles(label: &str) -> ProfilesUi {
    ProfilesUi::with_geometry(
        label,
        &[("alice", "apass", 42), ("bob", "bpass", 43)],
        [1024.0, 768.0],
        [1024.0 - PANEL_WIDTH, 0.0],
        [PANEL_WIDTH, 768.0],
    )
}

/// The unsaved-edits prompt keeps one width however long it stays open.
/// Its buttons are sized for the gap between them, and any change to the
/// popup's position or width inside its own frame feeds back into that
/// size: a mismatched gap made it 2 px wider every frame, and moving it
/// left inside the popup made it about 5 px wider every frame, until it
/// covered the window.
#[test]
fn the_leave_prompt_keeps_a_stable_width_so_both_buttons_stay_on_screen() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = far_right_profiles("profiles-prompt-width");
    ui.click(At::List, "Edit##edit-alice");
    *ui.session.profile_editor.draft_mut().password_mut() = "typed".into();
    let (edit, _) = ui.item_rect(At::List, "Edit##edit-bob");
    let asked = ui.click_at(rect_center(edit));
    assert!(
        asked.has("[ Discard ]") && asked.has("[ Keep editing ]"),
        "{}",
        asked.text
    );
    assert_prompt_holds_on_screen(&mut ui, super::PROFILE_EDIT_SWITCH_POPUP);
}

/// The delete prompt, opened from a row's ✕ at the display's right edge,
/// holds its width and stays on screen the same way.
#[test]
fn the_delete_prompt_keeps_a_stable_width_so_both_buttons_stay_on_screen() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = far_right_profiles("profiles-delete-prompt-width");
    let (delete, _) = ui.item_rect(At::List, "✕##bob");
    let asked = ui.click_at(rect_center(delete));
    assert!(
        asked.has("Remove bob") && asked.has("[ Cancel ]"),
        "{}",
        asked.text
    );
    assert_prompt_holds_on_screen(&mut ui, super::PROFILE_DELETE_POPUP);
}

/// One frame of the vault prompt's Create vault (`exists` false) or Unlock
/// vault button in a plain window. With `press`, ImGui is asked to activate
/// the button by its id, which presses it on the next frame exactly as a
/// click does and never while it is greyed out. Returns whether the button
/// was drawn greyed out (disabled).
fn vault_pass_button_frame(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
    exists: bool,
    press: bool,
) -> bool {
    use dear_imgui_rs::sys;

    let label = if exists {
        c"Unlock vault"
    } else {
        c"Create vault"
    };
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([800.0, 600.0], 1.0 / 60.0).renderer_has_textures(),
    );
    let ui = ctx.frame();
    let mut disabled = None;
    ui.window("##vault-prompt")
        .position([0.0, 0.0], dear_imgui_rs::Condition::Always)
        .size([320.0, 240.0], dear_imgui_rs::Condition::Always)
        .flags(
            WindowFlags::NO_TITLE_BAR
                | WindowFlags::NO_RESIZE
                | WindowFlags::NO_MOVE
                | WindowFlags::NO_SAVED_SETTINGS
                | WindowFlags::NO_SCROLLBAR,
        )
        .build(|| {
            if press {
                // SAFETY: the frame's context is bound and `label` is a
                // NUL-terminated static string.
                ui.with_bound_context(|| unsafe {
                    sys::igActivateItemByID(sys::igGetID_Str(label.as_ptr()));
                });
            }
            super::vault_pass_button(ui, session, exists);
            // SAFETY: the frame's context is bound; the item ImGui reads
            // back is the one just submitted in this window.
            disabled = Some(ui.with_bound_context(|| unsafe {
                assert_eq!(
                    sys::igGetItemID(),
                    sys::igGetID_Str(label.as_ptr()),
                    "the button is the last item"
                );
                sys::igGetItemFlags() & sys::ImGuiItemFlags_Disabled as sys::ImGuiItemFlags != 0
            }));
        });
    ctx.render();
    disabled.expect("the vault button draws")
}

/// Press the vault button as a click does: asked on one frame, pressed on
/// the next, shown on the one after.
fn press_vault_pass_button(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
    exists: bool,
) {
    vault_pass_button_frame(ctx, session, exists, true);
    vault_pass_button_frame(ctx, session, exists, false);
    vault_pass_button_frame(ctx, session, exists, false);
}

/// Create vault and Unlock vault are greyed out while the typed passphrase
/// cannot be sent (Create: empty once trimmed; Unlock: empty), so no click
/// on them is dropped without a refusal. A usable passphrase is sent
/// exactly as typed.
#[test]
fn the_vault_buttons_are_greyed_out_until_the_passphrase_can_be_sent() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    let mut session = crate::session::Session::new();
    for (exists, typed, usable) in [
        (false, "", false),
        (false, "   ", false),
        (false, " new pass ", true),
        (true, "", false),
        (true, "   ", true),
        (true, "  spaced pass ", true),
    ] {
        session.pass_scratch.clear();
        session.pass_scratch.push_str(typed);
        assert_eq!(
            vault_pass_button_frame(&mut ctx, &mut session, exists, false),
            !usable,
            "vault file exists: {exists}, typed {typed:?}"
        );
    }

    session.pass_scratch.clear();
    session.pass_scratch.push_str("   ");
    let refusals = session.core.refusals();
    press_vault_pass_button(&mut ctx, &mut session, false);
    assert!(session.take_requested_unlock().is_none());
    assert_eq!(
        session.core.refusals(),
        refusals,
        "a greyed-out button records nothing"
    );

    session.pass_scratch.clear();
    session.pass_scratch.push_str("  spaced pass ");
    press_vault_pass_button(&mut ctx, &mut session, true);
    let sent = session.take_requested_unlock().expect("unlock requested");
    assert_eq!(sent.as_str(), "  spaced pass ", "sent exactly as typed");
    assert!(session.pass_scratch.is_empty());
}

/// Content width of the docked Nav config window at scale 1: the width the
/// review's screenshot clipped the Danger routing button at.
const NAV_ROUTING_CONTENT_W: f32 = 330.0;
/// Row of the Danger routing drop-down in the Routing group: after the scope
/// note, the three checkboxes, the bank-fetch scope, the prerequisite note,
/// the two prerequisite checkboxes, and the drop-down's label.
const DANGER_ROUTING_COMBO_ROW: usize = 9;

/// One headless frame of the Routing group in a window whose content area is
/// [`NAV_ROUTING_CONTENT_W`] wide. Returns the group as drawn and the content
/// region's left and right edges.
fn nav_routing_frame(
    ctx: &mut dear_imgui_rs::Context,
    nav: &mut crate::nav_settings::NavSettings,
) -> (super::TestRouting, [f32; 2]) {
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([800.0, 600.0], 1.0 / 60.0).renderer_has_textures(),
    );
    let ui = ctx.frame();
    let pad = ui.clone_style().window_padding()[0];
    let mut drawn = None;
    ui.window("##nav-routing")
        .position([0.0, 0.0], dear_imgui_rs::Condition::Always)
        .size(
            [NAV_ROUTING_CONTENT_W + 2.0 * pad, 500.0],
            dear_imgui_rs::Condition::Always,
        )
        .flags(
            WindowFlags::NO_TITLE_BAR
                | WindowFlags::NO_RESIZE
                | WindowFlags::NO_MOVE
                | WindowFlags::NO_SAVED_SETTINGS
                | WindowFlags::NO_SCROLLBAR,
        )
        .build(|| {
            let left = ui.cursor_screen_pos()[0];
            let right = left + ui.content_region_avail()[0];
            drawn = Some((super::draw_test_nav_routing(ui, nav), [left, right]));
        });
    ctx.render();
    drawn.expect("the routing window draws its body")
}

/// [`nav_routing_frame`] with the pointer at `point`, the left button held
/// when `pressed`.
fn nav_routing_pointer_frame(
    ctx: &mut dear_imgui_rs::Context,
    nav: &mut crate::nav_settings::NavSettings,
    point: [f32; 2],
    pressed: bool,
) -> (super::TestRouting, [f32; 2]) {
    let io = ctx.io_mut();
    io.add_mouse_pos_event(point);
    io.add_mouse_button_event(dear_imgui_rs::MouseButton::Left, pressed);
    nav_routing_frame(ctx, nav)
}

/// Centre of an item rect, where a pointer click lands.
fn rect_centre([min_x, min_y, max_x, max_y]: [f32; 4]) -> [f32; 2] {
    [(min_x + max_x) / 2.0, (min_y + max_y) / 2.0]
}

#[test]
fn nav_panel_edit_persists_only_the_changed_member() {
    let _isolated = frontend_core::test_support::IsolatedStores::enter("panel-nav-member");
    let mut session = crate::session::Session::new();
    let preferences = session.preferences.share();
    let before = crate::nav_settings::NavSettings::default();
    let mut expected_nav = serde_json::to_value(&before).unwrap();
    expected_nav
        .as_object_mut()
        .unwrap()
        .insert("extension".into(), serde_json::json!({"keep": true}));
    crate::test_support::set_patiently(&preferences, "nav", expected_nav.clone());

    let mut after = before.clone();
    after.hop_labels = !after.hop_labels;
    let expected_hop_labels = after.hop_labels;
    super::commit_nav_settings(&mut session, &before, after).unwrap();
    expected_nav["hop_labels"] = expected_hop_labels.into();

    patiently(|| {
        session.poll_panel_preferences();
        let Ok(document) = session.preferences.document() else {
            return Err("not durable within panel Nav preference wait".into());
        };
        if document.get("nav") == Some(&expected_nav) {
            Ok(())
        } else {
            Err("not durable within Nav presentation member wait".into())
        }
    })
    .unwrap();
}

#[test]
fn nav_presentation_writers_keep_disjoint_nested_members() {
    let _isolated = frontend_core::test_support::IsolatedStores::enter("panel-nav-two-writers");
    let mut first = crate::session::Session::new();
    let preferences = first.preferences.share();
    let first_before = first.ui.nav.clone();
    crate::test_support::set_patiently(
        &preferences,
        "nav",
        serde_json::to_value(&first_before).unwrap(),
    );
    let mut second = crate::session::Session::new();
    let second_before = second.ui.nav.clone();
    let mut second_after = second_before.clone();
    second_after.hop_labels = !second_after.hop_labels;
    let expected_hop_labels = second_after.hop_labels;
    super::commit_nav_settings(&mut second, &second_before, second_after).unwrap();
    crate::test_support::patiently(|| {
        preferences.reload().map_err(|error| error.to_string())?;
        if preferences.document().unwrap()["nav"]["hop_labels"] == expected_hop_labels {
            Ok(())
        } else {
            Err("not durable within second Nav writer wait".into())
        }
    })
    .unwrap();
    let mut first_after = first_before.clone();
    first_after.show_nav_path = !first_after.show_nav_path;
    let expected_show_nav_path = first_after.show_nav_path;
    super::commit_nav_settings(&mut first, &first_before, first_after).unwrap();
    crate::test_support::patiently(|| {
        preferences.reload().map_err(|error| error.to_string())?;
        if preferences.document().unwrap()["nav"]["show_nav_path"] == expected_show_nav_path {
            Ok(())
        } else {
            Err("not durable within first Nav writer wait".into())
        }
    })
    .unwrap();
    let saved = preferences.document().unwrap();
    assert_eq!(saved["nav"]["hop_labels"], expected_hop_labels);
    assert_eq!(saved["nav"]["show_nav_path"], expected_show_nav_path);
}

#[test]
fn nav_core_edit_writes_once_and_preserves_other_members() {
    let _isolated = frontend_core::test_support::IsolatedStores::enter("panel-nav-core-member");
    let mut session = crate::session::Session::new();
    let preferences = session.preferences.share();
    let before = session.ui.nav.clone();
    let mut expected_nav = serde_json::to_value(&before).unwrap();
    expected_nav
        .as_object_mut()
        .unwrap()
        .insert("extension".into(), serde_json::json!({"keep": true}));
    crate::test_support::set_patiently(&preferences, "nav", expected_nav.clone());
    let writes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed_writes = std::sync::Arc::clone(&writes);
    let service = session
        .core
        .local_state_for_test()
        .expect("the panel owns its process state service")
        .clone();
    service.set_write_stall_for_test(std::sync::Arc::new(move || {
        observed_writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }));
    let audits = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed_audits = std::sync::Arc::clone(&audits);
    service.set_audit_hook(std::sync::Arc::new(move |record| {
        observed_audits.lock().unwrap().push(record.clone());
    }));

    let mut after = before.clone();
    after.allow_teleports = !after.allow_teleports;
    let expected_allow_teleports = after.allow_teleports;
    super::commit_nav_settings(&mut session, &before, after).unwrap();
    expected_nav["allow_teleports"] = expected_allow_teleports.into();

    crate::test_support::patiently(|| {
        session.pump_status();
        let Ok(document) = session.preferences.document() else {
            return Err("not durable within core Nav preference wait".into());
        };
        if document.get("nav") == Some(&expected_nav) && !session.core.preferences_pending() {
            Ok(())
        } else {
            Err("not durable within core Nav member wait".into())
        }
    })
    .unwrap();
    assert_eq!(writes.load(std::sync::atomic::Ordering::SeqCst), 1);
    let audits = audits.lock().unwrap();
    assert_eq!(audits.len(), 1, "one Nav action has one saved-state audit");
    let api::local_state::AuditOrigin::Submitted { request } = audits[0].origin() else {
        panic!("the Nav audit must name its accepted request");
    };
    let host_play::local_state::RequestState::Settled(api::identity::Settlement::Completed(
        receipt,
    )) = service.request_state(request)
    else {
        panic!("the one Nav request must have one durable result");
    };
    assert_eq!(receipt.request(), Some(request));
    assert_eq!(receipt.version(), audits[0].version());
}

/// A panel started on refused preferences: a Nav config change that cannot
/// be saved shows the saved value again once its save failed, for a walk
/// grant, the manual-walk pause, the special-areas overlay and a panel-only
/// member (docs/api/panel.md: "If the save fails, the control shows the
/// saved value again").
#[test]
fn nav_edit_under_refused_preferences_shows_the_saved_values_again() {
    let _isolated = frontend_core::test_support::IsolatedStores::enter("panel-nav-refused");
    let mut session = crate::session::Session::new();
    let (_dir, legacy, oversize) =
        crate::test_support::bind_refused_store(&mut session, "panel-nav-refused");
    let saved = session.ui.nav.clone();
    assert!(!saved.allow_teleports, "a refused store grants nothing");

    let mut after = saved.clone();
    after.allow_teleports = true;
    after.pause_script_on_manual_walk_abort = !saved.pause_script_on_manual_walk_abort;
    after.show_special_areas = !saved.show_special_areas;
    after.hop_labels = !saved.hop_labels;
    super::commit_nav_settings(&mut session, &saved, after)
        .expect_err("a refused store saves nothing");
    for _ in 0..3 {
        session.pump_status();
        session.poll_panel_preferences();
        session.refresh_walk_permissions();
    }
    assert!(
        !session.preferences_pending(),
        "every refused save has ended"
    );
    let shown = &session.ui.nav;
    assert_eq!(shown.allow_teleports, saved.allow_teleports);
    assert_eq!(
        shown.pause_script_on_manual_walk_abort,
        saved.pause_script_on_manual_walk_abort
    );
    assert_eq!(shown.show_special_areas, saved.show_special_areas);
    assert_eq!(shown.hop_labels, saved.hop_labels);
    assert_eq!(
        std::fs::read(&legacy).unwrap(),
        oversize,
        "nothing is saved over the refused file"
    );
}

/// A panel started on refused preferences: the strip heading order, the
/// Browse category order and a panel colour, changed through the functions
/// the drops and the colour editor call, show the saved value again once
/// their saves failed at once, with the reason at the setting.
#[test]
fn order_and_colour_edits_under_refused_preferences_show_the_saved_values_again() {
    let _isolated = frontend_core::test_support::IsolatedStores::enter("panel-orders-refused");
    let mut session = crate::session::Session::new();
    let mut present: Vec<String> = Vec::new();
    for card in session.scripts.browse_cards() {
        let category = crate::script_picker::display_category(card.category()).to_owned();
        if !present.contains(&category) {
            present.push(category);
        }
    }
    assert!(present.len() > 1, "the registry has several categories");
    let (_dir, legacy, oversize) =
        crate::test_support::bind_refused_store(&mut session, "panel-orders-refused");
    let saved_sections = session.ui.section_order.clone();
    let saved_categories = session.ui.script_category_order.clone();
    let saved_chrome = session.ui.chrome.clone();

    // Each value is checked right after its own edit: a later failure
    // rebases the whole panel view, which would hide an earlier stale one.
    let settle = |session: &mut crate::session::Session, path: &[&str]| {
        for _ in 0..3 {
            session.pump_status();
            session.poll_panel_preferences();
        }
        assert!(
            !session.preferences_pending(),
            "{path:?}: the refused save has ended"
        );
        assert!(
            session.panel_member_error(path).is_some(),
            "{path:?}: the reason shows at the setting"
        );
    };

    super::reorder_heading(&mut session, "log", "status");
    settle(&mut session, &["section_order"]);
    assert_eq!(session.ui.section_order, saved_sections);

    let last = present.last().expect("several categories").clone();
    super::reorder_category(&mut session, &last, &present[0]);
    settle(&mut session, &["script_category_order"]);
    assert_eq!(session.ui.script_category_order, saved_categories);

    let mut chrome = saved_chrome.clone();
    chrome.accent = if chrome.accent == "#123456" {
        "#654321".into()
    } else {
        "#123456".into()
    };
    super::commit_chrome(&mut session, chrome);
    settle(&mut session, &["chrome", "accent"]);
    assert_eq!(session.ui.chrome, saved_chrome);
    assert_eq!(session.ui.section_order, saved_sections);
    assert_eq!(session.ui.script_category_order, saved_categories);
    assert_eq!(
        std::fs::read(&legacy).unwrap(),
        oversize,
        "nothing is saved over the refused file"
    );
}

/// At the docked Nav config width every Routing row stays inside the content
/// region at each Danger routing level. The drop-down spans the width, so its
/// level names never clip; the old plain button ran past the edge at "availabl".
#[test]
fn nav_routing_rows_fit_the_docked_width_at_every_danger_level() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    for level in frontend_core::walk_permissions::DANGER_ROUTING_LEVELS {
        let mut nav = crate::nav_settings::NavSettings::default();
        nav.set_danger_level(level);
        let (routing, [left, right]) = nav_routing_frame(&mut ctx, &mut nav);
        assert!(
            ((right - left) - NAV_ROUTING_CONTENT_W).abs() < 0.5,
            "the test window's content is the docked width, got {}",
            right - left
        );
        // The scope note, three checkboxes, the bank-fetch scope, the
        // prerequisite note, the two prerequisite checkboxes, the
        // drop-down's label and the drop-down, plus the Always warning.
        let notes = usize::from(level == frontend_core::DangerLevel::Always);
        assert_eq!(routing.items.len(), 10 + notes, "routing rows at {level:?}");
        for (index, item) in routing.items.iter().enumerate() {
            let [min_x, _, max_x, _] = *item;
            assert!(
                min_x >= left - 0.5 && max_x <= right + 0.5,
                "routing row {index} at {level:?} spans {min_x}..{max_x}, past the content region {left}..{right}"
            );
        }
    }
}

/// Picking each Danger routing entry in the open drop-down stores that level
/// and reports a change, so the Nav config saves the way the old button did.
#[test]
fn nav_danger_routing_drop_down_stores_each_picked_level() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let levels = frontend_core::walk_permissions::DANGER_ROUTING_LEVELS;
    for (index, target) in levels.into_iter().enumerate() {
        let mut nav = crate::nav_settings::NavSettings::default();
        nav.set_danger_level(levels[(index + 1) % levels.len()]);
        let (routing, _) = nav_routing_frame(&mut ctx, &mut nav);
        let combo = rect_centre(routing.items[DANGER_ROUTING_COMBO_ROW]);

        // Hover the drop-down, then press and release on it to open the popup.
        for pressed in [false, true, false] {
            nav_routing_pointer_frame(&mut ctx, &mut nav, combo, pressed);
        }
        // The popup lays out its entries a frame or two after it opens.
        let mut choices = Vec::new();
        for _ in 0..8 {
            let (routing, _) = nav_routing_pointer_frame(&mut ctx, &mut nav, combo, false);
            choices = routing.choices;
            if choices.len() == levels.len() {
                break;
            }
        }
        assert_eq!(
            choices.len(),
            levels.len(),
            "the open drop-down lists every level"
        );

        // Move onto the entry, then press and release on it.
        let entry = rect_centre(choices[index]);
        let mut changed = false;
        for pressed in [false, false, true, false] {
            let (routing, _) = nav_routing_pointer_frame(&mut ctx, &mut nav, entry, pressed);
            changed |= routing.changed;
        }
        assert!(changed, "picking {target:?} reports a change");
        assert_eq!(nav.danger_level(), target, "the picked entry is stored");
    }
}

/// The Nav config Danger routing drop-down offers all three levels. Picking
/// Always in the open popup submits `SetDangerLevel(Always)`.
#[test]
fn nav_danger_routing_drop_down_offers_three_levels_and_always_submits_set_danger_level() {
    use frontend_core::{DangerLevel, OperatorCommand};

    let _isolated = frontend_core::test_support::IsolatedStores::enter("panel-nav-danger-three");
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let mut session = crate::session::Session::new();
    session.preferences.reload().unwrap();
    session.poll_panel_preferences();
    let mut before = session.ui.nav.clone();
    assert_eq!(before.danger_level(), DangerLevel::Always);
    before.set_danger_level(DangerLevel::Never);
    let mut nav = before.clone();

    let (routing, _) = nav_routing_frame(&mut ctx, &mut nav);
    let combo = rect_centre(routing.items[DANGER_ROUTING_COMBO_ROW]);
    for pressed in [false, true, false] {
        nav_routing_pointer_frame(&mut ctx, &mut nav, combo, pressed);
    }
    let mut choices = Vec::new();
    for _ in 0..8 {
        let (routing, _) = nav_routing_pointer_frame(&mut ctx, &mut nav, combo, false);
        choices = routing.choices;
        if !choices.is_empty() {
            break;
        }
    }
    assert_eq!(
        choices.len(),
        3,
        "the open drop-down lists exactly three items"
    );
    assert_eq!(
        frontend_core::walk_permissions::DANGER_ROUTING_LEVELS.map(DangerLevel::label),
        ["Never", "When survivable", "Always"]
    );

    let always = rect_centre(choices[2]);
    for pressed in [false, false, true, false] {
        nav_routing_pointer_frame(&mut ctx, &mut nav, always, pressed);
    }
    assert_eq!(nav.danger_level(), DangerLevel::Always);

    crate::session::take_submitted_commands();
    super::commit_nav_settings(&mut session, &before, nav).unwrap();
    assert_eq!(
        crate::session::take_submitted_commands(),
        vec![OperatorCommand::SetDangerLevel(DangerLevel::Always)]
    );
}

/// Selecting the middle entry commits exactly one global danger-level command.
#[test]
fn nav_danger_routing_drop_down_submits_when_survivable() {
    use frontend_core::{DangerLevel, OperatorCommand};

    let _isolated = frontend_core::test_support::IsolatedStores::enter("panel-nav-danger-middle");
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let mut session = crate::session::Session::new();
    let before = session.ui.nav.clone();
    let mut nav = before.clone();

    let (routing, _) = nav_routing_frame(&mut ctx, &mut nav);
    let combo = rect_centre(routing.items[DANGER_ROUTING_COMBO_ROW]);
    for pressed in [false, true, false] {
        nav_routing_pointer_frame(&mut ctx, &mut nav, combo, pressed);
    }
    let mut choices = Vec::new();
    for _ in 0..8 {
        let (routing, _) = nav_routing_pointer_frame(&mut ctx, &mut nav, combo, false);
        choices = routing.choices;
        if choices.len() == 3 {
            break;
        }
    }
    assert_eq!(choices.len(), 3, "the open drop-down lists every level");

    let middle = rect_centre(choices[1]);
    for pressed in [false, false, true, false] {
        nav_routing_pointer_frame(&mut ctx, &mut nav, middle, pressed);
    }
    assert_eq!(nav.danger_level(), DangerLevel::WhenSurvivable);

    crate::session::take_submitted_commands();
    super::commit_nav_settings(&mut session, &before, nav).unwrap();
    assert_eq!(
        crate::session::take_submitted_commands(),
        vec![OperatorCommand::SetDangerLevel(DangerLevel::WhenSurvivable)]
    );
}

/// One headless frame of the render-all warning with the pointer at `point`,
/// the left button held when `pressed`. Returns the controls' bounds: "I
/// understand", OK, Cancel, "Don't show again".
fn render_all_frame(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
    point: [f32; 2],
    pressed: bool,
) -> Vec<[f32; 4]> {
    let io = ctx.io_mut();
    io.add_mouse_pos_event(point);
    io.add_mouse_button_event(dear_imgui_rs::MouseButton::Left, pressed);
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([1280.0, 720.0], 1.0 / 60.0)
            .renderer_has_textures(),
    );
    let items = super::draw_test_render_all_warning(ctx.frame(), session);
    ctx.render();
    items
}

/// Hover, press and release on `target`.
fn render_all_click(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
    target: [f32; 4],
) {
    for pressed in [false, true, false] {
        render_all_frame(ctx, session, rect_centre(target), pressed);
    }
}

/// The warning's controls once its window has settled.
fn open_render_all_warning(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
) -> [[f32; 4]; 4] {
    session.wall.render_all_warn_open = true;
    let mut items = Vec::new();
    for _ in 0..3 {
        items = render_all_frame(ctx, session, [0.0, 0.0], false);
    }
    items
        .try_into()
        .expect("the open warning draws its four controls")
}

/// "Don't show again" is disabled until "I understand" is ticked, and then
/// saves the acknowledgement and, once that is durable, does what OK does:
/// the next launch applies an unchecked "only render focused" at once, with
/// no dialog.
#[test]
fn render_all_dont_show_again_needs_understood_then_saves_the_ack() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let mut session = crate::session::Session::new();
    hydrate_panel_preferences(&mut session);
    assert!(
        session.focus.lock().unwrap().only_render_selected,
        "only render focused starts on"
    );
    let [understood, _ok, _cancel, dont_show] = open_render_all_warning(&mut ctx, &mut session);

    render_all_click(&mut ctx, &mut session, dont_show);
    assert!(
        !session.ui.render_all_warning_ack,
        "disabled before I understand"
    );
    assert!(session.wall.render_all_warn_open);
    assert!(session.focus.lock().unwrap().only_render_selected);

    render_all_click(&mut ctx, &mut session, understood);
    assert!(session.wall.render_all_understood);
    render_all_click(&mut ctx, &mut session, dont_show);
    assert!(
        session.wall.render_all_warn_open,
        "the dialog stays until the acknowledgement is durable"
    );
    assert!(
        session.focus.lock().unwrap().only_render_selected,
        "nothing renders all before the acknowledgement is durable"
    );
    await_preference(
        &mut session,
        "render_all_warning_ack",
        serde_json::json!(true),
    );
    assert!(session.ui.render_all_warning_ack);
    assert!(
        !session.wall.render_all_warn_open,
        "the durable acknowledgement closes the dialog"
    );
    assert!(
        !session.focus.lock().unwrap().only_render_selected,
        "the durable acknowledgement does what OK does"
    );
    assert!(
        crate::ui_state::load(&session.preferences)
            .unwrap()
            .render_all_warning_ack,
        "the choice is written to the preferences"
    );

    // The next launch: the box starts on again, and unchecking it applies
    // at once.
    let mut next = crate::session::Session::new();
    hydrate_panel_preferences(&mut next);
    assert!(next.focus.lock().unwrap().only_render_selected);
    super::only_render_selected_clicked(&mut next, false);
    assert!(!next.focus.lock().unwrap().only_render_selected);
    assert!(
        !next.wall.render_all_warn_open,
        "no dialog once acknowledged"
    );
}

/// The text one frame of `draw` shows.
pub(super) fn drawn_text(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
    draw: &dyn Fn(&dear_imgui_rs::Ui, &mut crate::session::Session),
) -> String {
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([1280.0, 720.0], 1.0 / 60.0)
            .renderer_has_textures(),
    );
    {
        let ui = ctx.frame();
        ui.log_to_clipboard(0u32);
        ui.window("feedback surface")
            .size([900.0, 700.0], dear_imgui_rs::Condition::Always)
            .build(|| draw(ui, session));
        ui.log_finish();
    }
    ctx.render();
    drawn.0.take()
}

/// Hold every write of `session`'s service until the returned sender is
/// dropped; each fails while the returned flag is set.
fn hold_writes(
    session: &crate::session::Session,
) -> (
    std::sync::mpsc::Sender<()>,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let service = session
        .core
        .local_state_for_test()
        .expect("the panel owns its process state service")
        .clone();
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = std::sync::Mutex::new(gate);
    service.set_write_stall_for_test(std::sync::Arc::new(move || {
        let _ = gate.lock().unwrap().recv();
    }));
    let failing = std::sync::Arc::new(AtomicBool::new(true));
    let refusing = std::sync::Arc::clone(&failing);
    service.set_write_fault_for_test(std::sync::Arc::new(move || refusing.load(Ordering::SeqCst)));
    (release, failing)
}

/// `shown` without the panel window's Log pane (`### log ###` and what follows
/// it). The pane draws the process log, which every test in this process
/// writes to: a held-lock test's "Preferences not saved: …" line is not the
/// control under test.
fn without_log_pane(shown: String) -> String {
    match shown.split_once("### log ###") {
        Some((before, _)) => before.to_owned(),
        None => shown,
    }
}

/// Every panel-owned setting shows its own saved state at its own control,
/// and the same rule: "Saving…" while its write is held, the failure when it
/// failed (also after the surface was closed and drawn again), and a new write
/// of it is the action that resolves the failure (it shows "Saving…" again,
/// not the old failure). The raster, memory and revision controls, both order
/// controls, the folds, the remembered folders, the debug panel's saved
/// commands, the Fleet toolbar fold and the rail tile's preview fold.
#[test]
fn settings_feedback_every_panel_owned_control_shows_saving_then_the_failure_until_retried() {
    use std::sync::atomic::Ordering;
    type Draw = fn(&dear_imgui_rs::Ui, &mut crate::session::Session);
    struct Surface {
        name: &'static str,
        /// A write of the setting.
        write: fn(&mut crate::session::Session),
        draw: Draw,
    }
    let surfaces = [
        Surface {
            name: "raster",
            write: |s| {
                s.set_focused_raster(frontend_core::command::RasterMode::Cpu);
            },
            draw: |ui, s| super::raster_picker(ui, s),
        },
        Surface {
            name: "memory",
            write: |s| {
                s.set_focused_lowmem(false);
            },
            draw: |ui, s| super::raster_picker(ui, s),
        },
        Surface {
            name: "revision",
            write: |s| {
                s.set_server_revision(289).unwrap();
            },
            draw: |ui, s| super::global_config_section(ui, s),
        },
        Surface {
            name: "category order",
            write: |s| {
                let _ = s.persist_panel_serializable(&["script_category_order"], &["B", "A"]);
            },
            draw: |ui, s| {
                super::script_category_chips(ui, s, &["A".to_owned(), "B".to_owned()]);
            },
        },
        Surface {
            name: "section order",
            write: |s| {
                let _ = s.persist_panel_serializable(&["section_order"], &["log", "status"]);
            },
            draw: |ui, s| super::panel_window(ui, s, None),
        },
        Surface {
            name: "fold",
            write: |s| {
                let user = s.focused_name().unwrap_or_else(|| "_".into());
                let _ = s.persist_panel_member(
                    &["collapsed", user.as_str(), "status"],
                    Some(serde_json::Value::Bool(true)),
                );
            },
            draw: |ui, s| {
                super::section_open(ui, s, "status");
            },
        },
        Surface {
            name: "config fold",
            write: |s| {
                let _ = s.persist_panel_member(
                    &["config_collapsed", "Nav"],
                    Some(serde_json::Value::Bool(true)),
                );
            },
            draw: |ui, s| super::config_section(ui, s, "Nav", |_, _| {}),
        },
        #[cfg(feature = "js")]
        Surface {
            name: "last directory",
            write: |s| {
                let _ = s.persist_panel_serializable(&["script_load_last_dir"], "/somewhere");
            },
            draw: |ui, s| super::file_dialog_body(ui, s, super::DialogMode::File),
        },
        Surface {
            name: "debug favorites",
            write: |s| crate::debug_panel::toggle_favorite_command(s, "cmd"),
            draw: |ui, s| crate::debug_panel::draw(ui, s),
        },
        Surface {
            name: "debug recents",
            write: |s| crate::debug_panel::remember_recent_command(s, "cmd"),
            draw: |ui, s| crate::debug_panel::draw(ui, s),
        },
        Surface {
            name: "fleet toolbar fold",
            write: |s| {
                let _ = s.persist_panel_member(
                    &["fleet_toolbar_open"],
                    Some(serde_json::Value::Bool(false)),
                );
            },
            draw: super::fleet_section,
        },
        Surface {
            name: "rail preview fold",
            write: |s| {
                let _ = s.persist_panel_member(
                    &["rail_preview", "alice"],
                    Some(serde_json::Value::Bool(false)),
                );
            },
            draw: |ui, s| super::rail_preview_feedback_line(ui, s, "alice", 0.0, 400.0),
        },
    ];
    let _guard = crate::test_support::imgui_context_guard();
    let _iso = frontend_core::test_support::IsolatedStores::enter("panel-s3-every-control");
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let mut session = crate::session::Session::new();
    hydrate_panel_preferences(&mut session);
    let settle = |session: &mut crate::session::Session| {
        let deadline = Instant::now() + Duration::from_secs(30);
        while session.preferences_pending() {
            session.pump_status();
            session.poll_panel_preferences();
            assert!(Instant::now() < deadline, "the writes never ended");
            thread::sleep(Duration::from_millis(2));
        }
    };

    // The writer queues a few writes behind the held one: a few controls at a
    // time.
    for chunk in surfaces.chunks(4) {
        let (release, failing) = hold_writes(&session);
        for surface in chunk {
            (surface.write)(&mut session);
        }
        for surface in chunk {
            let shown = without_log_pane(drawn_text(&mut ctx, &mut session, &surface.draw));
            assert!(
                shown.contains("Saving…"),
                "{}: the control says it is saving: {shown}",
                surface.name
            );
            assert!(
                !shown.contains("Preferences not saved"),
                "{}: nothing failed yet: {shown}",
                surface.name
            );
        }

        // The disk fails the held writes.
        drop(release);
        settle(&mut session);
        for surface in chunk {
            let shown = without_log_pane(drawn_text(&mut ctx, &mut session, &surface.draw));
            assert!(
                shown.contains("Preferences not saved"),
                "{}: the failure shows at the control: {shown}",
                surface.name
            );
            assert!(
                !shown.contains("Saving…"),
                "{}: nothing is saving any more: {shown}",
                surface.name
            );
        }

        // A new write of the setting resolves its failure at once: the control
        // says "Saving…" again, not the old failure.
        let (release, failing_again) = hold_writes(&session);
        failing_again.store(false, Ordering::SeqCst);
        failing.store(false, Ordering::SeqCst);
        for surface in chunk {
            (surface.write)(&mut session);
        }
        for surface in chunk {
            let shown = without_log_pane(drawn_text(&mut ctx, &mut session, &surface.draw));
            assert!(
                shown.contains("Saving…") && !shown.contains("Preferences not saved"),
                "{}: the retry resolved the failure: {shown}",
                surface.name
            );
        }
        drop(release);
        settle(&mut session);
        for surface in chunk {
            let shown = without_log_pane(drawn_text(&mut ctx, &mut session, &surface.draw));
            assert!(
                !shown.contains("Saving…") && !shown.contains("Preferences not saved"),
                "{}: saved, nothing to say: {shown}",
                surface.name
            );
        }
    }
}

/// Allocation calls over ten warm frames of the surfaces where the saved
/// settings show their pending and failed state and the session file's
/// status.
fn feedback_frame_calls(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
) -> usize {
    let frame = |ctx: &mut dear_imgui_rs::Context, session: &mut crate::session::Session| {
        ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new([1280.0, 720.0], 1.0 / 60.0)
                .renderer_has_textures(),
        );
        super::draw_test_saved_setting_feedback(ctx.frame(), session);
        ctx.render();
    };
    for _ in 0..5 {
        frame(ctx, session);
    }
    let before = crate::test_alloc::alloc_calls();
    for _ in 0..10 {
        frame(ctx, session);
    }
    crate::test_alloc::alloc_calls() - before
}

/// A saved setting that is pending or failed, and a session file that is
/// writing, add no allocation to a warm frame of the surfaces that show them:
/// the state is drawn from the text the core and the sink already hold.
#[test]
fn settings_feedback_pending_failed_and_writing_states_add_no_allocation_to_a_warm_frame() {
    use frontend_core::command::DrawSwitch;
    use frontend_core::{NavPreference as N, OperatorCommand, Setting, SettingStatus, Targets};
    use std::sync::atomic::{AtomicBool, Ordering};
    let _guard = crate::test_support::imgui_context_guard();
    let _sink = crate::test_support::session_file_lock();
    frontend_core::log_file::apply_session_log_for_test(false);
    let _iso = frontend_core::test_support::IsolatedStores::enter("panel-s3-feedback-alloc");
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let mut session = crate::session::Session::new();
    hydrate_panel_preferences(&mut session);
    let baseline = feedback_frame_calls(&mut ctx, &mut session);

    // Steady: the session file is writing.
    session.set_session_log(true);
    await_preference(
        &mut session,
        frontend_core::log_file::SESSION_LOG_KEY,
        serde_json::Value::Bool(true),
    );
    patiently(|| {
        session.pump_status();
        session.poll_panel_preferences();
        match frontend_core::log_file::session_file_phase() {
            frontend_core::log_file::SessionFilePhase::Writing => Ok(()),
            other => Err(format!(
                "not durable within the wait: the file is {other:?}"
            )),
        }
    })
    .unwrap();
    assert_eq!(
        feedback_frame_calls(&mut ctx, &mut session),
        baseline,
        "a writing session file costs the frame allocations"
    );

    // Pending: the writes are held.
    let service = session
        .core
        .local_state_for_test()
        .expect("the panel owns its process state service")
        .clone();
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = std::sync::Mutex::new(gate);
    service.set_write_stall_for_test(std::sync::Arc::new(move || {
        let _ = gate.lock().unwrap().recv();
    }));
    let failing = std::sync::Arc::new(AtomicBool::new(true));
    let refusing = std::sync::Arc::clone(&failing);
    service.set_write_fault_for_test(std::sync::Arc::new(move || refusing.load(Ordering::SeqCst)));
    let capture = session.draw_shown(DrawSwitch::CaptureInput);
    session.set_capture(!capture);
    for preference in [N::AllowTeleports, N::AllowWilderness, N::AllowBankFetch] {
        session.submit(
            OperatorCommand::SetNavPreference(preference, true),
            Targets::Application,
        );
    }
    assert!(matches!(
        session.core.setting_status(Setting::Nav(N::AllowTeleports)),
        SettingStatus::Pending
    ));
    assert_eq!(
        feedback_frame_calls(&mut ctx, &mut session),
        baseline,
        "a pending setting costs the frame allocations"
    );

    // Failed: the disk fails the held writes.
    drop(release);
    patiently(|| {
        session.pump_status();
        session.poll_panel_preferences();
        if session
            .core
            .setting_failure(Setting::Nav(N::AllowBankFetch))
            .is_some()
            && !session.preferences_pending()
        {
            Ok(())
        } else {
            Err("not durable within the wait: the held writes never failed".to_string())
        }
    })
    .unwrap();
    assert!(session
        .core
        .setting_failure(Setting::Nav(N::AllowTeleports))
        .is_some());
    assert_eq!(
        feedback_frame_calls(&mut ctx, &mut session),
        baseline,
        "a failed setting costs the frame allocations"
    );
    frontend_core::log_file::apply_session_log_for_test(false);
}

/// A "Don't show again" save that fails is not silent: the dialog says
/// "Saving…" while the write is held, then keeps its place and shows the
/// failure under the buttons. Clicking it again is the action that resolves
/// the failure; once the save is durable the dialog closes.
#[test]
fn settings_feedback_render_all_dont_show_again_failure_shows_in_the_dialog_until_retried() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let mut session = crate::session::Session::new();
    hydrate_panel_preferences(&mut session);
    let service = session
        .core
        .local_state_for_test()
        .expect("the panel owns its process state service")
        .clone();
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = std::sync::Mutex::new(gate);
    service.set_write_stall_for_test(std::sync::Arc::new(move || {
        let _ = gate.lock().unwrap().recv();
    }));
    let failing = std::sync::Arc::new(AtomicBool::new(true));
    let refusing = std::sync::Arc::clone(&failing);
    service.set_write_fault_for_test(std::sync::Arc::new(move || refusing.load(Ordering::SeqCst)));
    let notice = frontend_core::Setting::Notice(frontend_core::OperatorNotice::RenderAllWarning);

    let [understood, _ok, _cancel, dont_show] = open_render_all_warning(&mut ctx, &mut session);
    render_all_click(&mut ctx, &mut session, understood);
    render_all_click(&mut ctx, &mut session, dont_show);
    let frame = |ctx: &mut dear_imgui_rs::Context, session: &mut crate::session::Session| {
        session.pump_status();
        session.poll_panel_preferences();
        render_all_frame(ctx, session, [0.0, 0.0], false)
    };
    let items = frame(&mut ctx, &mut session);
    assert!(
        matches!(
            session.core.setting_status(notice),
            frontend_core::SettingStatus::Pending
        ),
        "the held write is pending"
    );
    assert_eq!(items.len(), 5, "the dialog draws its Saving… line");
    assert!(items[4][1] >= dont_show[3], "under the buttons");
    assert!(session.wall.render_all_warn_open);
    assert!(!session.ui.render_all_warning_ack);

    // The disk fails the held write.
    release.send(()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while session.core.setting_failure(notice).is_none() {
        frame(&mut ctx, &mut session);
        assert!(
            std::time::Instant::now() < deadline,
            "the failure never came"
        );
        std::thread::yield_now();
    }
    let items = frame(&mut ctx, &mut session);
    assert_eq!(
        items.len(),
        5,
        "the dialog draws the failure under its buttons"
    );
    assert!(session.wall.render_all_warn_open, "the dialog stays open");
    assert!(!session.ui.render_all_warning_ack, "nothing was saved");
    assert!(
        !crate::ui_state::load(&session.preferences)
            .unwrap()
            .render_all_warning_ack
    );
    assert!(session
        .core
        .setting_failure(notice)
        .is_some_and(|text| text.starts_with("Not saved: ")));

    // The retry is the action that resolves the failure.
    failing.store(false, Ordering::SeqCst);
    drop(release);
    render_all_click(&mut ctx, &mut session, dont_show);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while session.wall.render_all_warn_open {
        frame(&mut ctx, &mut session);
        assert!(
            std::time::Instant::now() < deadline,
            "the retry never settled"
        );
        std::thread::yield_now();
    }
    assert_eq!(session.core.setting_failure(notice), None);
    assert!(session.ui.render_all_warning_ack);
    assert!(
        crate::ui_state::load(&session.preferences)
            .unwrap()
            .render_all_warning_ack
    );
}

/// One panel frame: the session pumps and polls its preference writes, then
/// `draw` runs. Returns the drawn text.
fn preference_frame(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
    draw: &dyn Fn(&dear_imgui_rs::Ui, &mut crate::session::Session),
) -> String {
    session.pump_status();
    session.poll_panel_preferences();
    drawn_text(ctx, session, draw)
}

/// General config heads a panel-owned write failure by what became of the
/// save: "Preference save failed:" over a save that did not happen, and
/// "Preference save outcome unknown:" over one whose COMMIT ended in a disk
/// error that the database could not settle (plan §4.2). The text under the
/// heading agrees with it, and a newer write of the setting replaces both.
#[test]
fn general_config_heads_a_panel_write_failure_by_what_became_of_the_save() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let _guard = crate::test_support::imgui_context_guard();
    let _iso = frontend_core::test_support::IsolatedStores::enter("panel-general-heading");
    let mut ctx = dock_host_context();
    let mut session = crate::session::Session::new();
    hydrate_panel_preferences(&mut session);
    let service = session
        .core
        .local_state_for_test()
        .expect("the panel owns its process state service")
        .clone();
    let failing = std::sync::Arc::new(AtomicBool::new(true));
    let unknown = std::sync::Arc::new(AtomicBool::new(false));
    let refusing = std::sync::Arc::clone(&failing);
    service.set_write_fault_for_test(std::sync::Arc::new(move || refusing.load(Ordering::SeqCst)));
    let unsure = std::sync::Arc::clone(&unknown);
    service.set_write_unknown_for_test(std::sync::Arc::new(move || unsure.load(Ordering::SeqCst)));
    // One write of a panel-owned setting, and General config once it ended
    // in a failure.
    let mut failed_write = |session: &mut crate::session::Session| {
        let value = !session.ui.show_parameters_rail;
        session
            .persist_panel_member(
                &["show_parameters_rail"],
                Some(serde_json::Value::Bool(value)),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while session.panel_preference_write_error().is_none() {
            session.pump_status();
            session.poll_panel_preferences();
            assert!(Instant::now() < deadline, "the failure never settled");
            thread::sleep(Duration::from_millis(2));
        }
        without_log_pane(preference_frame(&mut ctx, session, &|ui, s| {
            super::global_config_section(ui, s)
        }))
    };

    let shown = failed_write(&mut session);
    assert!(shown.contains("Preference save failed:"), "{shown}");
    assert!(shown.contains("Preferences not saved:"), "{shown}");
    assert!(!shown.contains("outcome unknown"), "{shown}");

    failing.store(false, Ordering::SeqCst);
    unknown.store(true, Ordering::SeqCst);
    let shown = failed_write(&mut session);
    assert!(
        shown.contains("Preference save outcome unknown:"),
        "the heading says the outcome is unknown: {shown}"
    );
    assert!(
        shown.contains("Preferences save outcome unknown:"),
        "the text under it says so too: {shown}"
    );
    assert!(
        !shown.contains("Preference save failed:") && !shown.contains("Preferences not saved:"),
        "nothing says the save failed: {shown}"
    );
}

/// T5.3-S4 headed check D-1: while the preferences are refused (here a
/// legacy file another user could have written), General config shows why
/// (the path, the cause and the remedy) where it would show "Loading
/// preferences…", for as long as the refusal stands.
#[cfg(unix)]
#[test]
fn refused_preferences_show_their_cause_and_remedy_in_the_settings_window() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = crate::test_support::imgui_context_guard();
    let iso = frontend_core::test_support::IsolatedStores::enter("panel-s4-refused-window");
    let legacy = iso.home().join(".274bot").join("panel-ui.json");
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    std::fs::write(&legacy, b"{}").unwrap();
    std::fs::set_permissions(&legacy, std::fs::Permissions::from_mode(0o664)).unwrap();
    let mut ctx = dock_host_context();
    let mut session = crate::session::Session::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while session.core.preference_error().is_none() {
        session.pump_status();
        session.poll_panel_preferences();
        assert!(Instant::now() < deadline, "the refusal never settled");
        thread::sleep(Duration::from_millis(2));
    }
    let refusal = session.core.preference_error().unwrap().to_owned();
    for _ in 0..3 {
        let shown = without_log_pane(preference_frame(&mut ctx, &mut session, &|ui, s| {
            super::global_config_section(ui, s)
        }));
        let path = legacy.display().to_string();
        assert!(shown.contains("Preferences not loaded:"), "{shown}");
        assert!(shown.contains(&refusal), "{shown}");
        assert!(shown.contains("writable by other users"), "{shown}");
        assert!(shown.contains(&format!("chmod 600 {path}")), "{shown}");
        assert!(!shown.contains("Loading preferences"), "{shown}");
    }
    std::fs::set_permissions(&legacy, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// A legacy preferences source the database cannot read (a directory at its
/// path, a file the process may not read) is no startup failure (plan §5.1,
/// T5.3 S1 round 2): the saved-data preflight of the panel's start lets it
/// go on, the preferences' own refusal (path, cause, remedy) shows on the
/// banner and in General config, and the bank hint store beside it still
/// saves. Repairing the source lets the next read import it.
#[test]
fn a_bad_legacy_preferences_source_neither_stops_the_panel_start_nor_hides_its_refusal() {
    use frontend_core::test_support::startup::{bank_hint_saves, BadPreferencesSource};
    let _guard = crate::test_support::imgui_context_guard();
    for case in BadPreferencesSource::ALL {
        let iso = frontend_core::test_support::IsolatedStores::enter(&format!(
            "panel-bad-source-{}",
            case.label()
        ));
        let state = iso.home().join(".274bot");
        let source = state.join("panel-ui.json");
        if !case.make(&source) {
            continue;
        }

        // What `run_panel` does before any window, on the same root.
        let root = frontend_core::saved_data::StateRoot::new(state);
        for skip_lock in [false, true] {
            let prompt = super::saved_data_preflight(&root, skip_lock).unwrap_or_else(|error| {
                panic!(
                    "{}: a bad preferences source stopped the start: {error}",
                    case.label()
                )
            });
            assert!(prompt.is_none(), "{}: nothing to ask", case.label());
        }

        let mut ctx = dock_host_context();
        let mut session = crate::session::Session::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while session.core.preference_error().is_none() {
            session.pump_status();
            session.poll_panel_preferences();
            assert!(
                Instant::now() < deadline,
                "{}: the refusal never settled",
                case.label()
            );
            thread::sleep(Duration::from_millis(2));
        }
        let refusal = session.core.preference_error().unwrap().to_owned();
        case.assert_refusal(&refusal, &source);
        assert_eq!(
            session.error.as_deref(),
            Some(refusal.as_str()),
            "{}: the banner shows the refusal",
            case.label()
        );
        for _ in 0..2 {
            let shown = without_log_pane(preference_frame(&mut ctx, &mut session, &|ui, s| {
                super::global_config_section(ui, s)
            }));
            assert!(shown.contains("Preferences not loaded:"), "{shown}");
            assert!(shown.contains(&refusal), "{shown}");
            assert!(!shown.contains("Loading preferences"), "{shown}");
        }
        assert!(
            bank_hint_saves(&session.core, "bob"),
            "{}: the bank hint store beside the refusal keeps working",
            case.label()
        );

        case.repair(&source);
        session.preferences.reload().unwrap();
        session.pump_status();
        session.poll_panel_preferences();
        assert_eq!(
            session.core.preference_error(),
            None,
            "{}: the repaired source reads",
            case.label()
        );
    }
}

/// The Browse window as the operator sees it, with the General config's
/// Global section beside it (where "Saving preferences…" shows).
fn browse_and_global(ui: &dear_imgui_rs::Ui, session: &mut crate::session::Session) {
    super::browse_window_body(ui, session);
    super::global_config_section(ui, session);
}

/// A fresh panel with the Browse window open and the preferences lock held
/// by another program. The operator drops one category chip on another (the
/// user action), and the held write fails. Returns the lock, the order the
/// operator chose and the text of the first frame after the failure.
fn failed_category_drop(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
) -> (std::fs::File, Vec<String>, String) {
    hydrate_panel_preferences(session);
    let mut present: Vec<String> = Vec::new();
    for card in session.scripts.browse_cards() {
        let category = crate::script_picker::display_category(card.category()).to_owned();
        if !present.contains(&category) {
            present.push(category);
        }
    }
    assert!(present.len() > 1, "the registry has several categories");
    let lock = crate::test_support::hold_preferences_lock(&session.preferences);
    preference_frame(ctx, session, &browse_and_global);
    // The drop: the last chip onto the first, as `category_chip_dnd` does on
    // delivery.
    let last = present.last().expect("several categories").clone();
    super::reorder_category(session, &last, &present[0]);
    let order = session.ui.script_category_order.clone();
    assert!(session.preferences_pending(), "the drop is saving");
    // The writer's lock wait ends and every held write fails busy.
    let deadline = Instant::now() + Duration::from_secs(60);
    while session.preferences_pending() {
        session.pump_status();
        session.poll_panel_preferences();
        assert!(Instant::now() < deadline, "the held writes never ended");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        session
            .panel_member_error(&["script_category_order"])
            .is_some_and(|text| text.contains(crate::test_support::HELD_GUARD_CAUSE)),
        "the drop failed busy: {:?}",
        session.panel_member_error(&["script_category_order"])
    );
    let shown = preference_frame(ctx, session, &browse_and_global);
    (lock, order, shown)
}

/// Headed defect 1 (2026-10-27): a failed preference save is final. With
/// the lock still held, the Browse window draws on for longer than the
/// writer's lock wait, and no preference write starts: the failed order is
/// not tried again by itself, and the saved file has no order written by a
/// frame.
#[test]
fn settings_feedback_a_failed_category_order_is_not_saved_again_by_the_browse_window() {
    let _guard = crate::test_support::imgui_context_guard();
    let _iso = frontend_core::test_support::IsolatedStores::enter("panel-s3-r5-no-retry");
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let mut session = crate::session::Session::new();
    let (lock, _order, _) = failed_category_drop(&mut ctx, &mut session);
    let until = Instant::now() + Duration::from_secs(6);
    let mut frames = 0;
    while Instant::now() < until {
        preference_frame(&mut ctx, &mut session, &browse_and_global);
        frames += 1;
        assert!(
            !session.preferences_pending(),
            "frame {frames}: a preference write started without a user action"
        );
        thread::sleep(Duration::from_millis(20));
    }
    drop(lock);
}

/// Headed defect 2: a preference the panel reported as not saved is not
/// written later. After the failure the other program releases the lock;
/// the Browse window draws on and nothing writes the failed (or any other)
/// category order to the real preferences file.
#[test]
fn settings_feedback_a_failed_category_order_is_not_written_after_the_lock_is_released() {
    let _guard = crate::test_support::imgui_context_guard();
    let _iso = frontend_core::test_support::IsolatedStores::enter("panel-s3-r5-no-late-write");
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let mut session = crate::session::Session::new();
    let (lock, _order, _) = failed_category_drop(&mut ctx, &mut session);
    drop(lock);
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until || session.preferences_pending() {
        preference_frame(&mut ctx, &mut session, &browse_and_global);
        thread::sleep(Duration::from_millis(20));
        assert!(
            Instant::now() < until + Duration::from_secs(30),
            "a write never ended"
        );
    }
    let saved = crate::test_support::preferences_on_disk(&session.preferences);
    assert_eq!(
        saved.get("script_category_order"),
        None,
        "the failed order was written after the lock was released, without a user action"
    );
}

/// Headed defect 4: the Browse window's category chips show the failure of
/// the order the operator dropped (not "Saving…"), like the other panel
/// controls, and it clears at the shared error timeout.
#[test]
fn settings_feedback_the_category_chips_show_a_failed_order_until_the_timeout() {
    let _guard = crate::test_support::imgui_context_guard();
    let _iso = frontend_core::test_support::IsolatedStores::enter("panel-s3-r5-chips");
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let mut session = crate::session::Session::new();
    let (lock, _order, first) = failed_category_drop(&mut ctx, &mut session);
    let chips = |ui: &dear_imgui_rs::Ui, s: &mut crate::session::Session| {
        super::browse_window_body(ui, s);
    };
    let mut shown = first;
    for frame in 0..30 {
        assert!(
            shown.contains("Preferences not saved") && !shown.contains("Saving…"),
            "frame {frame}: the chips show the failure: {shown}"
        );
        shown = preference_frame(&mut ctx, &mut session, &chips);
    }
    session.expire_panel_write_errors(Instant::now() + frontend_core::ERROR_MESSAGE_TIMEOUT);
    let shown = preference_frame(&mut ctx, &mut session, &chips);
    assert!(
        !shown.contains("Preferences not saved") && !shown.contains("Saving…"),
        "the failure cleared at the timeout: {shown}"
    );
    drop(lock);
}

/// Headed defect 5: "Saving preferences…" in the General config's Global
/// section settles. Once the held writes failed it is gone and stays gone
/// while the panel draws on with the Browse window open.
#[test]
fn settings_feedback_saving_preferences_settles_after_a_failed_save() {
    let _guard = crate::test_support::imgui_context_guard();
    let _iso = frontend_core::test_support::IsolatedStores::enter("panel-s3-r5-settles");
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let mut session = crate::session::Session::new();
    let (lock, _order, mut shown) = failed_category_drop(&mut ctx, &mut session);
    for frame in 0..30 {
        assert!(
            !shown.contains("Saving preferences…"),
            "frame {frame}: Global still says it is saving: {shown}"
        );
        shown = preference_frame(&mut ctx, &mut session, &browse_and_global);
        thread::sleep(Duration::from_millis(10));
    }
    drop(lock);
}

/// Audit guard (T5.3-S4): the Nav config saves each presentation member as
/// its own setting. With the real preferences lock held, a colour change
/// whose save fails busy is not carried by the save of the next colour the
/// operator changes: after the lock is released the durable document holds
/// the second colour only.
#[test]
fn a_nav_member_save_never_carries_another_failed_nav_member() {
    let _iso = frontend_core::test_support::IsolatedStores::enter("panel-s4-nav-members");
    let mut session = crate::session::Session::new();
    hydrate_panel_preferences(&mut session);
    let lock = crate::test_support::hold_preferences_lock(&session.preferences);
    let before = session.ui.nav.clone();
    let mut first = before.clone();
    first.color_path = "#112233".into();
    super::commit_nav_settings(&mut session, &before, first.clone()).unwrap();
    let mut second = first.clone();
    second.color_text = "#445566".into();
    super::commit_nav_settings(&mut session, &first, second).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while session.panel_member_error(&["nav", "color_path"]).is_none() {
        session.pump_status();
        session.poll_panel_preferences();
        assert!(Instant::now() < deadline, "the first colour never failed");
        thread::sleep(Duration::from_millis(5));
    }
    drop(lock);
    let deadline = Instant::now() + Duration::from_secs(60);
    while session.preferences_pending() {
        session.pump_status();
        session.poll_panel_preferences();
        assert!(Instant::now() < deadline, "the writes never ended");
        thread::sleep(Duration::from_millis(5));
    }
    let document = session.preferences.document().unwrap();
    let nav = document.get("nav").and_then(serde_json::Value::as_object);
    assert_eq!(
        nav.and_then(|nav| nav.get("color_text"))
            .and_then(serde_json::Value::as_str),
        Some("#445566")
    );
    assert_ne!(
        nav.and_then(|nav| nav.get("color_path"))
            .and_then(serde_json::Value::as_str),
        Some("#112233"),
        "the second colour's save carried the first colour's failed value"
    );
}

/// Headed defect 3, the visible state: with the real preferences lock held
/// by another program, "Don't show again" in the render-all warning leaves
/// the rail's "only render focused" box ticked (and the focused-only render
/// policy it draws) while the save is pending, after it failed, and after
/// the lock is released without a new action.
#[test]
fn settings_feedback_only_render_focused_stays_ticked_until_dont_show_again_is_durable() {
    let _guard = crate::test_support::imgui_context_guard();
    let _iso = frontend_core::test_support::IsolatedStores::enter("panel-s3-r5-render-gate");
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let mut session = crate::session::Session::new();
    hydrate_panel_preferences(&mut session);
    let notice = frontend_core::Setting::Notice(frontend_core::OperatorNotice::RenderAllWarning);
    let gate = |ui: &dear_imgui_rs::Ui, s: &mut crate::session::Session| {
        super::render_gate(ui, s);
    };
    let ticked = |shown: &str| shown.contains("[x]") && !shown.contains("[ ]");
    assert!(ticked(&drawn_text(&mut ctx, &mut session, &gate)));
    let lock = crate::test_support::hold_preferences_lock(&session.preferences);
    let [understood, _ok, _cancel, dont_show] = open_render_all_warning(&mut ctx, &mut session);
    render_all_click(&mut ctx, &mut session, understood);
    render_all_click(&mut ctx, &mut session, dont_show);
    let shown = preference_frame(&mut ctx, &mut session, &gate);
    assert!(
        matches!(
            session.core.setting_status(notice),
            frontend_core::SettingStatus::Pending
        ),
        "the held acknowledgement is pending"
    );
    assert!(
        ticked(&shown),
        "pending: the box stays ticked and nothing renders all: {shown}"
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    while session.core.setting_failure(notice).is_none() {
        let shown = preference_frame(&mut ctx, &mut session, &gate);
        assert!(ticked(&shown), "pending: {shown}");
        assert!(Instant::now() < deadline, "the held write never failed");
        thread::sleep(Duration::from_millis(5));
    }
    let shown = preference_frame(&mut ctx, &mut session, &gate);
    assert!(
        ticked(&shown),
        "failed: the box shows the saved value: {shown}"
    );
    assert!(session.focus.lock().unwrap().only_render_selected);

    drop(lock);
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until {
        let shown = preference_frame(&mut ctx, &mut session, &gate);
        assert!(
            ticked(&shown),
            "released: nothing changed by itself: {shown}"
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert!(session.focus.lock().unwrap().only_render_selected);
}

/// OK alone keeps today's behaviour: it applies for this launch, saves
/// nothing, and the next launch asks again.
#[test]
fn render_all_ok_applies_for_this_launch_only() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let mut session = crate::session::Session::new();
    let [understood, ok, _cancel, _dont_show] = open_render_all_warning(&mut ctx, &mut session);

    render_all_click(&mut ctx, &mut session, ok);
    assert!(
        session.wall.render_all_warn_open,
        "OK is disabled before I understand"
    );
    render_all_click(&mut ctx, &mut session, understood);
    render_all_click(&mut ctx, &mut session, ok);
    assert!(!session.wall.render_all_warn_open);
    assert!(!session.focus.lock().unwrap().only_render_selected);
    assert!(!session.ui.render_all_warning_ack);
    assert!(
        !crate::ui_state::load(&session.preferences)
            .unwrap()
            .render_all_warning_ack
    );

    let mut next = crate::session::Session::new();
    assert!(next.focus.lock().unwrap().only_render_selected);
    super::only_render_selected_clicked(&mut next, false);
    assert!(
        next.focus.lock().unwrap().only_render_selected && next.wall.render_all_warn_open,
        "the next launch asks again"
    );
}

fn fleet_test_session(names: &[&str]) -> (crate::session::Session, TestDir) {
    let dir = TestDir::new("fleet-layout");
    let mut session = crate::session::Session::new();
    let mut vault =
        frontend_core::test_support::VaultFixture::create(&dir.join("vault"), "test-passphrase-01");
    for (i, name) in names.iter().enumerate() {
        vault.put(frontend_core::test_support::FixtureProfile::new(name, "pw").uid(1 + i as i32));
    }
    frontend_core::test_support::session::install_vault(&mut session.core, vault);
    session.fleet_model.refresh(&session.core);
    session.fleet_open = true;
    (session, dir)
}

/// One frame of the Fleet window at `size`, with the pointer at `point`
/// (left button held when `pressed`).
fn fleet_frame(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
    size: [f32; 2],
    point: [f32; 2],
    pressed: bool,
) -> crate::fleet::FleetLayout {
    let io = ctx.io_mut();
    io.add_mouse_pos_event(point);
    io.add_mouse_button_event(dear_imgui_rs::MouseButton::Left, pressed);
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([1280.0, 720.0], 1.0 / 60.0)
            .renderer_has_textures(),
    );
    let layout = {
        let ui = ctx.frame();
        // Fix the window's size and place first: the window's own size is
        // only a first-use default.
        ui.window(crate::session::PanelWindow::Fleet.title())
            .position([0.0, 0.0], dear_imgui_rs::Condition::Always)
            .size(size, dear_imgui_rs::Condition::Always)
            .build(|| {});
        crate::fleet::draw_test_window(ui, session)
    };
    ctx.render();
    layout
}

/// Accent-coloured vertices of one rendered frame, each with the clip
/// rect of its draw command.
type AccentVertices = Vec<([f32; 2], [f32; 4])>;

/// One Fleet frame as in [`fleet_frame`], plus every accent-coloured
/// vertex the rendered draw data holds, each with the clip rect of the
/// draw command that carries it: a vertex renders only inside that rect.
fn fleet_frame_accent_vertices(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
    size: [f32; 2],
    point: [f32; 2],
    pressed: bool,
) -> (crate::fleet::FleetLayout, AccentVertices) {
    let io = ctx.io_mut();
    io.add_mouse_pos_event(point);
    io.add_mouse_button_event(dear_imgui_rs::MouseButton::Left, pressed);
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([1280.0, 720.0], 1.0 / 60.0)
            .renderer_has_textures(),
    );
    let layout = {
        let ui = ctx.frame();
        ui.window(crate::session::PanelWindow::Fleet.title())
            .position([0.0, 0.0], dear_imgui_rs::Condition::Always)
            .size(size, dear_imgui_rs::Condition::Always)
            .build(|| {});
        crate::fleet::draw_test_window(ui, session)
    };
    let draw_data = ctx.render();
    let mut accent = Vec::new();
    for list in draw_data.draw_lists() {
        let vertices = list.vtx_buffer();
        let indices = list.idx_buffer();
        for command in list.commands() {
            let dear_imgui_rs::DrawCmd::Elements {
                count, cmd_params, ..
            } = command
            else {
                continue;
            };
            for index in &indices[cmd_params.idx_offset..cmd_params.idx_offset + count] {
                let vertex = &vertices[cmd_params.vtx_offset + *index as usize];
                let colour = dear_imgui_rs::Color::from_imgui_u32(vertex.col).to_array();
                if colour
                    .into_iter()
                    .zip(crate::theme::ACCENT)
                    .all(|(actual, expected)| (actual - expected).abs() <= 1.0 / 255.0)
                {
                    accent.push((vertex.pos, cmd_params.clip_rect));
                }
            }
        }
    }
    (layout, accent)
}

/// The Fleet window's table shares the window's width: no sideways scroll and
/// no column past the edge at the default size and at the minimum size, with
/// every column on.
#[test]
fn fleet_table_fits_the_window_at_default_and_narrow_sizes() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let (mut session, _dir) = fleet_test_session(&["alice", "bob"]);
    session.persist_ui = false;
    let columns = crate::fleet_columns::FleetColumn::ALL;
    for column in columns {
        crate::fleet_columns::set_visible(&mut session.ui.fleet_columns, column, true);
    }
    let cells_per_row = 2 + columns.len();
    for (label, width) in [("default 760", 760.0), ("minimum", crate::fleet::MIN_WIDTH)] {
        let mut layout = crate::fleet::FleetLayout::default();
        for _ in 0..4 {
            layout = fleet_frame(&mut ctx, &mut session, [width, 460.0], [0.0, 0.0], false);
        }
        assert!(
            layout.scroll_max_x < 0.5,
            "{label}: the window scrolls sideways by {}",
            layout.scroll_max_x
        );
        assert!(
            layout.cells.len() >= cells_per_row,
            "{label}: a row is drawn"
        );
        let [content_left, content_right] = layout.content;
        let mut previous_right = content_left;
        for (index, [left, right]) in layout.cells[..cells_per_row].iter().enumerate() {
            assert!(
                *left >= previous_right - 0.5 && right >= left,
                "{label}: column {index} spans {left}..{right} after {previous_right}"
            );
            previous_right = *right;
        }
        let last_right = layout.cells[cells_per_row - 1][1];
        assert!(
            last_right <= content_right + 0.5,
            "{label}: the last column ends at {last_right}, past the window's {content_right}"
        );
        assert!(
            content_right - last_right < 16.0,
            "{label}: the columns leave {} px unused",
            content_right - last_right
        );
    }
}

/// The Sort drop-down shares the filter's row and runs to the edge, the
/// filter fills the rest, and picking an entry sorts by it.
#[test]
fn fleet_sort_shares_the_filter_row_and_stores_the_pick() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let (mut session, _dir) = fleet_test_session(&["alice", "bob"]);
    session.persist_ui = false;
    let size = [760.0, 460.0];
    let mut layout = crate::fleet::FleetLayout::default();
    for _ in 0..3 {
        layout = fleet_frame(&mut ctx, &mut session, size, [0.0, 0.0], false);
    }
    let combo = layout.sort_combo;
    let filter = layout.filter;
    let [content_left, content_right] = layout.content;
    // `-1` width fills to one pixel short of the edge, as Danger routing's does.
    assert!(
        (content_right - combo[2]).abs() <= 1.5 && (filter[0] - content_left).abs() < 1.0,
        "the filter spans {}..{} and the drop-down {}..{}, in {content_left}..{content_right}",
        filter[0],
        filter[2],
        combo[0],
        combo[2]
    );
    assert!(
        (filter[1] - combo[1]).abs() < 1.0 && filter[2] < combo[0],
        "one row, filter first"
    );

    // Open it, then pick "Status" (the third entry, after the default
    // Load order and Name).
    for pressed in [false, true, false] {
        fleet_frame(&mut ctx, &mut session, size, rect_centre(combo), pressed);
    }
    let mut choices = Vec::new();
    for _ in 0..8 {
        choices = fleet_frame(&mut ctx, &mut session, size, rect_centre(combo), false).sort_choices;
        if choices.len() == frontend_core::FleetOrder::CHOICES.len() {
            break;
        }
    }
    assert_eq!(choices.len(), frontend_core::FleetOrder::CHOICES.len());
    assert_eq!(
        session.fleet_model.order(),
        frontend_core::FleetOrder::LoadOrder,
        "Load order is the default"
    );
    let status = rect_centre(choices[2]);
    for pressed in [false, false, true, false] {
        fleet_frame(&mut ctx, &mut session, size, status, pressed);
    }
    assert_eq!(
        session.fleet_model.order(),
        frontend_core::FleetOrder::Status
    );
}

/// One Fleet window frame with the pointer at `at`, then the session sync
/// the product runs once per frame.
fn fleet_reorder_frame(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
    at: [f32; 2],
    down: bool,
) -> crate::fleet::FleetLayout {
    let layout = fleet_frame(ctx, session, [760.0, 460.0], at, down);
    session.pump_status();
    layout
}

/// Press on `from`, drag over several frames, release on `to`, and settle:
/// the layout of the last frame.
fn fleet_drag(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
    from: [f32; 2],
    to: [f32; 2],
) -> crate::fleet::FleetLayout {
    fleet_reorder_frame(ctx, session, from, false);
    fleet_reorder_frame(ctx, session, from, true);
    for step in 1..=4 {
        let t = step as f32 / 4.0;
        let at = [
            from[0] + (to[0] - from[0]) * t,
            from[1] + (to[1] - from[1]) * t,
        ];
        fleet_reorder_frame(ctx, session, at, true);
    }
    fleet_reorder_frame(ctx, session, to, true);
    fleet_reorder_frame(ctx, session, to, false);
    fleet_reorder_frame(ctx, session, to, false)
}

/// Settle a Fleet window of four profiles and return its layout.
fn fleet_reorder_setup(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
) -> crate::fleet::FleetLayout {
    let mut layout = crate::fleet::FleetLayout::default();
    for _ in 0..4 {
        layout = fleet_reorder_frame(ctx, session, [900.0, 600.0], false);
    }
    layout
}

fn saved_order(session: &crate::session::Session) -> Vec<String> {
    session.core.profile_order().names().to_vec()
}

/// Open the toolbar's Marks menu with clicks and return the centre of its
/// Move marked to top entry.
fn fleet_open_move_to_top(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
) -> [f32; 2] {
    let marks = rect_centre(fleet_reorder_setup(ctx, session).marks_button);
    for down in [false, true, false, false] {
        fleet_reorder_frame(ctx, session, marks, down);
    }
    let mut layout = crate::fleet::FleetLayout::default();
    for _ in 0..3 {
        layout = fleet_reorder_frame(ctx, session, [900.0, 600.0], false);
    }
    let entry = layout.move_to_top;
    assert_ne!(
        entry, [0.0; 4],
        "the Marks menu lists Move marked to top: marks at {marks:?}, menu {:?}",
        layout.marks_menu
    );
    rect_centre(entry)
}

/// Dragging a Fleet row's name onto another row moves it in the saved Load
/// order. A filter hides a marked profile between them: it keeps its place
/// relative to the others and keeps its mark.
#[test]
fn fleet_row_drag_reorders_the_saved_order_around_a_hidden_marked_profile() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let (mut session, _dir) = fleet_test_session(&["ax", "bob", "cx", "dx"]);
    session.persist_ui = false;
    session.pump_status();
    assert_eq!(saved_order(&session), ["ax", "bob", "cx", "dx"]);
    let bob = session.core.profile_identity("bob").unwrap();
    session.fleet_model.set_mark_for_test(bob, true);
    // "x" matches ax, cx and dx, and no status text; not bob.
    session.fleet_model.set_filter_for_test("x");
    let layout = fleet_reorder_setup(&mut ctx, &mut session);
    assert_eq!(layout.names.len(), 3, "bob is hidden by the filter");
    let before = crate::session::reorders_submitted();

    // ax (first shown row) onto dx (last shown row).
    crate::fleet::take_drop_markers();
    fleet_drag(
        &mut ctx,
        &mut session,
        rect_centre(layout.names[0]),
        rect_centre(layout.names[2]),
    );
    let markers = crate::fleet::take_drop_markers();
    assert!(!markers.is_empty(), "the hover showed an insertion marker");
    let (lands_before, min, max) = *markers.last().unwrap();
    assert!(
        !lands_before,
        "ax lands after dx: the marker sits on dx's bottom edge"
    );
    assert!(
        min[1] <= layout.names[2][3] && max[1] >= layout.names[2][1],
        "the marker is on dx's row: {min:?} {max:?} vs {:?}",
        layout.names[2]
    );
    assert_eq!(crate::session::reorders_submitted(), before + 1);
    assert_eq!(
        saved_order(&session),
        ["bob", "cx", "dx", "ax"],
        "ax lands after dx; bob keeps its place before cx and dx"
    );
    assert!(
        session.fleet_model.marks().contains(bob),
        "bob stays marked"
    );
    assert!(session.error.is_none(), "{:?}", session.error);
    let layout = fleet_reorder_setup(&mut ctx, &mut session);
    assert_eq!(layout.names.len(), 3);

    // And back up: dx (now second shown) onto cx (first shown) goes
    // before it.
    crate::fleet::take_drop_markers();
    fleet_drag(
        &mut ctx,
        &mut session,
        rect_centre(layout.names[1]),
        rect_centre(layout.names[0]),
    );
    let markers = crate::fleet::take_drop_markers();
    assert!(
        markers.last().is_some_and(|(before, _, _)| *before),
        "dx lands before cx: the marker sits on cx's top edge: {markers:?}"
    );
    assert_eq!(saved_order(&session), ["bob", "dx", "cx", "ax"]);
}

/// The Fleet insertion line renders across its target row, not only
/// across the Profile column: in the rendered draw data, the accent
/// vertices at the line's right end are carried by a draw command whose
/// clip rect reaches that end. (Inside the table each column draws
/// under its own clip; the recorded marker geometry alone cannot show
/// what the renderer keeps.)
#[test]
fn the_fleet_insertion_line_renders_across_the_target_row() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let (mut session, _dir) = fleet_test_session(&["alice", "bob", "carol", "dave"]);
    session.persist_ui = false;
    session.pump_status();
    let layout = fleet_reorder_setup(&mut ctx, &mut session);
    assert_eq!(layout.names.len(), 4);
    let (from, to) = (rect_centre(layout.names[0]), rect_centre(layout.names[3]));

    // Press on alice and hold the drag over dave; the last held frame is
    // the one whose draw data is read back.
    crate::fleet::take_drop_markers();
    fleet_reorder_frame(&mut ctx, &mut session, from, false);
    fleet_reorder_frame(&mut ctx, &mut session, from, true);
    for step in 1..=4 {
        let t = step as f32 / 4.0;
        fleet_reorder_frame(
            &mut ctx,
            &mut session,
            [
                from[0] + (to[0] - from[0]) * t,
                from[1] + (to[1] - from[1]) * t,
            ],
            true,
        );
    }
    let (layout, accent) =
        fleet_frame_accent_vertices(&mut ctx, &mut session, [760.0, 460.0], to, true);
    session.pump_status();
    fleet_reorder_frame(&mut ctx, &mut session, to, false);

    let markers = crate::fleet::take_drop_markers();
    let &(lands_before, min, max) = markers
        .last()
        .expect("the held drag drew an insertion marker");
    assert!(!lands_before, "alice lands after dave: {markers:?}");
    let y = max[1];
    let cells_per_row = layout.cells.len() / layout.names.len();
    let profile_right = layout.cells[3 * cells_per_row + 1][1];
    assert!(
        max[0] > profile_right + 20.0,
        "the marker rect {min:?}..{max:?} spans past the Profile column's right edge {profile_right}"
    );
    let right_end: Vec<_> = accent
        .iter()
        .filter(|(pos, _)| (pos[1] - y).abs() <= 2.5 && pos[0] >= max[0] - 3.0)
        .collect();
    assert!(
        !right_end.is_empty(),
        "the rendered draw data holds the line's right end at x={} y={y}: {accent:?}",
        max[0]
    );
    assert!(
        right_end.iter().any(|(_, clip)| clip[2] >= max[0] - 1.5),
        "the line's right end renders: its vertices' clips end at {:?}, the Profile column at {profile_right}, the row at {}",
        right_end.iter().map(|(_, clip)| clip[2]).collect::<Vec<_>>(),
        max[0]
    );
}

/// With the sort set to Name the same drag does nothing and the Marks
/// menu's Move marked to top is disabled: no reorder is submitted and the
/// saved order stays.
#[test]
fn fleet_row_drag_and_move_marked_do_nothing_outside_load_order() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let (mut session, _dir) = fleet_test_session(&["alice", "bob", "carol", "dave"]);
    session.persist_ui = false;
    session.pump_status();
    let dave = session.core.profile_identity("dave").unwrap();
    session.fleet_model.set_mark_for_test(dave, true);
    session
        .fleet_model
        .set_order_for_test(frontend_core::FleetOrder::Name);
    let layout = fleet_reorder_setup(&mut ctx, &mut session);
    assert_eq!(layout.names.len(), 4);
    let before = crate::session::reorders_submitted();

    fleet_drag(
        &mut ctx,
        &mut session,
        rect_centre(layout.names[0]),
        rect_centre(layout.names[3]),
    );
    let button = fleet_open_move_to_top(&mut ctx, &mut session);
    for down in [false, true, false, false] {
        fleet_reorder_frame(&mut ctx, &mut session, button, down);
    }
    assert_eq!(
        crate::session::reorders_submitted(),
        before,
        "no reorder is submitted"
    );
    assert_eq!(saved_order(&session), ["alice", "bob", "carol", "dave"]);
    assert!(session.error.is_none(), "{:?}", session.error);
}

/// `Move marked to top` (in the Marks menu) moves the marked profiles to
/// the top in their relative order; with nothing marked it is disabled.
#[test]
fn fleet_move_marked_to_top_moves_the_marks_in_their_relative_order() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    let (mut session, _dir) = fleet_test_session(&["alice", "bob", "carol", "dave"]);
    session.persist_ui = false;
    session.pump_status();
    let button = fleet_open_move_to_top(&mut ctx, &mut session);
    let click = |ctx: &mut dear_imgui_rs::Context,
                 session: &mut crate::session::Session,
                 button: [f32; 2]| {
        for down in [false, true, false, false] {
            fleet_reorder_frame(ctx, session, button, down);
        }
    };
    let before = crate::session::reorders_submitted();
    click(&mut ctx, &mut session, button);
    assert_eq!(
        crate::session::reorders_submitted(),
        before,
        "nothing marked: the button is disabled"
    );

    for name in ["dave", "carol"] {
        let identity = session.core.profile_identity(name).unwrap();
        session.fleet_model.set_mark_for_test(identity, true);
    }
    // A click on the disabled entry left the menu open: a click away closes
    // it, then it opens again with the entry enabled.
    for down in [false, true, false, false] {
        fleet_reorder_frame(&mut ctx, &mut session, [900.0, 600.0], down);
    }
    let button = fleet_open_move_to_top(&mut ctx, &mut session);
    click(&mut ctx, &mut session, button);
    assert_eq!(crate::session::reorders_submitted(), before + 1);
    assert_eq!(
        saved_order(&session),
        ["carol", "dave", "alice", "bob"],
        "the marked profiles go to the top, carol before dave as they were"
    );
    assert!(session.error.is_none(), "{:?}", session.error);
}

/// The Send window opens inside the screen and, for a short list, shows every
/// name; a list longer than the screen scrolls inside a window that still
/// fits.
#[test]
fn walk_send_window_opens_on_screen_and_fits_its_list() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ctx = dock_host_context();
    super::amber_style(&mut ctx);
    for (display, bots) in [
        ([1280.0_f32, 720.0], 5),
        ([1280.0, 720.0], 76),
        ([800.0, 480.0], 5),
        ([800.0, 480.0], 40),
    ] {
        let mut session = crate::session::Session::new();
        for index in 0..bots {
            session.core.fleet_mut().add(&format!("bot{index:02}"));
        }
        session.refresh_walk_send();
        session.walk_send.mode = crate::session::WalkSendMode::Group;
        session.walk_send.open = true;
        let mut frame = crate::picker::SendWindowFrame::default();
        for _ in 0..4 {
            ctx.prepare_frame(
                dear_imgui_rs::FramePrepareOptions::new(display, 1.0 / 60.0)
                    .renderer_has_textures(),
            );
            frame = crate::picker::draw_test_walk_send(ctx.frame(), &mut session);
            ctx.render();
        }
        let label = format!("{bots} bots on a {}x{} screen", display[0], display[1]);
        let (pos, size) = (frame.pos, frame.size);
        assert!(
            pos[0] >= 0.0
                && pos[1] >= 0.0
                && pos[0] + size[0] <= display[0] + 0.5
                && pos[1] + size[1] <= display[1] + 0.5,
            "{label}: the window at {pos:?} sized {size:?} is not inside the screen"
        );
        assert_eq!(frame.bot_rows.len(), bots, "{label}: every bot is listed");
        let window_bottom = pos[1] + size[1];
        let first = frame.bot_rows[0];
        assert!(
            first[1] >= pos[1] && first[3] <= window_bottom,
            "{label}: the first name is not visible"
        );
        if bots <= 5 {
            assert!(
                frame.scroll_max_y < 0.5,
                "{label}: a short list must not scroll ({})",
                frame.scroll_max_y
            );
            let last = frame.bot_rows[bots - 1];
            assert!(
                last[3] <= window_bottom,
                "{label}: the last name is cut off"
            );
        } else {
            assert!(
                frame.scroll_max_y > 0.0,
                "{label}: a list taller than the screen scrolls"
            );
            assert!(
                size[1] >= display[1] * 0.5,
                "{label}: the window is sized to show much of the list, got {}",
                size[1]
            );
        }
    }
}

// ---- Profiles: the rs2b0t import and the split editor pane ------------------

#[cfg(feature = "js")]
/// An rs2b0t export (generic names and passwords) with one new account and
/// one the vault already holds.
fn write_rs2b0t_export(dir: &std::path::Path) -> PathBuf {
    let path = dir.join("rs2b0t-profiles.json");
    std::fs::write(
        &path,
        r#"{"kind":"rs2b0t-multibox-profiles","v":1,"profiles":[{"username":"importone","password":"generic-pass-1","world":2},{"username":"alice","password":"generic-pass-2"}],"tabs":[],"activeTab":"Main"}"#,
    )
    .unwrap();
    path
}

#[cfg(feature = "js")]
/// Open the import and preview `export` through the Profiles controls.
fn preview_rs2b0t_export(ui: &mut ProfilesUi, export: &std::path::Path) -> Shown {
    ui.click(At::Window, "Import from rs2b0t…");
    ui.type_into(
        At::Editor,
        "##rs2b0t-import-path",
        &export.display().to_string(),
    );
    ui.click(At::Window, "Preview")
}

#[cfg(feature = "js")]
/// The import runs path → preview → Import → report → delete through the
/// Profiles window's own controls: the preview writes nothing, Import
/// writes the new account and keeps the existing one (Skip), and the
/// export file goes only through the confirm.
#[test]
fn the_profiles_import_runs_from_its_path_to_deleting_the_export() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new("profiles-import-flow", &[("alice", "apass", 42)]);
    let export = write_rs2b0t_export(&ui.dir);
    let preview = preview_rs2b0t_export(&mut ui, &export);
    assert_eq!(
        ui.session.profile_import.stage(),
        frontend_core::rs2b0t_import::Stage::Preview,
        "{}",
        preview.text
    );
    assert!(preview.has("importone"), "{}", preview.text);
    assert_eq!(ui.disk(), [row("alice", 42, "apass")], "the preview wrote");

    ui.click(At::Window, "Import");
    ui.finish_writes();
    ui.frame();
    let report = ui.frame();
    let disk = ui.disk();
    assert_eq!(disk.len(), 2, "{disk:?}");
    assert_eq!(disk[0], row("alice", 42, "apass"), "Skip kept alice");
    assert_eq!(
        (disk[1].0.as_str(), disk[1].2.as_str()),
        ("importone", "generic-pass-1")
    );
    assert!(
        !preview.has("generic-pass") && !report.has("generic-pass"),
        "a password showed"
    );
    assert!(export.exists(), "deleted without asking");

    ui.click(At::Window, "Delete export file…");
    ui.click(At::Popup(super::IMPORT_DELETE_POPUP), "I understand");
    ui.click(At::Popup(super::IMPORT_DELETE_POPUP), "Delete");
    assert!(!export.exists(), "the confirmed delete");
    ui.click(At::Window, "Done##rs2b0t-import");
    assert!(!ui.session.profile_import_open);
    assert!(ui.session.profile_import.is_fresh());
}

#[cfg(feature = "js")]
/// Import over a form with unsaved edits asks Discard / Keep editing
/// first; Keep editing stays on the form, Discard opens the import.
#[test]
fn opening_the_import_over_unsaved_edits_asks_first() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new("profiles-import-dirty", &[("alice", "apass", 42)]);
    ui.click(At::List, "Edit##edit-alice");
    ui.type_char('x');
    assert!(ui.session.edit_dirty());
    ui.click(At::Window, "Import from rs2b0t…");
    assert!(
        ui.session.profile_editor.pending().is_some(),
        "the prompt asks"
    );
    assert!(!ui.session.profile_import_open);

    let kept = ui.click(At::SwitchPrompt, "Keep editing");
    assert!(kept.has("Editing alice"), "{}", kept.text);
    assert!(!ui.session.profile_import_open);
    assert!(ui.session.edit_dirty(), "the draft stays");

    ui.click(At::Window, "Import from rs2b0t…");
    let discarded = ui.click(At::SwitchPrompt, "Discard");
    assert!(ui.session.profile_import_open);
    assert_eq!(ui.session.profile_editor.target(), None);
    assert!(!discarded.has("Editing alice"), "{}", discarded.text);

    // A clean form gives the pane to the import at once.
    ui.click(At::Window, "Cancel##rs2b0t-import");
    ui.click(At::List, "Edit##edit-alice");
    ui.click(At::Window, "Import from rs2b0t…");
    assert!(ui.session.profile_editor.pending().is_none());
    assert!(ui.session.profile_import_open);
    assert_eq!(ui.session.profile_editor.target(), None);
}

#[cfg(feature = "js")]
/// Edit over an import preview drops the preview, which wrote nothing.
#[test]
fn opening_an_edit_drops_an_import_preview() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new("profiles-import-edit", &[("alice", "apass", 42)]);
    let export = write_rs2b0t_export(&ui.dir);
    preview_rs2b0t_export(&mut ui, &export);
    assert_eq!(
        ui.session.profile_import.stage(),
        frontend_core::rs2b0t_import::Stage::Preview
    );
    let editing = ui.click(At::List, "Edit##edit-alice");
    assert!(editing.has("Editing alice"), "{}", editing.text);
    assert!(!ui.session.profile_import_open);
    assert!(
        ui.session.profile_import.is_fresh(),
        "the preview is dropped"
    );
    assert_eq!(ui.disk(), [row("alice", 42, "apass")]);
}

#[cfg(feature = "js")]
/// While the import's writes are being saved the editor pane keeps its
/// report: Edit and New profile wait, and work once the writes settle.
#[test]
fn an_import_being_saved_keeps_the_editor_pane() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut ui = ProfilesUi::new("profiles-import-writing", &[("alice", "apass", 42)]);
    let export = write_rs2b0t_export(&ui.dir);
    preview_rs2b0t_export(&mut ui, &export);
    let gate = ui.session.core.write_gate();
    let hold = gate.lock().unwrap();
    ui.click(At::Window, "Import");
    assert!(ui.session.import_writing());
    ui.click(At::List, "Edit##edit-alice");
    ui.click(At::Window, "New profile");
    ui.session.begin_edit_profile(Some("alice"));
    assert!(ui.session.profile_import_open, "the report stays");
    assert_eq!(ui.session.profile_editor.target(), None);
    drop(hold);
    ui.finish_writes();
    ui.frame();
    ui.frame();
    assert!(!ui.session.import_writing());
    let editing = ui.click(At::List, "Edit##edit-alice");
    assert!(editing.has("Editing alice"), "{}", editing.text);
    assert!(!ui.session.profile_import_open);
}

/// Docked at 330 px the editor pane sits under the list; in a wide window
/// beside it. Either way the window itself never scrolls (the list and the
/// editor pane each scroll on their own), and with a long list Save and
/// Close stay wholly in view.
#[test]
fn profiles_list_and_editor_split_by_width_and_scroll_on_their_own() {
    let _guard = crate::test_support::imgui_context_guard();
    let names: Vec<String> = (0..40).map(|i| format!("prof{i:02}")).collect();
    let profiles: Vec<(&str, &str, i32)> = names
        .iter()
        .enumerate()
        .map(|(i, name)| (name.as_str(), "pass", 100 + i as i32))
        .collect();
    for (label, size, beside) in [
        ("profiles-split-docked", [PANEL_WIDTH, 580.0], false),
        ("profiles-split-wide", [700.0, 580.0], true),
    ] {
        let mut ui = ProfilesUi::with_geometry(label, &profiles, [1008.0, 580.0], [0.0, 0.0], size);
        ui.click(At::List, "Edit##edit-prof00");
        let (scroll, list, editor) = ui.window_scroll();
        assert_eq!(scroll, 0.0, "{label}: the window scrolls");
        assert!(list && editor, "{label}: list {list}, editor {editor}");
        let (edit, _) = ui.item_rect(At::List, "Edit##edit-prof00");
        let (save, _) = ui.item_rect(At::Form, "Save");
        if beside {
            assert!(
                save[0][0] >= edit[1][0],
                "{label}: Save {save:?}, Edit {edit:?}"
            );
        } else {
            assert!(
                save[0][1] >= edit[1][1],
                "{label}: Save {save:?}, Edit {edit:?}"
            );
        }
        for (at, item) in [
            (At::Form, "Save"),
            (At::Form, "Cancel"),
            (At::Window, "Close"),
        ] {
            let (rect, visible) = ui.item_rect(at, item);
            assert!(
                rect[0][0] >= visible[0][0]
                    && rect[0][1] >= visible[0][1]
                    && rect[1][0] <= visible[1][0]
                    && rect[1][1] <= visible[1][1],
                "{label}: {item} at {rect:?} is not wholly in {visible:?}"
            );
        }
    }
}

/// The banner and then the status rows one frame draws for `session`,
/// split at a marker line.
fn draw_banner_and_status(session: &crate::session::Session) -> (String, String) {
    const MARK: &str = "--status rows--";
    let mut ctx = crate::test_support::imgui_context();
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([900.0, 400.0], 1.0 / 60.0).renderer_has_textures(),
    );
    {
        let ui = ctx.frame();
        ui.log_to_clipboard(0u32);
        ui.window("banner")
            .size([880.0, 380.0], dear_imgui_rs::Condition::Always)
            .build(|| {
                super::banner(ui, session, None);
                ui.text(MARK);
                if let Some(detail) = session.core.fleet_view().detail() {
                    super::status_detail_rows(ui, detail, "—", "lowmem");
                }
            });
        ui.log_finish();
    }
    ctx.render();
    let text = drawn.0.take();
    let (banner, status) = text.split_once(MARK).expect("the marker line");
    (banner.to_owned(), status.to_owned())
}

/// LOGIN-NOTICE-1024: the headed check's sequence on the panel. bob's
/// refused login stays on the top line, in the words of the error state
/// line, while the retry's Connecting, a queue wait and a parked logged
/// out replace the state line under it; the status rows show it in place
/// of the `last error` row. It is gone at the shared 15 s timeout, and
/// the error is then history.
#[test]
fn the_panel_top_line_keeps_a_login_notice_through_retry_states_until_it_expires() {
    use crate::session::{Session, SlotIo};
    use frontend_core::surface::{FrameBuf, SlotInput};
    use frontend_core::ERROR_MESSAGE_TIMEOUT as TIMEOUT;
    use host_play::{SlotArm, SlotStatus, StartupPhase};

    let _guard = crate::test_support::imgui_context_guard();
    let refused = "Error connecting to server. (connect: Connection refused)";
    let top = format!("Login {refused}");
    let mut s = Session::new();
    let mut play = frontend_core::test_support::empty_play(&host_play::PlayOptions {
        host: "127.0.0.1".into(),
        transport: client::Transport::Tcp,
        port: 1,
        cache_dir: "/tmp".into(),
        lowmem: true,
        mainland: false,
    });
    play.attach_arm("alice", SlotArm::new(1, false));
    play.attach_arm("bob", SlotArm::new(2, false));
    for name in ["alice", "bob"] {
        s.core.fleet_mut().add(name);
        s.core.insert_slot_io(
            name,
            SlotIo {
                input: SlotInput::new(),
                pixels: FrameBuf::new(),
            },
        );
    }
    s.set_focus_for_test("bob");
    s.core.set_play(Some(play));
    s.login_all();
    let edit = |s: &Session, edit: &dyn Fn(&mut SlotStatus)| {
        let play = s.core.play_for_test().unwrap();
        let mut rows = play.statuses.lock().unwrap();
        match rows.iter_mut().find(|row| row.username == "bob") {
            Some(row) => edit(row),
            None => {
                let mut row = SlotStatus {
                    username: "bob".into(),
                    ..SlotStatus::default()
                };
                edit(&mut row);
                rows.push(row);
            }
        }
    };

    let t0 = Instant::now();
    edit(&s, &|r| {
        r.startup_phase = StartupPhase::Error;
        r.startup_phase_started = t0;
        r.error = Some(refused.into());
    });
    s.core.poll_at(t0);
    let (banner, status) = draw_banner_and_status(&s);
    assert_eq!(banner.matches(&top).count(), 1, "said once:\n{banner}");
    assert!(!status.contains("last error"), "{status}");

    let mut seen = Vec::new();
    for (at, label, state, step) in [
        (
            1,
            "retry connecting",
            "Logging in",
            &(|r: &mut SlotStatus| {
                r.startup_phase = StartupPhase::Connecting;
                r.startup_phase_started = Instant::now();
                r.error = None;
            }) as &dyn Fn(&mut SlotStatus),
        ),
        (
            2,
            "queue wait",
            "Waiting in login queue (2/3)",
            &|r: &mut SlotStatus| {
                r.startup_phase = StartupPhase::Queueing;
                r.startup_phase_started = Instant::now();
                (r.queue_position, r.queue_total) = (2, 3);
            },
        ),
    ] {
        edit(&s, step);
        s.core.poll_at(t0 + Duration::from_secs(at));
        let (banner, status) = draw_banner_and_status(&s);
        assert!(banner.contains(&top), "{label}:\n{banner}");
        assert!(
            banner.contains(state),
            "{label}: the live state too:\n{banner}"
        );
        assert!(
            status.contains(&format!("login {refused}")) && !status.contains("last error"),
            "{label}:\n{status}"
        );
        seen.push(banner);
    }

    s.logout("bob");
    let parked = "Logged out (Log in to connect)";
    for at in [Duration::from_secs(3), TIMEOUT - Duration::from_secs(1)] {
        s.core.poll_at(t0 + at);
        let (banner, _) = draw_banner_and_status(&s);
        assert!(banner.contains(&top), "{at:?}:\n{banner}");
        assert!(banner.contains(parked), "{at:?}:\n{banner}");
        let top_at = banner.find(&top).unwrap();
        assert!(
            top_at < banner.find(parked).unwrap(),
            "the notice comes first"
        );
        seen.push(banner);
    }

    s.core.poll_at(t0 + TIMEOUT);
    let (banner, status) = draw_banner_and_status(&s);
    assert!(!banner.contains("Login Error"), "expired:\n{banner}");
    assert!(banner.contains(parked), "{banner}");
    assert!(
        status.contains(&format!("last error {refused}")),
        "the error is history now:\n{status}"
    );
    println!("LOGIN_NOTICE_PANEL_TOP {seen:#?}\nLOGIN_NOTICE_PANEL_EXPIRED {banner}");
}

#[test]
fn terminal_login_refusal_renders_persistently_in_focused_status_and_unselected_collapsed_cards() {
    use crate::session::{Session, SlotIo};
    use api::lifecycle::LoginRefusal;
    use frontend_core::surface::{FrameBuf, SlotInput};
    use frontend_core::ERROR_MESSAGE_TIMEOUT as TIMEOUT;
    use host_play::{SlotArm, SlotStatus, StartupPhase};

    let _guard = crate::test_support::imgui_context_guard();
    let refusal = LoginRefusal::RevisionCacheOrRsaMismatch;
    let expected_state = format!(
        "Login stopped (code {}): {} Select Log in to retry.",
        refusal.code(),
        refusal.explanation()
    );
    let mut s = Session::new();
    let mut play = frontend_core::test_support::empty_play(&host_play::PlayOptions {
        host: "127.0.0.1".into(),
        transport: client::Transport::Tcp,
        port: 1,
        cache_dir: "/tmp".into(),
        lowmem: true,
        mainland: false,
    });
    play.attach_arm("alice", SlotArm::new(1, false));
    play.attach_arm("bob", SlotArm::new(2, false));
    for name in ["alice", "bob"] {
        s.core.fleet_mut().add(name);
        s.core.insert_slot_io(
            name,
            SlotIo {
                input: SlotInput::new(),
                pixels: FrameBuf::new(),
            },
        );
    }
    s.set_focus_for_test("bob");
    s.core.set_play(Some(play));
    s.login_all();

    let t0 = Instant::now();
    {
        let play = s.core.play_for_test().unwrap();
        let arm = play.arm("bob").unwrap();
        assert!(arm.hold_login_on_server_refusal_for_test(refusal));
        let mut rows = play.statuses.lock().unwrap();
        rows.push(SlotStatus {
            username: "bob".into(),
            startup_phase: StartupPhase::Error,
            startup_phase_started: t0,
            error: Some(expected_state.clone()),
            login_refusal: Some(refusal),
            queue_position: 1,
            queue_total: 2,
            ..SlotStatus::default()
        });
        rows.push(SlotStatus {
            username: "alice".into(),
            startup_phase: StartupPhase::Ready,
            connected: true,
            ingame: true,
            ..SlotStatus::default()
        });
    }
    // Past the 15 s notice timeout: focused banner and status still show the refusal.
    s.core.poll_at(t0 + TIMEOUT * 3);
    let (banner, status) = draw_banner_and_status(&s);
    assert!(banner.contains(&expected_state), "banner:\n{banner}");
    assert!(status.contains(&expected_state), "status:\n{status}");
    assert!(!status.contains("last error"), "status:\n{status}");
    assert!(
        s.core.fleet_view().row("bob").unwrap().queue().is_none(),
        "stopped bot must not produce a queue card"
    );

    // Switch focus away from bob and collapse bob's preview: bob's card still
    // shows `Login stopped (code 6)` and its explanation, while alice's does not.
    s.set_focus_for_test("alice");
    s.core.poll_at(t0 + TIMEOUT * 3 + Duration::from_secs(1));
    let bob_row = s.core.fleet_view().row("bob").unwrap().snapshot();
    let alice_row = s.core.fleet_view().row("alice").unwrap().snapshot();
    let draw_card = |row: &frontend_core::FleetRow| -> String {
        let mut ctx = crate::test_support::imgui_context();
        let drawn = DrawnText::default();
        ctx.set_clipboard_backend(drawn.clone());
        let labels = super::CapLabels {
            title: format!("{}: {}###cap", row.name(), row.brief()),
            ..super::CapLabels::default()
        };
        ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new([480.0, 200.0], 1.0 / 60.0)
                .renderer_has_textures(),
        );
        {
            let ui = ctx.frame();
            ui.log_to_clipboard(0u32);
            ui.window("card")
                .size([460.0, 180.0], dear_imgui_rs::Condition::Always)
                .build(|| {
                    let mut marked = false;
                    let _ = super::rail_cap(
                        ui,
                        row,
                        &labels,
                        super::CapDrawState {
                            is_focused: false,
                            width: 420.0,
                            preview: false,
                            restart_required: false,
                            debug_actions: false,
                            switch_world: false,
                        },
                        &mut marked,
                        None,
                    );
                    super::rail_refusal_line(ui, row, ui.cursor_pos()[0], 420.0);
                });
            ui.log_finish();
        }
        ctx.render();
        drawn.0.take()
    };

    let bob_card = draw_card(&bob_row);
    assert!(
        bob_card.contains("bob: Login stopped (code 6)"),
        "unselected collapsed card cap:\n{bob_card}"
    );
    assert!(
        bob_card.contains(refusal.explanation()),
        "unselected collapsed card explanation:\n{bob_card}"
    );
    let alice_card = draw_card(&alice_row);
    assert!(
        !alice_card.contains("Login stopped") && !alice_card.contains(refusal.explanation()),
        "sibling card must not inherit refusal:\n{alice_card}"
    );
}

/// An unverified catalog card is still selectable. A genuine import failure
/// retains its specifier on the same status line.
#[cfg(feature = "js")]
#[test]
fn browse_card_draws_unverified_status_and_a_real_import_failure() {
    use crate::session::Session;

    let _guard = crate::test_support::imgui_context_guard();
    let dir = TestDir::new("browse-unverified");
    let root = dir.join("rs2b0t");
    let scripts = root.join("src/bot/scripts");
    std::fs::create_dir_all(scripts.join("Woodcutter")).unwrap();
    std::fs::create_dir_all(scripts.join("AccountLeveler")).unwrap();
    std::fs::write(
        scripts.join("index.ts"),
        "import Woodcutter from './Woodcutter/Woodcutter.js';\n\
         import AccountLeveler from './AccountLeveler/AccountLeveler.js';\n\
         ScriptRegistry.register({ name: 'Woodcutter', create: () => new Woodcutter() });\n\
         ScriptRegistry.register({ name: 'AccountLeveler', create: () => new AccountLeveler() });\n",
    )
    .unwrap();
    let body = "import { Game } from '../../api/game/Game.js';\n\
                export default class T extends LoopingBot { loop() {} }";
    std::fs::write(scripts.join("Woodcutter/Woodcutter.ts"), body).unwrap();
    std::fs::write(
        scripts.join("AccountLeveler/AccountLeveler.ts"),
        "import x from '../../event/webwalk/Something.js';\n\
         export default class T extends LoopingBot { loop() {} }",
    )
    .unwrap();

    let mut session = Session::new();
    session.scripts.use_library_at(
        frontend_core::test_support::scripts::catalogue_references_at(&dir.join("state")),
        dir.join("cache"),
    );
    session
        .scripts
        .register_catalog(&root)
        .expect("fixture catalog registers");

    let mut ctx = crate::test_support::imgui_context();
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    for _ in 0..2 {
        ctx.prepare_frame(
            dear_imgui_rs::FramePrepareOptions::new([900.0, 700.0], 1.0 / 60.0)
                .renderer_has_textures(),
        );
        {
            let ui = ctx.frame();
            ui.log_to_clipboard(0u32);
            ui.window("browse")
                .size([520.0, 600.0], dear_imgui_rs::Condition::Always)
                .build(|| {
                    for card in session.scripts.browse_cards() {
                        if matches!(card.name(), "Woodcutter" | "AccountLeveler") {
                            super::browse_script_card(ui, &session, card, false, 480.0);
                        }
                    }
                });
            ui.log_finish();
        }
        ctx.render();
    }
    let text = drawn.0.take();
    assert_eq!(text.matches("unverified on 274bot").count(), 2, "{text}");
    assert!(
        text.contains("unverified on 274bot — failed import: ../../event/webwalk/Something.js"),
        "{text}"
    );
    assert!(!text.contains("unavailable:"), "{text}");
}

/// One frame of the Woodcutter and AccountLeveler Browse cards, with the
/// pointer at `point`: the drawn text and every vertex's position and colour.
#[cfg(feature = "js")]
fn browse_card_frame(
    ctx: &mut dear_imgui_rs::Context,
    drawn: &DrawnText,
    session: &crate::session::Session,
    point: [f32; 2],
) -> (String, Vec<([f32; 2], u32)>) {
    ctx.io_mut().add_mouse_pos_event(point);
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([900.0, 700.0], 1.0 / 60.0).renderer_has_textures(),
    );
    {
        let ui = ctx.frame();
        ui.log_to_clipboard(0u32);
        ui.window("browse")
            .position([0.0, 0.0], dear_imgui_rs::Condition::Always)
            .size([520.0, 600.0], dear_imgui_rs::Condition::Always)
            .build(|| {
                for card in session.scripts.browse_cards() {
                    if matches!(card.name(), "Woodcutter" | "AccountLeveler") {
                        super::browse_script_card(ui, session, card, false, 480.0);
                    }
                }
            });
        ui.log_finish();
    }
    let vertices = ctx
        .render()
        .draw_lists()
        .flat_map(|list| list.vtx_buffer().iter().map(|v| (v.pos, v.col)))
        .collect();
    (drawn.0.take(), vertices)
}

/// A catalog card the release verified draws `verified on 274bot` in green,
/// and hovering that line shows the rs2b0t commit it was proven at. A
/// verified card's import failure still draws as the plain error.
#[cfg(feature = "js")]
#[test]
fn browse_card_draws_verified_status_in_green_with_its_rs2b0t_commit_on_hover() {
    use crate::session::Session;

    let _guard = crate::test_support::imgui_context_guard();
    let dir = TestDir::new("browse-verified");
    let root = dir.join("rs2b0t");
    let scripts = root.join("src/bot/scripts");
    std::fs::create_dir_all(scripts.join("Woodcutter")).unwrap();
    std::fs::create_dir_all(scripts.join("AccountLeveler")).unwrap();
    std::fs::write(
        scripts.join("index.ts"),
        "import Woodcutter from './Woodcutter/Woodcutter.js';\n\
         import AccountLeveler from './AccountLeveler/AccountLeveler.js';\n\
         ScriptRegistry.register({ name: 'Woodcutter', create: () => new Woodcutter() });\n\
         ScriptRegistry.register({ name: 'AccountLeveler', create: () => new AccountLeveler() });\n",
    )
    .unwrap();
    std::fs::write(
        scripts.join("Woodcutter/Woodcutter.ts"),
        "import { Game } from '../../api/game/Game.js';\n\
         export default class T extends LoopingBot { loop() {} }",
    )
    .unwrap();
    std::fs::write(
        scripts.join("AccountLeveler/AccountLeveler.ts"),
        "import x from '../../event/webwalk/Something.js';\n\
         export default class T extends LoopingBot { loop() {} }",
    )
    .unwrap();

    let mut session = Session::new();
    session.scripts.use_library_at(
        frontend_core::test_support::scripts::catalogue_references_at(&dir.join("state")),
        dir.join("cache"),
    );
    session
        .scripts
        .register_catalog(&root)
        .expect("fixture catalog registers");
    let rows: String = session
        .scripts
        .browse_cards()
        .filter(|card| matches!(card.name(), "Woodcutter" | "AccountLeveler"))
        .map(|card| {
            let sha = card.loaded().expect("a catalog card is loaded").sha256();
            format!(
                "{sha}\t{}\tae56ccc95ba5681b12f1f66ec2adea14427fe497\n",
                card.name()
            )
        })
        .collect();
    let _verified = frontend_core::scripts::VerifiedCatalogOverride::enter(&rows);

    let mut ctx = crate::test_support::imgui_context();
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    let away = [890.0, 690.0];
    let (mut text, mut vertices) = browse_card_frame(&mut ctx, &drawn, &session, away);
    for _ in 0..2 {
        (text, vertices) = browse_card_frame(&mut ctx, &drawn, &session, away);
    }
    assert_eq!(text.matches("verified on 274bot").count(), 1, "{text}");
    assert!(!text.contains("unverified"), "{text}");
    assert!(
        text.contains("failed import: ../../event/webwalk/Something.js"),
        "{text}"
    );
    assert!(
        !text.contains("rs2b0t ae56ccc9"),
        "no hover, no tooltip: {text}"
    );
    let packed = |colour: [f32; 4]| {
        u32::from_le_bytes(colour.map(|c| (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8))
    };
    assert!(
        !vertices
            .iter()
            .any(|(_, colour)| *colour == packed(super::WARN)),
        "no card draws the unverified warning colour"
    );
    let green: Vec<[f32; 2]> = vertices
        .iter()
        .filter(|(_, colour)| *colour == packed(super::GREEN))
        .map(|(pos, _)| *pos)
        .collect();
    assert!(!green.is_empty(), "the verified status draws in green");
    let (min, max) = green
        .iter()
        .fold(([f32::MAX; 2], [f32::MIN; 2]), |(min, max), pos| {
            (
                [min[0].min(pos[0]), min[1].min(pos[1])],
                [max[0].max(pos[0]), max[1].max(pos[1])],
            )
        });
    let hover = [(min[0] + max[0]) / 2.0, (min[1] + max[1]) / 2.0];
    let tooltip = (0..90).any(|_| {
        browse_card_frame(&mut ctx, &drawn, &session, hover)
            .0
            .contains("rs2b0t ae56ccc9")
    });
    assert!(
        tooltip,
        "hovering the verified line shows its rs2b0t commit"
    );
}

/// A walk refusal that names 99 danger zones, as a script's park reason.
fn zone_reason() -> String {
    let zones: Vec<String> = (0..99)
        .map(|i| {
            format!(
                "Ogre (L53) at 2567,{} level 0 [ogre@2567,{},0]",
                3000 + i,
                3000 + i
            )
        })
        .collect();
    format!(
        "blocked by danger zones: {}; to allow it, set Danger routing to Always in Nav config",
        zones.join(", ")
    )
}

fn parked_detail(reason: &str) -> frontend_core::SlotDetail {
    let status = frontend_core::test_support::scripts::NativeStatus::working(
        frontend_core::scripts::CompiledCardId::lookup("Quester").unwrap(),
    )
    .with_text_field("action_state", "Action", "blocked")
    .with_text_field("block_reason", "Blocked", reason);
    let mut parked = frontend_core::SlotDetail::default();
    parked.row_mut().set_phase(frontend_core::Phase::Ready);
    parked.row_mut().set_script(ScriptRunState::Running);
    parked.set_state("ingame scene 2");
    status.attach_to(parked)
}

/// The Status card shows a parked script's reason as one short line with no
/// later zone, and offers the whole text under a collapsed "Full reason"
/// header with a Copy button; opened, the header holds the whole text. A
/// reason that is already one short line gets no header.
#[test]
fn the_status_and_script_panes_show_the_short_reason() {
    let _guard = crate::test_support::imgui_context_guard();
    let reason = zone_reason();
    let parked = parked_detail(&reason);
    let shown = draw_status_detail(&parked, "—", "lowmem");
    assert!(
        shown.contains("reason") && shown.contains("blocked by danger zones"),
        "{shown}"
    );
    assert!(
        !shown.contains("2567,3050"),
        "only the first 100 characters: {shown}"
    );
    assert!(shown.contains("Full reason"), "{shown}");
    assert!(
        !shown.contains("Copy"),
        "the header starts collapsed: {shown}"
    );

    // Open the header: it holds the whole reason (the child window wraps it).
    let line = parked.script_phase().unwrap().reason().unwrap();
    assert!(line.is_cut());
    let mut ctx = crate::test_support::imgui_context();
    let drawn = DrawnText::default();
    ctx.set_clipboard_backend(drawn.clone());
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([500.0, 400.0], 1.0 / 60.0).renderer_has_textures(),
    );
    {
        let ui = ctx.frame();
        ui.log_to_clipboard(0u32);
        ui.window("reason").build(|| {
            ui.set_next_item_open(true);
            super::full_reason(ui, line, "test-reason");
        });
        ui.log_finish();
    }
    ctx.render();
    let open = drawn.0.take();
    drop(ctx);
    assert!(open.contains("Copy"), "{open}");
    assert!(open.contains("blocked by danger zones"), "{open}");

    let whole = draw_status_detail(&parked_detail("no step for stage"), "—", "lowmem");
    assert!(
        whole.contains("no step for stage") && !whole.contains("Full reason"),
        "{whole}"
    );
}

/// A 6,360-character refusal on the panel's top line is one line of at most
/// `LINE_MAX` characters with no zone item after the first 112 characters.
#[test]
fn the_banner_for_a_99_zone_refusal_is_short() {
    let _guard = crate::test_support::imgui_context_guard();
    let mut session = crate::session::Session::new();
    session.error = Some(zone_reason());
    let (banner, _) = draw_banner_and_status(&session);
    // The first line is the test window's title.
    let lines: Vec<&str> = banner
        .lines()
        .filter(|line| !line.trim().is_empty() && *line != "banner")
        .collect();
    assert_eq!(lines.len(), 1, "{banner:?}");
    assert!(
        lines[0].chars().count() <= frontend_core::LINE_MAX,
        "{}",
        lines[0]
    );
    assert!(lines[0].ends_with('…'), "{}", lines[0]);
    assert!(!banner.contains("2567,3050"), "{banner}");
}

/// Draw the real strip headings with a physical pointer and button state.
fn heading_frame(
    ctx: &mut dear_imgui_rs::Context,
    session: &mut crate::session::Session,
    point: [f32; 2],
    down: bool,
) -> ([f32; 2], [f32; 2], bool) {
    ctx.io_mut().add_mouse_pos_event(point);
    ctx.io_mut()
        .add_mouse_button_event(dear_imgui_rs::MouseButton::Left, down);
    ctx.prepare_frame(
        dear_imgui_rs::FramePrepareOptions::new([1280.0, 720.0], 1.0 / 60.0)
            .renderer_has_textures(),
    );
    crate::fleet::take_layout();
    let mut target = [0.0; 2];
    let active = {
        let ui = ctx.frame();
        ui.window("heading driver")
            .position([0.0, 0.0], dear_imgui_rs::Condition::Always)
            .size([600.0, 700.0], dear_imgui_rs::Condition::Always)
            .build(|| {
                super::section_open(ui, session, "status");
                target = rect_centre([
                    ui.item_rect_min()[0],
                    ui.item_rect_min()[1],
                    ui.item_rect_max()[0],
                    ui.item_rect_max()[1],
                ]);
                super::fleet_section(ui, session);
            });
        ui.drag_drop_payload().is_some()
    };
    ctx.render();
    let source = rect_centre(crate::fleet::take_layout().fold_header);
    (source, target, active)
}

#[test]
fn fleet_heading_click_and_drag_keep_the_header_while_its_fold_saves() {
    let _guard = crate::test_support::imgui_context_guard();
    let _iso = frontend_core::test_support::IsolatedStores::enter("heading-dnd");
    let mut session = crate::session::Session::new();
    hydrate_panel_preferences(&mut session);
    let (release, failing) = hold_writes(&session);
    failing.store(false, std::sync::atomic::Ordering::SeqCst);
    session.ui.fleet_toolbar_open = false;
    session.ui.section_order = vec!["status".into(), "fleet".into()];
    let mut ctx = dock_host_context();
    let away = [1200.0, 700.0];
    let mut source = [0.0; 2];
    for _ in 0..3 {
        (source, _, _) = heading_frame(&mut ctx, &mut session, away, false);
    }
    for down in [false, true, false] {
        let (_, _, active) = heading_frame(&mut ctx, &mut session, source, down);
        assert!(!active, "a plain click must not start a heading drag");
    }
    assert!(session.ui.fleet_toolbar_open, "the click opens the toolbar");
    assert!(session.panel_member_pending(&["fleet_toolbar_open"]));

    heading_frame(&mut ctx, &mut session, source, false);
    heading_frame(&mut ctx, &mut session, source, true);
    let dragged = [source[0] + 40.0, source[1]];
    let (_, target, active) = heading_frame(&mut ctx, &mut session, dragged, true);
    assert!(
        active,
        "dragging the header starts its payload while Saving… is drawn"
    );
    heading_frame(&mut ctx, &mut session, target, true);
    heading_frame(&mut ctx, &mut session, target, true);
    heading_frame(&mut ctx, &mut session, target, false);
    let order = super::resolve_heading_order(&session.ui.section_order);
    assert!(
        order.iter().position(|id| id == "fleet") < order.iter().position(|id| id == "status"),
        "the Fleet payload reorders the actual headings: {order:?}"
    );
    let saved_open = serde_json::json!(session.ui.fleet_toolbar_open);
    drop(release);
    await_preference(&mut session, "fleet_toolbar_open", saved_open);
    let saved_order = serde_json::to_value(&session.ui.section_order).unwrap();
    await_preference(&mut session, "section_order", saved_order);
}
