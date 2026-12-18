//! Live: the panel path proven headless — `host::run_with_io` with a
//! per-slot `FrameBuf` mailbox + `SlotInput`, no panel window. The
//! per-frame hook applies `set_draw(true)` (the panel's focus switch), the
//! renderer proof is a non-zero pixel snapshot, then capture goes on and a
//! click at the 3D-view center must walk the local player (operator wants
//! live proof: a missing walk is a default FAIL, not a SOFT skip).
//!
//! Run with the engine up:
//! `LIVE=1 cargo test -p scenario --test panel_view -- --ignored --test-threads=1 --nocapture`

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use client_adapter::render::backend::FrameOutput;
use common::{fail, live, options, profiles, wait_ingame};
use host::run_with_io;
use host::{FrameBuf, InputEv, SlotInput};

/// 3D view is 4,4–516,338 in applet coords; (256,167) is its center.
const VIEWPORT_CLICK_X: i32 = 256;
const VIEWPORT_CLICK_Y: i32 = 167;

#[test]
#[ignore = "requires a local 274 engine and LIVE=1"]
fn live_draw_area_and_capture_walk() {
    if !live() {
        return;
    }

    let pixels = FrameBuf::new();
    let input = SlotInput::new();
    let mouse_applied = Arc::new(AtomicBool::new(false));
    let per_frame_mouse = Arc::clone(&mouse_applied);

    let play = run_with_io(
        &options(),
        profiles(&[("test", "test")]),
        |name| {
            if name == "test" {
                (Some(Arc::clone(&input)), Some(Arc::clone(&pixels)))
            } else {
                (None, None)
            }
        },
        move |c, _, _hold| {
            c.set_draw(true);
            if c.input_shell().mouse_button == 1
                && c.input_shell().mouse_x == VIEWPORT_CLICK_X
                && c.input_shell().mouse_y == VIEWPORT_CLICK_Y
            {
                per_frame_mouse.store(true, Ordering::Relaxed);
            }
        },
    );

    wait_ingame(&play, 1, Duration::from_secs(90), "panel_view");

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let non_zero = match pixels.take() {
            Some(FrameOutput::PixMap(pix)) => pix.pixels.iter().filter(|&&p| p != 0).count(),
            Some(FrameOutput::Texture(handle)) => {
                let width = handle.width() as usize;
                let height = handle.height() as usize;
                handle
                    .read_back()
                    .iter()
                    .take(width * height)
                    .filter(|&&p| p != 0)
                    .count()
            }
            Some(FrameOutput::Refused(fault)) => {
                fail(&format!("panel-view render refused: {fault:?}"));
            }
            None => 0,
        };
        if non_zero > 0 {
            println!(
                "PASS: panel_view renderer: non-zero draw_area frame (scene 2, draw on; {non_zero} px)"
            );
            break;
        }
        if Instant::now() >= deadline {
            fail("panel_view: draw_area stayed empty after set_draw(true) and scene 2");
        }
        thread::sleep(Duration::from_millis(250));
    }

    let (tx, rx) = mpsc::channel();
    input.connect_rx(rx);
    input.set_enabled(true);
    tx.send(InputEv::Move {
        x: VIEWPORT_CLICK_X,
        y: VIEWPORT_CLICK_Y,
    })
    .unwrap();
    thread::sleep(Duration::from_millis(100));

    let before = play.statuses()[0].clone();
    tx.send(InputEv::Down {
        button: 1,
        x: VIEWPORT_CLICK_X,
        y: VIEWPORT_CLICK_Y,
    })
    .unwrap();

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let s = play.statuses()[0].clone();
        if (s.tile_x, s.tile_z) != (before.tile_x, before.tile_z) {
            println!(
                "PASS: panel_view capture walk: {} tile ({},{}) -> ({},{})",
                s.player, before.tile_x, before.tile_z, s.tile_x, s.tile_z
            );
            return;
        }
        if Instant::now() >= deadline {
            fail(&format!(
                "capture click at ({}, {}) did not change tile (was ({}, {})); mouse_applied={}",
                VIEWPORT_CLICK_X,
                VIEWPORT_CLICK_Y,
                before.tile_x,
                before.tile_z,
                mouse_applied.load(Ordering::Relaxed)
            ));
        }
        thread::sleep(Duration::from_millis(250));
    }
}
