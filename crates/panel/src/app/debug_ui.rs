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
    let blocks = DebugRowBlocks {
        tutskip: tutskip_block,
        cheat: cheat_block,
        maxme: maxme_block,
    };
    debug_main_buttons(ui, session, &main, blocks, w);
    debug_teleports_popup(ui, session);
}

/// Per-label disable blocks for the packed main row: a `None` block draws
/// the button enabled; a `Some` block draws it disabled with the tooltip.
struct DebugRowBlocks {
    tutskip: Option<frontend_core::TutorialSkipRefusal>,
    cheat: Option<&'static str>,
    maxme: Option<&'static str>,
}

/// The packed main row: one button per label, gap-lined only when the row
/// stacks. Each label keeps its own disabled state and refusal tooltip.
fn debug_main_buttons(
    ui: &Ui,
    session: &mut Session,
    main: &[&'static str],
    blocks: DebugRowBlocks,
    w: f32,
) {
    for (i, label) in main.iter().enumerate() {
        if i > 0 {
            gap_line(ui);
        }
        let caption = debug_caption(label);
        match *label {
            "DebugPanel" => debug_panel_button(ui, session, caption, w),
            "TutSkip" => tutskip_button(ui, session, caption, w, blocks.tutskip),
            "Lumbridge" => lumbridge_button(ui, session, caption, w, blocks.cheat),
            "maxme" => maxme_button(ui, session, caption, w, blocks.maxme),
            "Teles" if ui.button_with_size(caption, [w, 0.0]) => {
                ui.open_popup("##debug-teles");
            }
            _ => {}
        }
    }
}

fn debug_panel_button(ui: &Ui, session: &mut Session, caption: &str, w: f32) {
    if ui.button_with_size(caption, [w, 0.0]) {
        session.open_window(PanelWindow::Debug);
    }
    ui.set_item_tooltip("DebugPanel v2 — full cheat catalog");
}

fn tutskip_button(
    ui: &Ui,
    session: &mut Session,
    caption: &str,
    w: f32,
    block: Option<frontend_core::TutorialSkipRefusal>,
) {
    let block = block.map(frontend_core::TutorialSkipRefusal::line);
    let _off = block.is_some().then(|| ui.begin_disabled());
    if ui.button_with_size(caption, [w, 0.0]) {
        session.skip_tutorial();
    }
    ui.set_item_tooltip(block.unwrap_or(frontend_core::TUTORIAL_SKIP_CHEAT));
}

fn lumbridge_button(
    ui: &Ui,
    session: &mut Session,
    caption: &str,
    w: f32,
    block: Option<&'static str>,
) {
    let _off = block.is_some().then(|| ui.begin_disabled());
    if ui.button_with_size(caption, [w, 0.0]) {
        session.cheat_focused("~home");
    }
    ui.set_item_tooltip(block.unwrap_or("~home — Lumbridge courtyard"));
}

fn maxme_button(
    ui: &Ui,
    session: &mut Session,
    caption: &str,
    w: f32,
    block: Option<&'static str>,
) {
    let _off = block.is_some().then(|| ui.begin_disabled());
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
    ui.set_item_tooltip(block.unwrap_or("19× setstat 99 — confirmation is required"));
}

pub(super) fn debug_teleports_popup(ui: &Ui, session: &mut Session) {
    ui.popup("##debug-teles", || debug_teles_popup_body(ui, session));
}

/// The teleport destinations are rail cheats like Lumbridge: disabled, the
/// tooltip naming why, while no bot can take one.
fn debug_teles_popup_body(ui: &Ui, session: &mut Session) {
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
}
