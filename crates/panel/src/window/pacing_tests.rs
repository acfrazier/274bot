//! Unit tests for VSync, non-blocking Mailbox, occluded, watch-only, and idle
//! redraw control-flow scheduling.

use std::time::{Duration, Instant};

use winit::event_loop::ControlFlow;

use super::super::config::RedrawMode;
use super::{
    request_redraw_after_present, resolve_redraw_step, PacingInput, PresentFollowup, UiPacing,
};

fn base_input(now: Instant) -> PacingInput {
    PacingInput {
        mode: RedrawMode::VSync,
        ui_pacing: UiPacing::VSync,
        surface_fifo_presented: true,
        occluded: false,
        monitor_fps: 120.0,
        interaction_active: false,
        capture_queued: false,
        readback_pending: false,
        now,
        last_wake: now,
        ui_due: None,
    }
}

#[test]
fn vsync_active_on_fifo_surface_locks_to_present_without_timer_beat() {
    let now = Instant::now();
    let input = base_input(now);
    let plan = resolve_redraw_step(input);
    assert_eq!(plan.control_flow, ControlFlow::Poll);
    assert!(plan.request_redraw);
    assert!(request_redraw_after_present(PresentFollowup {
        mode: input.mode,
        ui_pacing: input.ui_pacing,
        interaction_active: input.interaction_active,
        surface_fifo_presented: input.surface_fifo_presented,
    }));
}

#[test]
fn vsync_on_nonblocking_mailbox_surface_paces_at_monitor_refresh() {
    let now = Instant::now();
    let mut input = base_input(now);
    input.surface_fifo_presented = false;
    input.monitor_fps = 120.0;

    let plan = resolve_redraw_step(input);
    assert!(!plan.request_redraw);
    assert!(!request_redraw_after_present(PresentFollowup {
        mode: input.mode,
        ui_pacing: input.ui_pacing,
        interaction_active: input.interaction_active,
        surface_fifo_presented: input.surface_fifo_presented,
    }));
    match plan.control_flow {
        ControlFlow::WaitUntil(wake) => {
            let delta = wake.saturating_duration_since(now);
            assert!(
                delta >= Duration::from_micros(8_000) && delta <= Duration::from_micros(8_500),
                "expected ~8.33 ms 120 Hz pacing, got {delta:?}"
            );
        }
        other => panic!("expected WaitUntil for non-blocking Mailbox surface, got {other:?}"),
    }

    input.now = now + Duration::from_millis(9);
    let due_plan = resolve_redraw_step(input);
    assert!(due_plan.request_redraw);
    assert_eq!(due_plan.next_last_wake, input.now);
}

#[test]
fn vsync_occluded_throttles_to_1hz_unless_capture_is_pending() {
    let now = Instant::now();
    let mut input = base_input(now);
    input.occluded = true;
    input.surface_fifo_presented = false;

    let plan = resolve_redraw_step(input);
    assert!(!plan.request_redraw);
    assert_eq!(
        plan.control_flow,
        ControlFlow::WaitUntil(now + Duration::from_secs(1))
    );

    input.capture_queued = true;
    let capture_plan = resolve_redraw_step(input);
    assert_eq!(capture_plan.control_flow, ControlFlow::Poll);
    assert!(capture_plan.request_redraw);
}

#[test]
fn idle_sleeps_in_wait_and_wakes_for_interaction_or_ui_deadline() {
    let now = Instant::now();
    let mut input = base_input(now);
    input.ui_pacing = UiPacing::Idle;

    let idle_plan = resolve_redraw_step(input);
    assert_eq!(idle_plan.control_flow, ControlFlow::Wait);
    assert!(!idle_plan.request_redraw);
    assert!(!request_redraw_after_present(PresentFollowup {
        mode: input.mode,
        ui_pacing: input.ui_pacing,
        interaction_active: input.interaction_active,
        surface_fifo_presented: input.surface_fifo_presented,
    }));

    let deadline = now + Duration::from_millis(250);
    input.ui_due = Some(deadline);
    let deadline_plan = resolve_redraw_step(input);
    assert_eq!(deadline_plan.control_flow, ControlFlow::WaitUntil(deadline));
    assert!(!deadline_plan.request_redraw);

    input.ui_due = None;
    input.interaction_active = true;
    let interaction_plan = resolve_redraw_step(input);
    assert_eq!(interaction_plan.control_flow, ControlFlow::Poll);
    assert!(interaction_plan.request_redraw);
}

#[test]
fn watch_mode_sleeps_between_low_rate_ticks_and_honors_earlier_ui_deadline() {
    let now = Instant::now();
    let mut input = base_input(now);
    input.ui_pacing = UiPacing::Watch { fps: 2.0 };

    let watch_plan = resolve_redraw_step(input);
    assert!(!watch_plan.request_redraw);
    assert_eq!(
        watch_plan.control_flow,
        ControlFlow::WaitUntil(now + Duration::from_millis(500))
    );

    let early_due = now + Duration::from_millis(120);
    input.ui_due = Some(early_due);
    let early_plan = resolve_redraw_step(input);
    assert_eq!(early_plan.control_flow, ControlFlow::WaitUntil(early_due));
}
