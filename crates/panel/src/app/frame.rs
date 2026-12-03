//! Per-frame pumps and the top-level UI frame.

use super::*;

/// Non-drawing front of the per-frame UI body: theme, shots, recording, pumps, live tick.
/// Returns `true` when the live harness ends the run. Call order is the frame's contract:
/// the pump publishes the status the live tick reads.
fn frame_pumps(
    state: &mut PanelState,
    terminal_failure: &Mutex<Option<window::PanelError>>,
) -> bool {
    let exit = frame_pumps_inner(state, terminal_failure);
    let now = Instant::now();
    let deadline = state.record.next_ui_deadline(now);
    #[cfg(feature = "memory-profile")]
    let deadline = state.memory.as_ref().map_or(deadline, |run| {
        let benchmark_due = run.next_poll_deadline(now);
        Some(deadline.map_or(benchmark_due, |due| due.min(benchmark_due)))
    });
    state
        .shot_state
        .lock()
        .expect("shot_state lock is never poisoned")
        .set_ui_work_deadline(deadline);
    exit
}

fn frame_pumps_inner(
    state: &mut PanelState,
    terminal_failure: &Mutex<Option<window::PanelError>>,
) -> bool {
    state.session.poll_panel_preferences();
    apply_amber_current(&state.session.ui.chrome);
    let wrote_shots = pump_shots(state);
    pump_record(state);
    state.session.pump_status();
    // Memory completion retires Play before the asynchronous encoder finishes.
    // Keep polling that owner even when no benchmark or live runner can tick.
    if state.record.is_finalizing()
        || terminal_failure
            .lock()
            .expect("terminal_failure lock is never poisoned")
            .is_some()
    {
        return finish_recording_for_exit(&mut state.record, terminal_failure);
    }
    #[cfg(feature = "memory-profile")]
    if let Some(run) = state.memory.as_mut() {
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
                // Quit joins workers before the GPU window and driver close.
                state.session.retire_play();
                if !state.record.is_finalizing() {
                    eprintln!("PASS: memory panel observation complete");
                }
                return finish_recording_for_exit(&mut state.record, terminal_failure);
            }
            Ok(false) => {}
            Err(error) => {
                state.session.retire_play();
                eprintln!("FAIL: memory panel: {error}");
                *terminal_failure
                    .lock()
                    .expect("terminal_failure lock is never poisoned") =
                    Some(window::PanelError::MemoryRunFailure(error.to_string()));
                return finish_recording_for_exit(&mut state.record, terminal_failure);
            }
        }
    }
    state.session.poll_quester_paths_reload();
    if let Some(live) = state.live.as_mut() {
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
            // Keep submitting UI frames until the supervisor reports its
            // terminal outcome, without waiting for a writer on this thread.
            if code == 1 {
                if let Some(msg) = failure.as_deref().or_else(|| live.failure()) {
                    eprintln!("FAIL: {msg}");
                    *terminal_failure
                        .lock()
                        .expect("terminal_failure lock is never poisoned") =
                        Some(window::PanelError::LiveHarnessFailure(msg.to_owned()));
                }
            }
            return finish_recording_for_exit(&mut state.record, terminal_failure);
        }
    }
    false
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
    // F12 enqueues one shot per rising edge. Harness runs keep their own keys: a manual
    // shot during `--smoke` would pass the watch early.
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
    {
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
    ui.set_next_window_class(&game_class);
    // Frame owner: identity replacement and close-release happen outside
    // the Game window build closure so a rebind cannot keep stale buffers.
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
    game_window(ui, gpu, state, &title);
    if state.session.map_desk.has_staged_game_input() {
        if let Some(submitted) = state
            .session
            .submit(OperatorCommand::GameInput, Targets::Selected)
        {
            if let Some(error) = state.session.core.command_failure(submitted.request()) {
                state.session.error = Some(error.to_owned());
            }
        }
    }
    #[cfg(feature = "render-diagnostics")]
    gpu.note_rail_presence(state.session.multibox && !state.session.wall.grid);
    if state.session.multibox && !state.session.wall.grid {
        ui.set_next_window_class(&rail_window_class());
        rail_window(ui, gpu, state);
    }
    // Called every frame; each returns early while closed and applies an
    // opener's one-shot focus request just before its own Begin.
    chooser_window(ui, &mut state.session, state.panel_dock_node);
    settings_window(ui, &mut state.session);
    debug_panel_window(ui, &mut state.session);
    browse_window(ui, &mut state.session);
    nav_settings_window(ui, &mut state.session);
    script_prefs_window(ui, &mut state.session);
    restart_settings_popup(ui, &mut state.session);
    crate::world_picker::popup(ui, &mut state.session);
    crate::loadouts::window(ui, &mut state.session);
    crate::servers::window(ui, &mut state.session);
    render_all_warn_window(ui, &mut state.session);
    background_ack_window(ui, &mut state.session);
    discard_unconsumed_native_capture();
    false
}
