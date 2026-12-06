//! The Game pane windows: the single-bot pane, the MultiBox grid pane, the
//! shared mouse-capture call sites, and the fleet tile-click bookkeeping.

use super::super::*;
use super::capture::{capture_game_mouse, focused_paint, overlay_script_paint, MouseCaptureView};
#[cfg(feature = "scenario-luau")]
use super::present::pending_file_request;
use super::present::{build_actor_sidecar, present_actor_frame, ActorFrameDelivery};

/// The Game pane window chrome: never collapsed, scrolled or resized.
fn game_window_flags() -> WindowFlags {
    WindowFlags::NO_COLLAPSE
        | WindowFlags::NO_SCROLLBAR
        | WindowFlags::NO_SCROLL_WITH_MOUSE
        | WindowFlags::NO_RESIZE
}

pub(crate) fn game_window(ui: &Ui, gpu: &mut Gpu, state: &mut PanelState, title: &str) {
    let built = ui
        .window(dock_window_keys().game.label(title))
        .flags(game_window_flags())
        .build(|| {
            let avail = ui.content_region_avail();
            let grid =
                !state.session.walkto_open && state.session.multibox && state.session.wall.grid;
            if !grid {
                state.queue_cards.clear();
            }
            if state.session.walkto_open {
                walkto_capture(ui, gpu, state);
            } else if grid {
                grid_pane(ui, gpu, state, avail);
            } else {
                game_pane(ui, gpu, state, avail);
            }
        });
    #[cfg(feature = "render-diagnostics")]
    gpu.note_main_view_build(built.is_some());
    let open = built.is_some();
    state.session.set_game_pane_open(open);
    if !open {
        state.mouse_gate.clear();
    }
}

/// The walk-to overlay's own mouse capture: it draws the picker over the whole
/// pane, so the capture view has no applet image and only the slot's keys.
fn walkto_capture(ui: &Ui, gpu: &mut Gpu, state: &mut PanelState) {
    picker::draw_picker(ui, Some(gpu), &mut state.session, &mut state.walk_map);
    let (capture_enabled, capture_keys) = {
        let focus = state
            .session
            .focus
            .lock()
            .expect("focus lock is never poisoned");
        (focus.capture, should_capture(&focus))
    };
    let slot = state.session.core.selected();
    capture_game_mouse(
        ui,
        &state.session.core,
        &mut state.session.map_desk,
        &mut state.keyboard,
        &mut state.mouse_gate,
        MouseCaptureView {
            slot,
            image_min: [0.0; 2],
            image_size: [0.0; 2],
            image_hovered: false,
            pointer_in_paint: false,
            capture_enabled,
            capture_keys,
        },
    );
}

/// The focused slot's draw and capture-gate reads for the single-bot pane.
fn game_pane_focus(state: &PanelState) -> (bool, bool, bool) {
    let focus = state
        .session
        .focus
        .lock()
        .expect("focus lock is never poisoned");
    (should_draw(&focus), should_capture(&focus), focus.capture)
}
/// Single-bot / rail Game pane: native 765×503, centred in the leaf.
/// Does not scale with the host window; grid mode fits cells to avail.
fn game_pane(ui: &Ui, gpu: &mut Gpu, state: &mut PanelState, avail: [f32; 2]) {
    let size = scale_size(ui, native_applet());
    let cursor = ui.cursor_pos();
    let off = applet_offset(avail, size);
    ui.set_cursor_pos([cursor[0] + off[0], cursor[1] + off[1]]);
    if state.game_view.is_none() {
        state.game_view = Some(GameView::init(gpu));
    }
    let (draw, capture, capture_enabled) = game_pane_focus(state);
    let name = state.session.focused_name().unwrap_or_default();
    // A head the render service refused (its cap is full) draws nothing:
    // say so in this cell instead of showing a stale picture.
    let refused = draw
        .then(|| state.session.focused_pixels())
        .flatten()
        .and_then(|buf| buf.refusal());
    let mut capture_view = GameCaptureView::default();
    if let Some(refusal) = refused {
        ui.text_disabled(format!("renderer refused: {refusal}"));
        state.paint.release_canvas(gpu);
    } else if draw {
        game_draw_body(ui, gpu, state, &name, size, &mut capture_view);
    } else {
        ui.text_disabled("renderer off");
        state.paint.release_canvas(gpu);
        if let Some(view) = state.game_view.as_mut() {
            view.unbind_client(gpu);
        }
    }
    capture_game_mouse(
        ui,
        &state.session.core,
        &mut state.session.map_desk,
        &mut state.keyboard,
        &mut state.mouse_gate,
        MouseCaptureView {
            slot: (!name.is_empty()).then_some(name.as_str()),
            image_min: capture_view.image_min,
            image_size: capture_view.image_size,
            image_hovered: capture_view.image_hovered,
            pointer_in_paint: capture_view.pointer_in_paint,
            capture_enabled,
            capture_keys: capture,
        },
    );
}

/// The Game Image's captured geometry and paint state, read right after the
/// Image item and consumed by the trailing mouse-capture call.
#[derive(Default)]
struct GameCaptureView {
    image_min: [f32; 2],
    image_size: [f32; 2],
    image_hovered: bool,
    pointer_in_paint: bool,
}

/// The drawing branch of the single-bot pane: upload any new frame, blit the
/// Game Image, confirm the held capture, then draw the queue-card and
/// script-paint overlays.
fn game_draw_body(
    ui: &Ui,
    gpu: &mut Gpu,
    state: &mut PanelState,
    name: &str,
    size: [f32; 2],
    capture_view: &mut GameCaptureView,
) {
    let buf = state.session.focused_pixels();
    // One consumer per `FrameBuf`: `take` moves the frame out (a `Texture` hands its view off
    // once). `present` routes either variant: `Texture` binds the client's view directly
    // (shared device, no read-back); `PixMap` uploads the CPU pixels. `None` from `take` means
    // no new frame since the last upload.
    let gen = buf.as_ref().map(|p| p.generation()).unwrap_or(0);
    let dirty = state.last_upload.as_ref() != Some(&(name.to_string(), gen));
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
    if dirty && !held {
        game_upload_present(state, gpu, name, buf.as_ref());
    }
    let view = state.game_view.as_ref().expect("game view initialized");
    ui.image(view.texture_id(), size);
    confirm_actor_capture(view, &state.shot_state, name);
    // The capture gate and anchor belong to the Image item. Read
    // them now: after the overlays the last submitted item is no
    // longer guaranteed to be the Image.
    let min = ui.item_rect_min();
    capture_view.image_min = min;
    capture_view.image_hovered = ui.is_item_hovered();
    #[cfg(feature = "render-diagnostics")]
    note_game_image_diag(ui, state, name, min, size);
    game_draw_overlays(
        ui,
        gpu,
        state,
        name,
        OverlayView {
            min,
            size,
            buf: buf.as_ref(),
            capture_view,
        },
    );
}

/// Confirm the focused slot's presented frame against the shot state, logging
/// a lifecycle warning when the display is refused.
fn confirm_actor_capture(
    view: &GameView,
    shot_state: &Arc<Mutex<crate::window::ShotState>>,
    name: &str,
) {
    let mut shots = shot_state
        .lock()
        .expect("shot_state lock is never poisoned");
    if shots.holds_actor_frame(name) {
        if let Err(error) = shots.confirm_actor_display(name, view.presented_stamp()) {
            api::host_log!(
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Warn,
                "capture {name} display refused: {error}"
            );
        }
    }
}

/// Note the Game Image's framebuffer scale and readback context for the
/// render-diagnostics overlay.
#[cfg(feature = "render-diagnostics")]
fn note_game_image_diag(ui: &Ui, state: &PanelState, name: &str, min: [f32; 2], size: [f32; 2]) {
    let fb = ui.io().display_framebuffer_scale();
    client::render::diagnostics::note_game_image_fb(min[0], min[1], size[0], size[1], fb[0], fb[1]);
    let ctx = state
        .last_upload
        .as_ref()
        .map(|(n, _)| n.as_str())
        .unwrap_or(name);
    client::render::diagnostics::note_readback_context(ctx);
}

/// The Game Image's captured geometry plus the frame buffer and capture state
/// the trailing overlays read and write.
struct OverlayView<'a> {
    min: [f32; 2],
    size: [f32; 2],
    buf: Option<&'a std::sync::Arc<frontend_core::surface::FrameBuf>>,
    capture_view: &'a mut GameCaptureView,
}

/// Draw the queue-card and script-paint overlays over the Game Image, then
/// record the captured paint geometry into the frame's capture view.
fn game_draw_overlays(
    ui: &Ui,
    gpu: &mut Gpu,
    state: &mut PanelState,
    name: &str,
    view: OverlayView<'_>,
) {
    let OverlayView {
        min,
        size,
        buf,
        capture_view,
    } = view;
    // Queue-card overlay: the armed route's remaining tiles are
    // painted by the client's 3D renderer and on the pack map, so the
    // Image only carries the displayed slot's own queue card.
    let queue = state.session.queue_for(name);
    state.overlay.frame(ui, queue, min, size);
    // Script-paint overlay: the focused slot's paint renders in an
    // ImGui window over the chatbox rect — never on the game texture.
    let paint = focused_paint(&state.session);
    if let Some(fault) = buf.as_ref().and_then(|pixels| pixels.render_fault()) {
        ui.text_disabled(format!("render fault: {fault}"));
    }
    capture_view.pointer_in_paint = overlay_script_paint(ui, gpu, state, paint, min, size);
    capture_view.image_size = size;
}

/// Upload and present one new frame for the single-bot pane, then record the
/// upload and (under `scenario-luau`) promote the file capture state.
#[cfg(feature = "scenario-luau")]
fn game_upload_present(
    state: &mut PanelState,
    gpu: &mut Gpu,
    name: &str,
    buf: Option<&std::sync::Arc<frontend_core::surface::FrameBuf>>,
) {
    let Some((mailbox, view)) = buf.zip(state.game_view.as_mut()) else {
        return;
    };
    let Some(frame) = mailbox.take_presented() else {
        return;
    };
    let file_frame = file_frame_for_upload_parts(
        &state.session,
        &state.file_shots,
        name,
        frame.stamp().mailbox_sequence(),
    );
    let pending_file = pending_file_request(&state.shot_state, &state.file_shots, name);
    let sidecar = build_actor_sidecar(
        &state.session,
        name,
        crate::window::CaptureError::StaleHead,
        &file_frame,
        &pending_file,
    );
    let sequence = present_actor_frame(
        gpu,
        ActorFrameDelivery {
            view,
            shots: &state.shot_state,
            actor: name,
            mailbox,
            frame,
        },
        sidecar,
    );
    record_presented_upload(&mut state.last_upload, name.to_string(), sequence, true);
    state.file_presented = file_frame;
    if state
        .shot_state
        .lock()
        .expect("shot_state lock is never poisoned")
        .holds_actor_frame(name)
    {
        state.file_promoted = promote_pending_file(pending_file, &state.file_presented);
    }
}

/// Upload and present one new frame for the single-bot pane (no file scenario).
#[cfg(not(feature = "scenario-luau"))]
fn game_upload_present(
    state: &mut PanelState,
    gpu: &mut Gpu,
    name: &str,
    buf: Option<&std::sync::Arc<frontend_core::surface::FrameBuf>>,
) {
    let Some((mailbox, view)) = buf.zip(state.game_view.as_mut()) else {
        return;
    };
    let Some(frame) = mailbox.take_presented() else {
        return;
    };
    let sidecar = build_actor_sidecar(&state.session, name, crate::window::CaptureError::StaleHead);
    let sequence = present_actor_frame(
        gpu,
        ActorFrameDelivery {
            view,
            shots: &state.shot_state,
            actor: name,
            mailbox,
            frame,
        },
        sidecar,
    );
    record_presented_upload(&mut state.last_upload, name.to_string(), sequence, true);
}

/// Under `scenario-luau`, pair the pending file request with the presented
/// file frame so the capture can be promoted into `file_promoted`.
#[cfg(feature = "scenario-luau")]
fn promote_pending_file(
    pending_file: Option<frontend_core::launch::FileShotRequest>,
    presented: &Option<FilePresentedFrame>,
) -> Option<(frontend_core::launch::FileShotRequest, FilePresentedFrame)> {
    let request = pending_file?;
    presented.as_ref().map(|frame| (request, *frame))
}
/// Per-frame state and config the grid cell loop threads through each cell.
struct GridCellCtx<'a> {
    ui: &'a Ui,
    only_selected: bool,
    debug_actions: bool,
    switch_world: bool,
    focused_paint: &'a mut Option<Option<PaintFrame>>,
    capture_view: &'a mut GameCaptureView,
    clicked: &'a mut Option<TileClick>,
}

/// One grid cell's read-only inputs: the fleet model and its cap labels, the
/// row's identity, and the cell's rectangle.
struct GridCellInput<'a> {
    model: &'a frontend_core::FleetModel,
    labels: &'a CapLabels,
    index: usize,
    row: &'a FleetRow,
    rect: [f32; 4],
}

/// Draw one grid cell — its cap chrome, preview body and click resolution —
/// recording at most one tile click into the frame's shared `clicked`.
fn grid_cell_frame<'a>(
    state: &mut PanelState,
    ctx: &mut GridCellCtx<'_>,
    cell: GridCellInput<'a>,
    gpu: &mut Gpu,
) -> Option<&'a str> {
    let GridCellInput {
        model,
        labels,
        index,
        row,
        rect,
    } = cell;
    let [cx, cy, cw, _ch] = rect;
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
    ctx.ui.set_cursor_pos([cx, cy]);
    let preview = rail_preview_open(
        name,
        PreviewFocus {
            is_focused,
            only_selected: ctx.only_selected,
        },
        PreviewSurface::Grid,
        &state.session.ui.rail_preview,
    );
    let mut marked = model.is_marked(index);
    let restart_required = state.session.scripts.has_restart_badge(name);
    let cap = rail_cap(
        ctx.ui,
        row,
        labels,
        CapDrawState {
            is_focused,
            width: cw,
            preview,
            restart_required,
            debug_actions: ctx.debug_actions,
            switch_world: ctx.switch_world,
        },
        &mut marked,
        None,
    );
    if marked != model.is_marked(index) {
        *ctx.clicked = Some(TileClick::Mark(index, marked));
    }
    // The preview fold's saved state, inside the cell under its cap.
    rail_preview_feedback_line(ctx.ui, &state.session, name, cx, cw);
    rail_refusal_line(ctx.ui, row, cx, cw);
    let cell_view = GridCellView {
        name,
        row,
        index,
        rect,
        is_focused,
        draw,
    };
    let body_clicked = if preview {
        grid_cell_preview(
            ctx.ui,
            gpu,
            state,
            &cell_view,
            ctx.focused_paint,
            ctx.capture_view,
        )
    } else if is_focused {
        state.paint.release_canvas(gpu);
        false
    } else {
        false
    };
    resolve_cell_click(
        state,
        &cell_view,
        CellClickInput {
            preview,
            body_clicked,
        },
        cap,
        ctx.clicked,
    );
    if is_focused {
        Some(name)
    } else {
        None
    }
}

/// Grid-mode focus-gate reads: the capture gate and the render-only-selected
/// flag.
fn grid_focus(state: &PanelState) -> (CaptureGate, bool) {
    let focus = state
        .session
        .focus
        .lock()
        .expect("focus lock is never poisoned");
    (
        CaptureGate {
            enabled: focus.capture,
            keys: should_capture(&focus),
        },
        focus.only_render_selected,
    )
}

/// MultiBox grid-mode Game pane: same cap as the sidecar (dot, name +
/// brief, fold, ✗) over a bigger blit. Status stays visible with the
/// 330px panel collapsed. `only_render_selected` / fold hide the blit
/// only. Capture reaches the focused cell's body.
fn grid_pane(ui: &Ui, gpu: &mut Gpu, state: &mut PanelState, avail: [f32; 2]) {
    state.sync_fleet();
    let shown = state.session.fleet_model.counts().shown_loaded();
    let (gate, only_selected) = grid_focus(state);
    if shown == 0 {
        grid_empty(state, gpu, ui, gate);
        return;
    }
    // The cells read the model's rows while their clicks need the session:
    // lend the rows out for the frame (no allocation) and apply the one
    // clicked action once they are back.
    let model = std::mem::take(&mut state.session.fleet_model);
    let labels = std::mem::take(&mut state.fleet_labels);
    let cells = grid_cells(shown, avail);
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
    let debug_actions = state.session.debug_ui();
    let switch_world = state.session.can_switch_world();
    // Only the focused cell paints the script overlay (an `Arc`, no copy).
    let mut focused_paint = focused_paint(&state.session);
    let mut capture_view = GameCaptureView::default();
    let mut clicked = None;
    let mut target_slot = None;
    {
        let mut ctx = GridCellCtx {
            ui,
            only_selected,
            debug_actions,
            switch_world,
            focused_paint: &mut focused_paint,
            capture_view: &mut capture_view,
            clicked: &mut clicked,
        };
        for ((index, row), rect) in model
            .shown_rows()
            .filter(|(_, row)| row.loaded())
            .zip(cells)
        {
            if let Some(focused) = grid_cell_frame(
                state,
                &mut ctx,
                GridCellInput {
                    model: &model,
                    labels: &labels[index],
                    index,
                    row,
                    rect,
                },
                gpu,
            ) {
                target_slot = Some(focused);
            }
        }
    }
    capture_game_mouse(
        ui,
        &state.session.core,
        &mut state.session.map_desk,
        &mut state.keyboard,
        &mut state.mouse_gate,
        MouseCaptureView {
            slot: target_slot,
            image_min: capture_view.image_min,
            image_size: capture_view.image_size,
            image_hovered: capture_view.image_hovered,
            pointer_in_paint: capture_view.pointer_in_paint,
            capture_enabled: gate.enabled,
            capture_keys: gate.keys,
        },
    );
    state.queue_cards.end_frame();
    state.session.fleet_model = model;
    state.fleet_labels = labels;
    apply_tile_click(&mut state.session, clicked);
}

/// One grid cell's identity and draw state, grouped for the cell's body and
/// click-resolution helpers.
#[derive(Clone, Copy)]
struct GridCellView<'a> {
    name: &'a str,
    row: &'a FleetRow,
    index: usize,
    rect: [f32; 4],
    is_focused: bool,
    draw: bool,
}

/// One grid cell's preview body: the fitted blit, the focused cell's capture
/// geometry, the queue-card and script-paint overlays. Returns whether the
/// cell body was clicked.
fn grid_cell_preview(
    ui: &Ui,
    gpu: &mut Gpu,
    state: &mut PanelState,
    cell: &GridCellView<'_>,
    focused_paint: &mut Option<Option<PaintFrame>>,
    capture_view: &mut GameCaptureView,
) -> bool {
    let GridCellView {
        name,
        row,
        rect,
        is_focused,
        draw,
        ..
    } = *cell;
    let [cx, cy, cw, ch] = rect;
    let after = ui.cursor_pos();
    let remain_h = (cy + ch - after[1]).max(1.0);
    let size = fit_applet([cw, remain_h]);
    ui.set_cursor_pos([
        cx + ((cw - size[0]) * 0.5).max(0.0),
        after[1] + ((remain_h - size[1]) * 0.5).max(0.0),
    ]);
    let body_clicked = cell_body(ui, gpu, state, name, size, draw);
    // As in the single-bot pane: the capture gate and anchor
    // belong to the cell's Image item, read before the
    // overlays draw over it.
    let cell_image_min = ui.item_rect_min();
    if is_focused {
        capture_view.image_min = cell_image_min;
        capture_view.image_size = size;
        capture_view.image_hovered = ui.is_item_hovered();
    }
    state
        .queue_cards
        .frame(ui, name, row.queue(), cell_image_min);
    // Only the focused cell writes the paint flag: a later open
    // cell must not clear the value the capture gate reads.
    if is_focused {
        capture_view.pointer_in_paint =
            overlay_script_paint(ui, gpu, state, focused_paint.take(), cell_image_min, size);
    }
    body_clicked
}

/// A grid cell's click inputs: whether its preview panel is open, and whether
/// the cell body (rather than a cap button) received this frame's click.
#[derive(Clone, Copy)]
struct CellClickInput {
    preview: bool,
    body_clicked: bool,
}

/// The focused game press's capture gate for a mouse capture: whether capture
/// is enabled, and whether its capture keys are held.
#[derive(Clone, Copy)]
struct CaptureGate {
    enabled: bool,
    keys: bool,
}
/// Resolve one cell's cap clicks and body click into the frame's single tile
/// click. At most one action is recorded per frame.
fn resolve_cell_click(
    state: &mut PanelState,
    cell: &GridCellView<'_>,
    input: CellClickInput,
    cap: CapClicks,
    clicked: &mut Option<TileClick>,
) {
    let GridCellView { name, index, .. } = *cell;
    let CellClickInput {
        preview,
        body_clicked,
    } = input;
    let CapClicks {
        select: cap_select,
        remove: cap_remove,
        fold: cap_fold,
        world: cap_world,
    } = cap;
    if cap_fold {
        let next = !preview;
        state.session.ui.rail_preview.insert(name.to_string(), next);
        let _ = state
            .session
            .persist_panel_member(&["rail_preview", name], Some(serde_json::Value::Bool(next)));
    } else if cap_remove {
        *clicked = Some(TileClick::Remove(index));
    } else if cap_world {
        *clicked = Some(TileClick::World(index));
    } else if cap_select || body_clicked {
        *clicked = Some(TileClick::Select(index));
    }
}

/// The empty-grid message and the idle-view disposal plus the slot's capture.
fn grid_empty(state: &mut PanelState, gpu: &mut Gpu, ui: &Ui, gate: CaptureGate) {
    state.queue_cards.clear();
    let loaded = state
        .session
        .fleet_model
        .rows()
        .iter()
        .any(|row| row.loaded());
    ui.text_disabled(if loaded {
        "no wall member matches the Fleet filter"
    } else {
        "no wall members"
    });
    state.paint.release_canvas(gpu);
    // No cell paints: free the tile views the cells held (the rail,
    // which also disposes them, is not drawn in Grid).
    let model = &state.session.fleet_model;
    dispose_idle_views(&mut state.views, gpu, |name| tile_shown(model, name));
    // A filtered Grid can hide its cells while a focused game press remains held.
    capture_game_mouse(
        ui,
        &state.session.core,
        &mut state.session.map_desk,
        &mut state.keyboard,
        &mut state.mouse_gate,
        MouseCaptureView {
            slot: state.session.core.selected(),
            image_min: [0.0; 2],
            image_size: [0.0; 2],
            image_hovered: false,
            pointer_in_paint: false,
            capture_enabled: gate.enabled,
            capture_keys: gate.keys,
        },
    );
}

/// Whether `name` is a loaded row the fleet model shows (a rail tile or a
/// grid cell is drawn for it).
pub(crate) fn tile_shown(model: &frontend_core::FleetModel, name: &str) -> bool {
    model
        .shown_rows()
        .any(|(_, row)| row.loaded() && row.name() == name)
}

/// The one fleet-row click of a rail or grid frame, by model row index.
#[derive(Clone, Copy)]
pub(crate) enum TileClick {
    Mark(usize, bool),
    Remove(usize),
    Select(usize),
    /// A world marker: open the world picker for the row's bot.
    World(usize),
    /// A tile dropped on another: the reorder it asks for.
    Move(ReorderOp),
}

/// Apply a frame's tile click once the session holds its fleet model again.
pub(crate) fn apply_tile_click(session: &mut Session, clicked: Option<TileClick>) {
    let Some(clicked) = clicked else {
        return;
    };
    let index = match clicked {
        TileClick::Mark(index, _)
        | TileClick::Remove(index)
        | TileClick::Select(index)
        | TileClick::World(index) => index,
        TileClick::Move(op) => {
            session.reorder_profiles(op, frontend_core::ReorderSurface::Fleet);
            return;
        }
    };
    let Some(name) = session
        .fleet_model
        .rows()
        .get(index)
        .map(|row| row.name().to_string())
    else {
        return;
    };
    match clicked {
        TileClick::Mark(_, marked) => {
            session.submit(OperatorCommand::SetMark(marked), Targets::Profile(&name));
        }
        TileClick::Remove(_) => session.rail_remove(&name),
        TileClick::Select(_) => session.select(&name),
        TileClick::World(_) => {
            session.open_world_picker(Some(&name));
        }
        TileClick::Move(_) => {}
    }
}
