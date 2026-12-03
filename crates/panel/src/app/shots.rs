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
            if !snapshot.ingame() || snapshot.tile().is_none() {
                return Err(crate::window::CaptureError::InvalidScene);
            }
            shots.enqueue_bounded_snapshot(&label, |maximum| {
                live_harness::bounded_snapshot_json(snapshot, maximum)
            })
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

fn pump_async_shot_output(state: &mut PanelState) -> usize {
    let mut written = 0;
    if let Some(pending) = state.shot_write.as_ref() {
        let Some(outcome) = shot_evidence_writer().poll(&pending.job) else {
            return 0;
        };
        let pending = state.shot_write.take().expect("polled shot output");
        #[cfg(feature = "scenario-luau")]
        let file_shot = promoted_file_shot(state, &pending.label);
        let output_error = outcome.into_error();
        #[cfg(feature = "scenario-luau")]
        let file_output = file_shot.as_ref().map(|(request, frame)| {
            if let Some(error) = output_error.as_ref() {
                return Err(error.clone());
            }
            if !file_capture_is_current(state, &request.account, frame) {
                return Err(
                    "presented account frame changed before file-run readback completed".into(),
                );
            }
            pending
                .file_path
                .ok_or_else(|| "file-run output path is unavailable".into())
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
    }
    let Some(mut capture) = state
        .shot_state
        .lock()
        .expect("shot_state lock is never poisoned")
        .take_done_for_write()
    else {
        return written;
    };
    #[cfg(feature = "scenario-luau")]
    let file_shot = promoted_file_shot(state, &capture.label);
    #[cfg(feature = "scenario-luau")]
    if let Some((request, frame)) = file_shot.as_ref() {
        if !file_capture_is_current(state, &request.account, frame) {
            fail_shot_output(
                state,
                &capture.label,
                crate::window::CaptureError::StaleHead,
            );
            return written;
        }
    }
    let output_paths = {
        let directory = &mut state.shot_dir;
        let mut shots = state
            .shot_state
            .lock()
            .expect("shot_state lock is never poisoned");
        shots.with_pending_output_paths(&capture.label, |max_path_bytes| {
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
                &capture.label,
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
            let file_path = if file_shot.is_some() {
                let mut path = PathBuf::new();
                path.try_reserve_exact(paths.0.as_os_str().len())
                    .map_err(|_| crate::window::CaptureError::TooLarge)?;
                path.push(&paths.0);
                if path.capacity() > max_path_bytes {
                    return Err(crate::window::CaptureError::TooLarge);
                }
                Some(path)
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
        })
    };
    let output_paths = match output_paths {
        Ok(paths) => paths,
        Err(error) => {
            fail_shot_output(state, &capture.label, error);
            return written;
        }
    };
    #[cfg(feature = "scenario-luau")]
    let ((png_path, sidecar_path), file_path) = output_paths;
    #[cfg(not(feature = "scenario-luau"))]
    let ((png_path, sidecar_path),) = output_paths;
    #[cfg(feature = "render-diagnostics")]
    let diagnostic_label = {
        let mut shots = state
            .shot_state
            .lock()
            .expect("shot_state lock is never poisoned");
        shots.try_clone_pending_diagnostic_label(&capture.label)
    };
    #[cfg(feature = "render-diagnostics")]
    let diagnostic_label = match diagnostic_label {
        Ok(label) => label,
        Err(error) => {
            fail_shot_output(state, &capture.label, error);
            return written;
        }
    };
    let Some(readback_permit) = capture.readback_permit.take() else {
        fail_shot_output(state, &capture.label, crate::window::CaptureError::Device);
        return written;
    };
    let request = frontend_core::live::RgbaEvidenceRequest::new(
        png_path,
        sidecar_path,
        capture.width,
        capture.height,
        capture.rgba,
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
    written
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
