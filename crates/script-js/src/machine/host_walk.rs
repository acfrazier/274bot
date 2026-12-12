//! Host walking publication and clock freezing.

use script::hunt::InstantTaskClock;
use std::cell::Cell;

use super::host::{Host, SESSION_HELD};

/// The pause and reconnect-hold state the host's rows and clocks freeze under.
#[derive(Clone, Copy)]
pub(super) struct Freeze {
    pub(super) paused: bool,
    pub(super) held: bool,
}

impl Host {
    pub(super) fn has_live_walking(&self) -> bool {
        if SESSION_HELD.with(Cell::get) {
            return false;
        }
        self.rows
            .iter()
            .any(|row| row.walking_operation && !row.awaiting_seat_terminal)
            || self.stepping.iter().any(|row| row.walking)
    }

    pub(super) fn publish_walking(&self) {
        let Some(publication) = &self.walking_publication else {
            return;
        };
        publication.live.store(
            self.has_live_walking(),
            std::sync::atomic::Ordering::Release,
        );
    }

    pub(super) fn fresh_clock(&self) -> InstantTaskClock {
        let mut clock = InstantTaskClock::new();
        clock.set_freeze(script::hunt::Freeze {
            paused: self.paused,
            held: self.held,
        });
        clock
    }

    pub(super) fn set_freeze(&mut self, freeze: Freeze) {
        self.paused = freeze.paused;
        self.held = freeze.held;
        for row in &mut self.rows {
            row.clock.set_freeze(script::hunt::Freeze {
                paused: freeze.paused,
                held: freeze.held,
            });
        }
        self.publish_walking();
    }
}
