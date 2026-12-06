//! Status, resource, fleet and log sections and the log window.

use super::*;

/// status: the selected bot's rows from the shared detail projection
/// (state, player, world, tile, meaningful walk/queue/modal values, welcome,
/// random, the last login error while retrying, the newest operation, mem),
/// wrapped.
pub(super) fn status_section(ui: &Ui, session: &mut Session) {
    // The offer must survive closing the picker (or folding the status rows).
    if let Some(notice) = session.focused_memory_notice().filter(|n| n.differs()) {
        ui.text_wrapped(notice.notice_text());
        memory_relog_button(ui, session, notice);
    }
    if !section_open(ui, session, "status") {
        return;
    }
    let walk = session.walk_status_text();
    let mem = frontend_core::MemoryNotice::status_text(
        session.focused_lowmem(),
        session.focused_memory_notice(),
    );
    let Some(d) = session.core.fleet_view().detail() else {
        kv_row(ui, "state", "no bot selected");
        status_kv_row(ui, "walk", &walk);
        kv_row(ui, "mem", &mem);
        return;
    };
    status_detail_rows(ui, d, &walk, &mem);
}

/// The rest of a park or wait reason the pane's one line cut: a collapsed
/// "Full reason" header (as the load-failure list has) holds the whole text
/// and a Copy button. Nothing is drawn when the line shows the whole reason.
pub(super) fn full_reason(ui: &Ui, reason: frontend_core::ReasonLine<'_>, id: &str) {
    if !reason.is_cut() {
        return;
    }
    if ui.collapsing_header(format!("Full reason###{id}"), TreeNodeFlags::NONE) {
        if ui.button(format!("Copy##{id}-copy")) {
            if let Ok(mut clip) = arboard::Clipboard::new() {
                let _ = clip.set_text(reason.full());
            }
        }
        ui.child_window(format!("##{id}-text"))
            .size([0.0, scale_px(ui, 120.0)])
            .build(ui, || ui.text_wrapped(reason.full()));
    }
}

fn status_detail_rows(ui: &Ui, d: &frontend_core::SlotDetail, walk: &str, mem: &str) {
    kv_row(ui, "state", d.state());
    status_script_rows(ui, d);
    status_identity_rows(ui, d);
    status_kv_row(ui, "walk", walk);
    if let Some(reason) = d.manual_walk_risk() {
        status_kv_row(ui, "Walk risk", reason);
    }
    let queue = d
        .row()
        .queue()
        .map_or_else(|| "—".to_string(), |q| q.to_string());
    status_kv_row(ui, "queue", &queue);
    if matches!(d.row().phase(), Phase::Ready) {
        status_kv_row(ui, "modals", &d.modal().to_string());
    }
    if let Some(welcome) = d.welcome() {
        kv_row(ui, "welcome", welcome);
    }
    if let Some(random) = d.random() {
        kv_row(ui, "random", random);
    }
    if let Some(survival) = d.survival() {
        kv_row(ui, "survival", &survival.to_string());
    }
    status_notice_rows(ui, d);
    kv_row(ui, "mem", mem);
}

/// The script row group: the phase label, its phase line, and the reason
/// with the full-reason disclosure.
fn status_script_rows(ui: &Ui, d: &frontend_core::SlotDetail) {
    if let Some(script) = d.script_phase() {
        kv_row(ui, "script", script.label());
        if let Some(phase) = script.phase() {
            kv_row(ui, "phase", phase);
        }
        if let Some(reason) = script.reason() {
            kv_row(ui, "reason", &reason.as_str());
            full_reason(ui, reason, "status-reason");
        }
    }
}

/// The identity rows: player (with the empty placeholder), world and tile.
fn status_identity_rows(ui: &Ui, d: &frontend_core::SlotDetail) {
    kv_row(
        ui,
        "player",
        if d.player().is_empty() {
            "?"
        } else {
            d.player()
        },
    );
    if let Some(world) = d.row().world() {
        kv_row(ui, "world", &format!("w{world}"));
    }
    kv_row(ui, "tile", &format!("{} {}", d.tile().0, d.tile().1));
}

/// The current login notice takes the history row's place while it
/// stands (the terminal app's status pane does the same); then the newest
/// operation.
fn status_notice_rows(ui: &Ui, d: &frontend_core::SlotDetail) {
    if let Some(notice) = d.login_notice_line() {
        ui.text_colored(ERROR, notice);
    } else if let Some(error) = d.row().last_error() {
        kv_row(ui, "last error", error);
    }
    if let Some(op) = d.row().last_op() {
        kv_row(ui, "operation", &op.to_string());
    }
}

fn status_kv_row(ui: &Ui, label: &str, value: &str) {
    if status_value_visible(label, value) {
        kv_row(ui, label, value);
    }
}

pub(super) fn resource_section(ui: &Ui, session: &mut Session) {
    if !section_open(ui, session, "resource") {
        return;
    }
    draw_resource_rows(ui, session.core.resources(), true);
}

/// fleet: the fleet toolbar while the rail is hidden (Grid, or MultiBox
/// off). Its header folds the toolbar to its summary, plan and result with
/// the same saved choice as the rail's, and drags to reorder like the other
/// headings.
pub(super) fn fleet_section(ui: &Ui, session: &mut Session) {
    let open = crate::fleet_toolbar::header(ui, session, "fleet");
    ui.set_item_tooltip("fold the fleet toolbar; drag to reorder");
    heading_dnd(ui, session, "fleet");
    crate::fleet_toolbar::body(ui, session, crate::fleet_toolbar::Site::Strip, open);
}

/// log: the shared structured log (see [`crate::log_pane`]).
pub(super) fn log_section(ui: &Ui, session: &mut Session, last: bool) {
    if !section_open(ui, session, "log") {
        return;
    }
    if session.log_window_body_drawn {
        ui.text_disabled("Log is open in its tab");
    } else {
        crate::log_pane::log_body(ui, session, last);
    }
}

/// Draw the shared log as a dockable panel tab.
pub(super) fn log_window(ui: &Ui, session: &mut Session) {
    session.log_window_body_drawn = false;
    if !session.log_window_open {
        return;
    }
    let mut open = true;
    let panel_class = panel_window_class();
    ui.set_next_window_class(&panel_class);
    let focus = session.take_window_focus(PanelWindow::Log);
    ui.window(&dock_window_keys().log)
        .focused(focus)
        .opened(&mut open)
        .flags(WindowFlags::NO_COLLAPSE)
        .size(
            scale_size(ui, [PANEL_WIDTH, 480.0]),
            Condition::FirstUseEver,
        )
        .size_constraints(
            scale_size(ui, [280.0, 180.0]),
            [f32::MAX, scale_px(ui, 720.0)],
        )
        .build(|| {
            session.log_window_body_drawn = true;
            crate::log_pane::log_body(ui, session, true);
        });
    session.log_window_open = open;
}
