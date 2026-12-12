//! The tile rail: window, toolbar, render gate, tiles and caps.

use super::*;

mod cell;

pub(in crate::app) use cell::cell_body;

/// Rail tile body: the fixed `TILE_W`×`TILE_H` case of [`cell_body`].
fn rail_body(ui: &Ui, gpu: &mut Gpu, state: &mut PanelState, name: &str, draw: bool) -> bool {
    cell_body(ui, gpu, state, name, scale_size(ui, [TILE_W, TILE_H]), draw).clicked
}

/// The smallest height of the rail's tiles region at scale 1. While the
/// open toolbar leaves less, the rail window scrolls as a whole; folding the
/// toolbar gives the tiles the rest.
const RAIL_TILES_MIN_H: f32 = 120.0;

/// Sidecar rail window: only while MultiBox is on and Grid is off. The fleet toolbar stays at
/// the top; below it one region scrolls: the only-render-selected checkbox, one tile per shown
/// wall member, the folded "Not loaded" group, Profiles…, and the 1 Hz resource card.
pub(super) fn rail_window(ui: &Ui, gpu: &mut Gpu, state: &mut PanelState) {
    let mut open = true;
    let built = ui
        .window(
            dock_window_keys()
                .rail
                .label(format!("{}-rail", state.session.app_title())),
        )
        .opened(&mut open)
        .flags(WindowFlags::NO_COLLAPSE | WindowFlags::NO_RESIZE)
        .build(|| rail_window_body(ui, gpu, state));
    #[cfg(feature = "render-diagnostics")]
    gpu.note_rail_build(built.is_some());
    #[cfg(not(feature = "render-diagnostics"))]
    let _ = built;
    if !open {
        state.session.set_multibox(false);
    }
}

/// The rail window's contents: the fleet toolbar, then the scrolling tiles
/// region (render gate, tiles, Profiles… and the resource card).
fn rail_window_body(ui: &Ui, gpu: &mut Gpu, state: &mut PanelState) {
    rail_toolbar(ui, &mut state.session);
    ui.separator();
    let height = ui.content_region_avail()[1].max(scale_px(ui, RAIL_TILES_MIN_H));
    ui.child_window("##rail-tiles")
        .size([0.0, height])
        .build(ui, || {
            render_gate(ui, &mut state.session);
            rail_tiles(ui, gpu, state);
            add_bot_button(ui, state);
            resource_card(ui, state.session.core.resources());
        });
}

/// The rail's fleet toolbar: the "Fleet" fold header and the toolbar (or,
/// folded, its summary, plan and result).
fn rail_toolbar(ui: &Ui, session: &mut Session) {
    let open = crate::fleet_toolbar::header(ui, session, "Fleet###fleet-toolbar");
    crate::fleet_toolbar::body(ui, session, crate::fleet_toolbar::Site::Rail, open);
}

/// Inputs to the "only render focused" checkbox decision: the member's
/// current state, the checkbox's new state, and whether the operator already
/// acked the render-all warning.
#[derive(Clone, Copy)]
pub struct OnlyRenderSelectedChange {
    pub current: bool,
    pub checked: bool,
    pub acked: bool,
}

/// Apply an "only render focused" checkbox change: re-checking on is
/// immediate; unchecking keeps the safe default and opens the scary
/// confirm instead, unless the operator saved "Don't show again" (`acked`),
/// when it applies at once. Returns `(new_only_render_selected, open_warn)`.
pub fn apply_only_render_selected(change: OnlyRenderSelectedChange) -> (bool, bool) {
    if change.checked && !change.current {
        return (true, false);
    }
    if !change.checked && change.current {
        if change.acked {
            return (false, false);
        }
        return (true, true);
    }
    (change.current, false)
}

/// The "only render focused" checkbox was clicked to `checked`. The policy
/// flips every wall member's draw state, so the slots are kicked and parked
/// threads apply the change within a frame (slot threads read it every frame).
pub(super) fn only_render_selected_clicked(session: &mut Session, checked: bool) {
    let current = session
        .focus
        .lock()
        .expect("focus lock is never poisoned")
        .only_render_selected;
    let (next, open_warn) = apply_only_render_selected(OnlyRenderSelectedChange {
        current,
        checked,
        acked: session.ui.render_all_warning_ack,
    });
    if next != current {
        if !next
            && session.viewport_residency_shown() == frontend_core::ViewportResidency::ActiveOnly
        {
            session.set_viewport_residency(frontend_core::ViewportResidency::Pinned);
        }
        session.set_render_all(!next);
    }
    if open_warn {
        session.wall.render_all_warn_open = true;
    }
}

/// MultiBox render-gate and unfocused-slot 50 fps toggle shared by the rail
/// and the side panel when MultiBox Grid hides the rail.
pub(super) fn multibox_cadence_strip(ui: &Ui, session: &mut Session) {
    let current = session
        .focus
        .lock()
        .expect("focus lock is never poisoned")
        .only_render_selected;
    let mut only = current;
    if ui.checkbox("only render focused", &mut only) {
        only_render_selected_clicked(session, only);
    }
    ui.set_item_tooltip(
        "Checked: render only the focused slot. Unchecked: render visible MultiBox rail and Grid slots too.",
    );
    if !current {
        let mut other_50 = session.draw_shown(DrawSwitch::SidecarFullRate);
        if ui.checkbox("other slots 50 fps", &mut other_50) {
            session.set_sidecar_50(other_50);
        }
        ui.set_item_tooltip(
            "Render unfocused MultiBox rail and Grid slots at full 50 fps instead of 1 fps watch mode.",
        );
        setting_feedback_line(ui, session, Setting::Draw(DrawSwitch::SidecarFullRate));
    }
}

fn render_gate(ui: &Ui, session: &mut Session) {
    multibox_cadence_strip(ui, session);
}

/// One tile per shown wall member, in the fleet model's order and filter
/// (the Fleet window's): cap (world number or local traffic-light dot,
/// name + brief, ✗) then a `TILE_W`×`TILE_H` body. The body blits the
/// slot's `FrameBuf` when `draw_for_slot` says this member paints;
/// otherwise it shows the renderer-off placeholder. While
/// `only_render_selected` is on (the safe default) the strip is collapsed:
/// cap only, no body. Clicking the name or body focuses the member; the ✗
/// (a sibling button, never part of the name click) removes it. Shown
/// profiles that are not loaded follow in a folded "Not loaded" group of
/// markable names (no tile, no texture).
fn rail_tiles(ui: &Ui, gpu: &mut Gpu, state: &mut PanelState) {
    ui.spacing();
    state.sync_fleet();
    let model = std::mem::take(&mut state.session.fleet_model);
    let labels = std::mem::take(&mut state.fleet_labels);
    let only_selected = rail_only_selected(state);
    rail_dispose_idle_views(state, gpu, &model);
    let reorder = model.order() == FleetOrder::LoadOrder;
    let debug_actions = state.session.debug_ui();
    let switch_world = state.session.can_switch_world();
    let mut clicked = None;
    {
        let mut ctx = RailTileCtx {
            ui,
            gpu,
            state,
            model: &model,
            labels: &labels,
            only_selected,
            reorder,
            debug_actions,
            switch_world,
        };
        for (index, row) in model.shown_rows().filter(|(_, row)| row.loaded()) {
            rail_tile(&mut ctx, index, row, &mut clicked);
        }
    }
    if model.counts().shown_unloaded() > 0
        && ui.collapsing_header(&state.not_loaded_label, TreeNodeFlags::NONE)
    {
        for (index, row) in model.shown_rows().filter(|(_, row)| !row.loaded()) {
            rail_not_loaded_row(ui, &model, index, row, &mut clicked);
        }
    }
    state.session.fleet_model = model;
    state.fleet_labels = labels;
    apply_tile_click(&mut state.session, clicked);
}

/// The per-frame inputs one rail tile is drawn with: the lent-out fleet
/// model and labels, the wall's render/switch/debug flags, and the live
/// UI/GPU/state handles the tile's cap and body draw through.
struct RailTileCtx<'a, 'b> {
    ui: &'a Ui,
    gpu: &'a mut Gpu<'b>,
    state: &'a mut PanelState,
    model: &'a frontend_core::FleetModel,
    labels: &'a [CapLabels],
    only_selected: bool,
    reorder: bool,
    debug_actions: bool,
    switch_world: bool,
}

/// The wall's "only render selected" flag, read once per frame.
fn rail_only_selected(state: &PanelState) -> bool {
    state
        .session
        .focus
        .lock()
        .expect("focus lock is never poisoned")
        .only_render_selected
}

/// Dispose the idle tile views the focused slot no longer paints.
fn rail_dispose_idle_views(
    state: &mut PanelState,
    gpu: &mut Gpu,
    model: &frontend_core::FleetModel,
) {
    let focus = state
        .session
        .focus
        .lock()
        .expect("focus lock is never poisoned");
    dispose_idle_views(&mut state.views, gpu, |name| {
        tile_shown(model, name) && draw_for_slot(&focus, name)
    });
}

/// One shown wall member's tile: its cap, preview fold line, refusal line
/// and body, plus any mark/move the interaction produced.
fn rail_tile(ctx: &mut RailTileCtx, index: usize, row: &FleetRow, clicked: &mut Option<TileClick>) {
    let labels = &ctx.labels[index];
    let name = row.name();
    let (is_focused, draw) = rail_slot_draw_state(ctx.state, name);
    let avail = ctx.ui.content_region_avail()[0];
    let preview = rail_preview_open(
        name,
        PreviewFocus {
            is_focused,
            only_selected: ctx.only_selected,
        },
        PreviewSurface::Rail,
        &ctx.state.session.ui.rail_preview,
    );
    let mut marked = ctx.model.is_marked(index);
    let restart_required = ctx.state.session.scripts.has_restart_badge(name);
    let mut drag = ctx.reorder.then(|| CapDrag {
        identity: ctx.model.identities()[index],
        dropped: None,
        dragging: false,
    });
    let cap = rail_cap(
        ctx.ui,
        row,
        labels,
        CapDrawState {
            is_focused,
            width: avail,
            preview,
            restart_required,
            debug_actions: ctx.debug_actions,
            switch_world: ctx.switch_world,
        },
        &mut marked,
        drag.as_mut(),
    );
    if marked != ctx.model.is_marked(index) {
        *clicked = Some(TileClick::Mark(index, marked));
    }
    rail_preview_feedback_line(
        ctx.ui,
        &ctx.state.session,
        name,
        ctx.ui.cursor_pos()[0],
        avail,
    );
    rail_refusal_line(ctx.ui, row, ctx.ui.cursor_pos()[0], avail);
    let mut dropped = drag.as_ref().and_then(|drag| drag.dropped);
    let body_clicked = if preview {
        let body_clicked = rail_body(ctx.ui, ctx.gpu, ctx.state, name, draw);
        if ctx.reorder && dropped.is_none() {
            dropped = crate::fleet::profile_drop_target(ctx.ui)
                .and_then(crate::fleet::ProfileDrop::dropped);
        }
        body_clicked
    } else {
        false
    };
    rail_tile_click(
        ctx,
        TileClickRequest {
            index,
            name,
            preview,
            cap,
            body_clicked,
        },
        clicked,
    );
    if let Some(op) = dropped.and_then(|moving| crate::fleet::drop_op(ctx.model, moving, index)) {
        *clicked = Some(TileClick::Move(op));
    }
    ctx.ui.spacing();
}

/// The focused slot's focus and draw state for one member name.
fn rail_slot_draw_state(state: &PanelState, name: &str) -> (bool, bool) {
    let focus = state
        .session
        .focus
        .lock()
        .expect("focus lock is never poisoned");
    (
        focus.focused.as_deref() == Some(name),
        draw_for_slot(&focus, name),
    )
}

/// The inputs that decide which `TileClick` one tile's interaction sets.
struct TileClickRequest<'a> {
    index: usize,
    name: &'a str,
    preview: bool,
    cap: CapClicks,
    body_clicked: bool,
}

/// Fold, remove, world and select requests from a tile's cap and body turn
/// into the one `TileClick` they set this frame.
fn rail_tile_click(ctx: &mut RailTileCtx, req: TileClickRequest, clicked: &mut Option<TileClick>) {
    if req.cap.fold {
        let next = !req.preview;
        ctx.state
            .session
            .ui
            .rail_preview
            .insert(req.name.to_string(), next);
        let _ = ctx.state.session.persist_panel_member(
            &["rail_preview", req.name],
            Some(serde_json::Value::Bool(next)),
        );
    } else if req.cap.remove {
        *clicked = Some(TileClick::Remove(req.index));
    } else if req.cap.world {
        *clicked = Some(TileClick::World(req.index));
    } else if req.cap.select || req.body_clicked {
        *clicked = Some(TileClick::Select(req.index));
    }
}

/// One folded "Not loaded" group row: a mark checkbox and the disabled name.
fn rail_not_loaded_row(
    ui: &Ui,
    model: &frontend_core::FleetModel,
    index: usize,
    row: &FleetRow,
    clicked: &mut Option<TileClick>,
) {
    let _id = ui.push_id(row.name());
    let mut marked = model.is_marked(index);
    if ui.checkbox("##not-loaded-mark", &mut marked) {
        *clicked = Some(TileClick::Mark(index, marked));
    }
    ui.set_item_tooltip("mark, then Log in from the fleet toolbar, to load and log in");
    ui.same_line();
    ui.text_disabled(row.name());
}

/// Cap row: the active public-world number (or a status dot for local
/// profiles) in the row's light, the member's name plus its brief status
/// (click selects), and a small red ✗ (rail remove: logout arm then
/// `stop_slot`, never `vault`). `width` is the strip the row must fit (rail
/// avail or grid cell width). Every string is the row's cached label: a
/// frame formats nothing.
#[derive(Clone, Copy)]
pub(super) struct CapDrawState {
    pub(super) is_focused: bool,
    pub(super) width: f32,
    pub(super) preview: bool,
    pub(super) restart_required: bool,
    /// The profile's server allows Debug, so a mark also feeds Debug actions.
    pub(super) debug_actions: bool,
    /// The bound server has public worlds, so the world marker opens the
    /// world picker (a local server's marker is not clickable).
    pub(super) switch_world: bool,
}

/// What a click on a cap asked for. At most one is set in a frame: they are
/// separate items.
#[derive(Default)]
pub(super) struct CapClicks {
    /// The name: focus the member.
    pub(super) select: bool,
    /// The ✗: drop the member from the wall.
    pub(super) remove: bool,
    /// The fold button: fold or show the preview.
    pub(super) fold: bool,
    /// The world marker: open the world picker.
    pub(super) world: bool,
}

/// One rail cap's reorder gesture, offered only while the fleet shows Load
/// order: the cap name is a drag source for `identity` and a drop target.
pub(super) struct CapDrag {
    identity: ProfileIdentity,
    /// Set by [`rail_cap`]: the profile dropped on the name this frame
    /// ([`ProfileIdentity::raw`]).
    dropped: Option<u64>,
    /// Set by [`rail_cap`]: the name is being dragged now.
    dragging: bool,
}

pub(super) fn rail_cap(
    ui: &Ui,
    row: &FleetRow,
    labels: &CapLabels,
    draw: CapDrawState,
    marked: &mut bool,
    drag: Option<&mut CapDrag>,
) -> CapClicks {
    const BTN: f32 = 28.0;
    const DOT_W: f32 = 18.0;
    const MARK_W: f32 = 18.0;
    let _id = ui.push_id(row.name());
    let [screen_x, screen_y] = ui.cursor_screen_pos();
    ui.set_cursor_screen_pos([screen_x, screen_y.round()]);
    let light = row.light();
    let colour = light_rgb(light);
    let btn = scale_px(ui, BTN);
    let dot_w = scale_px(ui, DOT_W);
    let mark_w = scale_px(ui, MARK_W);
    let gap = scale_px(ui, BUTTON_GAP);
    let restart_w = if draw.restart_required {
        scale_px(ui, 56.0) + gap
    } else {
        0.0
    };
    let (marker_x, world) = rail_cap_marker(ui, labels, light, colour, dot_w, draw.switch_world);
    ui.same_line_with_pos(marker_x + dot_w + gap);
    ui.checkbox("##rail-mark", marked);
    ui.set_item_tooltip(rail_mark_tooltip(draw.debug_actions));
    ui.same_line_with_pos(marker_x + dot_w + gap + mark_w + gap);
    let name_w =
        (draw.width - btn * 2.0 - dot_w - mark_w - gap * 4.0 - restart_w).max(scale_px(ui, 10.0));
    let mut clicked = rail_cap_name(ui, row, labels, name_w, draw.is_focused);
    clicked = rail_cap_drag(ui, row, drag, clicked);
    if draw.restart_required {
        rail_restart_badge(ui, gap);
    }
    let folded = rail_fold_button(ui, draw.preview, btn);
    let removed = rail_remove_button(ui, btn);
    CapClicks {
        select: clicked,
        remove: removed,
        fold: folded,
        world,
    }
}

/// The cap's status marker: a traffic-light dot for local profiles or the
/// public-world bubble. Returns the marker's left edge (for aligning the
/// mark checkbox) and whether the world marker was clicked.
fn rail_cap_marker(
    ui: &Ui,
    labels: &CapLabels,
    light: frontend_core::Light,
    colour: [f32; 4],
    dot_w: f32,
    switch_world: bool,
) -> (f32, bool) {
    let marker_x = ui.cursor_pos_x();
    let mut world = false;
    if labels.world.is_empty() {
        draw_status_dot(ui, light, dot_w);
    } else {
        world = world_marker(ui, &labels.world, colour, dot_w, switch_world);
        if switch_world {
            world_switch_tooltip(ui, &labels.world_tip);
        } else {
            ui.set_item_tooltip(&labels.world_tip);
        }
    }
    (marker_x, world)
}

/// The cap's selectable name; a login refusal adds its tooltip.
fn rail_cap_name(
    ui: &Ui,
    row: &FleetRow,
    labels: &CapLabels,
    name_w: f32,
    is_focused: bool,
) -> bool {
    let clicked = ui
        .selectable_config(&labels.title)
        .selected(is_focused)
        .size([name_w, 0.0])
        .build();
    if let Some(refusal) = row.login_refusal() {
        ui.set_item_tooltip(format!(
            "Login stopped (code {}): {}",
            refusal.code(),
            refusal.explanation()
        ));
    }
    clicked
}

/// The cap name's drag source/target (Load order only). A drag is not a
/// click: it must not focus the bot.
fn rail_cap_drag(ui: &Ui, row: &FleetRow, drag: Option<&mut CapDrag>, clicked: bool) -> bool {
    let Some(drag) = drag else {
        return clicked;
    };
    drag.dragging = crate::fleet::profile_drag_source(ui, drag.identity, row.name());
    drag.dropped =
        crate::fleet::profile_drop_target(ui).and_then(crate::fleet::ProfileDrop::dropped);
    clicked & !drag.dragging
}

/// The "[restart]" badge when the saved settings need a restart to apply.
fn rail_restart_badge(ui: &Ui, gap: f32) {
    ui.same_line_with_spacing(0.0, gap);
    ui.text_colored(WARN, "[restart]");
    ui.set_item_tooltip("saved settings need a restart to apply");
}

/// The cap's fold/show-preview button.
fn rail_fold_button(ui: &Ui, preview: bool, btn: f32) -> bool {
    gap_line(ui);
    let fold_g = if preview { FOLD_GLYPH } else { UNFOLD_GLYPH };
    let folded = ui.button_with_size(fold_g, [btn, 0.0]);
    ui.set_item_tooltip(if preview {
        "fold preview"
    } else {
        "show preview"
    });
    folded
}

/// The cap's red ✗ (remove from the wall) button.
fn rail_remove_button(ui: &Ui, btn: f32) -> bool {
    gap_line(ui);
    let red = ui.push_style_color(StyleColor::Text, ERROR);
    let removed = ui.button_with_size(REMOVE_GLYPH, [btn, 0.0]);
    red.pop();
    ui.set_item_tooltip("drop from the wall — does not delete the vault profile");
    removed
}

/// Tooltip of a cap's mark checkbox. Debug actions exist only on servers that
/// allow Debug, so the others don't mention them.
fn rail_mark_tooltip(debug_actions: bool) -> &'static str {
    if debug_actions {
        "mark for Fleet and Debug actions"
    } else {
        "mark for Fleet actions"
    }
}

/// Public world marker: a disc in the status colour, centred in the
/// `width`-wide status cell and on the text line, with the world number
/// knocked out in the background colour. Drawn as geometry so the digit is
/// the rail's own font and the disc size does not depend on glyph metrics.
/// Occupies one text line, like the local-profile status marker. With
/// `clickable` (the server has public worlds to switch to) it is the world
/// bubble: a button that rings in the accent colour under the pointer, and
/// a click returns `true`.
fn world_marker(ui: &Ui, number: &str, colour: [f32; 4], width: f32, clickable: bool) -> bool {
    let line_h = ui.text_line_height();
    let [x, y] = ui.cursor_screen_pos();
    let center = [x + width * 0.5, y + line_h * 0.5];
    let radius = (line_h * 0.5 + scale_px(ui, 1.5)).min(width * 0.5);
    let [text_w, text_h] = ui.calc_text_size(number);
    {
        let dl = ui.get_window_draw_list();
        dl.add_circle(center, radius, colour).filled(true).build();
        dl.add_text(
            [
                (center[0] - text_w * 0.5).round(),
                (center[1] - text_h * 0.5).round(),
            ],
            crate::theme::BG,
            number,
        );
    }
    if !clickable {
        ui.dummy([width, line_h]);
        return false;
    }
    let clicked = ui.invisible_button("##world", [width, line_h]);
    if ui.is_item_hovered() {
        ui.get_window_draw_list()
            .add_circle(center, radius + scale_px(ui, 1.0), crate::theme::ACCENT)
            .thickness(scale_px(ui, 1.5))
            .build();
    }
    clicked
}

/// The world marker's tooltip while it opens the world picker: the usual
/// `wN · status` line, and that a click switches world.
fn world_switch_tooltip(ui: &Ui, tip: &str) {
    if ui.is_item_hovered() {
        ui.tooltip(|| {
            ui.text(tip);
            ui.text_disabled("click to switch world");
        });
    }
}

/// Rail **Profiles…**: opens or focuses the profile picker (same window as
/// the strip's Profiles button).
fn add_bot_button(ui: &Ui, state: &mut PanelState) {
    ui.spacing();
    let w = ui.content_region_avail()[0];
    if ui.button_with_size("Profiles…", [w, 0.0]) {
        state.session.open_window(PanelWindow::Profiles);
    }
    ui.set_item_tooltip(
        "Open or focus Profiles to add, edit, load or log in a bot. Selecting a profile does not start its script.",
    );
}

/// Resource card at the rail bottom: the operator session's 1 Hz meter
/// (bots, CPU, process RAM, traffic). A rate still measuring, a value the
/// platform cannot measure and a failed sample each say so.
fn resource_card(ui: &Ui, view: &ResourceView) {
    ui.spacing();
    ui.text_disabled("resource");
    ui.separator();
    draw_resource_rows(ui, view, false);
}
