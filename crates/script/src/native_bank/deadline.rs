//! The observed-tick deadline every bank wait arms.

use std::num::NonZeroU64;

/// The observed tick at which a bank wait gives up. It counts observed game
/// ticks only (operator 2026-10-19, `AGENTS.md` content-timed waits): no
/// elapsed-time floor and no wall clock. Every wait checks the awaited state
/// before its deadline, so a response that arrives with the tick that
/// reaches the deadline still settles the wait.
#[derive(Clone, Copy)]
pub(super) struct BankDeadline {
    observed_tick: NonZeroU64,
}

impl BankDeadline {
    /// `tick_limit` observed ticks after `start_tick`.
    pub(super) fn after(start_tick: u64, tick_limit: u64) -> Self {
        Self {
            observed_tick: NonZeroU64::new(start_tick.saturating_add(tick_limit).max(1))
                .expect("bank tick deadline is positive"),
        }
    }

    pub(super) fn reached(self, tick: u64) -> bool {
        tick >= self.observed_tick.get()
    }
}
