//! Redraw control-flow scheduling for VSync, non-blocking Mailbox, occluded,
//! watch-only, and idle panel states.

use std::time::{Duration, Instant};

use winit::event_loop::ControlFlow;

use super::config::RedrawMode;

/// Post-input responsive VSync settle window before dropping to watch or idle.
pub(crate) const INTERACTION_SETTLE: Duration = Duration::from_millis(200);

/// Frame-rate demand published by the UI body for [`RedrawMode::VSync`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum UiPacing {
    /// No active bots or background work: sleep until an OS event or deadline.
    Idle,
    /// Low-CPU periodic refresh (`fps >= 1.0`) for watch-only or background work.
    Watch { fps: f32 },
    /// Full-rate animation locked to display VSync (or monitor refresh).
    #[default]
    VSync,
}

/// Detects non-blocking `PresentMode::Fifo` swapchains (e.g. `vblank_mode=0`,
/// software rasterizers, or minimized surfaces that omit `Occluded`) and
/// demotes them to timed monitor-refresh `WaitUntil` pacing after two
/// consecutive sub-quarter-refresh presents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct FifoSpinGuard {
    last_present_at: Option<Instant>,
    fast_streak: u8,
    demoted: bool,
}

impl FifoSpinGuard {
    pub(super) fn observe_present(&mut self, now: Instant, monitor_fps: f32, fifo_presented: bool) {
        if !fifo_presented {
            self.last_present_at = None;
            self.fast_streak = 0;
            return;
        }
        let refresh = Duration::from_secs_f32(1.0f32 / monitor_fps.clamp(30.0, 240.0));
        let min_blocking = refresh / 4;
        if let Some(previous) = self.last_present_at {
            if now.saturating_duration_since(previous) < min_blocking {
                self.fast_streak = self.fast_streak.saturating_add(1);
                if self.fast_streak >= 2 {
                    self.demoted = true;
                }
            } else {
                self.fast_streak = 0;
            }
        }
        self.last_present_at = Some(now);
    }

    pub(super) const fn blocks_on_vsync(&self, surface_fifo_presented: bool) -> bool {
        surface_fifo_presented && !self.demoted
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Extend the post-input responsive window for an interactive `WindowEvent`,
/// coalescing non-blocking (`Mailbox` / demoted `Fifo`) redraws to the next
/// refresh deadline instead of firing a redraw on every high-rate pointer move.
pub(super) fn note_interactive_event(
    mode: RedrawMode,
    surface_fifo_blocking: bool,
    now: Instant,
) -> (Instant, bool) {
    let until = now + INTERACTION_SETTLE;
    let immediate_redraw = match mode {
        RedrawMode::Wait => true,
        RedrawMode::VSync => surface_fifo_blocking,
        RedrawMode::Poll | RedrawMode::WaitUntil { .. } => false,
    };
    (until, immediate_redraw)
}

/// Whether `about_to_wait` is parking long enough that the debug 5 s frame
/// watchdog should pause until the next OS wake or frame.
pub(super) fn should_park_frame_watch(control_flow: ControlFlow, now: Instant) -> bool {
    let long_sleep = frontend_core::frame_watch::FRAME_STALL / 2;
    match control_flow {
        ControlFlow::Wait => true,
        ControlFlow::WaitUntil(wake) => wake.saturating_duration_since(now) >= long_sleep,
        ControlFlow::Poll => false,
    }
}

/// Inputs to one `about_to_wait` redraw control-flow decision.
#[derive(Clone, Copy, Debug)]
pub(super) struct PacingInput {
    pub(super) mode: RedrawMode,
    pub(super) ui_pacing: UiPacing,
    pub(super) surface_fifo_presented: bool,
    pub(super) occluded: bool,
    pub(super) monitor_fps: f32,
    pub(super) interaction_active: bool,
    pub(super) capture_queued: bool,
    pub(super) readback_pending: bool,
    pub(super) now: Instant,
    pub(super) last_wake: Instant,
    pub(super) ui_due: Option<Instant>,
}

/// Computed control flow and redraw trigger for one event-loop turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PacingPlan {
    pub(super) control_flow: ControlFlow,
    pub(super) request_redraw: bool,
    pub(super) next_last_wake: Instant,
}

/// Post-present inputs deciding whether a rendered frame queues its successor.
#[derive(Clone, Copy, Debug)]
pub(super) struct PresentFollowup {
    pub(super) mode: RedrawMode,
    pub(super) ui_pacing: UiPacing,
    pub(super) interaction_active: bool,
    pub(super) surface_fifo_presented: bool,
}

/// Whether a completed render pass should immediately queue the next redraw.
pub(super) fn request_redraw_after_present(followup: PresentFollowup) -> bool {
    match followup.mode {
        RedrawMode::Poll => true,
        RedrawMode::Wait | RedrawMode::WaitUntil { .. } => false,
        RedrawMode::VSync => {
            let wants_vsync =
                matches!(followup.ui_pacing, UiPacing::VSync) || followup.interaction_active;
            wants_vsync && followup.surface_fifo_presented
        }
    }
}

/// Decide the winit [`ControlFlow`] and redraw request for `input`.
pub(super) fn resolve_redraw_step(input: PacingInput) -> PacingPlan {
    let ui_due_ready = input.ui_due.is_some_and(|due| due <= input.now);
    match input.mode {
        RedrawMode::Poll => PacingPlan {
            control_flow: ControlFlow::Poll,
            request_redraw: true,
            next_last_wake: input.now,
        },
        RedrawMode::Wait => resolve_wait_step(input, ui_due_ready),
        RedrawMode::WaitUntil { fps } => resolve_timed_step(input, fps, ui_due_ready),
        RedrawMode::VSync => resolve_vsync_step(input, ui_due_ready),
    }
}

fn resolve_wait_step(input: PacingInput, ui_due_ready: bool) -> PacingPlan {
    let capture_kick = input.capture_queued && !input.readback_pending;
    let control_flow = if input.capture_queued || input.readback_pending {
        ControlFlow::Poll
    } else {
        input
            .ui_due
            .map_or(ControlFlow::Wait, ControlFlow::WaitUntil)
    };
    PacingPlan {
        control_flow,
        request_redraw: capture_kick || ui_due_ready,
        next_last_wake: input.last_wake,
    }
}

fn resolve_timed_step(input: PacingInput, fps: f32, ui_due_ready: bool) -> PacingPlan {
    let frame = Duration::from_secs_f32(1.0f32 / fps.max(1.0));
    let mut next_last_wake = input.last_wake;
    let mut next_wake = next_last_wake + frame;
    let mut timer_fired = false;
    if input.now >= next_wake {
        next_last_wake = input.now;
        next_wake = next_last_wake + frame;
        timer_fired = true;
    }
    let wake_at = input.ui_due.map_or(next_wake, |due| due.min(next_wake));
    let control_flow = if input.readback_pending {
        ControlFlow::Poll
    } else {
        ControlFlow::WaitUntil(wake_at)
    };
    PacingPlan {
        control_flow,
        request_redraw: timer_fired || ui_due_ready,
        next_last_wake,
    }
}

fn resolve_vsync_step(input: PacingInput, ui_due_ready: bool) -> PacingPlan {
    if input.capture_queued || input.readback_pending {
        return resolve_wait_step(input, ui_due_ready);
    }
    let wants_vsync = matches!(input.ui_pacing, UiPacing::VSync) || input.interaction_active;
    if wants_vsync {
        if input.occluded {
            return resolve_timed_step(input, 1.0, ui_due_ready);
        }
        if input.surface_fifo_presented {
            return PacingPlan {
                control_flow: ControlFlow::Poll,
                request_redraw: true,
                next_last_wake: input.now,
            };
        }
        let refresh = input.monitor_fps.clamp(30.0, 240.0);
        return resolve_timed_step(input, refresh, ui_due_ready);
    }
    match input.ui_pacing {
        UiPacing::Idle => resolve_wait_step(input, ui_due_ready),
        UiPacing::Watch { fps } => {
            let rate = if input.occluded { 1.0 } else { fps };
            resolve_timed_step(input, rate, ui_due_ready)
        }
        UiPacing::VSync => resolve_timed_step(input, 60.0, ui_due_ready),
    }
}

#[cfg(test)]
#[path = "pacing_tests.rs"]
mod tests;
