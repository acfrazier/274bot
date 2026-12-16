//! Unit tests for Game Image hover gating, same-frame trackpad taps, and
//! `PaintMouseGate` channel-lifecycle transitions.

use std::sync::Mutex;

use client_adapter::client_types::GameShell;
use dear_imgui_rs::{Condition, Context, MouseButton, TextureId, WindowFlags};
use frontend_core::surface::{InputEv, InputSender, SlotInput};
use frontend_core::{GameInputEvent, MapDesk};

use super::{
    game_image_hovered, stream_capture, CaptureButtons, ImageHover, MouseButtons, MouseFrame,
    MouseTarget, PaintMouseGate,
};

static IMGUI_TEST_LOCK: Mutex<()> = Mutex::new(());

fn headless_imgui() -> Context {
    let mut ctx = crate::window::test_imgui_context();
    ctx.set_ini_filename(None::<String>)
        .expect("disable imgui.ini in tests");
    ctx.io_mut()
        .set_config_flags(dear_imgui_rs::ConfigFlags::NAV_ENABLE_KEYBOARD);
    ctx.io_mut().set_display_size([1280.0, 800.0]);
    ctx.io_mut().set_delta_time(1.0 / 60.0);
    ctx.font_atlas()
        .try_claim_legacy_renderer()
        .expect("headless font atlas")
        .build();
    ctx
}

struct HoverObservation {
    image_hovered: bool,
    any_item_active: bool,
    left_down: bool,
    right_down: bool,
}

#[derive(Clone, Copy)]
struct HoverScene {
    open_floating_overlap: bool,
    open_popup: bool,
}

fn run_hover_scene(ctx: &mut Context, query: &mut String, scene: HoverScene) -> HoverObservation {
    let ui = ctx.frame();
    let mut obs = HoverObservation {
        image_hovered: false,
        any_item_active: false,
        left_down: false,
        right_down: false,
    };
    ui.window("Game")
        .position([0.0, 0.0], Condition::Always)
        .size([800.0, 600.0], Condition::Always)
        .flags(WindowFlags::NO_COLLAPSE | WindowFlags::NO_RESIZE)
        .build(|| {
            obs.any_item_active = ui.is_any_item_active();
            ui.image(TextureId::from(1_usize), [765.0, 503.0]);
            obs.image_hovered = game_image_hovered(ui);
            obs.left_down = ui.is_mouse_clicked(MouseButton::Left);
            obs.right_down = ui.is_mouse_clicked(MouseButton::Right);
            if scene.open_popup {
                ui.open_popup("##world-picker");
            }
            ui.popup("##world-picker", || {
                ui.text("World 1");
            });
        });
    ui.window("Browse")
        .position([820.0, 0.0], Condition::Always)
        .size([360.0, 300.0], Condition::Always)
        .build(|| {
            ui.button_with_size("Select card", [140.0, 28.0]);
            ui.input_text("##search", query).build();
        });
    if scene.open_floating_overlap {
        ui.window("Profiles")
            .position([120.0, 100.0], Condition::Always)
            .size([320.0, 260.0], Condition::Always)
            .build(|| {
                ui.text("Floating chooser over game image");
            });
    }
    let _ = ctx.render_legacy();
    obs
}

fn dispatch_staged_or_err(desk: &mut MapDesk) -> Result<usize, &'static str> {
    let mut sent = 0;
    let staged: Vec<(GameInputEvent, Option<InputSender>)> = desk
        .staged_game_input_for_test()
        .into_iter()
        .map(|(ev, sender)| (ev, sender.map(InputSender::duplicate)))
        .collect();
    let fallback = desk.duplicate_input_sender();
    desk.begin_game_input_frame();
    for (event, explicit) in staged {
        let GameInputEvent::Captured(ev) = event else {
            continue;
        };
        let sender = explicit.as_ref().or(fallback.as_ref());
        match sender {
            Some(tx) if tx.send(ev) => sent += 1,
            Some(_) => return Err("capture input channel is disconnected"),
            None => return Err("capture input channel is unavailable"),
        }
    }
    Ok(sent)
}

/// Clicking or hovering the Game Image while an `InputText` in a trailing pane
/// (`Browse`, `Rail`, `Profiles`, `Debug`) holds `ActiveId` must succeed on the
/// first click, while overlapping floating windows and open popups still block.
#[test]
fn game_image_hover_allows_focus_transition_clicks_and_blocks_overlays() {
    let _guard = IMGUI_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut ctx = headless_imgui();
    let mut query = String::from("goblin");

    let base = HoverScene {
        open_floating_overlap: false,
        open_popup: false,
    };
    run_hover_scene(&mut ctx, &mut query, base);
    ctx.io_mut().add_mouse_pos_event([860.0, 36.0]);
    run_hover_scene(&mut ctx, &mut query, base);
    ctx.io_mut()
        .add_mouse_button_event(dear_imgui_rs::input::MouseButton::Left, true);
    let held_button = run_hover_scene(&mut ctx, &mut query, base);
    assert!(
        held_button.any_item_active || run_hover_scene(&mut ctx, &mut query, base).any_item_active,
        "trailing Browse button holds ActiveId"
    );

    ctx.io_mut().add_mouse_pos_event([220.0, 190.0]);
    run_hover_scene(&mut ctx, &mut query, base);
    ctx.io_mut()
        .add_mouse_button_event(dear_imgui_rs::input::MouseButton::Left, false);
    ctx.io_mut()
        .add_mouse_button_event(dear_imgui_rs::input::MouseButton::Right, true);
    let release_into_right_click = run_hover_scene(&mut ctx, &mut query, base);
    assert!(
        release_into_right_click.any_item_active,
        "trailing window button has not cleared ActiveId yet when Game draws"
    );
    assert!(release_into_right_click.right_down);
    assert!(
        release_into_right_click.image_hovered,
        "clicking Game Image on the frame a trailing widget releases must not be swallowed"
    );
    ctx.io_mut()
        .add_mouse_button_event(dear_imgui_rs::input::MouseButton::Right, false);
    run_hover_scene(&mut ctx, &mut query, base);

    ctx.io_mut().add_key_event(dear_imgui_rs::Key::Tab, true);
    let nav_hover = run_hover_scene(&mut ctx, &mut query, base);
    ctx.io_mut().add_key_event(dear_imgui_rs::Key::Tab, false);
    assert!(
        nav_hover.image_hovered,
        "keyboard nav highlight must not suppress Game Image hover"
    );

    run_hover_scene(
        &mut ctx,
        &mut query,
        HoverScene {
            open_floating_overlap: true,
            open_popup: false,
        },
    );
    let overlapped = run_hover_scene(
        &mut ctx,
        &mut query,
        HoverScene {
            open_floating_overlap: true,
            open_popup: false,
        },
    );
    assert!(
        !overlapped.image_hovered,
        "overlapping floating window must block Game Image hover"
    );

    run_hover_scene(
        &mut ctx,
        &mut query,
        HoverScene {
            open_floating_overlap: false,
            open_popup: true,
        },
    );
    let popup_blocked = run_hover_scene(&mut ctx, &mut query, base);
    assert!(
        !popup_blocked.image_hovered,
        "open popup must block Game Image hover"
    );
}

/// A fast trackpad tap delivering `left_down && left_up` in the same UI frame
/// must stage `Move`, `Down`, and `Up` in order, latch the click in `SlotInput`,
/// and leave no lingering hold in `PaintMouseGate`.
#[test]
fn same_frame_left_down_and_up_tap_delivers_click_and_releases_cleanly() {
    let slot_input = SlotInput::new();
    let tx = InputSender::connect(&slot_input);
    slot_input.set_enabled(true);

    let mut desk = MapDesk::default();
    desk.set_input_sender(Some(tx));
    desk.begin_game_input_frame();

    let mut gate = PaintMouseGate::default();
    stream_capture(
        &mut desk,
        ImageHover {
            lx: 300.0,
            ly: 210.0,
            w: 765.0,
            h: 503.0,
        },
        CaptureButtons::default(),
        &[],
    );
    let sender = desk.duplicate_input_sender();
    gate.route(
        &mut desk,
        MouseFrame {
            target: Some(MouseTarget {
                slot: "alice",
                input: &slot_input,
            }),
            sender,
            image_hovered: true,
            pointer_in_paint: false,
            applet_point: Some((300, 210)),
            buttons: MouseButtons {
                left_down: true,
                right_down: false,
                left_up: true,
                right_up: false,
            },
        },
        |name, input| name == "alice" && std::sync::Arc::ptr_eq(input, &slot_input),
    );

    let staged: Vec<GameInputEvent> = desk
        .staged_game_input_for_test()
        .into_iter()
        .map(|(ev, _)| ev)
        .collect();
    assert_eq!(
        staged,
        vec![
            GameInputEvent::Captured(InputEv::Move { x: 300, y: 210 }),
            GameInputEvent::Captured(InputEv::Down {
                button: 1,
                x: 300,
                y: 210,
            }),
            GameInputEvent::Captured(InputEv::Up),
        ]
    );
    assert_eq!(dispatch_staged_or_err(&mut desk), Ok(3));

    let mut shell = GameShell::new();
    assert_eq!(
        slot_input.consume_native_frame(&mut shell),
        host::MouseOwner::User
    );
    assert_eq!(shell.mouse_click_button, 1);
    assert_eq!((shell.mouse_click_x, shell.mouse_click_y), (300, 210));
    assert_eq!(shell.mouse_button, 0);
}

/// Toggling `SlotInput::set_enabled` and reconnecting a fresh channel while a
/// press was held in `PaintMouseGate` must not stage a stale `Up` onto the
/// dropped receiver that aborts the next click's dispatch batch.
#[test]
fn reconnecting_slot_input_while_press_held_does_not_drop_next_click() {
    let slot_input = SlotInput::new();
    let tx1 = InputSender::connect(&slot_input);
    slot_input.set_enabled(true);

    let mut desk = MapDesk::default();
    desk.set_input_sender(Some(tx1));
    desk.begin_game_input_frame();

    let mut gate = PaintMouseGate::default();
    let sender1 = desk.duplicate_input_sender();
    gate.route(
        &mut desk,
        MouseFrame {
            target: Some(MouseTarget {
                slot: "alice",
                input: &slot_input,
            }),
            sender: sender1,
            image_hovered: true,
            pointer_in_paint: false,
            applet_point: Some((120, 90)),
            buttons: MouseButtons {
                left_down: true,
                ..MouseButtons::default()
            },
        },
        |name, input| name == "alice" && std::sync::Arc::ptr_eq(input, &slot_input),
    );
    assert_eq!(dispatch_staged_or_err(&mut desk), Ok(1));

    slot_input.set_enabled(false);
    let tx2 = InputSender::connect(&slot_input);
    slot_input.set_enabled(true);
    desk.set_input_sender(Some(tx2));

    let sender2 = desk.duplicate_input_sender();
    gate.route(
        &mut desk,
        MouseFrame {
            target: Some(MouseTarget {
                slot: "alice",
                input: &slot_input,
            }),
            sender: sender2,
            image_hovered: true,
            pointer_in_paint: false,
            applet_point: Some((410, 260)),
            buttons: MouseButtons {
                left_down: true,
                left_up: true,
                ..MouseButtons::default()
            },
        },
        |name, input| name == "alice" && std::sync::Arc::ptr_eq(input, &slot_input),
    );

    assert_eq!(
        dispatch_staged_or_err(&mut desk),
        Ok(2),
        "stale sender release must not poison the reconnected click dispatch"
    );
    let mut shell = GameShell::new();
    assert_eq!(
        slot_input.consume_native_frame(&mut shell),
        host::MouseOwner::User
    );
    assert_eq!(shell.mouse_click_button, 1);
    assert_eq!((shell.mouse_click_x, shell.mouse_click_y), (410, 260));
}
