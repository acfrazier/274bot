//! The selected slot's detail fields: the status line and the world facts.
//! Text is built into a reused buffer and swapped in only when it differs,
//! so a steady detail allocates nothing.

use std::fmt::Write as _;
use std::time::Instant;

use host_play::SlotStatus;

use super::fleet_row::FleetRow;
use super::phases::Phase;
use super::random::write_random;
use super::slot_detail::SlotDetail;
use super::text::{set_text, swap_if_different};

/// Refresh the selected slot's detail fields.
pub(crate) fn update_detail(
    detail: &mut SlotDetail,
    status: Option<&SlotStatus>,
    manual_walk_cancelled: bool,
    card: Option<&str>,
    scratch: &mut String,
) -> bool {
    let mut changed = false;
    scratch.clear();
    write_state(scratch, &detail.row, status, manual_walk_cancelled);
    changed |= swap_if_different(&mut detail.state, scratch);
    changed |= apply_world_facts(detail, status);
    changed |= apply_status_text(detail, status, card, scratch);
    changed
}

/// The world facts: the elapsed timer, the tiles, the player name and the
/// welcome line.
fn apply_world_facts(detail: &mut SlotDetail, status: Option<&SlotStatus>) -> bool {
    let mut changed = false;
    let since = status.and_then(|s| elapsed_from(detail.row.phase, s));
    let (player, tile, ready_tile, modal) = match status {
        Some(s) => (
            s.player.as_str(),
            (s.tile_x, s.tile_z, s.tile_level),
            s.ready_tile(),
            s.main_modal_id,
        ),
        None => ("", (-1, -1, -1), None, -1),
    };
    if (detail.since, detail.tile, detail.ready_tile, detail.modal)
        != (since, tile, ready_tile, modal)
    {
        detail.since = since;
        detail.tile = tile;
        detail.ready_tile = ready_tile;
        detail.modal = modal;
        changed = true;
    }
    if detail.player != player {
        detail.player.clear();
        detail.player.push_str(player);
        changed = true;
    }
    let welcome = status.and_then(|s| match s.welcome_failure.as_deref() {
        Some(failure) => Some(failure),
        None => s.welcome_hold.then_some("holding"),
    });
    changed |= set_text(&mut detail.welcome, welcome);
    changed
}

/// The random-event line, the survival report and the profile card.
fn apply_status_text(
    detail: &mut SlotDetail,
    status: Option<&SlotStatus>,
    card: Option<&str>,
    scratch: &mut String,
) -> bool {
    scratch.clear();
    let random = status.is_some_and(|s| write_random(scratch, &s.random));
    let mut changed = set_text(&mut detail.random, random.then_some(scratch.as_str()));
    let survival = status.map_or_else(script::survival::SurvivalReport::default, |status| {
        status.survival
    });
    if detail.survival != survival {
        detail.survival = survival;
        changed = true;
    }
    changed |= set_text(&mut detail.card, card.filter(|c| !c.is_empty()));
    changed
}

fn write_state(
    out: &mut String,
    row: &FleetRow,
    status: Option<&SlotStatus>,
    manual_walk_cancelled: bool,
) {
    let error = row.error.as_deref();
    let Some(s) = status.filter(|_| row.phase != Phase::Offline) else {
        out.push_str("offline");
        return;
    };
    match row.phase {
        Phase::Failed => write_failed(out, error),
        Phase::Ready => write_ready(out, s, manual_walk_cancelled),
        Phase::LoggedOut => write_logged_out(out, s),
        Phase::LoginError => write_login_error_state(out, row, error),
        Phase::Preparing => write_preparing(out, s),
        Phase::Waiting | Phase::Queued => write_queue_wait(out, row),
        Phase::Connecting => write_connecting(out, s),
        _ => out.push_str("loading scene…"),
    }
}

fn write_failed(out: &mut String, error: Option<&str>) {
    match error {
        Some(error) => {
            let _ = write!(out, "failed: {error}");
        }
        None => out.push_str("failed"),
    }
}

fn write_ready(out: &mut String, s: &SlotStatus, manual_walk_cancelled: bool) {
    if manual_walk_cancelled {
        out.push_str("cancelled by user input");
        return;
    }
    let _ = write!(out, "ingame scene {}", s.scene_state);
}

fn write_logged_out(out: &mut String, s: &SlotStatus) {
    match s.login_latch_reason {
        Some(host_play::LoginLatchReason::RepeatedUnexpectedLogouts {
            count,
            window_seconds,
        }) => {
            let _ = write!(
                out,
                "logged out (repeat guard: {count} unexpected logouts in {window_seconds}s; Log in to retry)"
            );
        }
        _ => out.push_str("logged out (Log in to connect)"),
    }
}

fn write_login_error_state(out: &mut String, row: &FleetRow, error: Option<&str>) {
    if let Some(error) = error {
        if row.login_refusal.is_some() {
            out.push_str(error);
        } else {
            let _ = write!(out, "login {error}");
        }
        return;
    }
    match row.login_refusal {
        Some(refusal) => {
            let _ = write!(
                out,
                "Login stopped (code {}): {} Select Log in to retry.",
                refusal.code(),
                refusal.explanation()
            );
        }
        None => out.push_str("login error"),
    }
}

fn write_preparing(out: &mut String, s: &SlotStatus) {
    let message = if s.startup_progress_message.is_empty() {
        "preparing client"
    } else {
        s.startup_progress_message.as_str()
    };
    out.push_str(message);
    if let Some(percent) = s.startup_progress_percent {
        let _ = write!(out, " ({percent}%)");
    }
}

fn write_queue_wait(out: &mut String, row: &FleetRow) {
    if row.phase == Phase::Waiting {
        out.push_str("waiting to connect");
        return;
    }
    let Some(place) = row.queue else {
        out.push_str("waiting in login queue");
        return;
    };
    let _ = write!(
        out,
        "waiting in login queue ({}/{})",
        place.position, place.total
    );
    let head = out.len();
    out.push_str(": next in line, ");
    if !place.write_wait(out, Instant::now()) {
        out.truncate(head);
    }
}

fn write_connecting(out: &mut String, s: &SlotStatus) {
    if !s.startup_progress_message.is_empty() {
        out.push_str(&s.startup_progress_message)
    } else {
        out.push_str("logging in…")
    }
}

/// When the current in-flight phase began. A server countdown carries its
/// own time, so a rising timer beside it would contradict it.
fn elapsed_from(phase: Phase, s: &SlotStatus) -> Option<Instant> {
    match phase {
        Phase::Preparing | Phase::Waiting | Phase::Queued | Phase::Loading => {
            Some(s.startup_phase_started)
        }
        Phase::Connecting if s.startup_progress_message.is_empty() => Some(s.startup_phase_started),
        _ => None,
    }
}
