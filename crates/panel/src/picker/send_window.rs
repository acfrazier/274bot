//! The Send window: walk the focused bot or a checked group. Grows to fit the
//! list and scrolls only once it is taller than the screen.

use dear_imgui_rs::{Condition, Ui, WindowFlags};

use crate::session::{Session, WalkSendMode};
use crate::theme::{scale_px, scale_size, TEXT_DIM};

/// Fixed width of the Send window at scale 1.
const WALK_SEND_W: f32 = 320.0;
/// Max Send window height as a share of the work area; the list scrolls beyond it.
const WALK_SEND_MAX_H: f32 = 0.8;

/// Send window: walk the focused bot or a checked group. Grows to fit the list and
/// scrolls only once it is taller than the screen.
pub(crate) fn draw_walk_send_window(ui: &Ui, session: &mut Session) {
    if !session.walk_send.open {
        return;
    }
    let viewport = ui.main_viewport();
    let (work_pos, work_size) = (viewport.work_pos(), viewport.work_size());
    let width = scale_px(ui, WALK_SEND_W).min(work_size[0]);
    let [min_size, _] = scale_size(ui, [WALK_SEND_W, 0.0]);
    let mut open = true;
    ui.window("Send walk to bots###walkto-send")
        .opened(&mut open)
        .flags(
            WindowFlags::NO_COLLAPSE
                | WindowFlags::NO_DOCKING
                | WindowFlags::NO_SAVED_SETTINGS
                | WindowFlags::ALWAYS_AUTO_RESIZE,
        )
        .position(
            [
                work_pos[0] + (work_size[0] - width) * 0.5,
                work_pos[1] + work_size[1] * 0.1,
            ],
            Condition::Appearing,
        )
        .size_constraints(
            [min_size.min(width), 0.0],
            [width, work_size[1] * WALK_SEND_MAX_H],
        )
        .build(|| send_window_body(ui, session));
    session.walk_send.open = open;
}

/// Mode radios plus, in group mode, the eligible-row list.
fn send_window_body(ui: &Ui, session: &mut Session) {
    if ui.radio_button(
        "Focused bot",
        session.walk_send.mode == WalkSendMode::Focused,
    ) {
        session.set_walk_send_mode(WalkSendMode::Focused);
    }
    if ui.radio_button("Group", session.walk_send.mode == WalkSendMode::Group) {
        session.set_walk_send_mode(WalkSendMode::Group);
    }
    if session.walk_send.mode == WalkSendMode::Group {
        draw_group_rows(ui, session);
    }
}

/// Group-mode bulk controls and one checkbox row per bot.
fn draw_group_rows(ui: &Ui, session: &mut Session) {
    if ui.button("All eligible") {
        session.walk_send_all_eligible();
    }
    ui.same_line();
    if ui.button("None") {
        session.walk_send_none();
    }
    let n = session.walk_send.rows().len();
    for i in 0..n {
        let _id = ui.push_id(i);
        draw_send_row(ui, session, i);
    }
}

/// One bot's row: an eligible bot gets a live checkbox, an excluded bot a
/// disabled checkbox plus its exclusion reason.
fn draw_send_row(ui: &Ui, session: &mut Session, i: usize) {
    if session.walk_send.rows()[i].status.is_eligible() {
        let mut checked = session.walk_send.rows()[i].checked(session.fleet_model.marks());
        let changed = ui.checkbox(session.walk_send.rows()[i].name.as_str(), &mut checked);
        if changed {
            session.set_walk_send_checked(i, checked);
        }
    } else {
        let _off = ui.begin_disabled_with_cond(true);
        let mut dummy = false;
        ui.checkbox(session.walk_send.rows()[i].name.as_str(), &mut dummy);
        ui.same_line();
        if let Some(reason) = session.walk_send.rows()[i].status.exclusion() {
            ui.text_colored(TEXT_DIM, reason.as_str());
        }
    }
}
