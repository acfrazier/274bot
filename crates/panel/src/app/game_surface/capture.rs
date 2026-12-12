//! Game-pane mouse capture and the script-paint overlay hit routing.

use super::super::*;

/// The selected slot's script paint as a shared `Arc` (no copy). `None`: no status row;
/// `Some(None)`: paints nothing.
pub(super) fn focused_paint(session: &Session) -> Option<Option<PaintFrame>> {
    let name = session.core.selected()?;
    if !session.core.has_status(name) {
        return None;
    }
    Some(session.core.script_paint(name))
}

/// Draw the focused slot's script paint over the Game Image and apply its hit. Returns whether
/// the pointer is over the paint this frame; the mouse gate uses that so a press on the paint
/// never also clicks the game beneath it.
pub(super) fn overlay_script_paint(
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

pub(super) struct MouseCaptureView<'a> {
    pub(super) slot: Option<&'a str>,
    pub(super) image_min: [f32; 2],
    pub(super) image_size: [f32; 2],
    pub(super) image_hovered: bool,
    pub(super) pointer_in_paint: bool,
    pub(super) capture_enabled: bool,
    pub(super) capture_keys: bool,
}

/// Capture button edges for the shared Game panes.
pub(super) fn capture_game_mouse(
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
    let input = slot
        .and_then(|name| core.slot_io(name))
        .map(|slot| Arc::clone(&slot.input));
    let slot_enabled = input.as_ref().is_some_and(|inp| inp.enabled());
    if image_hovered && slot_enabled {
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

    let is_new_game_press = image_hovered
        && slot_enabled
        && !pointer_in_paint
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
    mouse_gate.route(map_desk, frame, |name, input| match core.slot_io(name) {
        Some(slot) => Arc::ptr_eq(&slot.input, input),
        None => false,
    });

    if capture_keys && image_hovered && slot_enabled {
        keyboard.capture_keys(ui, map_desk);
    }
}
