//! Eligible-tick accounting and observed walk outcomes.

/// The observed game ticks that elapsed while a run was eligible to act: the
/// tick-domain twin of [`ActiveClock`]. Pause, guardian hold, not-ready,
/// recovery hold and Blocked close the span, so the ticks that pass inside
/// one do not count. It counts every observed tick of an eligible span,
/// whether or not a machine polled on it, so a machine that polls rarely
/// reads the same count as one that polls every tick. It reads no clock
/// (`AGENTS.md` content-timed waits).
///
/// `last` is [`SPAN_CLOSED`] while the span is closed and [`SPAN_OPENED`]
/// from the open until the first frame of the span, which only sets the
/// baseline; the suspended gap before it is never counted.
#[derive(Debug)]
pub(crate) struct EligibleTicks {
    pub(super) banked: u64,
    pub(super) last: u64,
}

pub(super) const SPAN_CLOSED: u64 = u64::MAX;
pub(super) const SPAN_OPENED: u64 = u64::MAX - 1;

impl Default for EligibleTicks {
    fn default() -> Self {
        Self {
            banked: 0,
            last: SPAN_CLOSED,
        }
    }
}

impl EligibleTicks {
    /// An eligible span opens or closes. Repeating the state changes nothing.
    pub fn set_open(&mut self, open: bool) {
        match (self.last == SPAN_CLOSED, open) {
            (false, false) => self.last = SPAN_CLOSED,
            (true, true) => self.last = SPAN_OPENED,
            _ => {}
        }
    }

    /// One host frame on observed `tick`. A tick clock that moved back (a new
    /// session) counts nothing.
    pub fn observe(&mut self, tick: u64) {
        if self.last == SPAN_CLOSED {
            return;
        }
        if self.last != SPAN_OPENED {
            self.banked = self.banked.saturating_add(tick.saturating_sub(self.last));
        }
        self.last = tick.min(SPAN_OPENED - 1);
    }

    /// The eligible observed ticks banked so far.
    pub fn count(&self) -> u64 {
        self.banked
    }

    /// The eligible observed ticks through `tick`: those banked, and those of
    /// an open span since its last frame. A host pass that runs before this
    /// tick's script frame reads the count of its own tick with it.
    pub fn count_through(&self, tick: u64) -> u64 {
        match self.last {
            SPAN_CLOSED | SPAN_OPENED => self.banked,
            last => self.banked.saturating_add(tick.saturating_sub(last)),
        }
    }
}

/// The latest host walk-outcome sequence the slot observed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ObservedWalkOutcome(u64);

impl ObservedWalkOutcome {
    pub const fn new(seq: u64) -> Self {
        Self(seq)
    }

    pub const fn seq(self) -> u64 {
        self.0
    }
}
