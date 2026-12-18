//! Re-exports of [`script::task_clock`] plus the hunt crate's remaining-ms helper.

use std::time::Instant;

pub use script::task_clock::{Freeze, InstantTaskClock};

/// A deadline as remaining milliseconds, clamped at zero.
pub(super) fn deadline_ms(d: Instant, now: Instant) -> i64 {
    if d > now {
        d.saturating_duration_since(now).as_millis() as i64
    } else {
        0
    }
}

/// The frozen deadline remainder, or `None` before a deadline is armed.
pub(super) fn remaining_from(deadline: Option<Instant>, now: Instant) -> Option<i64> {
    deadline.map(|d| deadline_ms(d, now))
}

/// The deadline's remaining milliseconds, or `None` before it is armed.
pub(super) fn clock_remaining(clock: &InstantTaskClock) -> Option<i64> {
    remaining_from(clock.deadline, clock.now())
}
