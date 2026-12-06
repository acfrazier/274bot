//! Headed recording pumps and presented-frame capture helpers.

use super::*;

fn arm_record_output(record: &mut HeadedRecord, directory: &std::path::Path, scenario: &str) {
    if let Err(error) = record.arm(directory, scenario) {
        crate::headed_record::log_diagnostic(
            api::hostlog::Level::Error,
            format_args!("headed record: arm refused: {error:?}"),
        );
    }
}

/// Headed recording (`HEADED_RECORD=1`): arm once the shot path resolves, stage a whole-window
/// readback when the pacer fires, and hand completed frames to the background encoder.
pub(super) fn pump_record(state: &mut PanelState) {
    arm_record_output_if_ready(state);
    if !state.record.is_active() {
        return;
    }
    pump_record_settings(state);
    stage_record_readback(state, Instant::now());
    pump_record_frames(state);
}

/// The run directory for headed captures: refuse an oversized budget.
fn shot_run_dir_for(maximum: usize) -> Result<std::path::PathBuf, crate::window::CaptureError> {
    frontend_core::live::shot_run_dir_path(maximum)
        .map_err(|_| crate::window::CaptureError::TooLarge)
}

/// Arm the headed recorder once the shot path resolves. A refused directory
/// abandons the recording.
fn arm_record_output_if_ready(state: &mut PanelState) {
    if !state.record.needs_arm() {
        return;
    }
    let scenario = state.session.core.live_runner().scenario_name();
    if state.live.is_none() || scenario.is_some() {
        if state.shot_dir.is_none() {
            let result = state
                .shot_state
                .lock()
                .expect("shot_state lock is never poisoned")
                .replace_output_directory(&mut state.shot_dir, shot_run_dir_for);
            if let Err(error) = result {
                crate::headed_record::log_diagnostic(
                    api::hostlog::Level::Warn,
                    format_args!("headed record: directory refused: {error}"),
                );
                state.record.abandon();
            }
        }
        if let Some(directory) = state.shot_dir.as_deref() {
            arm_record_output(
                &mut state.record,
                directory,
                scenario.unwrap_or("interactive"),
            );
        }
    }
}

/// Stage the pacer's whole-window readback. A refused arm counts as one
/// capture drop.
fn stage_record_readback(state: &mut PanelState, now: Instant) {
    if !state.record.is_due(now) {
        return;
    }
    let arm_result = match state.record.readback_deadline(now) {
        Some(deadline) => state
            .shot_state
            .lock()
            .expect("shot_state lock is never poisoned")
            .arm_record_with_deadline(deadline),
        None => state
            .shot_state
            .lock()
            .expect("shot_state lock is never poisoned")
            .arm_record(),
    };
    if let Err(error) = arm_result {
        state.record.note_capture_drop();
        crate::headed_record::log_diagnostic(
            api::hostlog::Level::Warn,
            format_args!("headed record capture refused: {error}"),
        );
    }
}

/// Hand completed frames to the background encoder; count refused drops.
fn pump_record_frames(state: &mut PanelState) {
    let (captures, refused) = {
        let mut shots = state
            .shot_state
            .lock()
            .expect("shot_state lock is never poisoned");
        (shots.take_record(), shots.take_record_drops())
    };
    state.record.note_capture_drops(refused);
    let frames: Vec<RecordFrame> = captures
        .into_iter()
        .map(|capture| {
            RecordFrame::window_rgba(
                capture.width,
                capture.height,
                capture.rgba,
                capture.paint_sequence,
                capture.readback_permit,
            )
        })
        .collect();
    if frames.is_empty() {
        return;
    }
    let step = record_step_info(&state.session);
    if let Err(error) = state.record.pump_frames(frames, &step) {
        crate::headed_record::log_diagnostic(
            api::hostlog::Level::Warn,
            format_args!("headed record frame refused: {error}"),
        );
    }
}

/// Move watched saved-setting transitions into the settings sidecar. Called only while
/// recording; both queues are empty in a frame where no setting changed.
fn pump_record_settings(state: &mut PanelState) {
    let (core_events, core_incomplete) = state.session.core.take_setting_events();
    let (panel_events, panel_incomplete) = state.session.take_panel_setting_events();
    if core_incomplete || panel_incomplete {
        state.record.note_settings_incomplete();
    }
    for event in &core_events {
        state.record.note_setting(
            event.setting(),
            record_setting_state(event.state()),
            event.error().unwrap_or(""),
        );
    }
    for event in &panel_events {
        state.record.note_setting(
            event.setting(),
            record_setting_state(event.state()),
            event.error().unwrap_or(""),
        );
    }
}

fn record_setting_state(state: frontend_core::SettingEventState) -> SettingState {
    match state {
        frontend_core::SettingEventState::Pending => SettingState::Pending,
        frontend_core::SettingEventState::Failed => SettingState::Failed,
        frontend_core::SettingEventState::Cleared => SettingState::Cleared,
        frontend_core::SettingEventState::Saved => SettingState::Saved,
    }
}

/// The runner position for the next recording sidecar line. Read only for
/// frames actually staged, so the lock never costs a non-recording frame.
fn record_step_info(session: &Session) -> StepInfo {
    session
        .core
        .live_runner()
        .record_step()
        .map(|(step, total, name, tick)| StepInfo {
            step,
            total,
            name: name.to_string(),
            tick,
        })
        .unwrap_or(StepInfo {
            step: 0,
            total: 0,
            name: "no-runner".to_string(),
            tick: 0,
        })
}

/// Focus the next pending pair actor only after the previous capture has
/// left the GPU readback/write path. Restore the prior focus when no
/// actor-tagged job remains.
pub(super) fn drive_pair_capture_focus(state: &mut PanelState) {
    let (next, in_flight) = {
        let shots = state
            .shot_state
            .lock()
            .expect("shot_state lock is never poisoned");
        (
            shots
                .pending_actor_request()
                .and_then(|request| request.actor.clone()),
            shots.capture_in_flight(),
        )
    };
    if in_flight {
        return;
    }
    if let Some(actor) = next {
        if state.pair_capture_restore.is_none() {
            state.pair_capture_restore = state.session.focused_name();
        }
        if let Err(error) = state.session.focus_existing(&actor) {
            let labels = {
                let shots = state
                    .shot_state
                    .lock()
                    .expect("shot_state lock is never poisoned");
                shots
                    .requests
                    .iter()
                    .filter(|request| request.actor.as_deref() == Some(actor.as_str()))
                    .map(|request| request.label.clone())
                    .collect::<Vec<_>>()
            };
            state
                .shot_state
                .lock()
                .expect("shot_state lock is never poisoned")
                .fail_labels(&labels, &error);
        }
        return;
    }
    if let Some(restore) = state.pair_capture_restore.take() {
        let _ = state.session.focus_existing(&restore);
    }
}

#[cfg(feature = "scenario-luau")]
pub(super) fn file_frame_for_upload_parts(
    session: &Session,
    requests: &[frontend_core::launch::FileShotRequest],
    account: &str,
    generation: u64,
) -> Option<FilePresentedFrame> {
    let request = requests.iter().find(|request| request.account == account)?;
    session
        .core
        .with_slot_snapshot(account, |snapshot| {
            let session = snapshot.gens().session;
            let tick = u64::from(snapshot.tick());
            if session != request.session
                || tick <= request.tick
                || !snapshot.ingame()
                || snapshot.scene_state() != 2
            {
                return None;
            }
            Some(FilePresentedFrame {
                request_id: request.id,
                generation,
                session,
                tick,
            })
        })
        .flatten()
}

/// Acceptance freezes the sidecar tick; completion only rejects a replaced
/// session, presented frame or upload generation.
#[cfg(feature = "scenario-luau")]
pub(super) fn file_capture_is_current(
    state: &PanelState,
    account: &str,
    expected: &FilePresentedFrame,
) -> bool {
    state.file_presented.as_ref() == Some(expected)
        && state
            .last_upload
            .as_ref()
            .is_some_and(|(uploaded_account, generation)| {
                uploaded_account == account && *generation == expected.generation
            })
        && state
            .session
            .core
            .with_slot_snapshot(account, |snapshot| {
                snapshot.gens().session == expected.session
            })
            .unwrap_or(false)
}

#[cfg(feature = "scenario-luau")]
pub(super) fn bounded_file_actor_sidecar(
    session: &Session,
    request: &frontend_core::launch::FileShotRequest,
    expected: &FilePresentedFrame,
    maximum: usize,
) -> Result<String, crate::window::CaptureError> {
    if expected.request_id != request.id
        || expected.session != request.session
        || expected.tick <= request.tick
    {
        return Err(crate::window::CaptureError::StaleHead);
    }
    session
        .core
        .with_slot_snapshot(&request.account, |snapshot| {
            if snapshot.gens().session != expected.session
                || u64::from(snapshot.tick()) != expected.tick
            {
                return Err(crate::window::CaptureError::StaleHead);
            }
            if !snapshot.ingame() || snapshot.scene_state() != 2 {
                return Err(crate::window::CaptureError::InvalidScene);
            }
            bounded_actor_snapshot_json(&request.account, snapshot, maximum)
        })
        .unwrap_or(Err(crate::window::CaptureError::StaleHead))
}

pub(super) fn bounded_pair_actor_sidecar(
    session: &Session,
    actor: &str,
    maximum: usize,
) -> Result<String, crate::window::CaptureError> {
    session
        .core
        .with_slot_snapshot(actor, |snapshot| {
            if !snapshot.ingame() || snapshot.scene_state() != 2 {
                return Err(crate::window::CaptureError::InvalidScene);
            }
            bounded_actor_snapshot_json(actor, snapshot, maximum)
        })
        .unwrap_or(Err(crate::window::CaptureError::StaleHead))
}

pub(super) fn record_presented_upload(
    last_upload: &mut Option<(String, u64)>,
    name: String,
    gen: u64,
    took_frame: bool,
) {
    if took_frame {
        *last_upload = Some((name, gen));
    }
}
