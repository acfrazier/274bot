//! Game and grid panes, mouse capture and tile clicks.

use super::*;

/// The selected slot's script paint as a shared `Arc` (no copy). `None`: no status row;
/// `Some(None)`: paints nothing.
fn focused_paint(session: &Session) -> Option<Option<PaintFrame>> {
    let name = session.core.selected()?;
    if !session.core.has_status(name) {
        return None;
    }
    Some(session.core.script_paint(name))
}

/// Draw the focused slot's script paint over the Game Image and apply its hit. Returns whether
/// the pointer is over the paint this frame; the mouse gate uses that so a press on the paint
/// never also clicks the game beneath it.
fn overlay_script_paint(
    ui: &Ui,
    gpu: &mut Gpu,
    state: &mut PanelState,
    paint: Option<Option<PaintFrame>>,
    min: [f32; 2],
    size: [f32; 2],
) -> bool {
    match paint {
        Some(paint) => {
            if let Some((hit, generation)) = state.paint.frame(
                ui,
                Some(gpu),
                paint.as_ref().map(PaintFrame::view),
                min,
                size,
            ) {
                match hit {
                    crate::paint::PaintFrameHit::Button(index) => {
                        if let Some(frame) = paint.as_ref() {
                            state.session.script_paint_activate(frame, index);
                        }
                    }
                    crate::paint::PaintFrameHit::Select { key, name } => {
                        state.session.script_paint_select(&key, &name, generation);
                    }
                }
            }
            state.paint.pointer_inside_panel()
        }
        None => {
            state.paint.release_canvas(gpu);
            false
        }
    }
}

/// The Game pane: the single focused applet, or — while MultiBox is in
/// Grid mode — one cell per wall member.
fn game_window_flags() -> WindowFlags {
    WindowFlags::NO_COLLAPSE
        | WindowFlags::NO_SCROLLBAR
        | WindowFlags::NO_SCROLL_WITH_MOUSE
        | WindowFlags::NO_RESIZE
}

pub(super) fn game_window(ui: &Ui, gpu: &mut Gpu, state: &mut PanelState, title: &str) {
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

struct MouseCaptureView<'a> {
    slot: Option<&'a str>,
    image_min: [f32; 2],
    image_size: [f32; 2],
    image_hovered: bool,
    pointer_in_paint: bool,
    capture_enabled: bool,
    capture_keys: bool,
}

/// Capture button edges for the shared Game panes.
fn capture_game_mouse(
    ui: &Ui,
    core: &frontend_core::OperatorSession<crate::session::SlotIo>,
    map_desk: &mut frontend_core::MapDesk,
    keyboard: &mut KeyboardOwner,
    mouse_gate: &mut PaintMouseGate,
    view: MouseCaptureView<'_>,
) {
    let MouseCaptureView {
        slot,
        image_min,
        image_size,
        image_hovered,
        pointer_in_paint,
        capture_enabled,
        capture_keys,
    } = view;
    if !capture_enabled {
        mouse_gate.clear();
        return;
    }

    let mouse = ui.io().mouse_pos();
    let buttons = MouseButtons {
        left_down: ui.is_mouse_clicked(MouseButton::Left),
        right_down: ui.is_mouse_clicked(MouseButton::Right),
        left_up: ui.is_mouse_released(MouseButton::Left),
        right_up: ui.is_mouse_released(MouseButton::Right),
    };
    let applet_point = if image_hovered {
        map_image_to_applet(
            mouse[0] - image_min[0],
            mouse[1] - image_min[1],
            image_size[0],
            image_size[1],
        )
    } else {
        None
    };
    if image_hovered {
        stream_capture(
            map_desk,
            ImageHover {
                lx: mouse[0] - image_min[0],
                ly: mouse[1] - image_min[1],
                w: image_size[0],
                h: image_size[1],
            },
            CaptureButtons::default(),
            &[],
        );
    }

    let input = slot
        .and_then(|name| core.slot_io(name))
        .map(|slot| Arc::clone(&slot.input));
    let is_new_game_press = image_hovered
        && !pointer_in_paint
        && input.is_some()
        && (buttons.left_down || buttons.right_down);
    let sender = if is_new_game_press {
        map_desk.duplicate_input_sender()
    } else {
        None
    };
    let target = slot
        .zip(input.as_ref())
        .map(|(slot, input)| MouseTarget { slot, input });
    let frame = MouseFrame {
        target,
        sender,
        image_hovered,
        pointer_in_paint,
        applet_point,
        buttons,
    };
    mouse_gate.route(map_desk, frame, |name, input| {
        core.slot_io(name)
            .is_some_and(|slot| Arc::ptr_eq(&slot.input, input))
    });

    if capture_keys && image_hovered {
        keyboard.capture_keys(ui, map_desk);
    }
}

/// Move one mailbox envelope into its displayed view. Only a pending actor
/// proof asks for a retained consumer or serializes a scene sidecar.
pub(super) fn present_actor_frame(
    gpu: &mut Gpu,
    view: &mut GameView,
    shots: &Arc<Mutex<crate::window::ShotState>>,
    actor: &str,
    mailbox: &Arc<frontend_core::surface::FrameBuf>,
    frame: frontend_core::surface::PresentedFrame,
    sidecar: impl FnOnce(usize) -> Result<String, crate::window::CaptureError>,
) -> u64 {
    let stamp = *frame.stamp();
    let backend = crate::qualify::GameBackend::of(frame.output());
    #[cfg(feature = "render-diagnostics")]
    let mut frame = frame;
    #[cfg(feature = "render-diagnostics")]
    {
        client::render::diagnostics::prepare_present_roi(
            frame
                .take_roi()
                .map(|roi| (roi, actor, stamp.mailbox_sequence())),
        );
        match frame.output() {
            client::render::backend::FrameOutput::PixMap(_) => {
                client::render::diagnostics::arm_game_image_cpu_upload();
            }
            client::render::backend::FrameOutput::Texture(_) => {
                client::render::diagnostics::arm_game_image_gpu_present();
            }
            client::render::backend::FrameOutput::Refused(_) => {}
        }
    }
    let pending = shots
        .lock()
        .expect("shots lock is never poisoned")
        .pending_actor_request()
        .and_then(|request| request.actor.as_deref())
        == Some(actor);
    let retained = pending.then(|| view.try_capture_frame(&frame));
    view.present_stamped(
        gpu,
        frame,
        retained
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .and_then(Option::as_ref),
    );
    if let Some(backend) = backend {
        crate::qualify::note_game_frame(backend);
    }
    match retained {
        Some(Ok(consumer)) => {
            let accepted =
                crate::window::ActorCaptureFence::new(stamp, Arc::downgrade(mailbox), consumer)
                    .and_then(|fence| {
                        shots
                            .lock()
                            .expect("shots lock is never poisoned")
                            .accept_actor_frame(actor, sidecar, fence)
                    });
            if let Err(error) = accepted {
                if !matches!(
                    error,
                    crate::window::CaptureError::Busy
                        | crate::window::CaptureError::StaleHead
                        | crate::window::CaptureError::InvalidScene
                ) {
                    let refused = shots
                        .lock()
                        .expect("shots lock is never poisoned")
                        .fail_actor_frame(actor, error);
                    if let Err(failure) = refused {
                        api::host_log!(
                            api::hostlog::Category::Lifecycle,
                            api::hostlog::Level::Error,
                            "capture {actor}: {error}; refusal failed: {failure}"
                        );
                    }
                }
            }
        }
        Some(Err(error)) => {
            use client::render::backend::ReadbackError;
            if !matches!(
                error,
                ReadbackError::Busy
                    | ReadbackError::StalePresent
                    | ReadbackError::InvalidScene
                    | ReadbackError::Retired
            ) {
                let refusal = crate::window::CaptureError::Readback(error);
                let refused = shots
                    .lock()
                    .expect("shots lock is never poisoned")
                    .fail_actor_frame(actor, refusal);
                if let Err(failure) = refused {
                    api::host_log!(
                        api::hostlog::Category::Lifecycle,
                        api::hostlog::Level::Error,
                        "capture {actor}: {refusal}; refusal failed: {failure}"
                    );
                }
            }
        }
        _ => {
            // The raw/CPU view has replaced any previously retained view.
            view.release_capture_registration();
        }
    }
    stamp.mailbox_sequence()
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
    let (draw, capture, capture_enabled) = {
        let focus = state
            .session
            .focus
            .lock()
            .expect("focus lock is never poisoned");
        (should_draw(&focus), should_capture(&focus), focus.capture)
    };
    let name = state.session.focused_name().unwrap_or_default();
    let mut image_min = [0.0; 2];
    let mut image_hovered = false;
    let mut pointer_in_paint = false;
    // A head the render service refused (its cap is full) draws nothing:
    // say so in this cell instead of showing a stale picture.
    let refused = draw
        .then(|| state.session.focused_pixels())
        .flatten()
        .and_then(|buf| buf.refusal());
    if let Some(refusal) = refused {
        ui.text_disabled(format!("renderer refused: {refusal}"));
        state.paint.release_canvas(gpu);
    } else if draw {
        let buf = state.session.focused_pixels();
        // One consumer per `FrameBuf`: `take` moves the frame out (a `Texture` hands its view off
        // once). `present` routes either variant: `Texture` binds the client's view directly
        // (shared device, no read-back); `PixMap` uploads the CPU pixels. `None` from `take` means
        // no new frame since the last upload.
        let gen = buf.as_ref().map(|p| p.generation()).unwrap_or(0);
        let dirty = state.last_upload.as_ref() != Some(&(name.clone(), gen));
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
                .holds_actor_frame(&name);
        if dirty && !held {
            if let (Some(mailbox), Some(view)) = (buf.as_ref(), state.game_view.as_mut()) {
                if let Some(frame) = mailbox.take_presented() {
                    #[cfg(feature = "scenario-luau")]
                    let file_frame = file_frame_for_upload_parts(
                        &state.session,
                        &state.file_shots,
                        &name,
                        frame.stamp().mailbox_sequence(),
                    );
                    #[cfg(feature = "scenario-luau")]
                    let pending_file = state
                        .shot_state
                        .lock()
                        .expect("shot_state lock is never poisoned")
                        .pending_actor_request()
                        .and_then(|shot| {
                            state.file_shots.iter().find(|request| {
                                request.label == shot.label && request.account == name
                            })
                        })
                        .cloned();
                    let sequence = present_actor_frame(
                        gpu,
                        view,
                        &state.shot_state,
                        &name,
                        mailbox,
                        frame,
                        |maximum| {
                            if state.session.focused_name().as_deref() != Some(name.as_str()) {
                                return Err(crate::window::CaptureError::StaleHead);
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
                            bounded_pair_actor_sidecar(&state.session, &name, maximum)
                        },
                    );
                    record_presented_upload(&mut state.last_upload, name.clone(), sequence, true);
                    #[cfg(feature = "scenario-luau")]
                    {
                        state.file_presented = file_frame;
                        if state
                            .shot_state
                            .lock()
                            .expect("shot_state lock is never poisoned")
                            .holds_actor_frame(&name)
                        {
                            state.file_promoted = pending_file.and_then(|request| {
                                state.file_presented.as_ref().map(|frame| (request, *frame))
                            });
                        }
                    }
                }
            }
        }
        let view = state.game_view.as_ref().expect("game view initialized");
        ui.image(view.texture_id(), size);
        let mut shots = state
            .shot_state
            .lock()
            .expect("shot_state lock is never poisoned");
        if shots.holds_actor_frame(&name) {
            if let Err(error) = shots.confirm_actor_display(&name, view.presented_stamp()) {
                api::host_log!(
                    api::hostlog::Category::Lifecycle,
                    api::hostlog::Level::Warn,
                    "capture {name} display refused: {error}"
                );
            }
        }
        drop(shots);
        // The capture gate and anchor belong to the Image item. Read
        // them now: after the overlays the last submitted item is no
        // longer guaranteed to be the Image.
        let min = ui.item_rect_min();
        image_min = min;
        image_hovered = ui.is_item_hovered();
        #[cfg(feature = "render-diagnostics")]
        {
            let fb = ui.io().display_framebuffer_scale();
            client::render::diagnostics::note_game_image_fb(
                min[0], min[1], size[0], size[1], fb[0], fb[1],
            );
            let ctx = state
                .last_upload
                .as_ref()
                .map(|(n, _)| n.as_str())
                .unwrap_or(name.as_str());
            client::render::diagnostics::note_readback_context(ctx);
        }
        // Queue-card overlay: the armed route's remaining tiles are
        // painted by the client's 3D renderer and on the pack map, so the
        // Image only carries the displayed slot's own queue card.
        let queue = state.session.queue_for(&name);
        state.overlay.frame(ui, queue, min, size);
        // Script-paint overlay: the focused slot's paint renders in an
        // ImGui window over the chatbox rect — never on the game texture.
        let paint = focused_paint(&state.session);
        if let Some(fault) = buf.as_ref().and_then(|pixels| pixels.render_fault()) {
            ui.text_disabled(format!("render fault: {fault}"));
        }
        pointer_in_paint = overlay_script_paint(ui, gpu, state, paint, min, size);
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
            image_min,
            image_size: size,
            image_hovered,
            pointer_in_paint,
            capture_enabled,
            capture_keys: capture,
        },
    );
}

/// MultiBox grid-mode Game pane: same cap as the sidecar (dot, name +
/// brief, fold, ✗) over a bigger blit. Status stays visible with the
/// 330px panel collapsed. `only_render_selected` / fold hide the blit
/// only. Capture reaches the focused cell's body.
fn grid_pane(ui: &Ui, gpu: &mut Gpu, state: &mut PanelState, avail: [f32; 2]) {
    state.sync_fleet();
    let shown = state.session.fleet_model.counts().shown_loaded();
    let (capture, capture_enabled, only_selected) = {
        let focus = state
            .session
            .focus
            .lock()
            .expect("focus lock is never poisoned");
        (
            should_capture(&focus),
            focus.capture,
            focus.only_render_selected,
        )
    };
    if shown == 0 {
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
                capture_enabled,
                capture_keys: capture,
            },
        );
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
    let mut image_min = [0.0; 2];
    let mut image_size = [0.0; 2];
    let mut image_hovered = false;
    let mut pointer_in_paint = false;
    let mut clicked = None;
    let mut target_slot = None;
    for ((index, row), [cx, cy, cw, ch]) in model
        .shown_rows()
        .filter(|(_, row)| row.loaded())
        .zip(cells)
    {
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
        if is_focused {
            target_slot = Some(name);
        }
        ui.set_cursor_pos([cx, cy]);
        let preview = rail_preview_open(
            name,
            is_focused,
            only_selected,
            true,
            &state.session.ui.rail_preview,
        );
        let mut marked = model.is_marked(index);
        let restart_required = state.session.scripts.has_restart_badge(name);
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
                width: cw,
                preview,
                restart_required,
                debug_actions,
                switch_world,
            },
            &mut marked,
            None,
        );
        if marked != model.is_marked(index) {
            clicked = Some(TileClick::Mark(index, marked));
        }
        // The preview fold's saved state, inside the cell under its cap.
        rail_preview_feedback_line(ui, &state.session, name, cx, cw);
        rail_refusal_line(ui, row, cx, cw);
        let mut body_clicked = false;
        if preview {
            let after = ui.cursor_pos();
            let remain_h = (cy + ch - after[1]).max(1.0);
            let size = fit_applet([cw, remain_h]);
            ui.set_cursor_pos([
                cx + ((cw - size[0]) * 0.5).max(0.0),
                after[1] + ((remain_h - size[1]) * 0.5).max(0.0),
            ]);
            body_clicked = cell_body(ui, gpu, state, name, size, draw);
            // As in the single-bot pane: the capture gate and anchor
            // belong to the cell's Image item, read before the
            // overlays draw over it.
            let cell_image_min = ui.item_rect_min();
            if is_focused {
                image_min = cell_image_min;
                image_size = size;
                image_hovered = ui.is_item_hovered();
            }
            state
                .queue_cards
                .frame(ui, name, row.queue(), cell_image_min);
            // Only the focused cell writes the paint flag: a later open
            // cell must not clear the value the capture gate reads.
            if is_focused {
                pointer_in_paint = overlay_script_paint(
                    ui,
                    gpu,
                    state,
                    focused_paint.take(),
                    cell_image_min,
                    size,
                );
            }
        } else if is_focused {
            state.paint.release_canvas(gpu);
        }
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
    }
    capture_game_mouse(
        ui,
        &state.session.core,
        &mut state.session.map_desk,
        &mut state.keyboard,
        &mut state.mouse_gate,
        MouseCaptureView {
            slot: target_slot,
            image_min,
            image_size,
            image_hovered,
            pointer_in_paint,
            capture_enabled,
            capture_keys: capture,
        },
    );
    state.queue_cards.end_frame();
    state.session.fleet_model = model;
    state.fleet_labels = labels;
    apply_tile_click(&mut state.session, clicked);
}

/// Whether `name` is a loaded row the fleet model shows (a rail tile or a
/// grid cell is drawn for it).
pub(super) fn tile_shown(model: &frontend_core::FleetModel, name: &str) -> bool {
    model
        .shown_rows()
        .any(|(_, row)| row.loaded() && row.name() == name)
}

/// The one fleet-row click of a rail or grid frame, by model row index.
#[derive(Clone, Copy)]
pub(super) enum TileClick {
    Mark(usize, bool),
    Remove(usize),
    Select(usize),
    /// A world marker: open the world picker for the row's bot.
    World(usize),
    /// A tile dropped on another: the reorder it asks for.
    Move(ReorderOp),
}

/// Apply a frame's tile click once the session holds its fleet model again.
pub(super) fn apply_tile_click(session: &mut Session, clicked: Option<TileClick>) {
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
