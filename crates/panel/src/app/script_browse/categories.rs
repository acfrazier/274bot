//! Script category chips: the filter chips above the Browse card grid, their
//! drag-and-drop reorder, and the saved Load order they maintain.

use super::super::*;

fn category_key(cat: &str) -> [u8; 32] {
    let mut a = [0u8; 32];
    let b = cat.as_bytes();
    let n = b.len().min(31);
    a[..n].copy_from_slice(&b[..n]);
    a
}

fn category_from_key(a: [u8; 32]) -> Option<String> {
    let n = a.iter().position(|&c| c == 0).unwrap_or(32);
    std::str::from_utf8(&a[..n]).ok().map(str::to_string)
}

fn card_categories(cards: &[BrowseCard<'_>]) -> Vec<String> {
    let mut out = Vec::new();
    for card in cards {
        let cat = display_category((*card).category()).to_string();
        if !out.iter().any(|c| c == &cat) {
            out.push(cat);
        }
    }
    out
}

/// Move script category `from` onto `onto` in the Browse order. The view
/// takes the new order before its save is submitted, so a save that fails
/// at once (a refused store) puts the saved order back with its reason.
fn reorder_category(session: &mut Session, from: &str, onto: &str) {
    let cards: Vec<_> = session.scripts.browse_cards().collect();
    let present = card_categories(&cards);
    let mut order = resolve_category_order(&session.ui.script_category_order, &present);
    move_category(&mut order, from, onto);
    session.ui.script_category_order.clone_from(&order);
    let _ = session.persist_panel_serializable(&["script_category_order"], &order);
}

fn category_chip_dnd(ui: &Ui, session: &mut Session, cat: &str) {
    if let Some(_tip) = ui
        .drag_drop_source_config("274bot-script-cat")
        .begin_payload(category_key(cat))
    {
        ui.text(cat);
    }
    if let Some(tgt) = ui.drag_drop_target() {
        if let Some(Ok(p)) =
            tgt.accept_payload::<[u8; 32], _>("274bot-script-cat", DragDropTargetFlags::NONE)
        {
            if p.delivery {
                if let Some(from) = category_from_key(p.data) {
                    reorder_category(session, &from, cat);
                }
            }
        }
    }
}

/// The chip row's shared layout: the wrapping cursor, the chip padding and the
/// per-chip gap. `used` is the x offset within the current wrapped line.
struct ChipRow<'a> {
    ui: &'a Ui,
    avail: f32,
    gap: f32,
    pad: [f32; 2],
    used: f32,
}

/// One category chip: its label, the selected highlight and the drag source.
/// The click sets the filter; a drop on another chip reorders the categories.
fn category_chip(
    row: &mut ChipRow<'_>,
    session: &mut Session,
    label: &str,
    cat: Option<String>,
    selected: bool,
) {
    let ui = row.ui;
    let chip_w = ui.calc_text_size(label)[0] + row.pad[0] * 2.0;
    if chip_wraps(row.used, chip_w, row.gap, row.avail) {
        row.used = 0.0;
    } else if row.used > 0.0 {
        ui.same_line_with_spacing(0.0, row.gap);
    }
    let _b = selected.then(|| ui.push_style_color(StyleColor::Button, ACCENT));
    let _h = selected.then(|| ui.push_style_color(StyleColor::ButtonHovered, ACCENT_HOVER));
    let _a = selected.then(|| ui.push_style_color(StyleColor::ButtonActive, ACCENT));
    let _t = ui.push_style_color(StyleColor::Text, chip_text_color(selected));
    if ui.button(label) {
        session.browse_category_filter.clone_from(&cat);
    }
    if let Some(cat) = cat.as_deref() {
        category_chip_dnd(ui, session, cat);
    }
    row.used = if row.used == 0.0 {
        chip_w
    } else {
        row.used + row.gap + chip_w
    };
}

pub(super) fn script_category_chips(ui: &Ui, session: &mut Session, order: &[String]) {
    let avail = ui.content_region_avail()[0];
    let style = ui.clone_style();
    let gap = style.item_spacing()[0];
    let mut pad = chip_frame_padding(style.frame_padding());
    pad[1] = pad[1].max(scale_px(ui, script_picker::CHIP_PAD_Y));
    let _pad = ui.push_style_var(StyleVar::FramePadding(pad));
    let _border_sz = ui.push_style_var(StyleVar::FrameBorderSize(scale_px(ui, 1.0)));
    let _border = ui.push_style_color(StyleColor::Border, ACCENT);
    let all_selected = session.browse_category_filter.is_none();
    let labels: Vec<(String, Option<String>, bool)> =
        std::iter::once(("All".to_string(), None, all_selected))
            .chain(order.iter().map(|cat| {
                (
                    cat.clone(),
                    Some(cat.clone()),
                    session.browse_category_filter.as_deref() == Some(cat.as_str()),
                )
            }))
            .collect();
    let mut row = ChipRow {
        ui,
        avail,
        gap,
        pad,
        used: 0.0,
    };
    for (label, cat, selected) in labels {
        category_chip(&mut row, session, &label, cat, selected);
    }
    panel_member_feedback_line(ui, session, &["script_category_order"]);
}
