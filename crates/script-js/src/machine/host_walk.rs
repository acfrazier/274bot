//! Host walking publication and clock freezing.

use script::hunt::InstantTaskClock;
use std::cell::Cell;

use super::host::{Host, SESSION_HELD, TAKEOVER_SEQ};

/// The pause and reconnect-hold state the host's rows and clocks freeze under.
#[derive(Clone, Copy)]
pub(super) struct Freeze {
    pub(super) paused: bool,
    pub(super) held: bool,
}

impl Host {
    pub(super) fn takeover_seq(&self) -> u64 {
        self.walking_publication
            .as_ref()
            .map_or(0, |publication| {
                publication
                    .takeover
                    .load(std::sync::atomic::Ordering::Acquire)
            })
            .max(TAKEOVER_SEQ.with(Cell::get))
    }

    pub(super) fn walking_baseline(&self) -> Option<u64> {
        if SESSION_HELD.with(Cell::get) {
            return None;
        }
        let takeover = self.takeover_seq();
        self.rows
            .iter()
            .filter(|row| row.walking_operation && !row.awaiting_seat_terminal)
            .map(|row| row.intent_baseline)
            .chain(
                self.stepping
                    .iter()
                    .filter_map(|row| row.walking.then_some(row.baseline)),
            )
            .filter(|baseline| *baseline >= takeover)
            .max()
    }

    pub(super) fn publish_walking(&self) {
        let Some(publication) = &self.walking_publication else {
            return;
        };
        if let Some(baseline) = self.walking_baseline() {
            publication
                .baseline
                .store(baseline, std::sync::atomic::Ordering::Release);
            publication
                .live
                .store(true, std::sync::atomic::Ordering::Release);
        } else {
            publication
                .live
                .store(false, std::sync::atomic::Ordering::Release);
        }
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
