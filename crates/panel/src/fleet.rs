//! Fleet window: the wide table over the shared fleet model (every profile,
//! loaded or not, in the model's order and filter), its identity-keyed marks
//! and toggleable status columns, under the shared fleet toolbar
//! ([`crate::fleet_toolbar`]: card, marks, filter and sort, the nine
//! actions, the plan confirmation and the result). A click on a loaded
//! bot's name focuses it; its check box only marks it. A loaded bot's
//! World / login cell opens the shared world picker (`crate::world_picker`).
//!
//! The window draws the same rows, order, filter and marks as the MultiBox
//! rail and the Grid: all three read [`Session::fleet_model`]. Every decision
//! (the card, the targets, the skips, whether to ask first, the prompt and
//! the result text) is the core's; this module stages and submits through
//! the [`Session`] plan flow. When the window is closed, [`window`] returns
//! before touching projections or formatting, and a hidden column reads
//! nothing from the host.

use std::cell::RefCell;

use dear_imgui_rs::{
    Condition, DragDropTargetFlags, SelectableFlags, StyleColor, TableColumnFlags, TableFlags,
    TableHoveredColumn, TableOptions, TableRowFlags, TableSizingPolicy, Ui, WindowFlags,
};
use frontend_core::progress::{self, NONE};
use frontend_core::{
    FleetModel, FleetOrder, FleetRow, MarkOp, OperatorCommand, Placement, ProfileIdentity,
    ReorderOp, Scripts, Targets,
};

use crate::fleet_columns::{self, FleetColumn};
use crate::fleet_toolbar::{self, label_width, tri_state_box, tri_state_op, tri_state_tooltip};
use crate::session::Session;
use crate::theme::{scale_px, scale_size, ACCENT, WARN};

/// The Fleet window's smallest size at scale 1: wide enough for its longest
/// button, so nothing runs past the edge however narrow it is dragged.
pub(crate) const MIN_WIDTH: f32 = 360.0;
const MIN_HEIGHT: f32 = 240.0;

thread_local! {
    /// One reused buffer for every formatted cell of the open window.
    static CELL: RefCell<String> = const { RefCell::new(String::new()) };
}

/// The drag-and-drop payload type of a profile dragged to reorder the saved
/// Load order. The payload is the profile's [`ProfileIdentity::raw`].
const PROFILE_DND: &str = "274bot-profile";

/// Make the last item a drag source for the profile `identity`; the drag
/// tooltip shows `name`. Returns whether this item is being dragged now.
/// Call it only where a drop may reorder: the Fleet in Load order, or the
/// Profiles list (always the saved order).
pub(crate) fn profile_drag_source(ui: &Ui, identity: ProfileIdentity, name: &str) -> bool {
    match ui
        .drag_drop_source_config(PROFILE_DND)
        .begin_payload(identity.raw())
    {
        Some(_tip) => {
            ui.text(name);
            true
        }
        None => false,
    }
}

/// What a profile drag does on its target this frame: it hovers there
/// (the caller draws the insertion marker for the placement its drop
/// would make), or the button was released there and the drop lands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProfileDrop {
    /// The dragged profile's [`ProfileIdentity::raw`], still held.
    Hover(u64),
    /// The dropped profile's [`ProfileIdentity::raw`].
    Dropped(u64),
}

impl ProfileDrop {
    /// The dropped profile's raw value, on the delivery frame only.
    pub(crate) fn dropped(self) -> Option<u64> {
        match self {
            Self::Dropped(raw) => Some(raw),
            Self::Hover(_) => None,
        }
    }
}

/// Make the last item a drop target for a dragged profile. The payload
/// is accepted before delivery, so a hover reports [`ProfileDrop::Hover`]
/// and the release frame [`ProfileDrop::Dropped`]. Same call sites as
/// [`profile_drag_source`].
pub(crate) fn profile_drop_target(ui: &Ui) -> Option<ProfileDrop> {
    let target = ui.drag_drop_target()?;
    match target.accept_payload::<u64, _>(PROFILE_DND, DragDropTargetFlags::BEFORE_DELIVERY) {
        Some(Ok(payload)) if payload.delivery => Some(ProfileDrop::Dropped(payload.data)),
        Some(Ok(payload)) => Some(ProfileDrop::Hover(payload.data)),
        _ => None,
    }
}

/// Where a drop would land, from the move it asks for: `Some(true)` lands
/// before its target (the marker goes on the target's top edge),
/// `Some(false)` after it (the bottom edge). `None` moves nothing.
pub(crate) fn insertion_before(op: Option<&ReorderOp>) -> Option<bool> {
    match op {
        Some(ReorderOp::Move {
            to: Placement::Before(_),
            ..
        }) => Some(true),
        Some(ReorderOp::Move {
            to: Placement::After(_),
            ..
        }) => Some(false),
        _ => None,
    }
}

/// The insertion marker of a profile drag hovering its target: a line
/// across the target item's rect (`min`..`max`), on its top edge when
/// the drop would land before it and on its bottom edge when after it.
pub(crate) fn profile_insertion_marker(ui: &Ui, min: [f32; 2], max: [f32; 2], before: bool) {
    let y = if before { min[1] } else { max[1] };
    ui.get_window_draw_list()
        .add_line([min[0], y], [max[0], y], ACCENT)
        .thickness(scale_px(ui, 2.0))
        .build();
}

/// The move a drop of profile `moving` (a [`ProfileIdentity::raw`]) onto the
/// model row `target` asks for: after the target when the moving profile is
/// above it in the shown rows, else before it. `None` when nothing would
/// move (the same row, or a profile the filter now hides).
pub(crate) fn drop_op(model: &FleetModel, moving: u64, target: usize) -> Option<ReorderOp> {
    let moving_index = model
        .identities()
        .iter()
        .position(|identity| identity.raw() == moving)?;
    if moving_index == target {
        return None;
    }
    let from = model.shown().iter().position(|&i| i == moving_index)?;
    let to = model.shown().iter().position(|&i| i == target)?;
    let target = model.identity(target)?;
    let placement = if from < to {
        Placement::After(target)
    } else {
        Placement::Before(target)
    };
    Some(ReorderOp::Move {
        moving: model.identity(moving_index)?,
        to: placement,
    })
}

/// The checkboxes that show and hide the status columns. The choice is saved
/// in the panel preferences without touching any other key.
fn column_toggles(ui: &Ui, session: &mut Session) {
    for (i, column) in FleetColumn::ALL.into_iter().enumerate() {
        let mut on = fleet_columns::visible(&session.ui.fleet_columns, column);
        if i > 0 {
            let width = ui.frame_height()
                + ui.clone_style().item_inner_spacing()[0]
                + label_width(ui, column.title());
            continue_line_if_fits(ui, width);
        }
        if ui.checkbox(column.title(), &mut on) {
            fleet_columns::set_visible(&mut session.ui.fleet_columns, column, on);
            let value = (on != column.default_on()).then_some(serde_json::Value::Bool(on));
            let _ = session.persist_panel_member(&["fleet_columns", column.id()], value);
        }
    }
    crate::app::panel_member_feedback_line(ui, session, &["fleet_columns"]);
}

/// Continue the current line with an item `width` wide when it still fits
/// inside the window; otherwise leave the cursor so the item starts the next
/// line. Call straight after the previous item.
fn continue_line_if_fits(ui: &Ui, width: f32) {
    let spacing = ui.clone_style().item_spacing()[0];
    let right = ui.cursor_screen_pos()[0] + ui.content_region_avail()[0];
    if ui.item_rect_max()[0] + spacing + width <= right + 0.5 {
        ui.same_line();
    }
}

fn cell(ui: &Ui, write: impl FnOnce(&mut String)) {
    CELL.with_borrow_mut(|buffer| {
        buffer.clear();
        write(buffer);
        ui.text(&*buffer);
    });
}

/// The World / login cell of a bot on a public world: [`cell`]'s text, but a
/// click opens the world picker. The `###` suffix keeps the cell's identity
/// while its text follows the phase. Returns whether it was clicked.
fn world_cell(ui: &Ui, row: &FleetRow) -> bool {
    let _id = ui.push_id(row.name());
    let clicked = CELL.with_borrow_mut(|buffer| {
        buffer.clear();
        row.write_world_login(buffer);
        buffer.push_str("###world");
        ui.selectable(&*buffer)
    });
    ui.set_item_tooltip("click to switch world");
    clicked
}

/// The table over the model's shown rows. A mark, a name click (focus) or a
/// world click is submitted after the rows are drawn (the rows are borrowed
/// from the session's model).
fn table(ui: &Ui, session: &mut Session) {
    let columns: Vec<FleetColumn> = FleetColumn::ALL
        .into_iter()
        .filter(|column| fleet_columns::visible(&session.ui.fleet_columns, *column))
        .collect();
    let needs_progress = columns.iter().any(|column| column.needs_progress());
    let needs_last_line = columns.contains(&FleetColumn::LastLog);
    let table_id = format!("##fleet-table-{}", columns.len());
    let mut mark_click: Option<(usize, bool)> = None;
    let mut header_op: Option<MarkOp> = None;
    let mut dropped: Option<(u64, usize)> = None;
    let can_switch = session.can_switch_world();
    let mut world_click: Option<usize> = None;
    let mut name_click: Option<usize> = None;
    // Dragging reorders the saved Load order, so only that view offers it.
    let reorder = session.fleet_model.order() == FleetOrder::LoadOrder;
    // Every column stretches with the window, so the table is never wider
    // than the window and has no horizontal scroll; only the Mark column keeps
    // a fixed width. The weights follow the width each column wants.
    if let Some(_table) = ui.begin_table_with_sizing(
        &table_id,
        2 + columns.len(),
        TableOptions::new()
            .flags(
                TableFlags::ROW_BG
                    | TableFlags::BORDERS_INNER_H
                    | TableFlags::SCROLL_Y
                    | TableFlags::RESIZABLE,
            )
            .sizing_policy(TableSizingPolicy::StretchProp),
        [
            0.0,
            (ui.content_region_avail()[1] - scale_px(ui, 70.0)).max(scale_px(ui, 80.0)),
        ],
        0.0,
    ) {
        ui.table_setup_column_fixed_width(
            "Mark",
            TableColumnFlags::NONE,
            ui.frame_height() + 2.0 * ui.clone_style().cell_padding()[0],
            None,
        );
        ui.table_setup_column_stretch_weight(
            "Profile",
            TableColumnFlags::NONE,
            fleet_columns::PROFILE_WEIGHT,
            None,
        );
        for column in &columns {
            ui.table_setup_column_stretch_weight(
                column.title(),
                TableColumnFlags::NONE,
                column.weight(),
                None,
            );
        }
        // The header row is drawn by hand: the Mark column's header is the
        // tri-state box over the shown rows; the others are plain headers.
        ui.table_next_row_with_flags(TableRowFlags::HEADERS, ui.table_get_header_row_height());
        for column in 0..ui.table_get_column_count() {
            if !ui.table_set_column_index(column) {
                continue;
            }
            if column == 0 {
                let state = session.fleet_model.shown_marks();
                if tri_state_box(ui, "##fleet-mark-all-header", state) {
                    header_op = Some(tri_state_op(state));
                }
                ui.set_item_tooltip(tri_state_tooltip(state));
            } else {
                ui.table_header(ui.table_get_column_name(column));
            }
        }
        let model = &session.fleet_model;
        for (index, row) in model.shown_rows() {
            let marked_id = model.identities()[index];
            let mut marked = model.marks().contains(marked_id);
            ui.table_next_row();
            ui.table_next_column();
            if ui.checkbox(format!("##fleet-mark-{}", marked_id.raw()), &mut marked) {
                mark_click = Some((index, marked));
            }
            ui.table_next_column();
            if reorder {
                // The name is the drag handle and the whole row the drop
                // target (a selectable spanning every column; the Mark
                // checkbox, submitted first, keeps its own clicks). A click
                // focuses the bot only inside the Profile column.
                {
                    let _dim = (!row.loaded()).then(|| {
                        ui.push_style_color(
                            StyleColor::Text,
                            ui.style_color(StyleColor::TextDisabled),
                        )
                    });
                    let clicked = ui
                        .selectable_config(row.name())
                        .flags(SelectableFlags::SPAN_ALL_COLUMNS | SelectableFlags::ALLOW_OVERLAP)
                        .build();
                    let on_name = matches!(
                        ui.table_get_hovered_column(),
                        TableHoveredColumn::Column(column) if column.get() == 1
                    );
                    if clicked && on_name && row.loaded() {
                        name_click = Some(index);
                    }
                    let (rect_min, rect_max) = (ui.item_rect_min(), ui.item_rect_max());
                    if row.loaded() {
                        ui.set_item_tooltip("click to focus; drag to reorder");
                    }
                    profile_drag_source(ui, marked_id, row.name());
                    match profile_drop_target(ui) {
                        Some(ProfileDrop::Dropped(moving)) => dropped = Some((moving, index)),
                        Some(ProfileDrop::Hover(moving)) => {
                            // The line marks where the drop would land. It
                            // draws on the table's background channel: this
                            // cell's own draw channel is clipped to the
                            // Profile column, so a plain window-draw-list
                            // line would stop at that column's edge instead
                            // of crossing the row.
                            if let Some(before) =
                                insertion_before(drop_op(model, moving, index).as_ref())
                            {
                                ui.with_table_background_channel(|| {
                                    profile_insertion_marker(ui, rect_min, rect_max, before);
                                });
                            }
                        }
                        None => {}
                    }
                }
            } else if row.loaded() {
                if ui.selectable(row.name()) {
                    name_click = Some(index);
                }
                ui.set_item_tooltip("click to focus");
            } else {
                ui.text_disabled(row.name());
            }
            if session.scripts.has_restart_badge(row.name()) {
                ui.same_line();
                ui.text_colored(WARN, "[restart]");
                ui.set_item_tooltip("saved settings need a restart to apply");
            }
            let progress = if needs_progress && row.loaded() {
                session.core.script_progress(row.name())
            } else {
                None
            };
            for column in &columns {
                ui.table_next_column();
                match column {
                    FleetColumn::State => {
                        if can_switch && row.loaded() && row.world().is_some() {
                            if world_cell(ui, row) {
                                world_click = Some(index);
                            }
                        } else {
                            cell(ui, |out| row.write_world_login(out));
                        }
                    }
                    FleetColumn::Card => cell(ui, |out| {
                        match Scripts::assignment_name(&session.core, row.name()) {
                            Some(name) => out.push_str(name),
                            None => out.push_str(NONE),
                        };
                    }),
                    FleetColumn::Run => {
                        ui.text(frontend_core::views::run_state_label(row.script()));
                        if ui.is_item_hovered() {
                            if let Some(error) = session.core.script_last_error(row.name()) {
                                ui.set_item_tooltip(&error);
                            }
                        }
                    }
                    FleetColumn::Runtime => cell(ui, |out| {
                        out.push_str(&progress::runtime_label(progress.as_ref()))
                    }),
                    FleetColumn::LastLog => cell(ui, |out| {
                        if needs_last_line
                            && !frontend_core::log::global().slot_last_message(row.name(), out)
                        {
                            out.push_str(NONE);
                        }
                    }),
                    FleetColumn::Idle => cell(ui, |out| {
                        out.push_str(&progress::idle_label(progress.as_ref()))
                    }),
                    FleetColumn::Levels => {
                        cell(ui, |out| {
                            out.push_str(&progress::levels_label(progress.as_ref()))
                        });
                        if ui.is_item_hovered() {
                            if let Some(detail) = progress
                                .as_ref()
                                .map(progress::levels_detail)
                                .filter(|detail| !detail.is_empty())
                            {
                                ui.set_item_tooltip(&detail);
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some(op) = header_op {
        session.submit(OperatorCommand::MarkFleet(op), Targets::Application);
    }
    if let Some((index, marked)) = mark_click {
        let name = session
            .fleet_model
            .rows()
            .get(index)
            .map(|row| row.name().to_string());
        if let Some(name) = name {
            session.submit(OperatorCommand::SetMark(marked), Targets::Profile(&name));
        }
    }
    if let Some((moving, target)) = dropped {
        if let Some(op) = drop_op(&session.fleet_model, moving, target) {
            session.reorder_profiles(op, frontend_core::ReorderSurface::Fleet);
        }
    }
    let row_name = |session: &Session, index: usize| {
        session
            .fleet_model
            .rows()
            .get(index)
            .map(|row| row.name().to_owned())
    };
    if let Some(name) = world_click.and_then(|index| row_name(session, index)) {
        session.open_world_picker(Some(&name));
    }
    if let Some(name) = name_click.and_then(|index| row_name(session, index)) {
        session.select(&name);
    }
}

/// Draw the Fleet window only while it is open.  No projection, sorting or
/// string formatting occurs on frames where the operator has closed it.
pub fn window(ui: &Ui, session: &mut Session) {
    if !session.fleet_open {
        return;
    }
    let mut open = true;
    crate::app::focus_if_requested(ui, session, crate::session::PanelWindow::Fleet);
    ui.window(crate::session::PanelWindow::Fleet.title())
        .opened(&mut open)
        .flags(WindowFlags::NO_COLLAPSE)
        .size(scale_size(ui, [760.0, 460.0]), Condition::FirstUseEver)
        .size_constraints(
            scale_size(ui, [MIN_WIDTH, MIN_HEIGHT]),
            [f32::MAX, f32::MAX],
        )
        .build(|| {
            // The rows, their order and the shown set are the shared fleet
            // model's, refreshed at the session sync (`pump_status`): this
            // frame computes nothing.
            fleet_toolbar::body(ui, session, fleet_toolbar::Site::Window, true);
            column_toggles(ui, session);
            ui.separator();
            table(ui, session);
            // A Load-order write that is pending or failed (a reorder, or
            // the quiet write after a rename or delete) says so below the
            // table, so the rows never move while it saves.
            crate::app::setting_feedback_line(ui, session, frontend_core::Setting::ProfileOrder);
        });
    session.fleet_open = open;
}
