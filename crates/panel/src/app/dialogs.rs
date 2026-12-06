//! Confirmation and warning popups.

use super::*;

/// Fitted dialog width: wrap + auto-resize so first open is not a sliver.
pub(super) const DIALOG_W: f32 = 400.0;

/// Popup body text wrapped at the fitted dialog width's content edge.
/// `Ui::text_wrapped` always wraps at the window edge; in an auto-sizing
/// popup that edge is the popup's own content width, so the popup
/// collapses to a sliver. Fixed-width `DIALOG_W` windows keep
/// `text_wrapped`: their edge is fixed and accounts for a scrollbar.
pub(super) fn popup_text(ui: &Ui, text: &str) {
    let edge = scale_px(ui, DIALOG_W) - ui.clone_style().window_padding()[0];
    let _wrap = ui.push_text_wrap_pos(edge);
    ui.text(text);
}

pub(super) const VAULT_RESET_POPUP: &str = "Reset vault?";

pub(super) const PROFILE_DELETE_POPUP: &str = "Delete profile?";

/// Unsaved-changes prompt when an explicit edit-target switch lands on a
/// dirty form: Discard drops the draft, Keep editing stays on the target.
pub(super) const PROFILE_EDIT_SWITCH_POPUP: &str = "Unsaved profile edits?";

/// Teles-style confirm: click-out / Escape / any of these keys / Cancel
/// dismisses. Only I understand then the confirm button commits.
fn confirm_dismiss_key(ui: &Ui) -> bool {
    use Key::*;
    [
        Escape, Enter, Tab, Backspace, Delete, Space, LeftArrow, RightArrow, UpArrow, DownArrow,
    ]
    .into_iter()
    .any(|k| ui.is_key_pressed(k))
}

/// Returns true when the operator checked I understand and pressed confirm.
pub(super) fn scary_confirm_popup(
    ui: &Ui,
    id: &str,
    body: &str,
    confirm: &str,
    understood: &mut bool,
) -> bool {
    let mut did = false;
    ui.popup(id, || {
        if confirm_dismiss_key(ui) {
            *understood = false;
            ui.close_current_popup();
            return;
        }
        popup_text(ui, body);
        ui.spacing();
        ui.checkbox("I understand", understood);
        ui.spacing();
        let avail = ui.content_region_avail()[0];
        let (w, stack) = scaled_button_row_layout(ui, avail, 2);
        let ok = {
            let _off = ui.begin_disabled_with_cond(!*understood);
            ui.button_with_size(confirm, [w, 0.0])
        };
        if ok && *understood {
            did = true;
            *understood = false;
            ui.close_current_popup();
        }
        if !stack {
            gap_line(ui);
        }
        if ui.button_with_size("Cancel", [w, 0.0]) {
            *understood = false;
            ui.close_current_popup();
        }
    });
    did
}

/// Status values that carry no information are omitted instead of showing
/// placeholder punctuation. Other rows keep their existing text unchanged.
pub fn status_value_visible(label: &str, value: &str) -> bool {
    !matches!(label, "walk" | "queue" | "modals") || !matches!(value.trim(), "" | "—" | "-1")
}

/// Scary confirm before "only render focused" can be unchecked: OK and
/// "Don't show again" stay disabled until "I understand" is ticked. Both
/// write `only_render_selected = false`; "Don't show again" also saves the
/// acknowledgement so the box unchecks at once from then on. Cancel keeps the
/// safe default; the box that triggered this stays checked either way.
pub(super) fn render_all_warn_window(ui: &Ui, session: &mut Session) {
    if !session.wall.render_all_warn_open {
        return;
    }
    let mut open = true;
    ui.window("Render all wall members?")
        .opened(&mut open)
        .flags(WindowFlags::NO_COLLAPSE | WindowFlags::ALWAYS_AUTO_RESIZE)
        .size_constraints(
            scale_size(ui, [DIALOG_W, 80.0]),
            [scale_px(ui, DIALOG_W), scale_px(ui, 720.0)],
        )
        .build(|| render_all_warn_body(ui, session));
    if !open {
        session.wall.render_all_warn_open = false;
    }
    if !session.wall.render_all_warn_open {
        session.wall.render_all_understood = false;
        session.wall.render_all_confirming = false;
    }
}

/// The warning window's body: the GPU-load notice, the "I understand" tick,
/// then OK / Cancel / Don't show again, and the durable-acknowledgement
/// feedback line.
fn render_all_warn_body(ui: &Ui, session: &mut Session) {
    let _wrap = ui.push_text_wrap_pos(scale_px(ui, DIALOG_W - 16.0));
    ui.text_wrapped(
        "This runs a GPU renderer for every client. Much lighter than the old CPU path, \
         but a full wall still drives real GPU load on this machine.",
    );
    ui.spacing();
    let mut understood = session.wall.render_all_understood;
    if ui.checkbox("I understand", &mut understood) {
        session.wall.render_all_understood = understood;
    }
    ui.spacing();
    let (ok_clicked, cancelled, remember_clicked) = render_all_warn_actions(ui, understood);
    if (ok_clicked || remember_clicked) && understood {
        session.confirm_render_all(remember_clicked);
    }
    if cancelled {
        session.wall.render_all_warn_open = false;
    }
    // "Don't show again" is durable-only: while it is pending, and
    // after it failed, this window stays open and says so here.
    let notice = Setting::Notice(frontend_core::OperatorNotice::RenderAllWarning);
    setting_feedback_line(ui, session, notice);
}

/// The OK / Cancel / Don't show again row: side-by-side while it fits,
/// stacked otherwise. OK and "Don't show again" stay disabled until the
/// operator ticked "I understand". Returns `(ok, cancelled, remember)`.
fn render_all_warn_actions(ui: &Ui, understood: bool) -> (bool, bool, bool) {
    let avail = ui.content_region_avail()[0];
    let gap = scale_px(ui, BUTTON_GAP);
    let remember_w =
        ui.calc_text_size("Don't show again")[0] + 2.0 * ui.clone_style().frame_padding()[0];
    let side_w = ((avail - remember_w - 2.0 * gap) / 2.0).max(1.0);
    let stack = side_w < scale_px(ui, MIN_BUTTON);
    let (side_w, remember_w) = if stack {
        (avail, avail)
    } else {
        (side_w, remember_w)
    };
    let ok_clicked = {
        let _disabled = ui.begin_disabled_with_cond(!understood);
        ui.button_with_size("OK", [side_w, 0.0])
    };
    if !stack {
        gap_line(ui);
    }
    let cancelled = ui.button_with_size("Cancel", [side_w, 0.0]);
    if !stack {
        gap_line(ui);
    }
    let remember_clicked = {
        let _disabled = ui.begin_disabled_with_cond(!understood);
        ui.button_with_size("Don't show again", [remember_w, 0.0])
    };
    (ok_clicked, cancelled, remember_clicked)
}

pub(super) fn background_ack_window(ui: &Ui, session: &mut Session) {
    if session.background_ack_open && session.background_bot_count() == 0 {
        session.dismiss_background_ack();
    }
    if !session.background_ack_open {
        return;
    }
    let mut open = true;
    let others = session.background_bot_count();
    let body = background_ack_text(others, session.core.resources());
    ui.window("Other profiles keep running")
        .opened(&mut open)
        .flags(WindowFlags::NO_COLLAPSE | WindowFlags::ALWAYS_AUTO_RESIZE)
        .size_constraints(
            scale_size(ui, [DIALOG_W, 80.0]),
            [scale_px(ui, DIALOG_W), scale_px(ui, 720.0)],
        )
        .build(|| {
            let _wrap = ui.push_text_wrap_pos(scale_px(ui, DIALOG_W - 16.0));
            ui.text_wrapped(&body);
            ui.spacing();
            let w = ui.content_region_avail()[0];
            if ui.button_with_size("Got it, don't show again", [w, 0.0]) {
                session.ack_background_bots();
            }
            setting_feedback_line(
                ui,
                session,
                Setting::Notice(frontend_core::OperatorNotice::BackgroundBots),
            );
        });
    if !open {
        session.dismiss_background_ack();
    }
}
