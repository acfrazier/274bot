//! Screenshot requests and shot-output pumps.

use super::*;

/// The interactive F12 label `manual-<stamp>`; already in the safe alphabet (`safe_label` no-op).
fn manual_shot_label(now: SystemTime) -> String {
    format!("manual-{}", frontend_core::live::shot_stamp_utc(now))
}

/// F12 whole-window shot: pairs the pixels with the focused slot's last published live snapshot
/// and uses the scenario capture path. Fails closed without a snapshot (no invented sidecar).
pub(super) fn enqueue_manual_shot(state: &mut PanelState) {
    let label = manual_shot_label(SystemTime::now());
    let focused = state
        .session
        .focus
        .lock()
        .expect("focus lock is never poisoned")
        .focused
        .clone();
    let Some(focused) = focused else {
        eprintln!("[panel] F12: no focused slot has a live snapshot");
        return;
    };
    let mut shots = state
        .shot_state
        .lock()
        .expect("shot_state lock is never poisoned");
    let result = state
        .session
        .core
        .with_slot_snapshot(&focused, |snapshot| {
            manual_shot_snapshot(&mut shots, &label, snapshot)
        })
        .unwrap_or(Err(crate::window::CaptureError::StaleHead));
    match result {
        Ok(()) => println!("[panel] F12: shot {label} queued"),
        Err(error) => {
            let _ = shots.mark_failed_capture(&label, error);
            api::host_log!(
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Warn,
                "F12 capture refused: {error}"
            );
        }
    }
}

/// F12 shot enqueue: refuses a non-ingame or tile-less snapshot, else
/// queues a bounded JSON snapshot through the scenario capture path.
fn manual_shot_snapshot(
    shots: &mut crate::window::ShotState,
    label: &str,
    snapshot: &api::snapshot::GameSnapshot,
) -> Result<(), crate::window::CaptureError> {
    if !snapshot.ingame() || snapshot.tile().is_none() {
        return Err(crate::window::CaptureError::InvalidScene);
    }
    shots.enqueue_bounded_snapshot(label, |maximum| {
        live_harness::bounded_snapshot_json(snapshot, maximum)
    })
}

fn shot_evidence_writer() -> &'static frontend_core::live::EvidenceWriter {
    // Process ownership prevents Drop from joining a blocked writer on the
    // UI thread. The readback permit admits only one raw image to this path.
    static WRITER: std::sync::LazyLock<frontend_core::live::EvidenceWriter> =
        std::sync::LazyLock::new(|| {
            frontend_core::live::EvidenceWriter::with_config(
                frontend_core::live::WriterConfig::new(1, Duration::ZERO),
            )
        });
    &WRITER
}

fn fail_shot_output(state: &PanelState, label: &str, error: crate::window::CaptureError) {
    api::host_log!(
        api::hostlog::Category::Lifecycle,
        api::hostlog::Level::Error,
        "shot {label} output refused: {error}"
    );
    let refused = state
        .shot_state
        .lock()
        .expect("shot_state lock is never poisoned")
        .mark_failed_capture(label, error);
    if let Err(failure) = refused {
        api::host_log!(
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Error,
            "shot {label} refusal could not be retained: {failure}"
        );
    }
}

#[cfg(feature = "scenario-luau")]
/// The file-run output path for a promoted shot: the readback outcome
/// error, a stale presented frame, or the missing file path, in that order.
fn file_output_for(
    state: &PanelState,
    output_error: Option<&String>,
    request: &frontend_core::launch::FileShotRequest,
    frame: &FilePresentedFrame,
    file_path: Option<PathBuf>,
) -> Result<PathBuf, String> {
    if let Some(error) = output_error {
        return Err(error.clone());
    }
    if !file_capture_is_current(state, &request.account, frame) {
        return Err("presented account frame changed before file-run readback completed".into());
    }
    file_path.ok_or_else(|| "file-run output path is unavailable".into())
}

/// Polls the pending async shot write: records the outcome (written or
/// refused) and completes a promoted file shot. Returns 1 when an output
/// landed this frame.
fn poll_pending_shot_write(state: &mut PanelState) -> usize {
    let mut written = 0;
    let Some(pending) = state.shot_write.as_ref() else {
        return 0;
    };
    let Some(outcome) = shot_evidence_writer().poll(&pending.job) else {
        return 0;
    };
    let pending = state.shot_write.take().expect("polled shot output");
    #[cfg(feature = "scenario-luau")]
    let file_shot = promoted_file_shot(state, &pending.label);
    let output_error = outcome.into_error();
    #[cfg(feature = "scenario-luau")]
    let file_output = file_shot.as_ref().map(|(request, frame)| {
        file_output_for(
            state,
            output_error.as_ref(),
            request,
            frame,
            pending.file_path,
        )
    });
    if let Some(error) = output_error {
        api::host_log!(
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Error,
            "shot {} output failed: {error}",
            pending.label
        );
        fail_shot_output(state, &pending.label, crate::window::CaptureError::Io);
    } else {
        state
            .shot_state
            .lock()
            .expect("shot_state lock is never poisoned")
            .mark_written(&pending.label);
        println!("[panel] shot {} written", pending.label);
        written += 1;
    }
    #[cfg(feature = "scenario-luau")]
    if let (Some((request, frame)), Some(output)) = (file_shot, file_output) {
        if let Ok(path) = &output {
            if request.label == crate::qualify::SCENE2_LABEL
                && state.live.as_ref().is_some_and(|live| {
                    matches!(live, LiveHarness::File(file) if file.purpose == FilePurpose::Qualify)
                })
            {
                crate::qualify::note_scene2_png(path);
            }
        }
        complete_file_shot(state, request, frame.tick, output);
    }
    written
}

fn pump_async_shot_output(state: &mut PanelState) -> usize {
    let written = poll_pending_shot_write(state);
    submit_done_shot(state, written)
}

/// The output-path bundle for one shot: the png/sidecar paths plus, for a
/// promoted file shot, its file-run path.
#[cfg(feature = "scenario-luau")]
type ShotOutputPaths = ((PathBuf, PathBuf), Option<PathBuf>);
/// The output-path bundle for one shot: the png/sidecar paths.
#[cfg(not(feature = "scenario-luau"))]
type ShotOutputPaths = ((PathBuf, PathBuf),);

/// Takes a completed capture out of the queue, resolves its output paths,
/// and submits it to the async evidence writer. Returns the shots written
/// this frame (the poll phase's count).
fn submit_done_shot(state: &mut PanelState, written: usize) -> usize {
    let Some(capture) = take_done_capture(state) else {
        return written;
    };
    #[cfg(feature = "scenario-luau")]
    let file_shot = promoted_file_shot(state, &capture.label);
    #[cfg(feature = "scenario-luau")]
    if !file_shot_current(state, &capture, &file_shot) {
        return written;
    }
    let Some(output_paths) = resolve_output_paths(state, &capture) else {
        return written;
    };
    #[cfg(feature = "scenario-luau")]
    let ((png_path, sidecar_path), file_path) = output_paths;
    #[cfg(not(feature = "scenario-luau"))]
    let ((png_path, sidecar_path),) = output_paths;
    #[cfg(feature = "render-diagnostics")]
    let Some(diagnostic_label) = pending_diagnostic_label(state, &capture.label) else {
        return written;
    };
    submit_shot_evidence(
        state,
        capture,
        png_path,
        sidecar_path,
        #[cfg(feature = "scenario-luau")]
        file_path,
        #[cfg(feature = "render-diagnostics")]
        diagnostic_label,
    );
    written
}

/// Takes the next completed capture out of the write queue, if any.
fn take_done_capture(state: &mut PanelState) -> Option<crate::window::ShotCapture> {
    state
        .shot_state
        .lock()
        .expect("shot_state lock is never poisoned")
        .take_done_for_write()
}

#[cfg(feature = "scenario-luau")]
/// The promoted file shot's presented frame must still be current; a stale
/// one refuses the shot. Returns whether the shot may proceed.
fn file_shot_current(
    state: &mut PanelState,
    capture: &crate::window::ShotCapture,
    file_shot: &Option<(frontend_core::launch::FileShotRequest, FilePresentedFrame)>,
) -> bool {
    let Some((request, frame)) = file_shot.as_ref() else {
        return true;
    };
    if file_capture_is_current(state, &request.account, frame) {
        return true;
    }
    fail_shot_output(
        state,
        &capture.label,
        crate::window::CaptureError::StaleHead,
    );
    false
}

/// The shot's output paths: the run directory (created lazily), the png
/// and sidecar paths, and their byte budget. Refusal fails the shot.
fn resolve_output_paths(
    state: &mut PanelState,
    capture: &crate::window::ShotCapture,
) -> Option<ShotOutputPaths> {
    #[cfg(feature = "scenario-luau")]
    let file_shot = promoted_file_shot(state, &capture.label).is_some();
    #[cfg(not(feature = "scenario-luau"))]
    let file_shot = false;
    let output_paths = {
        let directory = &mut state.shot_dir;
        let mut shots = state
            .shot_state
            .lock()
            .expect("shot_state lock is never poisoned");
        shots.with_pending_output_paths(&capture.label, |max_path_bytes| {
            shot_output_paths_for(directory, &capture.label, file_shot, max_path_bytes)
        })
    };
    match output_paths {
        Ok(paths) => Some(paths),
        Err(error) => {
            fail_shot_output(state, &capture.label, error);
            None
        }
    }
}

/// The output paths and byte budget for one shot: the run directory
/// (created lazily when absent), the png and sidecar paths, and, for a
/// promoted file shot, its file-run path.
fn shot_output_paths_for(
    directory: &mut Option<PathBuf>,
    capture_label: &str,
    _file_shot: bool,
    max_path_bytes: usize,
) -> Result<(ShotOutputPaths, usize, usize), crate::window::CaptureError> {
    let candidate = if directory.is_none() {
        Some(
            frontend_core::live::shot_run_dir_path(max_path_bytes)
                .map_err(|_| crate::window::CaptureError::TooLarge)?,
        )
    } else {
        None
    };
    let dir = directory
        .as_ref()
        .or(candidate.as_ref())
        .ok_or(crate::window::CaptureError::Device)?;
    if dir.capacity() > max_path_bytes {
        return Err(crate::window::CaptureError::TooLarge);
    }
    let paths = frontend_core::live::shot_output_paths(
        dir,
        capture_label,
        std::time::SystemTime::now(),
        max_path_bytes,
    )
    .map_err(|_| crate::window::CaptureError::TooLarge)?;
    let directory_bytes = dir.capacity();
    let output_bytes = paths
        .0
        .capacity()
        .checked_add(paths.1.capacity())
        .ok_or(crate::window::CaptureError::TooLarge)?;
    #[cfg(feature = "scenario-luau")]
    let file_path = if _file_shot {
        file_run_path(&paths.0, max_path_bytes)?
    } else {
        None
    };
    #[cfg(feature = "scenario-luau")]
    let output_bytes = output_bytes
        .checked_add(file_path.as_ref().map_or(0, PathBuf::capacity))
        .ok_or(crate::window::CaptureError::TooLarge)?;
    if let Some(created) = candidate {
        *directory = Some(created);
    }
    Ok((
        (
            paths,
            #[cfg(feature = "scenario-luau")]
            file_path,
        ),
        directory_bytes,
        output_bytes,
    ))
}

#[cfg(feature = "scenario-luau")]
/// The file-run output path for the shot's png, within the byte budget.
fn file_run_path(
    png_path: &Path,
    max_path_bytes: usize,
) -> Result<Option<PathBuf>, crate::window::CaptureError> {
    let mut path = PathBuf::new();
    path.try_reserve_exact(png_path.as_os_str().len())
        .map_err(|_| crate::window::CaptureError::TooLarge)?;
    path.push(png_path);
    if path.capacity() > max_path_bytes {
        return Err(crate::window::CaptureError::TooLarge);
    }
    Ok(Some(path))
}

#[cfg(feature = "render-diagnostics")]
/// Clones the pending diagnostic label for the shot; refusal fails it.
fn pending_diagnostic_label(state: &mut PanelState, label: &str) -> Option<String> {
    let result = state
        .shot_state
        .lock()
        .expect("shot_state lock is never poisoned")
        .try_clone_pending_diagnostic_label(label);
    match result {
        Ok(label) => Some(label),
        Err(error) => {
            fail_shot_output(state, label, error);
            None
        }
    }
}

/// Submits the shot's RGBA evidence to the async writer and records the
/// pending write.
fn submit_shot_evidence(
    state: &mut PanelState,
    mut capture: crate::window::ShotCapture,
    png_path: PathBuf,
    sidecar_path: PathBuf,
    #[cfg(feature = "scenario-luau")] file_path: Option<PathBuf>,
    #[cfg(feature = "render-diagnostics")] diagnostic_label: String,
) {
    let Some(readback_permit) = capture.readback_permit.take() else {
        fail_shot_output(state, &capture.label, crate::window::CaptureError::Device);
        return;
    };
    let request = frontend_core::live::RgbaEvidenceRequest::new(
        png_path,
        sidecar_path,
        frontend_core::live::RgbaFrame {
            width: capture.width,
            height: capture.height,
            rgba: capture.rgba,
        },
        capture.snapshot_json,
        readback_permit,
    );
    #[cfg(feature = "render-diagnostics")]
    let request = request.with_diagnostics(diagnostic_label, capture.pixel_roi);
    let job = shot_evidence_writer().submit_rgba(request);
    state.shot_write = Some(PendingShotWrite {
        label: capture.label,
        job,
        #[cfg(feature = "scenario-luau")]
        file_path,
    });
}

/// Whole-window shots: write completed captures to the run dir, then hand new scenario requests
/// to the next render pass's readback. The run dir is created lazily on first write (F12 has no
/// run start). Returns the shots written this frame; `--smoke` exits 0 once its scene2 shot lands.
#[cfg(feature = "scenario-luau")]
fn queue_file_shot_requests(state: &mut PanelState) {
    let requests = match state.live.as_ref() {
        Some(LiveHarness::File(file)) => file.run.pending_shots(),
        _ => return,
    };
    for request in requests {
        if state.file_shots.contains(&request) {
            continue;
        }
        let queued = state
            .shot_state
            .lock()
            .expect("shot_state lock is never poisoned")
            .enqueue_for_actor(
                request.label.clone(),
                String::new(),
                request.account.clone(),
            );
        if let Err(error) = queued {
            let tick = request.tick;
            complete_file_shot(state, request, tick, Err(error.to_string()));
        } else {
            state.file_shots.push(request);
        }
    }
}

#[cfg(feature = "scenario-luau")]
fn promoted_file_shot(
    state: &PanelState,
    label: &str,
) -> Option<(frontend_core::launch::FileShotRequest, FilePresentedFrame)> {
    state
        .file_promoted
        .as_ref()
        .filter(|(request, _)| request.label == label)
        .cloned()
}

#[cfg(feature = "scenario-luau")]
fn complete_file_shot(
    state: &mut PanelState,
    request: frontend_core::launch::FileShotRequest,
    presented_tick: u64,
    output: Result<PathBuf, String>,
) {
    let completion = match state.live.as_mut() {
        Some(LiveHarness::File(file)) => file.run.complete_shot(&request, presented_tick, output),
        _ => return,
    };
    if let Err(error) = completion {
        eprintln!("[panel] file shot {}: {error}", request.label);
    }
    state.file_shots.retain(|queued| queued != &request);
    state.file_presented = None;
    state.file_promoted = None;
}

pub(super) fn pump_shots(state: &mut PanelState) -> usize {
    #[cfg(feature = "scenario-luau")]
    queue_file_shot_requests(state);

    let written = pump_async_shot_output(state);
    #[cfg(feature = "scenario-luau")]
    loop {
        let failed = {
            let shots = state
                .shot_state
                .lock()
                .expect("shot_state lock is never poisoned");
            state.file_shots.iter().find_map(|request| {
                let error = match shots.status(&request.label) {
                    ShotStatus::Failed(error) => error,
                    ShotStatus::FailedCapture(error) => error.to_string(),
                    _ => return None,
                };
                Some((request.clone(), error))
            })
        };
        let Some((request, error)) = failed else {
            break;
        };
        let tick = request.tick;
        complete_file_shot(state, request, tick, Err(error));
    }
    #[cfg(feature = "scenario-luau")]
    let file_capture_in_flight = state.live.as_ref().is_some_and(|live| live.is_file())
        && (state.file_promoted.is_some()
            || state
                .shot_state
                .lock()
                .expect("shot_state lock is never poisoned")
                .capture_in_flight());
    #[cfg(not(feature = "scenario-luau"))]
    let file_capture_in_flight = false;
    let hold = file_capture_in_flight
        || state
            .live
            .as_ref()
            .is_some_and(|h| h.holds_shot_promotion(&state.session, Instant::now()));
    if !hold {
        drive_pair_capture_focus(state);
        state
            .shot_state
            .lock()
            .expect("shot_state lock is never poisoned")
            .promote_requests();
    }
    written
}
