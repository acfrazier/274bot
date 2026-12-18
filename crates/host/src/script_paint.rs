use std::collections::HashMap;

use crate::SlotStatus;

use super::{script_slot, NavBot, ScriptWall};

/// `name`'s slot script's latest paint frame, `None` for a slot with no
/// script or a script that has not painted. Copied onto the status row
/// each observe so the TUI can show paint-as-chat without a probe
/// round-trip (the isolate forwards the frame after each tick).
pub(crate) fn script_paint_of(
    scripts: &ScriptWall,
    name: &str,
) -> Option<std::sync::Arc<script::paint::ScriptPaint>> {
    let cell = script_slot(scripts, name)?;
    let slot = cell.lock().ok()?;
    slot.paint()
}

/// The active native script's typed survival report, overlaid with a current
/// walk-guard action when the script defers survival to navigation.
pub(crate) fn script_survival_of(
    scripts: &ScriptWall,
    navs: &crate::SharedMutex<HashMap<String, NavBot>>,
    name: &str,
) -> script::survival::SurvivalReport {
    let current = native_survival(scripts, name).unwrap_or_default();
    let action = walk_guard_survival(navs, name);
    merge_survival_action(current, action)
}

/// The native script's survival report; `None` for a slot with no script or no
/// native status.
fn native_survival(scripts: &ScriptWall, name: &str) -> Option<script::survival::SurvivalReport> {
    let cell = script_slot(scripts, name)?;
    let slot = cell.lock().ok()?;
    slot.native_status().map(|status| status.survival)
}

/// The walk guard's survival action for `name`; `None` when no guard is armed.
fn walk_guard_survival(
    navs: &crate::SharedMutex<HashMap<String, NavBot>>,
    name: &str,
) -> Option<script::survival::SurvivalReport> {
    let navs = navs.lock().ok()?;
    let guard = navs.get(name)?.guard.walk_guard.as_ref()?;
    guard.survival_report()
}

fn merge_survival_action(
    current: script::survival::SurvivalReport,
    action: Option<script::survival::SurvivalReport>,
) -> script::survival::SurvivalReport {
    current.with_action(action)
}

/// Copy the latest runner report unless this frame starts a new session.
pub(crate) fn publish_script_survival(
    status: &mut SlotStatus,
    survival: script::survival::SurvivalReport,
    session_boundary: bool,
) {
    status.survival = if session_boundary {
        script::survival::SurvivalReport::default()
    } else {
        survival
    };
}

/// Publish `paint` onto `status.script_paint`, sharing the frame the isolate
/// recorded. The isolate forwards only changed frames, so a different handle
/// is a new frame; an equal one is skipped.
pub(crate) fn publish_script_paint(
    status: &mut SlotStatus,
    paint: Option<std::sync::Arc<script::paint::ScriptPaint>>,
) {
    match (&status.script_paint, &paint) {
        (Some(cur), Some(next)) if std::sync::Arc::ptr_eq(cur, next) => {}
        (None, None) => {}
        _ => status.script_paint = paint,
    }
}

/// Whether `paint` advertises `select_name` on the persistent chrome store
/// `key` (`strip:{id}`, `rail:{id}`, or `tabs:{id}`).
pub(crate) fn script_paint_select_advertised(
    paint: &script::paint::ScriptPaint,
    key: &str,
    select_name: &str,
) -> bool {
    if select_name.is_empty() {
        return false;
    }
    if let Some(id) = key.strip_prefix("strip:") {
        return paint
            .strip
            .as_ref()
            .is_some_and(|band| band_advertises(band, id, select_name));
    }
    if let Some(id) = key.strip_prefix("rail:") {
        return paint
            .rail
            .as_ref()
            .is_some_and(|band| band_advertises(band, id, select_name));
    }
    if let Some(id) = key.strip_prefix("tabs:") {
        return paint
            .tabs
            .iter()
            .any(|band| band_advertises(band, id, select_name));
    }
    false
}

/// Whether `band` is the chrome band `id` and advertises `select_name`.
fn band_advertises(band: &script::paint::PaintChromeBand, id: &str, select_name: &str) -> bool {
    band.id == id && band.names.iter().any(|n| n == select_name)
}
