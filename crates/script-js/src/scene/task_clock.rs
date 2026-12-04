//! Shared Instant pause/hold deadline clock for load-gated task runtimes.
//!
//! One instance per task. Freeze captures `Instant::now`; thaw adds
//! `saturating_duration_since` to `deadline` only. Session `watchdog` is
//! isolate recovery and is not this type. Abort/reset must clear `deadline`
//! only — pause/hold/`frozen_at` stay on the instance.

use std::time::{Duration, Instant};

pub(crate) struct InstantTaskClock {
    pub(crate) paused: bool,
    pub(crate) held: bool,
    pub(crate) frozen_at: Option<Instant>,
    pub(crate) deadline: Option<Instant>,
}

impl InstantTaskClock {
    pub(crate) const fn new() -> Self {
        Self {
            paused: false,
            held: false,
            frozen_at: None,
            deadline: None,
        }
    }

    pub(crate) fn frozen(&self) -> bool {
        self.paused || self.held
    }

    pub(crate) fn now(&self) -> Instant {
        self.frozen_at.unwrap_or_else(Instant::now)
    }

    pub(crate) fn set_freeze(&mut self, paused: bool, held: bool) {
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

    pub(crate) fn arm(&mut self, window: u64) {
        self.deadline = Some(self.now() + Duration::from_millis(window));
    }

    pub(crate) fn bound_reached(&self) -> bool {
        self.deadline.is_some_and(|deadline| self.now() >= deadline)
    }
}

