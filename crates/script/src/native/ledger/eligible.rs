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

/// The host walk outcome the slot observed last: its sequence and its cancel
/// reason, packed in one word so the per-slot runtime keeps its size
/// (`s2b_admission_per_bot_layouts` pins `SlotScript`). The sequence uses
/// bits 0-62 (a 63-bit domain, `1..=WALK_OUTCOME_SEQ_MAX`) and the reason
/// uses bit 63. The host counts the sequence from 1 with a plain increment
/// and never wraps it, because readers compare sequences in order (the
/// manual takeover watermark uses `>=`). This relies on a lifetime
/// assumption: at one outcome per 600 ms tick, the count needs about 175
/// billion years to reach 2^63, so in practice the sequence never wraps and
/// never reaches bit 63. A sequence above the domain breaks the host
/// contract: debug builds panic, and release builds drop bit 63, so the
/// sequence never changes the reason.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ObservedWalkOutcome(u64);

impl ObservedWalkOutcome {
    const USER_INPUT: u64 = 1 << 63;

    pub fn new(seq: u64, cancel_reason: crate::native::WalkCancelReason) -> Self {
        debug_assert!(
            seq <= crate::native::WALK_OUTCOME_SEQ_MAX,
            "walk outcome sequence above WALK_OUTCOME_SEQ_MAX"
        );
        let reason = match cancel_reason {
            crate::native::WalkCancelReason::None => 0,
            crate::native::WalkCancelReason::UserInput => Self::USER_INPUT,
        };
        Self((seq & crate::native::WALK_OUTCOME_SEQ_MAX) | reason)
    }

    pub fn seq(self) -> u64 {
        self.0 & !Self::USER_INPUT
    }

    pub fn cancel_reason(self) -> crate::native::WalkCancelReason {
        if self.0 & Self::USER_INPUT == 0 {
            crate::native::WalkCancelReason::None
        } else {
            crate::native::WalkCancelReason::UserInput
        }
    }
}
