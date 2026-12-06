//! Headed capture plumbing: bounded JSON serialization, terminal-shot
//! enqueue/hold gates, and the scenario shot sink install.

use frontend_core::lock_order::Mutex;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use crate::session::Session;
use crate::window::{CaptureError, ShotState, ShotStatus};

use super::state::LiveScript;
use super::TERMINAL_SHOT_DRAIN;

pub(super) fn pair_terminal_actor_names(session: &Session) -> Option<(String, String)> {
    let runner = session.core.live_runner();
    let a = runner.profile_name()?;
    let b = runner.companion_profile_name(0)?;
    if a.is_empty() || b.is_empty() || a == b {
        None
    } else {
        Some((a, b))
    }
}

fn with_bounded_pair_labels<T>(
    base: &str,
    actors: [&str; 2],
    use_labels: impl FnOnce([&str; 2]) -> T,
) -> Result<T, CaptureError> {
    let mut bytes = [[0_u8; crate::window::CAPTURE_NAME_BYTES]; 2];
    let mut lengths = [0; 2];
    for ((buffer, length), actor) in bytes.iter_mut().zip(&mut lengths).zip(actors) {
        *length = base
            .len()
            .checked_add(1)
            .and_then(|length| length.checked_add(actor.len()))
            .filter(|length| *length <= buffer.len())
            .ok_or(CaptureError::TooLarge)?;
        buffer[..base.len()].copy_from_slice(base.as_bytes());
        buffer[base.len()] = b'-';
        buffer[base.len() + 1..*length].copy_from_slice(actor.as_bytes());
    }
    let labels = [
        std::str::from_utf8(&bytes[0][..lengths[0]]).map_err(|_| CaptureError::Io)?,
        std::str::from_utf8(&bytes[1][..lengths[1]]).map_err(|_| CaptureError::Io)?,
    ];
    Ok(use_labels(labels))
}

struct CaptureJsonWriter {
    bytes: Vec<u8>,
    length: usize,
    maximum: usize,
    counting: bool,
    exceeded: bool,
}

impl std::io::Write for CaptureJsonWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let next = self.length.checked_add(bytes.len());
        let Some(next) = next.filter(|next| *next <= self.maximum) else {
            self.exceeded = true;
            return Err(std::io::ErrorKind::FileTooLarge.into());
        };
        if !self.counting {
            self.bytes.extend_from_slice(bytes);
        }
        self.length = next;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Serialize the accepted actor snapshot without a full intermediate Value.
/// Count first, then allocate exactly the admitted bytes while old JSON is live.
pub(in crate::app) fn bounded_actor_snapshot_json(
    actor: &str,
    snapshot: &api::snapshot::GameSnapshot,
    maximum: usize,
) -> Result<String, crate::window::CaptureError> {
    use crate::window::CaptureError;

    if actor.len() > 256 {
        return Err(CaptureError::TooLarge);
    }
    #[derive(serde::Serialize)]
    struct ActorSnapshot<'a> {
        #[serde(flatten)]
        snapshot: &'a api::snapshot::GameSnapshot,
        actor: &'a str,
    }
    let snapshot = ActorSnapshot { snapshot, actor };
    bounded_snapshot_json(&snapshot, maximum)
}

/// Two-pass bounded serialization shared by plain and actor-tagged snapshots.
pub(in crate::app) fn bounded_snapshot_json<T: serde::Serialize + ?Sized>(
    snapshot: &T,
    maximum: usize,
) -> Result<String, CaptureError> {
    let mut writer = CaptureJsonWriter {
        bytes: Vec::new(),
        length: 0,
        maximum,
        counting: true,
        exceeded: false,
    };
    if serde_json::to_writer_pretty(&mut writer, snapshot).is_err() {
        return Err(if writer.exceeded {
            CaptureError::TooLarge
        } else {
            CaptureError::Io
        });
    }
    writer
        .bytes
        .try_reserve_exact(writer.length)
        .map_err(|_| CaptureError::TooLarge)?;
    if writer.bytes.capacity() > maximum {
        return Err(CaptureError::TooLarge);
    }
    writer.maximum = writer.length;
    writer.length = 0;
    writer.counting = false;
    if serde_json::to_writer_pretty(&mut writer, snapshot).is_err() {
        return Err(if writer.exceeded {
            CaptureError::TooLarge
        } else {
            CaptureError::Io
        });
    }
    String::from_utf8(writer.bytes).map_err(|_| CaptureError::Io)
}

pub(super) fn pair_terminal_shot_status(
    shots: &ShotState,
    labels: &[impl AsRef<str>],
) -> ShotStatus {
    if labels.is_empty() {
        return ShotStatus::Missing;
    }
    let mut pending = ShotStatus::Written;
    for label in labels {
        match shots.status(label.as_ref()) {
            failed @ (ShotStatus::Failed(_) | ShotStatus::FailedCapture(_)) => return failed,
            ShotStatus::Missing => return ShotStatus::Missing,
            ShotStatus::Written => {}
            other => pending = other,
        }
    }
    pending
}

fn enqueue_ready_pair_capture(
    session: &Session,
    shots: &Mutex<ShotState>,
    actor: &str,
    label: &str,
) {
    let ready = session
        .core
        .with_slot_snapshot(actor, |snapshot| {
            snapshot.ingame() && snapshot.scene_state() == 2
        })
        .unwrap_or(false);
    if !ready {
        return;
    }
    let mut shots = shots.lock().expect("shots lock is never poisoned");
    if matches!(shots.status(label), ShotStatus::Missing) {
        if let Err(error) = shots.enqueue_bounded_actor_request(label, actor) {
            let _ = shots.mark_failed_capture(label, error);
        }
    }
}

/// Request current scene2 snapshots for each distinct pair actor. Skip
/// title-screen / missing views so an early snapshot cannot stand in for
/// terminal world proof. Capture failure stays FAIL.
pub(super) fn enqueue_pair_terminal_shots(
    session: &Session,
    shots: &Mutex<ShotState>,
    base_label: &str,
) {
    let Some((a, b)) = pair_terminal_actor_names(session) else {
        return;
    };
    let result = with_bounded_pair_labels(base_label, [&a, &b], |labels| {
        for (actor, label) in [&a, &b].into_iter().zip(labels) {
            enqueue_ready_pair_capture(session, shots, actor, label);
        }
    });
    if let Err(error) = result {
        let _ = shots
            .lock()
            .expect("shots lock is never poisoned")
            .mark_failed_capture(base_label, error);
    }
}

#[cfg(feature = "js")]
/// Post-run (or failure) capture of the owned external actor at scene 2.
/// Prerequisite fixture writes use a distinct label and cannot discharge this.
pub(super) fn enqueue_external_terminal_shot(
    session: &Session,
    shots: &Mutex<ShotState>,
    label: &str,
) {
    let Some(name) = session.core.live_runner().external_loader_account() else {
        return;
    };
    let ready = session
        .core
        .with_slot_snapshot(&name, |snapshot| {
            snapshot.ingame() && snapshot.scene_state() == 2
        })
        .unwrap_or(false);
    if !ready {
        return;
    }
    let mut shots = shots.lock().expect("shots lock is never poisoned");
    if matches!(shots.status(label), ShotStatus::Missing) {
        if let Err(error) = shots.enqueue_bounded_actor_request(label, &name) {
            let _ = shots.mark_failed_capture(label, error);
        }
    }
}

/// Re-arm a completed single-actor terminal capture for a later native-core
/// decision, pairing that failure with the current scene instead of the old image.
/// Re-request the headed terminal capture after Idle so the PNG can show
/// BoneBurier v2 paint, script Idle, and the clean self-stop reason.
/// Fail closed when the current focused view is not `ingame && scene_state == 2`
/// so an earlier pre-Idle PNG cannot discharge the recapture.
pub(super) fn enqueue_fresh_terminal_shot(
    session: &Session,
    shots: &Mutex<ShotState>,
    label: &str,
) -> Result<(), String> {
    let result = match session.focused_name() {
        Some(actor) => {
            let ready = session
                .core
                .with_slot_snapshot(&actor, |snapshot| {
                    snapshot.ingame() && snapshot.scene_state() == 2
                })
                .unwrap_or(false);
            if ready {
                shots
                    .lock()
                    .expect("shots lock is never poisoned")
                    .enqueue_bounded_actor_request(label, &actor)
            } else {
                Err(CaptureError::InvalidScene)
            }
        }
        None => Err(CaptureError::StaleHead),
    };
    if let Err(error) = result {
        let _ = shots
            .lock()
            .expect("shots lock is never poisoned")
            .fail_capture_label(label, error);
        return Err(error.to_string());
    }
    Ok(())
}

/// One-shot post-Idle recapture. Wait for the original labeled shot to
/// reach Written, then re-arm exactly once from a current scene-2 snapshot
/// and reset only the capture drain window.
pub(super) fn request_clean_stop_capture(
    live: &mut LiveScript,
    session: &Session,
    shots: Option<&Mutex<ShotState>>,
    terminal_shot: Option<&str>,
) -> Result<(), String> {
    if live.clean_stop_capture_requested {
        return Ok(());
    }
    let (Some(shots), Some(label)) = (shots, terminal_shot) else {
        return Ok(());
    };
    if !matches!(
        shots
            .lock()
            .expect("shots lock is never poisoned")
            .status(label),
        ShotStatus::Written
    ) {
        return Ok(());
    }
    live.clean_stop_capture_requested = true;
    live.drain_started = None;
    enqueue_fresh_terminal_shot(session, shots, label)
}

pub(super) fn enqueue_current_terminal_shot(
    session: &Session,
    shots: &Mutex<ShotState>,
    label: &str,
) {
    let result = match session.focused_name() {
        Some(actor) => {
            let ready = session
                .core
                .with_slot_snapshot(&actor, |snapshot| {
                    snapshot.ingame() && snapshot.scene_state() == 2
                })
                .unwrap_or(false);
            let mut shots = shots.lock().expect("shots lock is never poisoned");
            if !ready {
                Err(CaptureError::InvalidScene)
            } else if matches!(shots.status(label), ShotStatus::Written) {
                shots.enqueue_bounded_actor_request(label, &actor)
            } else {
                Ok(())
            }
        }
        None => Err(CaptureError::StaleHead),
    };
    if let Err(error) = result {
        let _ = shots
            .lock()
            .expect("shots lock is never poisoned")
            .fail_capture_label(label, error);
    }
}

/// Enqueue one fresh bounded soak readback. Pair and external runs retain
/// their actor ownership rules; ordinary scenarios use the current focused
/// scene-2 snapshot. No request is made unless the label is still missing.
pub(super) fn enqueue_soak_capture(session: &Session, shots: &Mutex<ShotState>, label: &str) {
    if !matches!(
        shots
            .lock()
            .expect("shots lock is never poisoned")
            .status(label),
        ShotStatus::Missing
    ) {
        return;
    }
    let runner = session.core.live_runner();
    if runner.pair_core_configured() {
        enqueue_pair_terminal_shots(session, shots, label);
        return;
    }
    #[cfg(feature = "js")]
    if runner.external_loader_configured() {
        enqueue_external_terminal_shot(session, shots, label);
        return;
    }
    let Some(actor) = session.focused_name() else {
        return;
    };
    let ready = session
        .core
        .with_slot_snapshot(&actor, |snapshot| {
            snapshot.ingame() && snapshot.scene_state() == 2
        })
        .unwrap_or(false);
    if ready {
        let mut shots = shots.lock().expect("shots lock is never poisoned");
        if let Err(error) = shots.enqueue_bounded_actor_request(label, &actor) {
            let _ = shots.mark_failed_capture(label, error);
        }
    }
}

pub(super) fn soak_capture_status(session: &Session, shots: &ShotState, label: &str) -> ShotStatus {
    if session.core.live_runner().pair_core_configured() {
        if let Some((a, b)) = pair_terminal_actor_names(session) {
            return with_bounded_pair_labels(label, [&a, &b], |labels| {
                pair_terminal_shot_status(shots, &labels)
            })
            .unwrap_or_else(ShotStatus::FailedCapture);
        }
    }
    shots.status(label)
}

pub(super) fn request_native_failure_capture(
    live: &mut LiveScript,
    session: &Session,
    shots: Option<&Mutex<ShotState>>,
    terminal_shot: Option<&str>,
) {
    if live.native_failure_capture_requested {
        return;
    }
    // A prerequisite terminal shot may have consumed its drain while the
    // shared core was still pending. The native terminal decision gets a
    // fresh bounded window, without extending the gameplay deadline.
    live.native_failure_capture_requested = true;
    live.drain_started = None;
    if let (Some(shots), Some(label)) = (shots, terminal_shot) {
        enqueue_current_terminal_shot(session, shots, label);
    }
}

pub(super) fn hold_script_terminal_shot(
    live: &mut LiveScript,
    session: &Session,
    terminal_shot: Option<&str>,
    fallback: &ShotStatus,
    shots: Option<&Mutex<ShotState>>,
) -> Result<bool, String> {
    let owned;
    let runner = session.core.live_runner();
    if runner.pair_core_configured() {
        if let (Some(shots), Some(label)) = (shots, terminal_shot) {
            enqueue_pair_terminal_shots(session, shots, label);
            if let Some((a, b)) = pair_terminal_actor_names(session) {
                return with_bounded_pair_labels(label, [&a, &b], |labels| {
                    let mut shots = shots.lock().expect("shots lock is never poisoned");
                    let status = pair_terminal_shot_status(&shots, &labels);
                    let result = hold_terminal_shot(live, Some(label), &status);
                    if let Err(error) = &result {
                        shots.fail_labels(&labels, error);
                    }
                    result
                })
                .map_err(|error| format!("terminal pair capture refused: {error}"))?;
            }
        }
    }
    let status = match (shots, terminal_shot, runner.pair_core_configured()) {
        (Some(shots), Some(label), true) => {
            enqueue_pair_terminal_shots(session, shots, label);
            fallback
        }
        #[cfg(feature = "js")]
        (Some(shots), _, false)
            if runner.external_loader_configured()
                && runner.external_loader_needs_terminal_hold() =>
        {
            let label = frontend_core::live::external_loader_terminal_shot();
            enqueue_external_terminal_shot(session, shots, label);
            owned = shots
                .lock()
                .expect("shots lock is never poisoned")
                .status(label);
            if !matches!(owned, ShotStatus::Missing) {
                runner.note_external_loader_capture_requested();
            }
            return hold_terminal_shot(live, Some(label), &owned);
        }
        (Some(shots), Some(label), _) => {
            // The UI snapshots status before the live tick. Re-read after a
            // native-core failure may have re-armed a previously written shot.
            owned = shots
                .lock()
                .expect("shots lock is never poisoned")
                .status(label);
            &owned
        }
        _ => fallback,
    };
    hold_terminal_shot(live, terminal_shot, status)
}

/// Hold a terminal-shot exit until `pump_shots` writes. The drain remains
/// bounded, but a terminal PASS may not turn a missing requested pair into
/// success when the bound lapses.
pub(super) fn hold_terminal_shot(
    live: &mut LiveScript,
    label: Option<&str>,
    status: &ShotStatus,
) -> Result<bool, String> {
    let Some(label) = label else {
        return Ok(false);
    };
    match status {
        ShotStatus::Written => return Ok(false),
        ShotStatus::Failed(error) => {
            return Err(format!("terminal shot {label} failed: {error}"));
        }
        ShotStatus::FailedCapture(error) => {
            return Err(format!("terminal shot {label} failed: {error}"));
        }
        ShotStatus::Missing
        | ShotStatus::Requested
        | ShotStatus::ReadbackPending
        | ShotStatus::WritePending => {}
    }
    if live
        .drain_started
        .is_some_and(|t0| t0.elapsed() >= TERMINAL_SHOT_DRAIN)
    {
        return Err(format!(
            "terminal shot {label} was not written within {}s (capture stage: {status:?})",
            TERMINAL_SHOT_DRAIN.as_secs(),
        ));
    }
    // The frame the terminal status is first seen: the request may have
    // landed after `pump_shots` ran, so the write needs another frame.
    live.drain_started.get_or_insert_with(Instant::now);
    Ok(true)
}

fn scenario_shot_sink(
    shots: Arc<Mutex<ShotState>>,
    label: &str,
    snap: &api::snapshot::GameSnapshot,
) {
    if std::env::var("BOT_DEBUG").as_deref() == Ok("1") {
        eprintln!("[panel] scenario capture requested: {label}");
    }
    let mut shots = shots.lock().expect("shots lock is never poisoned");
    if let Err(error) =
        shots.enqueue_bounded_snapshot(label, |maximum| bounded_snapshot_json(snap, maximum))
    {
        let _ = shots.mark_failed_capture(label, error);
        api::host_log!(
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Error,
            "scenario capture refused: {error}"
        );
    }
}

fn shot_dir_error(_error: std::io::Error) -> CaptureError {
    CaptureError::TooLarge
}

/// Install the whole-window shot plumbing for a headed scenario run: the
/// per-run shot dir plus the sink bridging the slot-threaded runner to
/// the window readback — it enqueues `(label, snapshot JSON)`, and
/// `ui_frame` hands the requests to the render pass, then writes the PNG
/// and sidecar from the returned bytes. Shared by `--live script_*` and
/// `--smoke`.
pub(super) fn arm_scenario_shots(
    session: &mut Session,
    shots: Arc<Mutex<ShotState>>,
    shot_dir: &mut Option<PathBuf>,
) {
    let result = shots
        .lock()
        .expect("shots lock is never poisoned")
        .replace_output_directory(shot_dir, |maximum| {
            frontend_core::live::shot_run_dir_path(maximum).map_err(shot_dir_error)
        });
    if let Err(error) = result {
        api::host_log!(
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Error,
            "scenario capture directory refused: {error}"
        );
    }
    let runner = session.core.live_runner();
    if std::env::var("BOT_DEBUG").as_deref() == Ok("1") {
        eprintln!(
            "[panel] scenario capture armed: {:?}",
            runner.terminal_shot()
        );
    }
    runner.set_shot_sink(move |label: &str, snap: &api::snapshot::GameSnapshot| {
        scenario_shot_sink(Arc::clone(&shots), label, snap);
    });
}
