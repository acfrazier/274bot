//! The trade's eligible-tick clock: deadlines count only ticks on which the run was driven.
/// The trade's clock: observed game ticks (`EvidenceStamp::tick`, one per
/// `PLAYER_INFO`) on which the run was driven and the pair was ready. Every
/// deadline of the machine, the whole-trade budget, the phase waits and the
/// cleanup limits, is a value on this clock, so a hold spends none of them. The
/// published contract keeps a reserved phase through a transient guardian,
/// readiness or welcome hold and pauses its inactivity deadline
/// (`docs/api/script.md`, "Transient guardian, readiness, welcome and
/// same-session boundary holds retain a reserved phase"); only an explicit Pause
/// revokes the phase.
///
/// Two holds reach the machine in two ways. While the frame is ineligible
/// (`ActionContext::eligible`, set by a guardian, readiness or welcome hold)
/// `NativeActions::poll` does not call the machine at all, so those ticks show
/// only as a gap between two polls; the clock charges every tick of a gap. While
/// the pair broker answers `PairError::NotReady` (either account is held) the
/// machine is polled every tick, and the clock charges each such tick itself.
#[derive(Clone, Copy)]
pub(super) struct EligibleClock {
    last: u64,
    held: u64,
}
impl EligibleClock {
    pub(super) fn new(tick: u64) -> Self {
        Self {
            last: tick,
            held: 0,
        }
    }
    /// Record a poll at observed `tick`, `held` when the broker says `NotReady`;
    /// returns the clock reading. A repeat poll in one tick spends nothing.
    pub(super) fn observe(&mut self, tick: u64, held: bool) -> u64 {
        let gap = tick.saturating_sub(self.last);
        self.held += gap.saturating_sub(1) + u64::from(held && gap > 0);
        self.last = self.last.max(tick);
        self.now()
    }
    pub(super) fn now(&self) -> u64 {
        self.last - self.held
    }
}
