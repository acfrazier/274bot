//! The adaptive frame-rate governor: the viewport paints at 30 frames a
//! second and steps down to 15, 8 and 4 while drawing and flushing a frame
//! takes more than [`BUDGET_SHARE`] of its interval for [`SLOW_FRAMES`]
//! frames in a row. It steps back up after [`GOOD_FRAMES`] frames in a row
//! that would also have fit the faster rate, so a rate that was only just
//! affordable is not tried again at once.

use std::time::{Duration, Instant};

/// Frames a second, fastest first.
pub const RATES: [u32; 4] = [30, 15, 8, 4];
/// The share of the interval a frame may take.
pub const BUDGET_SHARE: f64 = 0.6;
/// Consecutive over-budget frames that step the rate down.
pub const SLOW_FRAMES: u32 = 10;
/// Consecutive frames within the faster rate's budget that step it up.
pub const GOOD_FRAMES: u32 = 60;

fn interval_of(rate: u32) -> Duration {
    Duration::from_secs_f64(1.0 / f64::from(rate))
}

fn budget_of(level: usize) -> Duration {
    interval_of(RATES[level]).mul_f64(BUDGET_SHARE)
}

/// The paint rate and the run lengths that move it.
#[derive(Debug, Default)]
pub struct FrameGovernor {
    level: usize,
    slow: u32,
    good: u32,
    last_paint: Option<Instant>,
}

impl FrameGovernor {
    /// Frames a second the viewport paints at now.
    pub fn rate(&self) -> u32 {
        RATES[self.level]
    }

    /// Time between paints now.
    pub fn interval(&self) -> Duration {
        interval_of(self.rate())
    }

    /// Whether a paint is due at `now`; a paint that comes early (an input
    /// woke the loop) reuses the last frame.
    pub fn due(&self, now: Instant) -> bool {
        self.last_paint
            .is_none_or(|last| now.saturating_duration_since(last) >= self.interval().mul_f64(0.9))
    }

    /// A fresh frame was painted at `now`.
    pub fn painted(&mut self, now: Instant) {
        self.last_paint = Some(now);
    }

    /// Drawing and flushing a fresh frame took `cost`.
    pub fn record(&mut self, cost: Duration) {
        if cost > budget_of(self.level) {
            self.good = 0;
            self.slow += 1;
            if self.slow >= SLOW_FRAMES && self.level + 1 < RATES.len() {
                self.level += 1;
                self.slow = 0;
            }
            return;
        }
        self.slow = 0;
        if self.level == 0 || cost > budget_of(self.level - 1) {
            self.good = 0;
            return;
        }
        self.good += 1;
        if self.good >= GOOD_FRAMES {
            self.level -= 1;
            self.good = 0;
        }
    }
}

#[cfg(test)]
#[path = "governor_tests.rs"]
mod tests;
