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
