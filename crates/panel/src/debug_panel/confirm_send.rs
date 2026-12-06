use dear_imgui_rs::{StyleColor, Ui};

use crate::session::Session;
use crate::theme::ERROR;

use super::targets::{same_targets, send_block, target_description, target_rows};
use super::{DebugTargetMode, PanelStatus, PendingSend, TargetRow, CONFIRM_POPUP};

pub(crate) fn request_destructive_send(
    ui: &Ui,
    session: &mut Session,
    command_name: String,
    wires: Vec<String>,
    summary: String,
) {
    request_confirm_send(
        ui,
        session,
        ConfirmRequest {
            command_name,
            wires,
            summary,
            destructive: true,
            confirm_note: None,
        },
    );
}

/// A bulk send that is not destructive (the maxme rail): the confirm stays,
/// but with plain styling and the caller's accurate wording.
pub(crate) fn request_bulk_send(
    ui: &Ui,
    session: &mut Session,
    command_name: String,
    wires: Vec<String>,
    summary: String,
    confirm_note: String,
) {
    request_confirm_send(
        ui,
        session,
        ConfirmRequest {
            command_name,
            wires,
            summary,
            destructive: false,
            confirm_note: Some(confirm_note),
        },
    );
}

struct ConfirmRequest {
    command_name: String,
    wires: Vec<String>,
    summary: String,
    destructive: bool,
    confirm_note: Option<String>,
}

fn request_confirm_send(ui: &Ui, session: &mut Session, request: ConfirmRequest) {
    // The buttons that get here (Send, maxme) draw disabled while `send_block`
    // holds, so a click never reaches that guard. The rows guard only obtains
    // the rows: a focused bot is a listed profile, and the fleet model drops
    // a mark when its profile is gone, so an accepted scope has rows.
    if let Some(reason) = send_block(session) {
        session.debug_panel.status = Some(PanelStatus {
            success: false,
            text: format!("Send failed: {reason}."),
        });
        return;
    }
    let targets = target_rows(session);
    if targets.is_empty() {
        session.debug_panel.status = Some(PanelStatus {
            success: false,
            text: "Send failed: pick a target bot first.".into(),
        });
        return;
    }
    session.debug_panel.pending_send = Some(PendingSend {
        command_name: request.command_name,
        wires: request.wires,
        summary: request.summary,
        targets,
        destructive: request.destructive,
        confirm_note: request.confirm_note,
    });
    ui.open_popup(CONFIRM_POPUP);
}

pub(super) fn draw_confirmation(ui: &Ui, session: &mut Session) {
    let Some(pending) = session.debug_panel.pending_send.clone() else {
        return;
    };
    let current_targets = target_rows(session);
    if !same_targets(&current_targets, &pending.targets) {
        session.debug_panel.pending_send = None;
        session.debug_panel.status = Some(PanelStatus {
            success: false,
            text: format!(
                "Confirmation cancelled: targets changed from {} to {}.",
                target_description(&pending.targets),
                target_description(&current_targets)
            ),
        });
        return;
    }
    ui.popup(CONFIRM_POPUP, || {
        draw_confirm_body(ui, session, &pending);
    });
}

fn draw_confirm_body(ui: &Ui, session: &mut Session, pending: &PendingSend) {
    if pending.destructive {
        let red = ui.push_style_color(StyleColor::Text, ERROR);
        ui.text("Destructive debug command");
        red.pop();
        ui.text_wrapped(format!(
            "Send {} to {}? This command irreversibly clears, resets, or lowers account state (inventory or bank, a quest or stats, a stat level, or items).",
            pending.summary,
            target_description(&pending.targets)
        ));
    } else {
        ui.text("Confirm bulk send");
        let mut body = format!(
            "Send {} to {}?",
            pending.summary,
            target_description(&pending.targets)
        );
        if let Some(note) = pending.confirm_note.as_deref() {
            body.push(' ');
            body.push_str(note);
        }
        ui.text_wrapped(body);
    }
    let blocked = send_block(session);
    {
        let _off = blocked.is_some().then(|| ui.begin_disabled());
        if ui.button("Confirm send##debug-confirm") {
            confirm_pending_send(ui, session, pending);
        }
        if let Some(reason) = blocked {
            ui.set_item_tooltip(reason);
        }
    }
    ui.same_line();
    if ui.button("Cancel##debug-confirm-cancel") {
        session.debug_panel.pending_send = None;
        ui.close_current_popup();
    }
}

fn confirm_pending_send(ui: &Ui, session: &mut Session, pending: &PendingSend) {
    if same_targets(&target_rows(session), &pending.targets) {
        send_wires(
            session,
            &pending.command_name,
            pending.wires.iter().map(String::as_str),
            &pending.summary,
            pending.targets.clone(),
        );
    } else {
        session.debug_panel.pending_send = None;
        session.debug_panel.status = Some(PanelStatus {
            success: false,
            text: "Confirmation cancelled: targets changed.".into(),
        });
    }
    ui.close_current_popup();
}

pub(super) fn send_wires<'a, I>(
    session: &mut Session,
    command_name: &str,
    wires: I,
    summary: &str,
    targets: Vec<TargetRow>,
) where
    I: IntoIterator<Item = &'a str>,
{
    if !same_targets(&target_rows(session), &targets) {
        session.debug_panel.pending_send = None;
        session.debug_panel.status = Some(PanelStatus {
            success: false,
            text: format!(
                "Send cancelled: targets changed from {} to {}.",
                target_description(&targets),
                target_description(&target_rows(session))
            ),
        });
        return;
    }
    session.debug_panel.pending_send = None;
    match session.debug_panel.target_mode {
        DebugTargetMode::Focused => send_focused(session, command_name, wires, summary, &targets),
        DebugTargetMode::Marked => send_marked(session, command_name, wires, summary, targets),
    }
}

fn send_focused<'a, I>(
    session: &mut Session,
    command_name: &str,
    wires: I,
    summary: &str,
    targets: &[TargetRow],
) where
    I: IntoIterator<Item = &'a str>,
{
    let target = target_description(targets);
    for wire in wires {
        if let Err(error) = session.send_debug_command(wire) {
            session.debug_panel.status = Some(PanelStatus {
                success: false,
                text: format!("Send failed: {error}"),
            });
            return;
        }
    }
    remember_recent_command(session, command_name);
    session.debug_panel.status = Some(PanelStatus {
        success: true,
        text: format!("Queued for {target}: {summary}"),
    });
}

fn send_marked<'a, I>(
    session: &mut Session,
    command_name: &str,
    wires: I,
    summary: &str,
    targets: Vec<TargetRow>,
) where
    I: IntoIterator<Item = &'a str>,
{
    let mut command_count = 0;
    let mut accepted = 0;
    let mut skipped = Vec::new();
    for wire in wires {
        command_count += 1;
        let report = session.send_debug_command_marked_snapshot(wire, targets.clone());
        let (accepted_now, skipped_now) = report.into_parts();
        accepted += accepted_now;
        skipped.extend(skipped_now);
    }
    let report = frontend_core::MarkedCommandReport::from_parts(accepted, skipped);
    if report.accepted() > 0 {
        remember_recent_command(session, command_name);
    }
    let mut text = if report.accepted() > 0 {
        if command_count == 1 {
            format!(
                "Queued for {}/{} ({}) : {summary}",
                report.accepted(),
                report.total(),
                target_description(&targets)
            )
        } else {
            format!(
                "Queued for {}/{} command sends ({}) : {summary}",
                report.accepted(),
                report.total(),
                target_description(&targets)
            )
        }
    } else {
        format!("Send failed for {}: ", target_description(&targets))
    };
    if !report.skipped().is_empty() || report.accepted() == 0 {
        if report.accepted() > 0 {
            text.push_str("; ");
        }
        text.push_str(&report.summary("Admission"));
    }
    session.debug_panel.status = Some(PanelStatus {
        success: report.accepted() > 0,
        text,
    });
}

/// Pin or unpin one command and save the pins alone (`debug_panel.favorites`):
/// a pin never carries the recents, which another request may still hold
/// pending or have failed.
pub(crate) fn toggle_favorite_command(session: &mut Session, name: &str) {
    session.ui.debug_panel.toggle_favorite(name);
    let favorites = session.ui.debug_panel.favorites.clone();
    let _ = session.persist_panel_serializable(&["debug_panel", "favorites"], &favorites);
}

/// Remember one queued command and save the recents alone
/// (`debug_panel.recents`): a send never carries the pins, which another
/// request may still hold pending or have failed.
pub(crate) fn remember_recent_command(session: &mut Session, name: &str) {
    session.ui.debug_panel.remember_recent(name);
    let recents = session.ui.debug_panel.recents.clone();
    let _ = session.persist_panel_serializable(&["debug_panel", "recents"], &recents);
}
