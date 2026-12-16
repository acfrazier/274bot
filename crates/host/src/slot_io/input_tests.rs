//! Unit tests for `SlotInput` keyboard-focus transitions and rapid multi-click ticks.

use std::sync::mpsc;

use client_adapter::client_types::GameShell;

use super::{InputEv, MouseOwner, SlotInput};

/// Keyboard focus flips (`WantCaptureKeyboard` / `AppFocusLost`) must release
/// held user keys without draining queued mouse clicks or clearing unlatched
/// mouse clicks and holds.
#[test]
fn keyboard_focus_flips_preserve_queued_and_unlatched_mouse_clicks() {
    let input = SlotInput::new();
    let (tx, rx) = mpsc::channel();
    input.connect_rx(rx);
    input.set_enabled(true);

    let mut shell = GameShell::new();
    tx.send(InputEv::Key {
        down: true,
        ch: i32::from(b'w'),
    })
    .expect("live user channel");
    assert_eq!(input.consume_native_frame(&mut shell), MouseOwner::None);
    assert_eq!(shell.key_held[usize::from(b'w')], 1);

    tx.send(InputEv::Move { x: 240, y: 180 })
        .expect("live user channel");
    tx.send(InputEv::Down {
        button: 1,
        x: 240,
        y: 180,
    })
    .expect("live user channel");
    tx.send(InputEv::Up).expect("live user channel");
    tx.send(InputEv::Key {
        down: true,
        ch: i32::from(b'a'),
    })
    .expect("live user channel");

    input.set_keyboard_enabled(false);
    input.set_keyboard_enabled(true);

    let owner = input.consume_native_frame(&mut shell);
    assert_eq!(shell.key_held[usize::from(b'w')], 0, "held key released");
    assert_eq!(
        shell.key_held[usize::from(b'a')],
        0,
        "pre-blur queued key must not stick after re-enable"
    );
    assert_eq!(owner, MouseOwner::User, "queued click owner preserved");
    assert_eq!(shell.mouse_click_button, 1);
    assert_eq!((shell.mouse_click_x, shell.mouse_click_y), (240, 180));
    assert_eq!(shell.mouse_button, 0);

    tx.send(InputEv::Down {
        button: 2,
        x: 310,
        y: 220,
    })
    .expect("live user channel");
    input.drain(&mut shell);
    input.set_keyboard_enabled(false);
    input.set_keyboard_enabled(true);

    let unlatched_owner = input.consume_native_frame(&mut shell);
    assert_eq!(
        unlatched_owner,
        MouseOwner::User,
        "unlatched click must survive keyboard focus toggle"
    );
    assert_eq!(shell.mouse_click_button, 2);
    assert_eq!((shell.mouse_click_x, shell.mouse_click_y), (310, 220));
    assert_eq!(
        shell.mouse_button, 2,
        "active user mouse hold must survive keyboard focus toggle"
    );
}

/// Two rapid clicks arriving in the same 20 ms window must latch across two
/// consecutive native frames rather than overwriting `next_mouse_click_button`.
#[test]
fn rapid_clicks_in_same_tick_deliver_on_consecutive_ticks() {
    let input = SlotInput::new();
    let (tx, rx) = mpsc::channel();
    input.connect_rx(rx);
    input.set_enabled(true);

    tx.send(InputEv::Move { x: 150, y: 120 })
        .expect("live user channel");
    tx.send(InputEv::Down {
        button: 2,
        x: 150,
        y: 120,
    })
    .expect("live user channel");
    tx.send(InputEv::Up).expect("live user channel");
    tx.send(InputEv::Move { x: 150, y: 155 })
        .expect("live user channel");
    tx.send(InputEv::Down {
        button: 1,
        x: 150,
        y: 155,
    })
    .expect("live user channel");
    tx.send(InputEv::Up).expect("live user channel");

    let mut shell = GameShell::new();
    let tick1 = input.consume_native_frame(&mut shell);
    assert_eq!(tick1, MouseOwner::User);
    assert_eq!(shell.mouse_click_button, 2);
    assert_eq!((shell.mouse_click_x, shell.mouse_click_y), (150, 120));
    assert_eq!(shell.mouse_button, 0);

    let tick2 = input.consume_native_frame(&mut shell);
    assert_eq!(tick2, MouseOwner::User);
    assert_eq!(shell.mouse_click_button, 1);
    assert_eq!((shell.mouse_click_x, shell.mouse_click_y), (150, 155));
    assert_eq!(shell.mouse_button, 0);

    let tick3 = input.consume_native_frame(&mut shell);
    assert_eq!(tick3, MouseOwner::None);
    assert_eq!(shell.mouse_click_button, 0);
}

/// `discard_user` and `set_enabled(false)` must clear any deferred second click
/// so buffered bursts never leak across a login boundary or capture disable.
#[test]
fn discard_and_disable_clear_deferred_clicks() {
    let input = SlotInput::new();
    let (tx, rx) = mpsc::channel();
    input.connect_rx(rx);
    input.set_enabled(true);

    for (button, x) in [(1, 100), (2, 110)] {
        tx.send(InputEv::Down { button, x, y: 90 })
            .expect("live user channel");
        tx.send(InputEv::Up).expect("live user channel");
    }

    let mut shell = GameShell::new();
    assert_eq!(input.consume_native_frame(&mut shell), MouseOwner::User);
    assert_eq!(shell.mouse_click_x, 100);

    input.discard_user(&mut shell);
    assert_eq!(input.consume_native_frame(&mut shell), MouseOwner::None);
    assert_eq!(shell.mouse_click_button, 0);

    for (button, x) in [(1, 200), (2, 210)] {
        tx.send(InputEv::Down { button, x, y: 95 })
            .expect("live user channel");
        tx.send(InputEv::Up).expect("live user channel");
    }
    assert_eq!(input.consume_native_frame(&mut shell), MouseOwner::User);
    assert_eq!(shell.mouse_click_x, 200);

    input.set_enabled(false);
    input.set_enabled(true);
    assert_eq!(input.consume_native_frame(&mut shell), MouseOwner::None);
    assert_eq!(shell.mouse_click_button, 0);
}
