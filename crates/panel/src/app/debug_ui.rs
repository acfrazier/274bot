//! The side panel debug section and its teleport popup.

use super::*;

fn debug_caption(id: &str) -> &str {
    match id {
        "DebugPanel" => "Panel",
        "Lumbridge" => "Lumb",
        s => s,
    }
}

/// Local-engine debug cheats; omitted on rs2b2t. A cheat button draws disabled, with a tooltip
/// naming why, while no Debug send target exists ([`Session::debug_send_target`]).
pub(super) fn debug_section(ui: &Ui, session: &mut Session) {
    if !session.debug_ui() {
        return;
    }
    if !section_open(ui, session, "debug") {
        return;
    }
    // TutSkip's enablement is the core's (`OperatorSession::tutorial_skip`):
    // drawn for a focused bot known to be in the tutorial, disabled with the
    // core's refusal line until a play session exists.
    let tutskip_block = session.tutorial_skip().err();
    let show_tutskip = tutskip_block.is_none_or(frontend_core::TutorialSkipRefusal::shows_control);
    let main = debug_main_buttons_for(session.profile_class(), show_tutskip);
    let cheat_block = session.debug_send_target().err();
    let maxme_block = crate::debug_panel::send_block(session);
    let avail = ui.content_region_avail()[0];
    // Packed one row even when a scrollbar trims avail below MIN_BUTTON —
    // stacking turns DebugPanel/Lumbridge/maxme/Teles into four strip-width
    // buttons.
    let scale = ui_scale(ui);
    let w = equal_button_width(avail / scale, main.len()) * scale;
    for (i, label) in main.iter().enumerate() {
        if i > 0 {
            gap_line(ui);
        }
        let caption = debug_caption(label);
        match *label {
            "DebugPanel" => {
                if ui.button_with_size(caption, [w, 0.0]) {
                    session.open_window(PanelWindow::Debug);
                }
                ui.set_item_tooltip("DebugPanel v2 — full cheat catalog");
            }
            "TutSkip" => {
                let block = tutskip_block.map(frontend_core::TutorialSkipRefusal::line);
                let _off = block.is_some().then(|| ui.begin_disabled());
                if ui.button_with_size(caption, [w, 0.0]) {
                    session.skip_tutorial();
                }
                ui.set_item_tooltip(block.unwrap_or(frontend_core::TUTORIAL_SKIP_CHEAT));
            }
            "Lumbridge" => {
                let _off = cheat_block.is_some().then(|| ui.begin_disabled());
                if ui.button_with_size(caption, [w, 0.0]) {
                    session.cheat_focused("~home");
                }
                ui.set_item_tooltip(cheat_block.unwrap_or("~home — Lumbridge courtyard"));
            }
            "maxme" => {
                let _off = maxme_block.is_some().then(|| ui.begin_disabled());
                if ui.button_with_size(caption, [w, 0.0]) {
                    session.open_window(PanelWindow::Debug);
                    crate::debug_panel::request_bulk_send(
                        ui,
                        session,
                        "maxme".into(),
                        debug_maxme_cheats()
                            .iter()
                            .map(|cmd| (*cmd).to_string())
                            .collect(),
                        "maxme (19× setstat 99)".into(),
                        "This sets every skill to 99.".into(),
                    );
                }
                ui.set_item_tooltip(
                    maxme_block.unwrap_or("19× setstat 99 — confirmation is required"),
                );
            }
            "Teles" if ui.button_with_size(caption, [w, 0.0]) => {
                ui.open_popup("##debug-teles");
            }
            _ => {}
        }
    }
    debug_teleports_popup(ui, session);
}

pub(super) fn debug_teleports_popup(ui: &Ui, session: &mut Session) {
    ui.popup("##debug-teles", || {
        // The destinations are rail cheats like Lumbridge: disabled, the
        // tooltip naming why, while no bot can take one.
        let cheat_block = session.debug_send_target().err();
        let dests = debug_dest_cheats();
        let scale = ui_scale(ui);
        let avail = PANEL_WIDTH;
        let cols = (1usize..=6)
            .rev()
            .find(|&n| equal_button_width(avail, n) >= MIN_BUTTON)
            .unwrap_or(1);
        let (bw, _) = button_row_layout(avail, cols);
        let bw = bw * scale;
        for (i, dest) in dests.iter().enumerate() {
            if i > 0 && i % cols != 0 {
                gap_line(ui);
            }
            let _off = cheat_block.is_some().then(|| ui.begin_disabled());
            if ui.button_with_size(dest.label, [bw, 0.0]) {
                session.cheat_focused(dest.cheat);
                ui.close_current_popup();
            }
            ui.set_item_tooltip(cheat_block.unwrap_or(dest.tooltip));
        }
    });
}
