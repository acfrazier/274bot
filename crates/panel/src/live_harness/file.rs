//! Whole-deadline Luau File scenario watch: render-settle gate, receipt
//! verification and the qualify marker/hold phases.

use std::path::PathBuf;
use std::time::Instant;

use crate::session::Session;

use super::super::FilePurpose;
use super::{LiveFile, SMOKE_SETTLE};

/// File `--smoke`/`--qualify` render-settle predicate: the scene2 shot request
/// reaches render readback only once the focused slot has held scene 2 for
/// [`SMOKE_SETTLE`] (wall-clock, so the slot's 1 fps renderer has rasterized
/// the world) and is still ingame. `saw_scene2_at` is set when the live File
/// watch first observes scene 2.
pub(super) fn smoke_settled(saw_scene2_at: Option<Instant>, now: Instant, ingame: bool) -> bool {
    match saw_scene2_at {
        Some(t) => ingame && now.saturating_duration_since(t) >= SMOKE_SETTLE,
        None => false,
    }
}

/// The focused slot's status row, `None` when nothing is focused or the
/// focused username has no row this pump.
pub(super) fn focused_slot<'a>(
    session: &Session,
    statuses: &'a frontend_core::StatusBuf,
) -> Option<frontend_core::SlotView<'a>> {
    let focused = session.focused_name();
    statuses
        .iter()
        .find(|status| focused.as_deref() == Some(status.username()))
}

fn file_scene2_png(run: &frontend_core::launch::FileRun) -> Result<(), String> {
    let receipt = run
        .receipt()
        .ok_or_else(|| "file scenario passed without a terminal receipt".to_string())?;
    if receipt["outcome"] != "PASS" {
        return Err("file scenario receipt does not record PASS".into());
    }
    let path = receipt["roles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|role| role["records"].as_array())
        .flatten()
        .find(|record| record["shot"].as_str() == Some(crate::qualify::SCENE2_LABEL))
        .and_then(|record| record["path"].as_str())
        .map(PathBuf::from)
        .ok_or_else(|| "file scenario receipt does not contain the scene2 PNG".to_string())?;
    if path.extension().and_then(|extension| extension.to_str()) != Some("png") || !path.is_file() {
        return Err(format!(
            "file scenario scene2 capture is not a written PNG: {}",
            path.display()
        ));
    }
    Ok(())
}

/// Smoke/qualify runs must keep seeing the focused slot at scene 2; the
/// instant latches on first sight and clears whenever the slot leaves it.
fn track_file_scene2(live: &mut LiveFile, session: &Session) {
    if matches!(live.purpose, FilePurpose::Smoke | FilePurpose::Qualify) {
        let slot = focused_slot(session, &session.statuses);
        if slot.is_some_and(|status| status.ingame() && status.scene_state() == 2) {
            live.saw_scene2_at.get_or_insert_with(Instant::now);
        } else {
            live.saw_scene2_at = None;
        }
    }
}

/// Verify the terminal receipt once: scene2 PNG for smoke/qualify, PASS
/// outcome otherwise. Qualify failures also fail the marker.
fn file_passed_receipt(live: &mut LiveFile) -> Option<String> {
    let checked = match live.purpose {
        FilePurpose::Smoke | FilePurpose::Qualify => file_scene2_png(&live.run),
        FilePurpose::Standard => live
            .run
            .receipt()
            .filter(|receipt| receipt["outcome"] == "PASS")
            .map(|_| ())
            .ok_or_else(|| "file scenario passed without a PASS terminal receipt".to_string()),
    };
    if let Err(error) = checked {
        if matches!(live.purpose, FilePurpose::Qualify) {
            crate::qualify::fail(&error);
        }
        live.failed = Some(error.clone());
        return Some(error);
    }
    live.receipt_verified = true;
    if let Some(receipt) = live.run.receipt() {
        println!("PASS: file scenario receipt={receipt}");
    }
    None
}

/// Qualify runs gate PASS on the marker phases; ordinary runs latch on the
/// verified receipt.
fn file_purpose_gate(live: &mut LiveFile, session: &Session) -> Option<String> {
    match live.purpose {
        FilePurpose::Standard | FilePurpose::Smoke => {
            live.passed = live.receipt_verified;
        }
        FilePurpose::Qualify => {
            let slot = focused_slot(session, &session.statuses);
            let ingame = slot.as_ref().is_some_and(|status| status.ingame());
            let scene = slot.map_or(0, |status| status.scene_state());
            let gate = if live.receipt_verified {
                crate::qualify::PassGate::Permitted
            } else {
                crate::qualify::PassGate::Held
            };
            match crate::qualify::tick_gated(ingame, scene, gate) {
                crate::qualify::Outcome::Pending => {}
                crate::qualify::Outcome::Passed => live.passed = true,
                crate::qualify::Outcome::Failed(reason) => {
                    live.failed = Some(reason.clone());
                    return Some(reason);
                }
            }
        }
    }
    None
}

pub(super) fn live_file_tick(live: &mut LiveFile, session: &mut Session) -> Option<String> {
    let status = live.run.status();
    track_file_scene2(live, session);
    match status {
        // Retiring: owned Stop, logout and the receipt are still running.
        frontend_core::scenario_luau::RunnerStatus::Seeding
        | frontend_core::scenario_luau::RunnerStatus::Retiring => {}
        frontend_core::scenario_luau::RunnerStatus::Running { step, total } => {
            if live.last_step != Some((step, total)) {
                live.last_step = Some((step, total));
                println!("file scenario: running step {}/{}", step + 1, total);
            }
        }
        frontend_core::scenario_luau::RunnerStatus::Passed if !live.receipt_verified => {
            if let Some(error) = file_passed_receipt(live) {
                return Some(error);
            }
        }
        frontend_core::scenario_luau::RunnerStatus::Passed => {}
        frontend_core::scenario_luau::RunnerStatus::Failed(reason) => {
            if matches!(live.purpose, FilePurpose::Qualify) {
                crate::qualify::fail(&reason);
            }
            live.failed = Some(reason.clone());
            return Some(reason);
        }
    }

    file_purpose_gate(live, session)
}
