//! `BUDGET_S` soak state machine: the two extra bounded captures after a
//! scenario PASS, driven once per UI frame with the terminal-shot drain bound.

use std::time::Instant;

use frontend_core::lock_order::Mutex;

use crate::session::Session;
use crate::window::{ShotState, ShotStatus};

use super::capture::{enqueue_soak_capture, soak_capture_status};
use super::state::{LiveScript, SoakCapture, SOAK_FINAL_SUFFIX};
use super::TERMINAL_SHOT_DRAIN;

/// Enqueue one soak readback and classify its status. `final_readback`
/// selects the final-readback line; the post-pass checkpoint keeps the
/// drain window while the final readback closes the soak.
fn soak_readback_outcome(
    session: &Session,
    shots: &Mutex<ShotState>,
    label: &str,
    started: &mut Option<Instant>,
    final_readback: bool,
) -> (Result<bool, String>, bool) {
    enqueue_soak_capture(session, shots, label);
    let status = soak_capture_status(
        session,
        &shots.lock().expect("shots lock is never poisoned"),
        label,
    );
    let line = if final_readback {
        "soak final readback"
    } else {
        "soak checkpoint"
    };
    match status {
        ShotStatus::Written => {
            println!("[panel] {line} {label} written");
            (Ok(!final_readback), true)
        }
        ShotStatus::Failed(error) => (Err(format!("{line} {label} failed: {error}")), false),
        ShotStatus::FailedCapture(error) => (Err(format!("{line} {label} failed: {error}")), false),
        _ => {
            let t0 = started.get_or_insert_with(Instant::now);
            if t0.elapsed() >= TERMINAL_SHOT_DRAIN {
                (
                    Err(format!(
                        "{line} {label} was not written within {}s",
                        TERMINAL_SHOT_DRAIN.as_secs()
                    )),
                    false,
                )
            } else {
                (Ok(true), false)
            }
        }
    }
}

/// Advance the two extra captures required by `BUDGET_S`. The state machine
/// is driven once per UI frame, with the same bounded drain as terminal shots.
pub(super) fn soak_capture_tick(
    live: &mut LiveScript,
    session: &Session,
    shots: &Mutex<ShotState>,
    terminal_shot: Option<&str>,
) -> Result<bool, String> {
    let phase = std::mem::replace(&mut live.soak_capture, SoakCapture::NotNeeded);
    match phase {
        SoakCapture::PostPass { label, mut started } => {
            let (outcome, written) =
                soak_readback_outcome(session, shots, &label, &mut started, false);
            if written {
                live.soak_capture = SoakCapture::WaitingForFinal;
                live.drain_started = None;
            } else {
                live.soak_capture = SoakCapture::PostPass { label, started };
            }
            outcome
        }
        SoakCapture::WaitingForFinal => {
            if live
                .soak_until
                .is_some_and(|deadline| Instant::now() < deadline)
            {
                live.soak_capture = SoakCapture::WaitingForFinal;
                return Ok(true);
            }
            let base = terminal_shot.unwrap_or(&live.name);
            let label = format!("{base}{SOAK_FINAL_SUFFIX}");
            enqueue_soak_capture(session, shots, &label);
            live.soak_capture = SoakCapture::Final {
                label,
                started: None,
            };
            Ok(true)
        }
        SoakCapture::Final { label, mut started } => {
            let (outcome, written) =
                soak_readback_outcome(session, shots, &label, &mut started, true);
            if written {
                live.soak_capture = SoakCapture::Complete;
            } else {
                live.soak_capture = SoakCapture::Final { label, started };
            }
            outcome
        }
        SoakCapture::NotNeeded | SoakCapture::Complete => Ok(false),
    }
}
