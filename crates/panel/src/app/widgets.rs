//! Small shared widgets: collapsible sections, key/value rows and mock buttons.

use super::*;

/// `text` with its first letter upper-cased (banner headline style).
pub(super) fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Collapsing section header. Open state is per focused profile in
/// `PanelUiState.collapsed`; defaults closed for script + parameters.
pub(super) fn section_open(ui: &Ui, session: &mut Session, id: &str) -> bool {
    let user = session.focused_name().unwrap_or_else(|| "_".into());
    let closed = session
        .ui
        .collapsed
        .get(&user)
        .and_then(|m| m.get(id))
        .copied()
        .unwrap_or_else(|| crate::ui_state::default_section_closed(id));
    let desired = !closed;
    ui.set_next_item_open(desired);
    let open = ui.collapsing_header(id, TreeNodeFlags::NONE);
    ui.set_item_tooltip("drag to reorder");
    heading_dnd(ui, session, id);
    panel_member_feedback_line(ui, session, &["collapsed", user.as_str(), id]);
    if open != desired {
        session
            .ui
            .collapsed
            .entry(user.clone())
            .or_default()
            .insert(id.to_string(), !open);
        let _ = session.persist_panel_member(
            &["collapsed", user.as_str(), id],
            Some(serde_json::Value::Bool(!open)),
        );
    }
    open
}

fn heading_key(id: &str) -> [u8; 16] {
    let mut a = [0u8; 16];
    let b = id.as_bytes();
    let n = b.len().min(16);
    a[..n].copy_from_slice(&b[..n]);
    a
}

fn heading_from_key(a: [u8; 16]) -> Option<String> {
    let n = a.iter().position(|&c| c == 0).unwrap_or(16);
    std::str::from_utf8(&a[..n]).ok().map(str::to_string)
}

/// Drag a collapsing header onto another to reorder the strip. Persists.
pub(super) fn heading_dnd(ui: &Ui, session: &mut Session, id: &str) {
    if let Some(_tip) = ui
        .drag_drop_source_config("274bot-heading")
        .begin_payload(heading_key(id))
    {
        ui.text(id);
    }
    if let Some(tgt) = ui.drag_drop_target() {
        if let Some(Ok(p)) =
            tgt.accept_payload::<[u8; 16], _>("274bot-heading", DragDropTargetFlags::NONE)
        {
            if p.delivery {
                if let Some(from) = heading_from_key(p.data) {
                    reorder_heading(session, &from, id);
                }
            }
        }
    }
}

/// Move heading `from` onto `onto` in the strip order. The view takes the
/// new order before its save is submitted, so a save that fails at once
/// (a refused store) puts the saved order back with its reason.
fn reorder_heading(session: &mut Session, from: &str, onto: &str) {
    let mut order = resolve_heading_order(&session.ui.section_order);
    move_heading(&mut order, from, onto);
    session.ui.section_order.clone_from(&order);
    let _ = session.persist_panel_serializable(&["section_order"], &order);
}

pub(super) fn kv_row(ui: &Ui, key: &str, value: &str) {
    ui.text_disabled(key);
    ui.same_line();
    ui.text_wrapped(value);
}

pub(super) fn draw_resource_rows(ui: &Ui, view: &ResourceView, show_background: bool) {
    kv_row(ui, "bots", &format_bots(view.bots(), view.ingame()));
    if show_background && view.background() > 0 {
        kv_row(ui, "background", &format_background(view.background()));
    }
    kv_row(ui, "cpu", view.cpu().text());
    kv_row(ui, "ram", view.ram().text());
    kv_row(ui, "traffic", view.traffic().text());
}

/// Same-line gap that matches [`equal_button_width`]'s `BUTTON_GAP`.
pub(super) fn gap_line(ui: &Ui) {
    ui.same_line_with_spacing(0.0, scale_px(ui, BUTTON_GAP));
}

pub(super) fn mock_button(ui: &Ui, label: &str, hint: &str, size: [f32; 2]) {
    let _disabled = ui.begin_disabled();
    ui.button_with_size(label, size);
    // SetItemTooltip: only this widget, including while disabled. `tooltip_text`
    // is SetTooltip and every mock dumps into one always-on blob.
    ui.set_item_tooltip(hint);
}

/// `hop_label_px` write path: clamp to the `NavSettings` 8..=28 field
/// invariant (the struct has no setter; the modal is the only writer).
pub(super) fn clamp_hop_label_px(px: i32) -> i32 {
    px.clamp(8, 28)
}
