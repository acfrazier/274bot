use api::debug_commands::DebugCatalog;
use dear_imgui_rs::Ui;

use crate::name_picker;
use crate::session::Session;

use super::command_for_name;

pub(super) fn draw_name_picker(ui: &Ui, session: &mut Session, catalog: Option<&DebugCatalog>) {
    let Some(index) = session.debug_panel.picker_arg else {
        return;
    };
    let Some(command_name) = session.debug_panel.selected_command.clone() else {
        return;
    };
    let Some(kind) = catalog
        .and_then(|catalog| command_for_name(catalog.commands(), &command_name))
        .and_then(|command| command.args.get(index))
        .map(|argument| argument.kind.clone())
    else {
        return;
    };

    let work_area = name_picker::PopupWorkArea::current(ui);
    let anchor = session
        .debug_panel
        .picker_anchor
        .unwrap_or([work_area.min, work_area.min]);
    name_picker::popup(
        ui,
        super::PICKER_POPUP,
        session,
        |session| prepare_picker_popup(session, ui, work_area, anchor, catalog, &kind),
        |session, layout| draw_popup_body(ui, session, layout, catalog, &kind, index),
    );
}

fn prepare_picker_popup(
    session: &mut Session,
    ui: &Ui,
    work_area: name_picker::PopupWorkArea,
    anchor: [[f32; 2]; 2],
    catalog: Option<&DebugCatalog>,
    kind: &str,
) -> name_picker::PopupLayout {
    refresh_picker_hits(session, catalog, kind);
    name_picker::prepare_popup(
        ui,
        work_area,
        anchor,
        &session.debug_panel.picker_hits,
        &mut session.debug_panel.picker_rows,
    )
}

fn draw_popup_body(
    ui: &Ui,
    session: &mut Session,
    layout: name_picker::PopupLayout,
    catalog: Option<&DebugCatalog>,
    kind: &str,
    index: usize,
) {
    ui.text(format!("Pick {kind}"));
    ui.set_next_item_width(layout.content_width);
    ui.input_text(
        "##debug-picker-search",
        &mut session.debug_panel.picker_query,
    )
    .hint("Search name or alias")
    .build();

    refresh_picker_hits(session, catalog, kind);
    session
        .debug_panel
        .picker_rows
        .ensure(ui, &session.debug_panel.picker_hits);
    if session.debug_panel.picker_hits.is_empty() {
        ui.text_disabled("No matches.");
    }

    let picked = draw_hit_list(ui, session, index, layout.content_width, layout.list_height);
    if let Some(row) = picked {
        let name = session
            .debug_panel
            .picker_hits
            .get(row)
            .map(|hit| hit.alias.clone())
            .unwrap_or_default();
        set_picked_value(session, index, &name);
        ui.close_current_popup();
    }
    if ui.button("Close##debug-picker-close") {
        session.debug_panel.picker_arg = None;
        session.debug_panel.picker_anchor = None;
        ui.close_current_popup();
    }
}

fn draw_hit_list(
    ui: &Ui,
    session: &mut Session,
    index: usize,
    content_width: f32,
    list_height: f32,
) -> Option<usize> {
    let current = session
        .debug_panel
        .values
        .get(index)
        .cloned()
        .unwrap_or_default();
    let state = &mut session.debug_panel;
    let selected = name_picker::selected_row(&state.picker_hits, &current);
    ui.child_window("##debug-picker-hits")
        .size([content_width, list_height])
        .build(ui, || {
            name_picker::draw_hit_rows(ui, &state.picker_hits, &mut state.picker_rows, selected)
        })
        .flatten()
}

/// Re-run the name search when the kind or query changed since the last
/// frame; only returned rows are kept.
fn refresh_picker_hits(session: &mut Session, catalog: Option<&DebugCatalog>, kind: &str) {
    if session.debug_panel.picker_cached_kind == kind
        && session.debug_panel.picker_cached_query == session.debug_panel.picker_query
    {
        return;
    }
    let query = session.debug_panel.picker_query.clone();
    session.debug_panel.picker_cached_kind = kind.to_string();
    session.debug_panel.picker_cached_query.clone_from(&query);
    session.debug_panel.picker_hits = catalog
        .map(|catalog| catalog.search_names(kind, &query, super::NAME_PICKER_LIMIT))
        .unwrap_or_default();
    session.debug_panel.picker_rows.invalidate();
}

fn set_picked_value(session: &mut Session, index: usize, value: &str) {
    if let Some(slot) = session.debug_panel.values.get_mut(index) {
        *slot = value.trim().to_string();
    }
    session.debug_panel.picker_arg = None;
    session.debug_panel.picker_query.clear();
    session.debug_panel.picker_anchor = None;
}
