//! The Profiles window: list, editor and form.

use super::*;

/// Consume an opener's one-shot focus request for `window` (see
/// [`Session::open_window`]). Call immediately before its `Begin`: an
/// existing window comes to the front and a docked one has its tab
/// selected; a window ImGui has not created yet is focused by appearing.
pub(crate) fn focus_if_requested(ui: &Ui, session: &mut Session, window: PanelWindow) {
    if session.take_window_focus(window) {
        ui.set_window_focus(Some(window.title()));
    }
}

/// The right edge Profiles controls may reach, in screen space: the docked
/// window runs past the viewport's right edge on a narrow display
/// (1024×768), so its controls end that edge less the window's own left
/// padding. Call at the top of the window.
fn chooser_right_edge(ui: &Ui) -> f32 {
    let viewport = ui.main_viewport();
    let padding = ui.cursor_screen_pos()[0] - ui.window_pos()[0];
    viewport.work_pos()[0] + viewport.work_size()[0] - padding
}

/// The width from the cursor that is both inside the current window and on
/// screen, up to `right` from [`chooser_right_edge`].
fn on_screen_avail(ui: &Ui, right: f32) -> f32 {
    ui.content_region_avail()[0]
        .min(right - ui.cursor_screen_pos()[0])
        .max(0.0)
}

/// Unsaved-changes prompt for a staged leave of the edit form. Discard drops the draft and leaves;
/// Keep editing (or Escape) stays. Drawn from the Profiles window until the session retires it,
/// so it never shows over the result it warned about.
fn edit_switch_popup(ui: &Ui, session: &mut Session) {
    let open = ui.is_popup_open(PROFILE_EDIT_SWITCH_POPUP);
    if session.profile_editor.pending().is_none() && !open {
        return;
    }
    if !open {
        ui.open_popup(PROFILE_EDIT_SWITCH_POPUP);
    }
    ui.popup(PROFILE_EDIT_SWITCH_POPUP, || {
        let Some(switch) = session.profile_editor.pending() else {
            ui.close_current_popup();
            return;
        };
        if ui.is_key_pressed(Key::Escape) {
            session.cancel_pending_edit_switch();
            ui.close_current_popup();
            return;
        }
        popup_text(ui, switch.prompt());
        ui.spacing();
        let avail = ui.content_region_avail()[0];
        let (w, stack) = scaled_button_row_layout(ui, avail, 2);
        if ui.button_with_size("Discard", [w, 0.0]) {
            session.confirm_pending_edit_switch();
            ui.close_current_popup();
        }
        if !stack {
            gap_line(ui);
        }
        if ui.button_with_size("Keep editing", [w, 0.0]) {
            session.cancel_pending_edit_switch();
            ui.close_current_popup();
        }
    });
}

/// The Profiles editor pane's narrowest width: the form's content width in the 330 px dock
/// (`PANEL_WIDTH` less 8 px padding each side).
const PROFILES_EDITOR_MIN_W: f32 = PANEL_WIDTH - 16.0;

/// The profile list's narrowest width beside the editor: a short name and
/// its Edit and ✕.
const PROFILES_LIST_MIN_W: f32 = 180.0;

/// The draggable divider between the list and the editor pane.
const PROFILES_DIVIDER: f32 = 8.0;

/// From this content width (314 + 8 + 180 = 502 logical px) the list and
/// the editor pane sit side by side; narrower, as in the 330 px dock, the
/// editor sits under the list.
const PROFILES_SIDE_BY_SIDE_W: f32 = PROFILES_EDITOR_MIN_W + PROFILES_DIVIDER + PROFILES_LIST_MIN_W;

/// The least height a Profiles region keeps.
const PROFILES_REGION_MIN_H: f32 = 72.0;

/// One profile row.
const PROFILE_ROW_H: f32 = 24.0;

/// What the operator did in the profile list this frame. A delivered
/// reorder drop stands alone: it never also picks, edits or deletes.
#[derive(Default)]
struct ListPick {
    picked: Option<String>,
    removed: Option<String>,
    edit: Option<String>,
    reorder: Option<ReorderOp>,
}

/// Profile picker (single-bot and MultiBox) in the saved Load order the Fleet uses. Click a row to
/// focus it (and load it onto the wall in MultiBox); drag a name to reorder; Edit opens the form;
/// ✕ deletes the vault row only. Load all is MultiBox-only. The list and editor pane scroll on
/// their own, side by side when wide enough ([`PROFILES_SIDE_BY_SIDE_W`]), stacked otherwise.
pub(super) fn chooser_window(ui: &Ui, session: &mut Session, panel_dock: Option<Id>) {
    if !session.wall.chooser_open {
        #[cfg(feature = "js")]
        if session.profile_import_open || !session.profile_import.is_fresh() {
            session.close_profile_import();
        }
        return;
    }
    // An opener or a staged leave prompt brings this window (its dock tab) forward once.
    let focus = session.take_window_focus(PanelWindow::Profiles);
    let mut open = true;
    ui.set_next_window_class(&panel_window_class());
    if let Some(id) = panel_dock {
        ui.set_next_window_dock_id_with_cond(id, Condition::Appearing);
    }
    ui.window(&dock_window_keys().profiles)
        .focused(focus)
        .opened(&mut open)
        .flags(WindowFlags::NO_COLLAPSE)
        .size(
            scale_size(ui, [PANEL_WIDTH, 560.0]),
            Condition::FirstUseEver,
        )
        .build(|| chooser_window_body(ui, &mut *session));
    // The ✕ closes Profiles like Close does: while the form's save is
    // still being written Discard / Keep editing asks first.
    if !open {
        open = !session.request_close_profiles();
    }
    session.wall.chooser_open = session.wall.chooser_open && open;
}

fn chooser_window_body(ui: &Ui, session: &mut Session) {
    let right = chooser_right_edge(ui);
    // Wrap text where the on-screen part of the window ends.
    let wrap = ui.cursor_screen_pos()[0] + on_screen_avail(ui, right) - ui.window_pos()[0];
    let _wrap = ui.push_text_wrap_pos(wrap);
    if session.core.vault_open() {
        chooser_vault_body(ui, session, right);
    } else {
        vault_unlock_prompt(ui, session);
    }
    ui.spacing();
    // A pending or failed Load-order write shows here, as in the Fleet. The core holds the
    // state, so it also shows on reopen; it clears when a later write resolves it or the
    // error timeout passes.
    setting_feedback_line(ui, session, Setting::ProfileOrder);
    chooser_saving_line(ui, session);
    let w = on_screen_avail(ui, right);
    if ui.button_with_size("Close", [w, 0.0]) {
        session.request_close_profiles();
    }
    chooser_delete_popup(ui, session);
}

fn chooser_vault_body(ui: &Ui, session: &mut Session, right: f32) {
    profiles_toolbar(ui, session, right);
    let footer = profiles_footer_height(ui, session);
    let region_h = (ui.content_region_avail()[1] - footer).max(scale_px(ui, PROFILES_REGION_MIN_H));
    let pick = profiles_regions(ui, session, right, region_h);
    chooser_apply_pick(ui, session, pick);
    edit_switch_popup(ui, session);
}

fn chooser_apply_pick(ui: &Ui, session: &mut Session, pick: ListPick) {
    if let Some(op) = pick.reorder {
        // A delivered drop changes the saved order only.
        session.reorder_profiles(op, frontend_core::ReorderSurface::Profiles);
    } else if let Some(name) = pick.edit {
        session.begin_edit_profile(Some(&name));
    } else if let Some(name) = pick.removed {
        session.delete_understood = false;
        session.pending_profile_delete = Some(name);
        ui.open_popup(PROFILE_DELETE_POPUP);
    } else if let Some(name) = pick.picked {
        // Row pick is pure focus (a wall load in MultiBox): the
        // picker and the editor pane stay exactly as they are.
        session.pick_profile(&name);
    }
}

fn chooser_saving_line(ui: &Ui, session: &mut Session) {
    if let Some(record) = session.core.saves_in_flight().last() {
        let name = record.destination();
        ui.text_disabled("saving ");
        ui.same_line_with_spacing(0.0, 0.0);
        ui.text_disabled(name);
        ui.same_line_with_spacing(0.0, 0.0);
        ui.text_disabled("…");
    }
}

fn chooser_delete_popup(ui: &Ui, session: &mut Session) {
    let body: std::borrow::Cow<'_, str> = match session.pending_profile_delete.as_deref() {
        Some(n) => std::borrow::Cow::Owned(format!(
            "Remove {n} from the vault? A running wall member stays up. This cannot be undone."
        )),
        None => std::borrow::Cow::Borrowed("Remove this profile from the vault?"),
    };
    if scary_confirm_popup(
        ui,
        PROFILE_DELETE_POPUP,
        &body,
        "Delete",
        &mut session.delete_understood,
    ) {
        if let Some(name) = session.pending_profile_delete.take() {
            session.delete_profile(&name);
        }
    } else if !ui.is_popup_open(PROFILE_DELETE_POPUP) {
        session.pending_profile_delete = None;
    }
}

/// Load all (MultiBox), then New profile; JavaScript builds also expose
/// import. While an import's writes are being saved the editor pane keeps
/// its report, so New profile waits.
fn profiles_toolbar(ui: &Ui, session: &mut Session, right: f32) {
    let w = on_screen_avail(ui, right);
    if session.multibox && ui.button_with_size("Load all", [w, 0.0]) {
        session.load_all();
    }
    #[cfg(feature = "js")]
    let (bw, stack) = scaled_button_row_layout(ui, w, 2);
    #[cfg(not(feature = "js"))]
    let bw = w;
    #[cfg(feature = "js")]
    let writing = session.import_writing();
    #[cfg(feature = "js")]
    let _waits = ui.begin_disabled_with_cond(writing);
    if ui.button_with_size("New profile", [bw, 0.0]) {
        session.begin_edit_profile(None);
    }
    #[cfg(feature = "js")]
    {
        drop(_waits);
        if !stack {
            gap_line(ui);
        }
        let _open = ui.begin_disabled_with_cond(session.profile_import_open);
        if ui.button_with_size("Import from rs2b0t…", [bw, 0.0]) {
            session.request_open_import();
        }
        if writing {
            ui.text_disabled("Editing waits until the import's writes are saved.");
        }
    }
}

/// The height under the split regions: the spacing, the Load-order
/// feedback line while its write is pending or failed, the saving line
/// and Close.
fn profiles_footer_height(ui: &Ui, session: &Session) -> f32 {
    let spacing = ui.clone_style().item_spacing()[1];
    let order = match session.core.setting_status(Setting::ProfileOrder) {
        SettingStatus::Saved => 0.0,
        SettingStatus::Pending => ui.text_line_height_with_spacing(),
        SettingStatus::Failed(text) => wrapped_height(ui, text, ui.content_region_avail()[0]),
    };
    let saving = if session.core.saves_in_flight().is_empty() {
        0.0
    } else {
        ui.text_line_height_with_spacing()
    };
    spacing + order + saving + ui.frame_height_with_spacing()
}

/// The profile list and, when the form or the import is open, the editor
/// pane, in `region_h`: side by side from [`PROFILES_SIDE_BY_SIDE_W`],
/// stacked below it. Returns what the list was asked to do.
fn profiles_regions(ui: &Ui, session: &mut Session, right: f32, region_h: f32) -> ListPick {
    let w = on_screen_avail(ui, right);
    #[cfg(feature = "js")]
    let import_open = session.profile_import_open;
    #[cfg(not(feature = "js"))]
    let import_open = false;
    if !session.profile_editor.is_open() && !import_open {
        return profile_list(ui, session, right, [w, region_h]);
    }
    let divider = scale_px(ui, PROFILES_DIVIDER);
    if w >= scale_px(ui, PROFILES_SIDE_BY_SIDE_W) {
        let list_w = (w * session.profiles_split[0])
            .clamp(
                scale_px(ui, PROFILES_LIST_MIN_W),
                w - divider - scale_px(ui, PROFILES_EDITOR_MIN_W),
            )
            .floor();
        let pick = profile_list(ui, session, right, [list_w, region_h]);
        ui.same_line_with_spacing(0.0, 0.0);
        if let Some(dx) = profiles_divider(ui, "##profiles-divider-x", [divider, region_h], true) {
            session.profiles_split[0] = ((list_w + dx) / w).clamp(0.0, 1.0);
        }
        ui.same_line_with_spacing(0.0, 0.0);
        ui.group(|| profiles_editor(ui, session, [w - list_w - divider, region_h]));
        pick
    } else {
        // The list and the divider are each followed by item spacing.
        let gaps = 2.0 * ui.clone_style().item_spacing()[1];
        let min_h = scale_px(ui, PROFILES_REGION_MIN_H);
        let max_list = (region_h - divider - gaps - min_h).max(min_h);
        let list_h = (region_h * session.profiles_split[1])
            .clamp(min_h, max_list)
            .min(profile_list_height(ui, session))
            .floor();
        let pick = profile_list(ui, session, right, [w, list_h]);
        if let Some(dy) = profiles_divider(ui, "##profiles-divider-y", [w, divider], false) {
            session.profiles_split[1] = ((list_h + dy) / region_h).clamp(0.0, 1.0);
        }
        profiles_editor(
            ui,
            session,
            [w, (region_h - list_h - divider - gaps).max(min_h)],
        );
        pick
    }
}

/// The height the whole profile list needs: its heading and every row.
fn profile_list_height(ui: &Ui, session: &Session) -> f32 {
    let rows = session.core.profile_order().names().len().max(1);
    ui.text_line_height_with_spacing() + scale_px(ui, rows as f32 * PROFILE_ROW_H + 8.0)
}

/// A draggable divider of `size` between the list and the editor pane
/// (`vertical`: a column between them side by side). Returns how far it
/// was dragged this frame.
fn profiles_divider(ui: &Ui, id: &str, size: [f32; 2], vertical: bool) -> Option<f32> {
    let min = ui.cursor_screen_pos();
    ui.invisible_button(id, size);
    let hovered = ui.is_item_hovered();
    let active = ui.is_item_active();
    if hovered || active {
        ui.set_mouse_cursor(Some(if vertical {
            dear_imgui_rs::MouseCursor::ResizeEW
        } else {
            dear_imgui_rs::MouseCursor::ResizeNS
        }));
    }
    let colour = if hovered || active { ACCENT } else { TEXT_DIM };
    let draw = ui.get_window_draw_list();
    if vertical {
        let x = (min[0] + size[0] * 0.5).floor();
        draw.add_line([x, min[1]], [x, min[1] + size[1]], colour)
            .build();
    } else {
        let y = (min[1] + size[1] * 0.5).floor();
        draw.add_line([min[0], y], [min[0] + size[0], y], colour)
            .build();
    }
    let delta = ui.io().mouse_delta()[usize::from(!vertical)];
    (active && delta != 0.0).then_some(delta)
}

/// The profile list in its own scrolling region of `size`, in the one
/// saved order (the same rows, in the same sequence, as the Fleet's Load
/// order). It borrows the core's order entries: no per-frame copy.
fn profile_list(ui: &Ui, session: &Session, right: f32, size: [f32; 2]) -> ListPick {
    let order = session.core.profile_order();
    // The core's own string, borrowed: no per-frame copy of the name.
    let focused = session.core.selected();
    let members = session.core.members();
    let multibox = session.multibox;
    // The JavaScript import pane keeps its report while writes settle.
    #[cfg(feature = "js")]
    let edit_waits = session.import_writing();
    #[cfg(not(feature = "js"))]
    let edit_waits = false;
    let mut pick = ListPick::default();
    let mut dropped: Option<(u64, ProfileIdentity)> = None;
    ui.child_window("##profiles-list")
        .size(size)
        .child_flags(ChildFlags::NAV_FLATTENED)
        .build(ui, || {
            ui.text_colored(ACCENT, "Vault profiles");
            if order.names().is_empty() {
                ui.text_disabled("vault is empty — New profile then Save");
                return;
            }
            let ctx = ProfileListCtx {
                ui,
                session,
                order,
                multibox,
                focused,
                members,
                right,
                edit_waits,
            };
            for (name, identity) in order.entries() {
                profile_list_row(&ctx, name, identity, &mut pick, &mut dropped);
            }
        });
    profile_list_drop(order, &mut pick, dropped);
    pick
}

/// The per-frame borrow set one [`profile_list_row`] needs: the core's
/// saved order and its selection, the wall's membership, and the editor
/// wait flag. Built once per list, read per row.
struct ProfileListCtx<'a> {
    ui: &'a Ui,
    session: &'a Session,
    order: &'a frontend_core::ProfileOrder,
    multibox: bool,
    focused: Option<&'a str>,
    members: &'a [String],
    right: f32,
    edit_waits: bool,
}

fn profile_list_row(
    ctx: &ProfileListCtx<'_>,
    name: &str,
    identity: ProfileIdentity,
    pick: &mut ListPick,
    dropped: &mut Option<(u64, ProfileIdentity)>,
) {
    let selected = if ctx.multibox {
        ctx.members.iter().any(|member| member.as_str() == name)
    } else {
        ctx.focused == Some(name)
    };
    // A profile whose first save is still being written is not
    // selectable, editable, deletable or draggable until the
    // write settles.
    let saving = ctx.session.core.profile_saving(name);
    let _saving = saving.then(|| ctx.ui.begin_disabled());
    let req = ChooserRowReq {
        ui: ctx.ui,
        order: ctx.order,
        name,
        identity,
        selected,
        right: ctx.right,
        edit_waits: ctx.edit_waits,
    };
    let (p, r, e, d) = chooser_row(req);
    if saving {
        return;
    }
    if let Some(moving) = d {
        *dropped = Some((moving, identity));
    } else if e {
        pick.edit = Some(name.to_owned());
    } else if r {
        pick.removed = Some(name.to_owned());
    } else if p {
        pick.picked = Some(name.to_owned());
    }
}

fn profile_list_drop(
    order: &frontend_core::ProfileOrder,
    pick: &mut ListPick,
    dropped: Option<(u64, ProfileIdentity)>,
) {
    if let Some((moving, target)) = dropped {
        // The drag payload is an identity's raw value; only a profile in
        // this order can be its source.
        if let Some((_, moving)) = order.entries().find(|(_, id)| id.raw() == moving) {
            pick.reorder = order.drop_op(moving, target);
        }
    }
}

/// The editor pane in `size`: the edit form or the rs2b0t import. Its body scrolls on its own;
/// buttons stay under it.
fn profiles_editor(ui: &Ui, session: &mut Session, size: [f32; 2]) {
    let [w, h] = size;
    let min_h = scale_px(ui, PROFILES_REGION_MIN_H) * 0.5;
    // The body is followed by item spacing, then the buttons.
    let h = h - ui.clone_style().item_spacing()[1];
    #[cfg(feature = "js")]
    if session.profile_import_open {
        let bar = profile_import_bar_height(ui, w);
        let mut preview = false;
        ui.child_window("##profiles-editor")
            .size([w, (h - bar).max(min_h)])
            .child_flags(ChildFlags::NAV_FLATTENED)
            .build(ui, || preview = profile_import_body(ui, session));
        profile_import_bar(ui, session, w, preview);
        return;
    }
    if session.profile_editor.is_open() {
        let bar = profile_form_bar_height(ui, session, w);
        ui.child_window("##profiles-editor")
            .size([w, (h - bar).max(min_h)])
            .child_flags(ChildFlags::NAV_FLATTENED)
            .build(ui, || profile_form_body(ui, session));
        profile_form_bar(ui, session, w);
    }
}

/// The edit form's fields, in the editor pane.
fn profile_form_body(ui: &Ui, session: &mut Session) {
    {
        let edit = session.profile_editor.target().unwrap_or("");
        if edit.is_empty() {
            ui.text_colored(ACCENT, "New profile");
        } else {
            ui.text_colored(ACCENT, "Editing");
            ui.same_line();
            ui.text_colored(ACCENT, edit);
        }
    }
    // One id scope per opened target: a text field still active from the
    // previous target cannot write its edit buffer into this one's fields.
    let _form = ui.push_id(session.profile_editor.generation());
    ui.text_disabled("user");
    let username_changed = ui
        .input_text("##cred-user", session.profile_editor.username_mut())
        .hint("username")
        .build();
    if username_changed {
        let _ = session.submit(
            OperatorCommand::EditProfileDraft(frontend_core::command::ProfileDraftField::Username),
            Targets::Application,
        );
    }
    ui.text_disabled("pass");
    if ui
        .input_text("##cred-pass", session.profile_editor.password_mut())
        .password(true)
        .hint("password")
        .build()
    {
        let _ = session.submit(
            OperatorCommand::EditProfileDraft(frontend_core::command::ProfileDraftField::Password),
            Targets::Application,
        );
    }
    slot_capture_section(ui, session);
    slot_random_section(ui, session);
    slot_survival_section(ui, session);
    slot_clue_section(ui, session);
}

/// The height of one wrapped block of `text` at `width`, with its spacing.
fn wrapped_height(ui: &Ui, text: &str, width: f32) -> f32 {
    ui.calc_text_size_with_opts(text, false, width.max(1.0))[1] + ui.clone_style().item_spacing()[1]
}

/// The rows a two-button bar of `width` takes.
pub(super) fn button_rows(ui: &Ui, width: f32) -> f32 {
    let (_, stack) = scaled_button_row_layout(ui, width, 2);
    if stack {
        2.0
    } else {
        1.0
    }
}

fn profile_form_bar_height(ui: &Ui, session: &Session, width: f32) -> f32 {
    let notice = match session.profile_editor.save_state().notice() {
        Some(notice) if notice.is_saved() => wrapped_height(ui, notice.text(), width),
        Some(notice) => notice.error().map_or(0.0, |reason| {
            wrapped_height(ui, reason, width)
                + wrapped_height(ui, frontend_core::NOTHING_SAVED, width)
        }),
        None => 0.0,
    };
    notice + button_rows(ui, width) * ui.frame_height_with_spacing()
}

/// Save's outcome and Save / Cancel, under the form's body.
fn profile_form_bar(ui: &Ui, session: &mut Session, width: f32) {
    let _form = ui.push_id(session.profile_editor.generation());
    // Save's outcome, next to Save: a refusal or a write that failed after
    // it was queued (nothing was written; the banner is hidden while
    // Profiles is open) or, once the write is durable, `Saved <name>.`.
    match session.profile_editor.save_state().notice() {
        Some(notice) if notice.is_saved() => ui.text_colored(GREEN, notice.text()),
        Some(notice) => {
            if let Some(reason) = notice.error() {
                ui.text_colored(ERROR, reason);
                ui.text_disabled(frontend_core::NOTHING_SAVED);
            }
        }
        None => {}
    }
    let (bw, stack) = scaled_button_row_layout(ui, width, 2);
    // One Save at a time: the form follows a rename or a new profile only
    // once its write is durable.
    let saving = session.form_saving().then(|| ui.begin_disabled());
    if ui.button_with_size("Save", [bw, 0.0]) {
        session.save_credentials();
    }
    drop(saving);
    if !stack {
        gap_line(ui);
    }
    if ui.button_with_size("Cancel", [bw, 0.0]) {
        session.request_cancel_edit();
    }
}

std::thread_local! {
    /// Reused for every Profiles row label; warm frames allocate nothing.
    static ROW_LABEL: RefCell<String> = const { RefCell::new(String::new()) };
}

/// The borrow set and row state one [`chooser_row`] needs.
struct ChooserRowReq<'a> {
    ui: &'a Ui,
    order: &'a frontend_core::ProfileOrder,
    name: &'a str,
    identity: ProfileIdentity,
    selected: bool,
    right: f32,
    edit_waits: bool,
}

/// One picker row: name (click focuses or loads; drag reorders), then Edit and red ✕ as sibling
/// buttons so their clicks never also pick. Ends at `right` (see [`chooser_right_edge`]). A name
/// too wide is cut with "…" (the widget id keeps the whole name). `edit_waits` disables Edit.
/// Returns (picked, removed, edit, dropped-profile-raw).
fn chooser_row(req: ChooserRowReq<'_>) -> (bool, bool, bool, Option<u64>) {
    const EDIT_W: f32 = 44.0;
    const X_W: f32 = 28.0;
    let ui = req.ui;
    let avail = on_screen_avail(ui, req.right);
    let edit_w = scale_px(ui, EDIT_W);
    let x_w = scale_px(ui, X_W);
    let name_w = (avail - edit_w - x_w - scale_px(ui, BUTTON_GAP * 2.0)).max(scale_px(ui, 10.0));
    let inner_w = name_w - ui.clone_style().frame_padding()[0] * 2.0;
    let text_w = ui.calc_text_size(req.name)[0];
    let cut = text_w > inner_w;
    let loaded = chooser_row_name(ui, req.name, req.selected, name_w, inner_w, text_w);
    let (rect_min, rect_max) = (ui.item_rect_min(), ui.item_rect_max());
    if ui.is_item_hovered() {
        ui.set_item_tooltip(if cut { req.name } else { "drag to reorder" });
    }
    crate::fleet::profile_drag_source(ui, req.identity, req.name);
    let dropped = chooser_row_drop(ui, req.order, req.identity, rect_min, rect_max);
    gap_line(ui);
    let edit = chooser_row_edit_button(ui, req.name, edit_w, req.edit_waits);
    gap_line(ui);
    let _red = ui.push_style_color(StyleColor::Text, ERROR);
    let removed = chooser_row_remove_button(ui, req.name, x_w);
    (loaded, removed, edit, dropped)
}

fn chooser_row_name(
    ui: &Ui,
    name: &str,
    selected: bool,
    name_w: f32,
    inner_w: f32,
    text_w: f32,
) -> bool {
    let cut = text_w > inner_w;
    let build_name = |label: &str| {
        ui.selectable_config(label)
            .selected(selected)
            .close_popups(false)
            .size([name_w, 0.0])
            .build()
    };
    if cut {
        ROW_LABEL.with_borrow_mut(|label| {
            label.clear();
            crate::picker::ellipsize_into(ui, name, inner_w, label);
            label.push_str("##");
            label.push_str(name);
            build_name(label)
        })
    } else {
        build_name(name)
    }
}

fn chooser_row_drop(
    ui: &Ui,
    order: &frontend_core::ProfileOrder,
    identity: ProfileIdentity,
    rect_min: [f32; 2],
    rect_max: [f32; 2],
) -> Option<u64> {
    match crate::fleet::profile_drop_target(ui) {
        Some(crate::fleet::ProfileDrop::Dropped(raw)) => Some(raw),
        Some(crate::fleet::ProfileDrop::Hover(raw)) => {
            // The line marks where the drop would land in this order.
            let moving = order
                .entries()
                .find(|(_, id)| id.raw() == raw)
                .map(|(_, id)| id);
            if let Some(before) = crate::fleet::insertion_before(
                moving
                    .and_then(|moving| order.drop_op(moving, identity))
                    .as_ref(),
            ) {
                crate::fleet::profile_insertion_marker(ui, rect_min, rect_max, before);
            }
            None
        }
        None => None,
    }
}

fn chooser_row_edit_button(ui: &Ui, name: &str, edit_w: f32, edit_waits: bool) -> bool {
    let _waits = ui.begin_disabled_with_cond(edit_waits);
    ROW_LABEL.with_borrow_mut(|label| {
        label.clear();
        label.push_str("Edit##edit-");
        label.push_str(name);
        ui.button_with_size(&*label, [edit_w, 0.0])
    })
}

fn chooser_row_remove_button(ui: &Ui, name: &str, x_w: f32) -> bool {
    ROW_LABEL.with_borrow_mut(|label| {
        label.clear();
        label.push_str("✕##");
        label.push_str(name);
        ui.button_with_size(&*label, [x_w, 0.0])
    })
}
