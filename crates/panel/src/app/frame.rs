//! Per-frame pumps and the top-level UI frame.

use super::*;
use frontend_core::command::MapCommand;

/// Non-drawing front of the per-frame UI body: theme, shots, recording, pumps, live tick.
/// Returns `true` when the live harness ends the run. Call order is the frame's contract:
/// the pump publishes the status the live tick reads.
fn frame_pumps(
    state: &mut PanelState,
    terminal_failure: &Mutex<Option<window::PanelError>>,
) -> bool {
    let exit = frame_pumps_inner(state, terminal_failure);
    #[cfg(any(feature = "live-harness", feature = "memory-profile"))]
    let now = Instant::now();
    #[cfg(feature = "live-harness")]
    let record_deadline = state.record.next_ui_deadline(now);
    #[cfg(not(feature = "live-harness"))]
    let record_deadline = None;
    let deadline = earliest_deadline(record_deadline, state.session.next_error_expiry_deadline());
    #[cfg(feature = "memory-profile")]
    let deadline = match state.memory.as_ref() {
        Some(run) => earliest_deadline(deadline, Some(run.next_poll_deadline(now))),
        None => deadline,
    };
    state
        .shot_state
        .lock()
        .expect("shot_state lock is never poisoned")
        .set_ui_work_deadline(deadline);
    exit
}

fn earliest_deadline(first: Option<Instant>, second: Option<Instant>) -> Option<Instant> {
    match (first, second) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn frame_pumps_inner(
    state: &mut PanelState,
    terminal_failure: &Mutex<Option<window::PanelError>>,
) -> bool {
    #[cfg(not(feature = "live-harness"))]
    let _ = terminal_failure;
    state.session.poll_panel_preferences();
    apply_amber_current(&state.session.ui.chrome);
    #[cfg(feature = "live-harness")]
    let wrote_shots = pump_shots(state);
    #[cfg(feature = "live-harness")]
    pump_record(state);
    state.session.pump_status();
    #[cfg(feature = "live-harness")]
    if state.record.is_finalizing()
        || terminal_failure
            .lock()
            .expect("terminal_failure lock is never poisoned")
            .is_some()
    {
        return finish_recording_for_exit(&mut state.record, terminal_failure);
    }
    #[cfg(feature = "memory-profile")]
    if let Some(exit) = pump_memory_run(state, terminal_failure) {
        return exit;
    }
    state.session.poll_quester_paths_reload();
    #[cfg(feature = "live-harness")]
    if let Some(exit) = pump_live_run(state, terminal_failure, wrote_shots) {
        return exit;
    }
    false
}

#[cfg(feature = "memory-profile")]
/// Polls the memory benchmark owner. `Some(true)` ends the run (the
/// recording has been finalized or refused); `None` keeps the frame going.
fn pump_memory_run(
    state: &mut PanelState,
    terminal_failure: &Mutex<Option<window::PanelError>>,
) -> Option<bool> {
    let run = state.memory.as_mut()?;
    state.session.memory_focus(run);
    #[cfg(feature = "render-diagnostics")]
    let result = {
        let core = &state.session.core;
        run.poll_with_render_samples(core, |name| {
            let slot = core.slot_io(name)?;
            frontend_core::bench::sample_render_head(core, name, &slot.input, &slot.pixels)
        })
    };
    #[cfg(not(feature = "render-diagnostics"))]
    let result = run.poll(&state.session.core);
    match result {
        Ok(true) => {
            state.session.retire_play();
            #[cfg(feature = "live-harness")]
            if !state.record.is_finalizing() {
                eprintln!("PASS: memory panel observation complete");
            }
            #[cfg(feature = "live-harness")]
            return Some(finish_recording_for_exit(
                &mut state.record,
                terminal_failure,
            ));
            #[cfg(not(feature = "live-harness"))]
            {
                eprintln!("PASS: memory panel observation complete");
                None
            }
        }
        Ok(false) => None,
        Err(error) => {
            state.session.retire_play();
            eprintln!("FAIL: memory panel: {error}");
            *terminal_failure
                .lock()
                .expect("terminal_failure lock is never poisoned") =
                Some(window::PanelError::MemoryRunFailure(error.to_string()));
            #[cfg(feature = "live-harness")]
            return Some(finish_recording_for_exit(
                &mut state.record,
                terminal_failure,
            ));
            #[cfg(not(feature = "live-harness"))]
            Some(true)
        }
    }
}

/// Ticks the headed `--live` harness. `Some(true)` ends the run (the
/// recording has been finalized or refused); `None` keeps the frame going.
#[cfg(feature = "live-harness")]
fn pump_live_run(
    state: &mut PanelState,
    terminal_failure: &Mutex<Option<window::PanelError>>,
    wrote_shots: usize,
) -> Option<bool> {
    let live = state.live.as_mut()?;
    let terminal_shot_status = state
        .session
        .core
        .live_runner()
        .terminal_shot()
        .map(|label| {
            state
                .shot_state
                .lock()
                .expect("shot_state lock is never poisoned")
                .status(label)
        })
        .unwrap_or(ShotStatus::Missing);
    let failure = live.tick(
        &mut state.session,
        &terminal_shot_status,
        Some(&state.shot_state),
        wrote_shots,
    );
    if let Some(code) = live_exit_code(live, failure.as_deref()) {
        if code == 1 {
            if let Some(msg) = failure.as_deref().or_else(|| live.failure()) {
                eprintln!("FAIL: {msg}");
                *terminal_failure
                    .lock()
                    .expect("terminal_failure lock is never poisoned") =
                    Some(window::PanelError::LiveHarnessFailure(msg.to_owned()));
            }
        }
        return Some(finish_recording_for_exit(
            &mut state.record,
            terminal_failure,
        ));
    }
    None
}

/// The per-frame UI body: the pump phase ([`frame_pumps`]), dock host,
/// chrome, game pane, the staged GameInput submit, rail.
pub(super) fn ui_frame(
    ui: &Ui,
    gpu: &mut Gpu,
    state: &mut PanelState,
    progress: Option<StartupProgressView>,
    terminal_failure: &Mutex<Option<window::PanelError>>,
) -> bool {
    crate::frame_watch::beat();
    state.session.map_desk.begin_game_input_frame();
    if frame_pumps(state, terminal_failure) {
        return true;
    }
    #[cfg(feature = "live-harness")]
    if state.live.is_none() && ui.is_key_pressed_with_repeat(Key::F12, false) {
        enqueue_manual_shot(state);
    }
    let title = game_window_title(state.session.focused_name().as_deref());
    dock_host(ui, state);
    state.debug_resources();
    let game_class = game_window_class();
    let panel_class = panel_window_class();
    log_window(ui, &mut state.session);
    ui.set_next_window_class(&panel_class);
    if let Some(id) = panel_window(ui, &mut state.session, progress) {
        state.panel_dock_node = Some(id);
    }
    crate::fleet::window(ui, &mut state.session);
    keyboard_ownership(ui, state);
    ui.set_next_window_class(&game_class);
    walk_map_frame(state, gpu);
    game_window(ui, gpu, state, &title);
    submit_staged_game_input(state);
    #[cfg(feature = "render-diagnostics")]
    gpu.note_rail_presence(state.session.multibox && !state.session.wall.grid);
    if state.session.multibox && !state.session.wall.grid {
        ui.set_next_window_class(&rail_window_class());
        rail_window(ui, gpu, state);
    }
    overlay_windows(ui, &mut state.session, state.panel_dock_node);
    discard_unconsumed_native_capture();
    false
}

/// Keyboard ownership for the frame: the focused slot's input takes the
/// keyboard only while the game pane owns it, then the desk re-checks who
/// holds it.
fn keyboard_ownership(ui: &Ui, state: &mut PanelState) {
    let focus = state
        .session
        .focus
        .lock()
        .expect("focus lock is never poisoned");
    if let Some(slot) = focus
        .focused
        .as_deref()
        .and_then(|name| state.session.core.slot_io(name))
    {
        slot.input
            .set_keyboard_enabled(crate::input_capture::game_keyboard_available(ui));
    }
    state
        .keyboard
        .process_ownership(ui, &mut state.session.map_desk, focus.focused.as_deref());
}

/// WalkTo map: sync the picked world's geometry, then release the renderer
/// when WalkTo closes. Frame owner: identity replacement and close-release
/// happen outside the Game window build closure so a rebind cannot keep
/// stale buffers.
fn walk_map_frame(state: &mut PanelState, gpu: &mut Gpu) {
    let nav = state.session.map_nav_pack_id();
    let geom = picker::pack().map(|world| {
        (
            world.collision.origin.x,
            world.collision.origin.z,
            world.collision.width as u32,
            world.collision.height as u32,
        )
    });
    state.walk_map.sync_world(nav, geom, Some(gpu));
    if !state.session.walkto_open {
        picker::note_closed();
        state.session.release_walk_map();
        if state.walk_map.is_open() {
            state.walk_map.release(Some(gpu));
        }
    }
}

/// The staged GameInput submit: one per frame at most, with a refused
/// command latched as the panel error.
fn submit_staged_game_input(state: &mut PanelState) {
    if state.session.map_desk.has_staged_game_input() {
        if let Some(submitted) = state.session.submit(
            OperatorCommand::Map(MapCommand::GameInput),
            Targets::Selected,
        ) {
            if let Some(error) = state.session.core.command_failure(submitted.request()) {
                state.session.error = Some(error.to_owned());
            }
        }
    }
}

/// The chooser, settings, debug, browse, nav, script-prefs and warning
/// windows. Called every frame; each returns early while closed and applies
/// an opener's one-shot focus request just before its own Begin.
fn overlay_windows(ui: &Ui, session: &mut Session, panel_dock_node: Option<Id>) {
    chooser_window(ui, session, panel_dock_node);
    settings_window(ui, session);
    debug_panel_window(ui, session);
    browse_window(ui, session);
    nav_settings_window(ui, session);
    script_prefs_window(ui, session);
    restart_settings_popup(ui, session);
    crate::world_picker::popup(ui, session);
    crate::loadouts::window(ui, session);
    crate::quester_window::window(ui, session);
    crate::servers::window(ui, session);
    render_all_warn_window(ui, session);
    background_ack_window(ui, session);
}

/// Publish this frame's UI animation demand for [`window::RedrawMode::VSync`].
pub(super) fn publish_ui_pacing(state: &PanelState, startup_active: bool) {
    let pacing = compute_ui_pacing(state, startup_active);
    state
        .shot_state
        .lock()
        .expect("shot_state lock is never poisoned")
        .set_ui_pacing(pacing);
}

fn compute_ui_pacing(state: &PanelState, startup_active: bool) -> window::UiPacing {
    #[cfg(feature = "live-harness")]
    let live_active =
        state.live.is_some() || state.shot_write.is_some() || state.record.is_finalizing();
    #[cfg(not(feature = "live-harness"))]
    let live_active = false;
    if startup_active
        || live_active
        || state.session.preferences_pending()
        || state.session.startup_focus_pending.is_some()
        || (state.session.walkto_open && picker::pack().is_none())
    {
        return window::UiPacing::VSync;
    }
    #[cfg(feature = "memory-profile")]
    if state.memory.is_some() {
        return window::UiPacing::VSync;
    }
    let pacing = slot_ui_pacing(&state.session);
    if state.session.background_ui_work_pending() {
        return match pacing {
            window::UiPacing::VSync => window::UiPacing::VSync,
            window::UiPacing::Idle => window::UiPacing::Watch { fps: 2.0 },
            window::UiPacing::Watch { fps } => window::UiPacing::Watch { fps: fps.max(2.0) },
        };
    }
    pacing
}

fn slot_ui_pacing(session: &Session) -> window::UiPacing {
    if session.core.slots().is_empty() {
        return window::UiPacing::Idle;
    }
    let focus = session.focus.lock().expect("focus lock is never poisoned");
    let fleet = session.core.fleet_view();
    let mut any_drawing = false;
    for name in session.core.slots().keys() {
        if !draw_for_slot(&focus, name) {
            continue;
        }
        any_drawing = true;
        if full_rate_for(&focus, name) {
            return window::UiPacing::VSync;
        }
        let phase = fleet.row(name).map(FleetRow::phase);
        if matches!(
            phase,
            Some(Phase::Preparing | Phase::Connecting | Phase::Loading)
        ) {
            return window::UiPacing::VSync;
        }
    }
    if any_drawing {
        window::UiPacing::Watch { fps: 2.0 }
    } else {
        window::UiPacing::Watch { fps: 1.0 }
    }
}
