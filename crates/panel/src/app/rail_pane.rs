//! The tile rail: window, toolbar, render gate, tiles and caps.

use super::*;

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
        .build(|| {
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
        });
    #[cfg(feature = "render-diagnostics")]
    gpu.note_rail_build(built.is_some());
    #[cfg(not(feature = "render-diagnostics"))]
    let _ = built;
    if !open {
        state.session.set_multibox(false);
    }
}

/// The rail's fleet toolbar: the "Fleet" fold header and the toolbar (or,
/// folded, its summary, plan and result).
fn rail_toolbar(ui: &Ui, session: &mut Session) {
    let open = crate::fleet_toolbar::header(ui, session, "Fleet###fleet-toolbar");
    crate::fleet_toolbar::body(ui, session, crate::fleet_toolbar::Site::Rail, open);
}

/// Apply an "only render focused" checkbox change: re-checking on is
/// immediate; unchecking keeps the safe default and opens the scary
/// confirm instead, unless the operator saved "Don't show again" (`acked`),
/// when it applies at once. Returns `(new_only_render_selected, open_warn)`.
pub fn apply_only_render_selected(current: bool, checked: bool, acked: bool) -> (bool, bool) {
    if checked && !current {
        // user just checked "only render focused" — apply immediately
        return (true, false);
    }
    if !checked && current {
        if acked {
            return (false, false);
        }
        // user just unchecked — do not apply; open warning
        return (true, true);
    }
    (current, false)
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
    let (next, open_warn) =
        apply_only_render_selected(current, checked, session.ui.render_all_warning_ack);
    if next != current {
        session.set_render_all(!next);
    }
    if open_warn {
        session.wall.render_all_warn_open = true;
    }
}

/// The render gate at the top of the rail's tiles region: the
/// only-render-selected checkbox. Unchecking does not write `false` until
/// the render-all warning is accepted; re-checking on is immediate (slot
/// threads apply `set_draw` from it every frame).
fn render_gate(ui: &Ui, session: &mut Session) {
    let current = session
        .focus
        .lock()
        .expect("focus lock is never poisoned")
        .only_render_selected;
    let mut only = current;
    if ui.checkbox("only render focused", &mut only) {
        only_render_selected_clicked(session, only);
    }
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
    // The tiles read the model's rows while their clicks need the session:
    // lend the rows out for the frame (no allocation) and apply the one
    // clicked action once they are back.
    let model = std::mem::take(&mut state.session.fleet_model);
    let labels = std::mem::take(&mut state.fleet_labels);
    let debug_actions = state.session.debug_ui();
    let switch_world = state.session.can_switch_world();
    let only_selected = state
        .session
        .focus
        .lock()
        .expect("focus lock is never poisoned")
        .only_render_selected;
    {
        let focus = state
            .session
            .focus
            .lock()
            .expect("focus lock is never poisoned");
        dispose_idle_views(&mut state.views, gpu, |name| {
            tile_shown(&model, name) && draw_for_slot(&focus, name)
        });
    }
    let mut clicked = None;
    // Dragging a tile reorders the saved Load order, so only that view
    // offers it.
    let reorder = model.order() == FleetOrder::LoadOrder;
    for (index, row) in model.shown_rows().filter(|(_, row)| row.loaded()) {
        let labels = &labels[index];
        let name = row.name();
        let (is_focused, draw) = {
            let focus = state
                .session
                .focus
                .lock()
                .expect("focus lock is never poisoned");
            (
                focus.focused.as_deref() == Some(name),
                draw_for_slot(&focus, name),
            )
        };
        let avail = ui.content_region_avail()[0];
        let preview = rail_preview_open(
            name,
            is_focused,
            only_selected,
            false,
            &state.session.ui.rail_preview,
        );
        let mut marked = model.is_marked(index);
        let restart_required = state.session.scripts.has_restart_badge(name);
        let mut drag = reorder.then(|| CapDrag {
            identity: model.identities()[index],
            dropped: None,
            dragging: false,
        });
        let CapClicks {
            select: cap_select,
            remove: cap_remove,
            fold: cap_fold,
            world: cap_world,
        } = rail_cap(
            ui,
            row,
            labels,
            CapDrawState {
                is_focused,
                width: avail,
                preview,
                restart_required,
                debug_actions,
                switch_world,
            },
            &mut marked,
            drag.as_mut(),
        );
        if marked != model.is_marked(index) {
            clicked = Some(TileClick::Mark(index, marked));
        }
        // The preview fold's saved state, inside the tile under its cap.
        rail_preview_feedback_line(ui, &state.session, name, ui.cursor_pos()[0], avail);
        rail_refusal_line(ui, row, ui.cursor_pos()[0], avail);
        let mut dropped = drag.as_ref().and_then(|drag| drag.dropped);
        let body_clicked = if preview {
            let body_clicked = rail_body(ui, gpu, state, name, draw);
            if reorder && dropped.is_none() {
                dropped = crate::fleet::profile_drop_target(ui)
                    .and_then(crate::fleet::ProfileDrop::dropped);
            }
            body_clicked
        } else {
            false
        };
        if cap_fold {
            let next = !preview;
            state.session.ui.rail_preview.insert(name.to_string(), next);
            let _ = state
                .session
                .persist_panel_member(&["rail_preview", name], Some(serde_json::Value::Bool(next)));
        } else if cap_remove {
            clicked = Some(TileClick::Remove(index));
        } else if cap_world {
            clicked = Some(TileClick::World(index));
        } else if cap_select || body_clicked {
            clicked = Some(TileClick::Select(index));
        }
        if let Some(op) = dropped.and_then(|moving| crate::fleet::drop_op(&model, moving, index)) {
            clicked = Some(TileClick::Move(op));
        }
        ui.spacing();
    }
    if model.counts().shown_unloaded() > 0
        && ui.collapsing_header(&state.not_loaded_label, TreeNodeFlags::NONE)
    {
        for (index, row) in model.shown_rows().filter(|(_, row)| !row.loaded()) {
            let _id = ui.push_id(row.name());
            let mut marked = model.is_marked(index);
            if ui.checkbox("##not-loaded-mark", &mut marked) {
                clicked = Some(TileClick::Mark(index, marked));
            }
            ui.set_item_tooltip("mark, then Log in from the fleet toolbar, to load and log in");
            ui.same_line();
            ui.text_disabled(row.name());
        }
    }
    state.session.fleet_model = model;
    state.fleet_labels = labels;
    apply_tile_click(&mut state.session, clicked);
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
    // Fractional scaled spacing can leave the next rail row between pixels.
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
    let marker_x = ui.cursor_pos_x();
    let mut world = false;
    if labels.world.is_empty() {
        draw_status_dot(ui, light, dot_w);
    } else {
        world = world_marker(ui, &labels.world, colour, dot_w, draw.switch_world);
        if draw.switch_world {
            world_switch_tooltip(ui, &labels.world_tip);
        } else {
            ui.set_item_tooltip(&labels.world_tip);
        }
    }
    ui.same_line_with_pos(marker_x + dot_w + gap);
    ui.checkbox("##rail-mark", marked);
    let mark_tip = rail_mark_tooltip(draw.debug_actions);
    ui.set_item_tooltip(mark_tip);
    ui.same_line_with_pos(marker_x + dot_w + gap + mark_w + gap);
    let name_w =
        (draw.width - btn * 2.0 - dot_w - mark_w - gap * 4.0 - restart_w).max(scale_px(ui, 10.0));
    let mut clicked = ui
        .selectable_config(&labels.title)
        .selected(draw.is_focused)
        .size([name_w, 0.0])
        .build();
    if let Some(refusal) = row.login_refusal() {
        ui.set_item_tooltip(format!(
            "Login stopped (code {}): {}",
            refusal.code(),
            refusal.explanation()
        ));
    }
    if let Some(drag) = drag {
        drag.dragging = crate::fleet::profile_drag_source(ui, drag.identity, row.name());
        drag.dropped =
            crate::fleet::profile_drop_target(ui).and_then(crate::fleet::ProfileDrop::dropped);
        // A drag is not a click: it must not focus the bot.
        clicked &= !drag.dragging;
    }
    if draw.restart_required {
        ui.same_line_with_spacing(0.0, gap);
        ui.text_colored(WARN, "[restart]");
        ui.set_item_tooltip("saved settings need a restart to apply");
    }
    gap_line(ui);
    let fold_g = if draw.preview {
        FOLD_GLYPH
    } else {
        UNFOLD_GLYPH
    };
    let folded = ui.button_with_size(fold_g, [btn, 0.0]);
    ui.set_item_tooltip(if draw.preview {
        "fold preview"
    } else {
        "show preview"
    });
    gap_line(ui);
    let red = ui.push_style_color(StyleColor::Text, ERROR);
    let removed = ui.button_with_size(REMOVE_GLYPH, [btn, 0.0]);
    red.pop();
    ui.set_item_tooltip("drop from the wall — does not delete the vault profile");
    CapClicks {
        select: clicked,
        remove: removed,
        fold: folded,
        world,
    }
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

/// Tile body: the member's `FrameBuf` blitted into a `size` box via a
/// cached [`GameView`] per name (uploaded when the mailbox hands a new
/// frame to `take`), or the renderer-off placeholder. Returns whether the
/// box was clicked (the grid cell / rail tile select path).
pub(super) fn cell_body(
    ui: &Ui,
    gpu: &mut Gpu,
    state: &mut PanelState,
    name: &str,
    size: [f32; 2],
    draw: bool,
) -> bool {
    // A head the render service refused (its cap is full) draws nothing:
    // its own cell says so.
    let refused = draw
        .then(|| state.session.core.slot_io(name))
        .flatten()
        .and_then(|io| io.pixels.refusal());
    if !draw || refused.is_some() {
        if let Some(tv) = state.views.remove(name) {
            tv.view.dispose(gpu);
        }
        let _id = ui.push_id(name);
        let label = match refused {
            Some(refusal) => format!("renderer refused: {refusal}"),
            None => "renderer off".to_string(),
        };
        return ui.selectable_config(&label).size(size).build();
    }
    if !state.views.contains_key(name) {
        state.views.insert(
            name.to_string(),
            TileView {
                view: GameView::init(gpu),
            },
        );
    }
    let tv = state.views.get_mut(name).expect("inserted above");
    // One consumer per `FrameBuf`: in rail mode the Game pane draws the
    // focused slot (or the first spawned slot when nothing is focused), so
    // that member's tile must not take the same frame too (grid mode has
    // no Game pane — the focused cell owns its frame).
    let game_pane_owns = if state.session.wall.grid {
        false
    } else {
        match state.session.focused_pixels() {
            Some(buf) => state
                .session
                .core
                .slot_io(name)
                .map(|s| Arc::ptr_eq(&s.pixels, &buf))
                .unwrap_or(false),
            None => false,
        }
    };
    #[cfg(feature = "scenario-luau")]
    let file_held = state
        .file_promoted
        .as_ref()
        .is_some_and(|(request, _)| request.account == name);
    #[cfg(not(feature = "scenario-luau"))]
    let file_held = false;
    let held = file_held
        || state
            .shot_state
            .lock()
            .expect("shot_state lock is never poisoned")
            .holds_actor_frame(name);
    if !game_pane_owns && !held {
        if let Some(slot) = state.session.core.slot_io(name) {
            if let Some(frame) = slot.pixels.take_presented() {
                #[cfg(feature = "scenario-luau")]
                let file_frame = file_frame_for_upload_parts(
                    &state.session,
                    &state.file_shots,
                    name,
                    frame.stamp().mailbox_sequence(),
                );
                #[cfg(feature = "scenario-luau")]
                let pending_file = state
                    .shot_state
                    .lock()
                    .expect("shot_state lock is never poisoned")
                    .pending_actor_request()
                    .and_then(|shot| {
                        state
                            .file_shots
                            .iter()
                            .find(|request| request.label == shot.label && request.account == name)
                    })
                    .cloned();
                let sequence = present_actor_frame(
                    gpu,
                    &mut tv.view,
                    &state.shot_state,
                    name,
                    &slot.pixels,
                    frame,
                    |maximum| {
                        if state.session.focused_name().as_deref() != Some(name) {
                            return Err(crate::window::CaptureError::InvalidScene);
                        }
                        #[cfg(feature = "scenario-luau")]
                        if let Some(request) = pending_file.as_ref() {
                            let file_frame = file_frame
                                .as_ref()
                                .filter(|frame| {
                                    frame.request_id == request.id
                                        && frame.session == request.session
                                        && frame.tick > request.tick
                                })
                                .ok_or(crate::window::CaptureError::InvalidScene)?;
                            return bounded_file_actor_sidecar(
                                &state.session,
                                request,
                                file_frame,
                                maximum,
                            );
                        }
                        bounded_pair_actor_sidecar(&state.session, name, maximum)
                    },
                );
                #[cfg(not(feature = "scenario-luau"))]
                let _ = sequence;
                #[cfg(feature = "scenario-luau")]
                if sequence > 0 {
                    state.file_presented = file_frame.filter(|frame| frame.generation == sequence);
                    if state
                        .shot_state
                        .lock()
                        .expect("shot_state lock is never poisoned")
                        .holds_actor_frame(name)
                    {
                        state.file_promoted = pending_file.and_then(|request| {
                            state.file_presented.as_ref().map(|frame| (request, *frame))
                        });
                    }
                }
            }
        }
    }
    ui.image(tv.view.texture_id(), size);
    if state.session.wall.grid && state.session.focused_name().as_deref() == Some(name) {
        let mut shots = state
            .shot_state
            .lock()
            .expect("shot_state lock is never poisoned");
        if shots.holds_actor_frame(name) {
            if let Err(error) = shots.confirm_actor_display(name, tv.view.presented_stamp()) {
                api::host_log!(
                    api::hostlog::Category::Lifecycle,
                    api::hostlog::Level::Warn,
                    "capture {name} display refused: {error}"
                );
            }
        }
    }
    let clicked = ui.is_item_clicked_with_button(MouseButton::Left);
    let render_fault = state
        .session
        .core
        .slot_io(name)
        .and_then(|slot| slot.pixels.render_fault());
    if let Some(fault) = render_fault {
        ui.text_disabled(format!("render fault: {fault}"));
    }
    clicked
}

/// Rail tile body: the fixed `TILE_W`×`TILE_H` case of [`cell_body`].
fn rail_body(ui: &Ui, gpu: &mut Gpu, state: &mut PanelState, name: &str, draw: bool) -> bool {
    cell_body(ui, gpu, state, name, scale_size(ui, [TILE_W, TILE_H]), draw)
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
