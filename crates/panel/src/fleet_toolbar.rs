//! The fleet toolbar: one draw function for the three places that show it.
//! The MultiBox rail draws it above its tiles, the right-hand strip draws it
//! in its "fleet" section while the rail is hidden (Grid, or MultiBox off),
//! and the Fleet window draws it above its table.
//!
//! The toolbar is, in order: the fleet card drop-down, the marks row
//! (tri-state box over the shown rows, Marks menu, count), the filter and
//! the sort, the nine action buttons (each names its scope and count; the waiting
//! plan's prompt with Confirm and Cancel opens right under the row of buttons
//! that holds the button that planned it), and the last result. The
//! rail and the strip draw a fold header above it. Folded, the toolbar
//! shows one summary line (marks and card), the filter, the waiting plan
//! and the result.
//!
//! Every surface reads the same state: the session's fleet model and the
//! core's plan and result. Every click goes through the session's command
//! flow; nothing here changes marks, settings, preferences other than the
//! fold, or lifecycle directly. The count-bearing labels are rebuilt only
//! when the fleet model's generation moves, and an open card drop-down
//! keeps its search text and card list ([`CardSearch`]), so a warm frame
//! allocates nothing in any state the toolbar shows.

use dear_imgui_rs::{ItemHoveredFlags, StyleColor, TreeNodeFlags, Ui};
use frontend_core::command::FleetCommand;
use frontend_core::{
    FleetAction, FleetModel, FleetOrder, MarkOp, MarkPredicate, OperatorCommand, ReorderOp,
    ShownMarks, Targets,
};

use crate::session::Session;
use crate::theme::scale_px;

mod cards;

pub(crate) use cards::CardSearch;

/// Where a toolbar is drawn. The three sites draw the same function with
/// the same state; the site only names which card drop-down owns the open search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Site {
    /// The top of the MultiBox rail, above the scrolling tiles.
    Rail,
    /// The right-hand strip's "fleet" section, while the rail is hidden.
    Strip,
    /// The Fleet window, above its table.
    Window,
}

/// One toolbar button: a fleet plan, or a button that opens a picker
/// first (WalkTo for Walk, the world picker for Switch world).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolbarAction {
    /// Plan this fleet action over the scope.
    Plan(FleetAction),
    /// Open WalkTo in Group mode over the scope.
    Walk,
    /// Open the world picker over the scope.
    SwitchWorld,
}

impl ToolbarAction {
    /// The button verb.
    fn verb(self) -> &'static str {
        match self {
            Self::Plan(action) => action.verb(),
            Self::Walk => "Walk",
            Self::SwitchWorld => FleetAction::SwitchWorld(0).verb(),
        }
    }
}

/// The nine toolbar buttons, in draw order.
pub(crate) const ACTIONS: [ToolbarAction; 9] = [
    ToolbarAction::Plan(FleetAction::Start),
    ToolbarAction::Plan(FleetAction::Stop),
    ToolbarAction::Plan(FleetAction::Assign),
    ToolbarAction::Plan(FleetAction::AssignRestart),
    ToolbarAction::Plan(FleetAction::Login),
    ToolbarAction::Plan(FleetAction::Logout),
    ToolbarAction::Walk,
    ToolbarAction::SwitchWorld,
    ToolbarAction::Plan(FleetAction::CopySettings),
];

pub(crate) const MOVE_TO_TOP_LABEL: &str = "Move marked to top";
const MARKS_MENU_POPUP: &str = "##fleet-marks-menu";
/// The tooltip of a button that needs a card while the fleet card is each
/// bot's own.
const PICK_A_CARD: &str = "pick a card above";
/// The tooltip of a fleet button with no bot to act on.
const NOTHING_TO_ACT_ON: &str = "mark bots, or show loaded ones, first";
/// Why the world picker is not offered: a local server has one world.
pub(crate) const NO_WORLDS: &str = "this server has one world";
/// The filter field's hint.
const FILTER_HINT: &str = "filter: name, status, w3";
/// The narrowest filter field that shares its row with the sort.
const MIN_FILTER_W: f32 = 96.0;

/// The toolbar's count-bearing labels (the marks count, the folded summary
/// and the action buttons), rebuilt only when the fleet model's generation
/// moves, never per frame. No label ends in an ellipsis: a button that
/// opens a confirmation or a picker still names its action plainly. Each
/// button label carries an id part after `###`, so a changed count never
/// changes the button's identity.
#[derive(Debug, Default)]
pub(crate) struct FleetLabels {
    generation: Option<u64>,
    /// How many bots are marked, shown or not.
    pub(crate) marked: usize,
    /// How many bots an action covers: the marks, else the loaded shown rows.
    pub(crate) scope: usize,
    /// "5 marked, 2 not shown".
    marks: String,
    /// "5 marked ·": the folded header's summary, before the card label.
    folded: String,
    /// "Stop 5" with marks, "Stop all 12" without, in [`ACTIONS`] order.
    actions: [String; ACTIONS.len()],
}

impl FleetLabels {
    /// Rebuild every label when `model` changed since the last call.
    pub(crate) fn sync(&mut self, model: &FleetModel) {
        use std::fmt::Write as _;
        if self.generation == Some(model.generation()) {
            return;
        }
        self.generation = Some(model.generation());
        let counts = model.counts();
        self.marked = model.marks().len();
        self.scope = if self.marked > 0 {
            self.marked
        } else {
            counts.shown_loaded()
        };
        self.marks.clear();
        let _ = write!(
            self.marks,
            "{} marked, {} not shown",
            self.marked,
            counts.hidden_marked()
        );
        self.folded.clear();
        let _ = write!(self.folded, "{} marked \u{b7}", self.marked);
        for (index, (label, action)) in self.actions.iter_mut().zip(ACTIONS).enumerate() {
            label.clear();
            let _ = if self.marked > 0 {
                write!(
                    label,
                    "{} {}###fleet-action-{index}",
                    action.verb(),
                    self.marked
                )
            } else {
                write!(
                    label,
                    "{} all {}###fleet-action-{index}",
                    action.verb(),
                    self.scope
                )
            };
        }
    }
}

/// The tooltip of `action`'s button: what it does and over whom.
fn action_tooltip(action: ToolbarAction, marked: bool) -> &'static str {
    use ToolbarAction::{Plan, SwitchWorld, Walk};
    match action {
        Plan(FleetAction::Start) => start_tooltip(marked),
        Plan(FleetAction::Stop) => stop_tooltip(marked),
        Plan(FleetAction::Assign) => assign_tooltip(marked),
        Plan(FleetAction::AssignRestart) => assign_restart_tooltip(marked),
        Plan(FleetAction::Login) => login_tooltip(marked),
        Plan(FleetAction::Logout) => logout_tooltip(marked),
        Plan(FleetAction::CopySettings) => copy_settings_tooltip(marked),
        Plan(FleetAction::SwitchWorld(_)) | SwitchWorld => switch_world_tooltip(marked),
        Walk => walk_tooltip(marked),
    }
}

/// Start's tooltip over the marked bots (`true`) or the loaded shown ones.
fn start_tooltip(marked: bool) -> &'static str {
    if marked {
        "start the fleet card on every marked bot (each bot's own card when that is picked)"
    } else {
        "start the fleet card on every loaded bot shown, after asking first"
    }
}

/// Stop's tooltip over the marked bots (`true`) or the loaded shown ones.
fn stop_tooltip(marked: bool) -> &'static str {
    if marked {
        "stop every marked bot's script; a confirmation names the running ones"
    } else {
        "stop every loaded bot shown, after asking first"
    }
}

/// Assign's tooltip over the marked bots (`true`) or the loaded shown ones.
fn assign_tooltip(marked: bool) -> &'static str {
    if marked {
        "save the fleet card on every marked bot without starting it, so each bot's \
         settings can be adjusted first"
    } else {
        "save the fleet card on every loaded bot shown, after asking first"
    }
}

/// Assign & restart's tooltip over the marked bots (`true`) or the loaded
/// shown ones.
fn assign_restart_tooltip(marked: bool) -> &'static str {
    if marked {
        "save the fleet card and start it on every marked bot; running scripts are \
         stopped first (a confirmation names them)"
    } else {
        "save the fleet card and start it on every loaded bot shown, after asking first"
    }
}

/// Login's tooltip over the marked bots (`true`) or the loaded shown ones.
fn login_tooltip(marked: bool) -> &'static str {
    if marked {
        "log in every marked bot, loading the ones not loaded yet"
    } else {
        "log in every loaded bot shown, after asking first"
    }
}

/// Logout's tooltip over the marked bots (`true`) or the loaded shown ones.
fn logout_tooltip(marked: bool) -> &'static str {
    if marked {
        "log out every marked bot"
    } else {
        "log out every loaded bot shown, after asking first"
    }
}

/// Copy settings' tooltip over the marked bots (`true`) or the loaded shown
/// ones.
fn copy_settings_tooltip(marked: bool) -> &'static str {
    if marked {
        "copy the focused bot's settings for the fleet card to the marked bots on that \
         card; a confirmation names them first"
    } else {
        "copy the focused bot's settings for the fleet card to the loaded bots shown \
         that are on that card, after asking first"
    }
}

/// Switch world's tooltip over the marked bots (`true`) or the loaded shown
/// ones.
fn switch_world_tooltip(marked: bool) -> &'static str {
    if marked {
        "move every marked bot to the world you pick; a confirmation names them first"
    } else {
        "move every loaded bot shown to the world you pick; a confirmation names them first"
    }
}

/// Walk's tooltip over the marked bots (`true`) or the loaded shown ones.
fn walk_tooltip(marked: bool) -> &'static str {
    if marked {
        "open WalkTo for the marked bots: pick a tile and every marked bot walks there \
         from where it stands"
    } else {
        "open WalkTo for every loaded bot shown that can walk (WalkTo marks them): pick \
         a tile and each walks there from where it stands"
    }
}

/// The fold header ("Fleet" in the rail, "fleet" in the strip). A click
/// folds the toolbar to this header and its summary, or opens it again. The
/// choice is one panel preference (`fleet_toolbar_open`), apart from the
/// tile folds. Returns whether the toolbar is open.
pub(crate) fn header(ui: &Ui, session: &mut Session, label: &str) -> bool {
    let want = session.ui.fleet_toolbar_open;
    ui.set_next_item_open(want);
    let open = ui.collapsing_header(label, TreeNodeFlags::NONE);
    if open != want {
        session.ui.fleet_toolbar_open = open;
        let _ = session
            .persist_panel_member(&["fleet_toolbar_open"], Some(serde_json::Value::Bool(open)));
    }
    open
}

/// names the drop-down that owns an open card search.
pub(crate) fn body(ui: &Ui, session: &mut Session, site: Site, open: bool) {
    crate::app::panel_member_feedback_line(ui, session, &["fleet_toolbar_open"]);
    session.fleet_labels.sync(&session.fleet_model);
    session
        .fleet_model
        .sync_card_label(&session.scripts, &session.core);
    let plan_drawn = if open {
        cards::card_combo(ui, session, site);
        marks_row(ui, session);
        filter_row(ui, session);
        action_bar(ui, session)
    } else {
        folded_summary(ui, session);
        false
    };
    if !plan_drawn {
        plan_row(ui, session);
    }
    result_line(ui, session);
}

/// The folded toolbar's summary: "5 marked · <card>", then the filter
/// while one is set (the filter field is folded away).
fn folded_summary(ui: &Ui, session: &Session) {
    ui.text(&session.fleet_labels.folded);
    ui.same_line();
    ui.text_wrapped(session.fleet_model.card_label());
    let filter = session.fleet_model.filter().text();
    if !filter.is_empty() {
        ui.text_disabled("filter:");
        ui.same_line();
        ui.text_wrapped(filter);
    }
}

/// A check box over the shown rows that also reads "some": a dash in the
/// box while only some shown rows are marked. Returns whether it was
/// clicked; the caller decides what each state's click does.
pub(crate) fn tri_state_box(ui: &Ui, id: &str, state: ShownMarks) -> bool {
    let mut checked = state == ShownMarks::All;
    let clicked = ui.checkbox(id, &mut checked);
    if state == ShownMarks::Some {
        let (min, max) = (ui.item_rect_min(), ui.item_rect_max());
        let side = max[1] - min[1];
        let (mid_y, thickness) = ((min[1] + max[1]) / 2.0, (side * 0.14).max(2.0));
        ui.get_window_draw_list()
            .add_rect(
                [min[0] + side * 0.28, mid_y - thickness / 2.0],
                [min[0] + side * 0.72, mid_y + thickness / 2.0],
                ui.style_color(StyleColor::CheckMark),
            )
            .filled(true)
            .build();
    }
    clicked
}

/// What a click on the tri-state box asks for: no shown row marked or some
/// marked mark every shown row; every shown row marked unmarks them.
pub(crate) fn tri_state_op(state: ShownMarks) -> MarkOp {
    match state {
        ShownMarks::All => MarkOp::UnmarkShown,
        ShownMarks::None | ShownMarks::Some => MarkOp::Shown,
    }
}

/// The tooltip of the tri-state box in `state`.
pub(crate) fn tri_state_tooltip(state: ShownMarks) -> &'static str {
    match state {
        ShownMarks::None => "mark every shown bot",
        ShownMarks::Some => "mark the rest of the shown bots",
        ShownMarks::All => "unmark every shown bot",
    }
}

/// The marks row: the tri-state box over the shown rows, the Marks menu and
/// the count ("5 marked, 2 not shown"; filtered-out marks stay), wrapped
/// to the width left.
fn marks_row(ui: &Ui, session: &mut Session) {
    let state = session.fleet_model.shown_marks();
    let no_rows = session.fleet_model.counts().shown() == 0;
    let mut op = None;
    {
        let _disabled = no_rows.then(|| ui.begin_disabled());
        if tri_state_box(ui, "##fleet-mark-all", state) {
            op = Some(tri_state_op(state));
        }
        ui.set_item_tooltip(tri_state_tooltip(state));
    }
    ui.same_line();
    if ui.button("Marks##fleet-marks-menu-button") {
        ui.open_popup(MARKS_MENU_POPUP);
    }
    ui.set_item_tooltip("mark or unmark the shown bots, mark them by status, or reorder them");
    let move_to_top = match ui.begin_popup(MARKS_MENU_POPUP) {
        Some(_menu) => marks_menu_popup(ui, session, &mut op),
        None => false,
    };
    ui.same_line();
    ui.text_wrapped(&session.fleet_labels.marks);
    if let Some(op) = op {
        session.submit(
            OperatorCommand::Fleet(FleetCommand::MarkFleet(op)),
            Targets::Application,
        );
    }
    if move_to_top {
        session.reorder_profiles(ReorderOp::MarkedToTop, frontend_core::ReorderSurface::Fleet);
    }
}

/// The Marks menu's items: the shown-row mark operations, the per-status
/// marks, and Move marked to top. Stores the chosen mark operation and
/// returns whether Move marked to top was clicked.
fn marks_menu_popup(ui: &Ui, session: &Session, op: &mut Option<MarkOp>) -> bool {
    let item = |label: &str| ui.menu_item(label);
    if item("Mark shown") {
        *op = Some(MarkOp::Shown);
    }
    if item("Unmark shown") {
        *op = Some(MarkOp::UnmarkShown);
    }
    if item("Invert shown") {
        *op = Some(MarkOp::InvertShown);
    }
    let by_status = ui.begin_menu("Mark by status");
    if let Some(_status) = by_status {
        for predicate in MarkPredicate::ALL {
            if item(predicate.label()) {
                *op = Some(MarkOp::Where(predicate));
            }
        }
    }
    ui.separator();
    move_to_top_item(ui, session)
}

/// The Move marked to top menu item, enabled only in Load order with marks,
/// with its reason as the tooltip while hovered. Returns whether it clicked.
fn move_to_top_item(ui: &Ui, session: &Session) -> bool {
    let load_order = session.fleet_model.order() == FleetOrder::LoadOrder;
    let marked = session.fleet_labels.marked > 0;
    let clicked =
        ui.menu_item_enabled_selected_no_shortcut(MOVE_TO_TOP_LABEL, false, load_order && marked);
    if ui.is_item_hovered_with_flags(ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
        ui.tooltip_text(if !load_order {
            "choose Load order to reorder"
        } else if !marked {
            "mark profiles first"
        } else {
            "move the marked profiles to the top of the saved Load order, \
             keeping their relative order"
        });
    }
    clicked
}

/// The filter field and the sort drop-down: on one row while the field
/// keeps [`MIN_FILTER_W`], else one above the other, each to the edge.
fn filter_row(ui: &Ui, session: &mut Session) {
    let avail = ui.content_region_avail()[0];
    let spacing = ui.clone_style().item_spacing()[0];
    let sort_w = sort_width(ui);
    let one_row = avail - sort_w - spacing >= scale_px(ui, MIN_FILTER_W);
    ui.set_next_item_width(if one_row {
        avail - sort_w - spacing
    } else {
        -1.0
    });
    let edited = filter_field(ui, session);
    if edited {
        let staged = session.fleet_model.staged_filter_mut();
        staged.clear();
        staged.push_str(session.fleet_filter_edit.to_str());
        session.submit(
            OperatorCommand::Fleet(FleetCommand::SetFleetFilter),
            Targets::Application,
        );
    }
    if one_row {
        ui.same_line();
    }
    sort_combo(ui, session);
}

/// The sort drop-down's width: the widest choice label plus frame height
/// and padding.
fn sort_width(ui: &Ui) -> f32 {
    FleetOrder::CHOICES
        .into_iter()
        .map(|order| label_width(ui, order.label()))
        .fold(0.0, f32::max)
        + ui.frame_height()
        + 2.0 * ui.clone_style().frame_padding()[0]
}

/// The filter field: it edits a buffer the session keeps (an `ImString`:
/// ImGui edits it in place, so a frame allocates nothing) and follows the
/// model's filter while no item is being edited. Returns whether the
/// operator edited it this frame.
fn filter_field(ui: &Ui, session: &mut Session) -> bool {
    let edit = &mut session.fleet_filter_edit;
    let committed = session.fleet_model.filter().text();
    if edit.to_str() != committed && !ui.is_any_item_active() {
        edit.clear();
        edit.push_str(committed);
    }
    let edited = ui
        .input_text_imstr("##fleet-filter", edit)
        .hint(FILTER_HINT)
        .build();
    ui.set_item_tooltip(
        "show the rows whose name, status or world (w3) holds every word; marks stay",
    );
    edited
}

/// The sort drop-down: Load order (the saved order), Name or Status.
fn sort_combo(ui: &Ui, session: &mut Session) {
    ui.set_next_item_width(-1.0);
    let order = session.fleet_model.order();
    let combo = ui.begin_combo("##fleet-sort", order.label());
    if combo.is_none() {
        ui.set_item_tooltip("sort: Load order (the saved order), Name or Status");
    }
    if let Some(_open) = combo {
        for sort in FleetOrder::CHOICES {
            let selected = sort == order;
            let picked = ui
                .selectable_config(sort.label())
                .selected(selected)
                .build();
            if picked {
                session.submit(
                    OperatorCommand::Fleet(FleetCommand::SetFleetSort(sort)),
                    Targets::Application,
                );
            }
            if selected {
                ui.set_item_default_focus();
            }
        }
    }
}

/// Where each button of a toolbar row set goes, for buttons `widths` wide
/// (text and padding) in `avail` with `spacing` between buttons: its width
/// and whether it continues the row of the button before it. Every button
/// of the set gets the same width while `columns` of the widest fit side by
/// side (`columns` >= 2). Otherwise buttons pair up two per row while both
/// fit at half width, else one per row; each fills its share of the row.
/// No button is narrower than its text unless `avail` itself is.
pub(crate) fn button_rows<const N: usize>(
    avail: f32,
    spacing: f32,
    widths: [f32; N],
) -> [(f32, bool); N] {
    let widest = widths.iter().copied().fold(0.0, f32::max);
    let columns = (((avail + spacing) / (widest + spacing)).floor() as usize).clamp(1, N.max(1));
    let mut rows = [(avail, false); N];
    if columns >= 2 {
        let width = ((avail - spacing * (columns - 1) as f32) / columns as f32).floor();
        for (index, slot) in rows.iter_mut().enumerate() {
            *slot = (width, index % columns != 0);
        }
        return rows;
    }
    let half = ((avail - spacing) / 2.0).floor();
    let mut index = 0;
    while index < N {
        if index + 1 < N && widths[index] <= half && widths[index + 1] <= half {
            rows[index] = (half, false);
            rows[index + 1] = (half, true);
            index += 2;
        } else {
            rows[index] = (avail, false);
            index += 1;
        }
    }
    rows
}

/// The toolbar button whose click plans `action`, or `None` for a plan no
/// button makes (one planned by a key, a menu or another window).
fn plan_button(action: FleetAction) -> Option<usize> {
    ACTIONS.iter().position(|button| match *button {
        ToolbarAction::Plan(plan) => plan == action,
        ToolbarAction::SwitchWorld => matches!(action, FleetAction::SwitchWorld(_)),
        ToolbarAction::Walk => false,
    })
}

/// What the buttons read off the session, taken once per frame.
#[derive(Debug, Clone, Copy)]
struct ButtonScope {
    /// The fleet card is each bot's own, so a button that needs a card cannot act.
    own_card: bool,
    /// Bots are marked (the buttons cover the marks, not the shown rows).
    marked: bool,
    /// No bot to act on.
    nothing: bool,
    /// The bound server has worlds to switch between.
    worlds: bool,
}

/// One toolbar button with its disabled state and tooltip. Returns whether it was clicked.
fn action_button(
    ui: &Ui,
    label: &str,
    action: ToolbarAction,
    width: f32,
    scope: ButtonScope,
) -> bool {
    let needs_card =
        matches!(action, ToolbarAction::Plan(plan) if plan.needs_card()) && scope.own_card;
    let one_world = action == ToolbarAction::SwitchWorld && !scope.worlds;
    let tooltip = if needs_card {
        PICK_A_CARD
    } else if one_world {
        NO_WORLDS
    } else if scope.nothing {
        NOTHING_TO_ACT_ON
    } else {
        action_tooltip(action, scope.marked)
    };
    let _disabled = (needs_card || one_world || scope.nothing).then(|| ui.begin_disabled());
    let clicked = ui.button_with_size(label, [width, 0.0]);
    ui.set_item_tooltip(tooltip);
    clicked
}

/// The nine buttons: each names its verb and how many bots it covers. A
/// fleet action plans (see [`Session::plan_fleet_action`]); Walk opens
/// WalkTo in Group mode; Switch world opens the world picker. The waiting
/// plan's confirmation row is drawn right under the row of buttons that
/// holds the button that planned it, so it shows where the click was.
/// Returns whether that row was handled here: drawn, or deferred one frame
/// because this frame's click just made the plan (a plan no button here
/// made is left to the caller).
fn action_bar(ui: &Ui, session: &mut Session) -> bool {
    let scope = ButtonScope {
        own_card: session.fleet_model.card().is_own(),
        marked: session.fleet_labels.marked > 0,
        nothing: session.fleet_labels.scope == 0,
        worlds: session.can_switch_world(),
    };
    let widths: [f32; ACTIONS.len()] =
        std::array::from_fn(|index| button_width(ui, &session.fleet_labels.actions[index]));
    let rows = button_rows(
        ui.content_region_avail()[0],
        ui.clone_style().item_spacing()[0],
        widths,
    );
    let planned_by = session
        .core
        .fleet_plan()
        .and_then(|plan| plan_button(plan.action()));
    let mut plan_drawn = false;
    let mut clicked = None;
    for (index, action) in ACTIONS.into_iter().enumerate() {
        let (width, same_line) = rows[index];
        if same_line {
            ui.same_line();
        } else if !plan_drawn && planned_by.is_some_and(|button| button < index) {
            plan_row(ui, session);
            plan_drawn = true;
        }
        let label = session.fleet_labels.actions[index].as_str();
        if action_button(ui, label, action, width, scope) {
            clicked = Some(action);
        }
    }
    if !plan_drawn && planned_by.is_some() {
        plan_row(ui, session);
        plan_drawn = true;
    }
    let had_plan = session.core.fleet_plan().is_some();
    if let Some(action) = clicked {
        run_toolbar_action(session, action);
    }
    plan_drawn || (!had_plan && session.core.fleet_plan().is_some())
}

/// Run the clicked button: plan a fleet action, open WalkTo, or open the world picker.
fn run_toolbar_action(session: &mut Session, action: ToolbarAction) {
    match action {
        ToolbarAction::Plan(action) => session.plan_fleet_action(action),
        ToolbarAction::Walk => session.open_walkto_for_fleet(),
        ToolbarAction::SwitchWorld => {
            session.open_world_picker(None);
        }
    }
}

/// The waiting plan's confirmation row: the core's prompt, wrapped, with
/// Confirm and Cancel. Draws nothing while no plan waits. The toolbar draws
/// it under the buttons that planned the action; every surface that can
/// plan draws it at its own click site, and the core takes the plan once,
/// so a second surface's Confirm finds nothing to run.
pub(crate) fn plan_row(ui: &Ui, session: &mut Session) {
    let Some(plan) = session.core.fleet_plan() else {
        return;
    };
    let wrap = ui.content_region_avail()[0] - 2.0 * ui.clone_style().frame_padding()[0];
    let text_height = ui.calc_text_size_with_opts(plan.prompt(), false, wrap.max(1.0))[1];
    let prompt_height = (text_height + ui.clone_style().item_spacing()[1])
        .clamp(scale_px(ui, 48.0), scale_px(ui, 136.0));
    ui.child_window("##fleet-plan-prompt")
        .size([0.0, prompt_height])
        .build(ui, || ui.text_wrapped(plan.prompt()));
    let confirm = ui.button("Confirm##fleet-plan");
    ui.same_line();
    let cancel = ui.button("Cancel##fleet-plan");
    if confirm {
        session.confirm_fleet_plan();
    } else if cancel {
        session.cancel_fleet_plan();
    }
}

/// The one result line of the latest fleet action (the core's text:
/// failures, skips, done, pending), wrapped, with the full text in a
/// tooltip. Draws nothing before the first action.
pub(crate) fn result_line(ui: &Ui, session: &Session) {
    let Some(result) = session.core.fleet_result() else {
        return;
    };
    ui.text_wrapped(result.text());
    if ui.is_item_hovered() {
        ui.tooltip(|| {
            let _wrap = ui.push_text_wrap_pos(scale_px(ui, 420.0));
            ui.text(result.text());
        });
    }
}

/// Width of a label's visible text (what follows `##` is only an id).
pub(crate) fn label_width(ui: &Ui, label: &str) -> f32 {
    let visible = label.split("##").next().unwrap_or(label);
    ui.calc_text_size(visible)[0]
}

/// A button's width: its text and the frame padding either side.
pub(crate) fn button_width(ui: &Ui, label: &str) -> f32 {
    label_width(ui, label) + 2.0 * ui.clone_style().frame_padding()[0]
}
