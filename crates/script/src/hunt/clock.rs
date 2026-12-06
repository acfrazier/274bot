//! Shared Instant pause/hold deadline clock for load-gated task runtimes.
//!
//! One instance per task. Freeze captures `Instant::now`; thaw adds
//! `saturating_duration_since` to `deadline` only. Session `watchdog` is
//! isolate recovery and is not this type. Abort/reset must clear `deadline`
//! only — pause/hold/`frozen_at` stay on the instance.

use std::time::{Duration, Instant};

/// The pause/hold pair a host freeze carries, bundled so the clock and its
/// callers pass one named value instead of two loose bools.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Freeze {
    pub paused: bool,
    pub held: bool,
}

pub struct InstantTaskClock {
    pub paused: bool,
    pub held: bool,
    pub frozen_at: Option<Instant>,
    pub deadline: Option<Instant>,
}

impl Default for InstantTaskClock {
    fn default() -> Self {
        Self::new()
    }
}

impl InstantTaskClock {
    pub const fn new() -> Self {
        Self {
            paused: false,
            held: false,
            frozen_at: None,
            deadline: None,
        }
    }

    pub fn frozen(&self) -> bool {
        self.paused || self.held
    }

    pub fn now(&self) -> Instant {
        self.frozen_at.unwrap_or_else(Instant::now)
    }

    pub fn set_freeze(&mut self, freeze: Freeze) {
        let Freeze { paused, held } = freeze;
        let was_frozen = self.frozen();
        self.paused = paused;
        self.held = held;
        let frozen = self.frozen();
        if !was_frozen && frozen {
            self.frozen_at = Some(Instant::now());
        } else if was_frozen && !frozen {
            if let Some(at) = self.frozen_at.take() {
                if let Some(deadline) = self.deadline.as_mut() {
                    *deadline += Instant::now().saturating_duration_since(at);
                }
            }
        }
    }

    pub fn arm(&mut self, window: u64) {
        self.deadline = Some(self.now() + Duration::from_millis(window));
    }

    pub fn bound_reached(&self) -> bool {
        self.deadline.is_some_and(|deadline| self.now() >= deadline)
    }
}

/// A deadline as remaining milliseconds, clamped at zero.
pub(super) fn deadline_ms(d: Instant, now: Instant) -> i64 {
    if d > now {
        d.saturating_duration_since(now).as_millis() as i64
    } else {
        0
    }
}
