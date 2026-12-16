//! The rail/grid tile cell body: the member's presented frame blit, the
//! renderer-off / refused placeholder, and the shot-state confirmations.

use super::super::*;

/// Result of drawing one rail/grid cell body: whether the cell was left-clicked
/// to select it, and (when a Game Image was drawn) its top-left corner and hover.
pub(in crate::app) struct CellBody {
    pub(in crate::app) clicked: bool,
    pub(in crate::app) image: Option<([f32; 2], bool)>,
}

/// Tile body: the member's `FrameBuf` blitted into a `size` box via a
/// cached [`GameView`] per name (uploaded when the mailbox hands a new
/// frame to `take`), or the renderer-off placeholder.
pub(in crate::app) fn cell_body(
    ui: &Ui,
    gpu: &mut Gpu,
    state: &mut PanelState,
    name: &str,
    size: [f32; 2],
    draw: bool,
) -> CellBody {
    let refused = draw
        .then(|| state.session.core.slot_io(name))
        .flatten()
        .and_then(|io| io.pixels.refusal());
    if !draw || refused.is_some() {
        let label = match refused {
            Some(refusal) => format!("renderer refused: {refusal}"),
            None => "renderer off".to_string(),
        };
        return CellBody {
            clicked: cell_refused_placeholder(ui, gpu, state, name, size, label),
            image: None,
        };
    }
    cell_ensure_view(state, gpu, name);
    if !cell_game_pane_owns(state, name) && !cell_actor_frame_held(state, name) {
        cell_present_frame(gpu, state, name);
    }
    let tv = state.views.get(name).expect("inserted above");
    ui.image(tv.view.texture_id(), size);
    let image_min = ui.item_rect_min();
    let image_hovered = game_image_hovered(ui);
    if state.session.wall.grid && state.session.focused_name().as_deref() == Some(name) {
        let stamp = tv.view.presented_stamp();
        cell_grid_confirm(state, name, stamp);
    }
    let clicked = image_hovered && ui.is_mouse_clicked(MouseButton::Left);
    let render_fault = state
        .session
        .core
        .slot_io(name)
        .and_then(|slot| slot.pixels.render_fault());
    if let Some(fault) = render_fault {
        ui.text_disabled(format!("render fault: {fault}"));
    }
    CellBody {
        clicked,
        image: Some((image_min, image_hovered)),
    }
}

/// The renderer-off / refused placeholder: dispose any stale view and show
/// the one-line reason as a selectable.
fn cell_refused_placeholder(
    ui: &Ui,
    gpu: &mut Gpu,
    state: &mut PanelState,
    name: &str,
    size: [f32; 2],
    label: String,
) -> bool {
    if let Some(tv) = state.views.remove(name) {
        tv.view.dispose(gpu);
    }
    let _id = ui.push_id(name);
    ui.selectable_config(&label).size(size).build()
}

/// Create the tile's `GameView` on first use.
fn cell_ensure_view(state: &mut PanelState, gpu: &mut Gpu, name: &str) {
    if !state.views.contains_key(name) {
        state.views.insert(
            name.to_string(),
            TileView {
                view: GameView::init(gpu),
            },
        );
    }
}

/// One consumer per `FrameBuf`: in rail mode the Game pane draws the
/// focused slot (or the first spawned slot when nothing is focused), so
/// that member's tile must not take the same frame too (grid mode has
/// no Game pane — the focused cell owns its frame).
fn cell_game_pane_owns(state: &PanelState, name: &str) -> bool {
    if state.session.wall.grid {
        return false;
    }
    match state.session.focused_pixels() {
        Some(buf) => state
            .session
            .core
            .slot_io(name)
            .map(|s| Arc::ptr_eq(&s.pixels, &buf))
            .unwrap_or(false),
        None => false,
    }
}

/// Whether a shot/file request currently holds this member's frame.
fn cell_actor_frame_held(state: &PanelState, name: &str) -> bool {
    #[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
    let file_held = state
        .file_promoted
        .as_ref()
        .is_some_and(|(request, _)| request.account == name);
    #[cfg(not(all(feature = "scenario-luau", feature = "live-harness")))]
    let file_held = false;
    file_held
        || state
            .shot_state
            .lock()
            .expect("shot_state lock is never poisoned")
            .holds_actor_frame(name)
}

/// Take the member's presented frame (when the Game pane and no shot hold
/// it) and present it into the tile's view, promoting a pending file frame.
fn cell_present_frame(gpu: &mut Gpu, state: &mut PanelState, name: &str) {
    let Some(slot) = state.session.core.slot_io(name) else {
        return;
    };
    let Some(frame) = slot.pixels.take_presented() else {
        return;
    };
    #[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
    let file_frame = file_frame_for_upload_parts(
        &state.session,
        &state.file_shots,
        name,
        frame.stamp().mailbox_sequence(),
    );
    #[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
    let pending_file = pending_file_request(&state.shot_state, &state.file_shots, name);
    #[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
    let sidecar = build_actor_sidecar(
        &state.session,
        name,
        crate::window::CaptureError::InvalidScene,
        &file_frame,
        &pending_file,
    );
    #[cfg(not(all(feature = "scenario-luau", feature = "live-harness")))]
    let sidecar = build_actor_sidecar(
        &state.session,
        name,
        crate::window::CaptureError::InvalidScene,
    );
    let Some(tv) = state.views.get_mut(name) else {
        return;
    };
    let sequence = present_actor_frame(
        gpu,
        ActorFrameDelivery {
            view: &mut tv.view,
            shots: &state.shot_state,
            actor: name,
            mailbox: &slot.pixels,
            frame,
        },
        sidecar,
    );
    #[cfg(not(all(feature = "scenario-luau", feature = "live-harness")))]
    let _ = sequence;
    #[cfg(all(feature = "scenario-luau", feature = "live-harness"))]
    if sequence > 0 {
        state.file_presented = file_frame.filter(|frame| frame.generation == sequence);
        if state
            .shot_state
            .lock()
            .expect("shot_state lock is never poisoned")
            .holds_actor_frame(name)
        {
            state.file_promoted = match (pending_file, state.file_presented.as_ref()) {
                (Some(request), Some(frame)) => Some((request, *frame)),
                _ => None,
            };
        }
    }
}

/// The focused grid cell confirms its displayed frame so the shot state
/// releases it.
fn cell_grid_confirm(
    state: &mut PanelState,
    name: &str,
    stamp: Option<frontend_core::surface::FrameStamp>,
) {
    let mut shots = state
        .shot_state
        .lock()
        .expect("shot_state lock is never poisoned");
    if shots.holds_actor_frame(name) {
        if let Err(error) = shots.confirm_actor_display(name, stamp) {
            api::host_log!(
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Warn,
                "capture {name} display refused: {error}"
            );
        }
    }
}
