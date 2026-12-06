use dear_imgui_rs::Ui;

use crate::session::Session;
use crate::theme::ACCENT;

use super::{DebugTargetMode, TargetRow};

pub(super) fn draw_target_header(ui: &Ui, session: &Session) {
    ui.text_colored(ACCENT, "Debug");
    ui.text_wrapped(format!(
        "Focused account: {}",
        session.focused_name().as_deref().unwrap_or("(none)")
    ));
}

pub(super) fn target_rows(session: &Session) -> Vec<TargetRow> {
    let rows = session.debug_target_snapshot();
    match session.debug_panel.target_mode {
        DebugTargetMode::Focused => focused_rows(session, rows),
        DebugTargetMode::Marked => rows
            .into_iter()
            .filter(|(identity, _)| session.fleet_model.marks().contains(*identity))
            .collect(),
    }
}

fn focused_rows(session: &Session, rows: Vec<TargetRow>) -> Vec<TargetRow> {
    let Some(name) = session.focused_name() else {
        return Vec::new();
    };
    rows.into_iter()
        .find(|(_, row)| *row == name)
        .into_iter()
        .collect()
}

pub(super) fn target_description(rows: &[TargetRow]) -> String {
    if rows.is_empty() {
        return "(none)".into();
    }
    let names = rows
        .iter()
        .map(|(_, name)| name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    if rows.len() == 1 {
        names
    } else {
        format!("{} marked bots: {names}", rows.len())
    }
}

/// Why a Debug send cannot go out now, worded for a tooltip and the status
/// line; `None` when it can. The one answer for every way into a send: the
/// Send, maxme and Confirm send buttons draw disabled with it, and asking for
/// a confirmation stops on it. In the focused scope it is
/// [`Session::debug_send_target`], the function the send itself takes its bot
/// from; in the marked scope it is a mark to send to. Cheap enough to ask
/// every frame, unlike [`target_rows`], which resolves the rows.
pub(crate) fn send_block(session: &Session) -> Option<&'static str> {
    match session.debug_panel.target_mode {
        DebugTargetMode::Focused => session.debug_send_target().err(),
        DebugTargetMode::Marked => session
            .fleet_model
            .marks()
            .is_empty()
            .then_some("Mark a bot in the Fleet window first"),
    }
}

pub(super) fn draw_target_controls(ui: &Ui, session: &mut Session) {
    ui.text_colored(ACCENT, "Target");
    if ui.button("Focused bot##debug-target-focused") {
        session.debug_panel.target_mode = DebugTargetMode::Focused;
        session.debug_panel.clear_target_feedback();
    }
    ui.same_line();
    let marked_count = session.fleet_model.marks().len();
    let _disabled = (marked_count == 0).then(|| ui.begin_disabled());
    if ui.button(format!("Marked bots ({marked_count})##debug-target-marked")) {
        session.debug_panel.target_mode = DebugTargetMode::Marked;
        session.debug_panel.clear_target_feedback();
    }
    drop(_disabled);
    if marked_count == 0 {
        ui.text_wrapped(frontend_core::EMPTY_MARKS_HINT);
        if ui.button("Open Fleet##debug-open-fleet") {
            session.open_window(crate::session::PanelWindow::Fleet);
        }
    }
    ui.text_wrapped(format!(
        "Actual targets: {}",
        target_description(&target_rows(session))
    ));
}

pub(super) fn same_targets(left: &[TargetRow], right: &[TargetRow]) -> bool {
    let mut left = left.to_vec();
    let mut right = right.to_vec();
    left.sort_by(target_row_key);
    right.sort_by(target_row_key);
    left == right
}

fn target_row_key(a: &TargetRow, b: &TargetRow) -> std::cmp::Ordering {
    a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1))
}
