//! Tick policy: off-reasons, cycle statistics and the verdict window.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OffReason {
    UnstableTiming,
    ContentRefusal,
    MembersOnlyArm,
    NoArmSupply,
    NoGain,
    NoDelayVariable,
    NotInRelease,
}

impl OffReason {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::UnstableTiming => "unstable-timing",
            Self::ContentRefusal => "content-refusal",
            Self::MembersOnlyArm => "members-only-arm",
            Self::NoArmSupply => "no-arm-supply",
            Self::NoGain => "no-gain",
            Self::NoDelayVariable => "no-delay-variable",
            Self::NotInRelease => "not-in-release",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Verified,
    Slip,
    Lost,
    Unobserved,
    Delayed,
    Paused,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CycleReason {
    OnSchedule,
    LateBatch,
    LateAct,
    LateRoll,
    HostRefused,
    LoneOpener,
    NoLanding,
    ActFailed,
    Fletch,
    MissingRoll,
    SkippedEdge,
    Delayed,
    Paused,
    ContentRefusal,
    PredictedRoll,
    BoundedRoll,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CycleDiagnostic {
    pub(crate) sequence: u32,
    pub(crate) verdict: Option<Verdict>,
    pub(crate) reason: Option<CycleReason>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CycleStats {
    pub verified: u32,
    pub slipped: u32,
    pub lost: u32,
    pub unobserved: u32,
    pub delayed: u32,
    pub paused: u32,
    pub wire_events: u32,
    pub fallback_clicks: u32,
    pub fallback_failed: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OffUntil {
    pub(super) reason: OffReason,
    pub(super) tick: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TickPolicy {
    pub(super) verdicts: u32,
    pub(super) verdict_count: u8,
    pub(super) cycles: u32,
    pub(super) trips: u8,
    pub(super) off_until: Option<OffUntil>,
    pub(super) stats: CycleStats,
    pub(super) last_cycle_ticks: Option<u32>,
    pub(super) diagnostic: CycleDiagnostic,
}

impl TickPolicy {
    pub(crate) fn stats(&self) -> CycleStats {
        self.stats
    }

    pub(crate) const fn last_cycle_ticks(&self) -> Option<u32> {
        self.last_cycle_ticks
    }

    pub(crate) const fn diagnostic(&self) -> CycleDiagnostic {
        self.diagnostic
    }

    pub(crate) const fn cycles(&self) -> u32 {
        self.cycles
    }

    pub(crate) const fn off_reason(&self) -> Option<OffReason> {
        match self.off_until {
            Some(off) => Some(off.reason),
            None => None,
        }
    }

    pub(crate) const fn off_until(&self) -> Option<u64> {
        match self.off_until {
            Some(off) => Some(off.tick),
            None => None,
        }
    }

    /// Disable the technique for the rest of the run for an applicability or content reason.
    pub(crate) fn disable(&mut self, reason: OffReason) {
        self.off_until = Some(OffUntil {
            reason,
            tick: u64::MAX,
        });
    }

    pub(super) fn refresh_off(&mut self, tick: u64) -> Option<OffReason> {
        let off = self.off_until?;
        if off.tick != u64::MAX && tick >= off.tick {
            self.off_until = None;
            None
        } else {
            Some(off.reason)
        }
    }

    pub(super) fn add_wire_events(&mut self, events: u8) {
        self.stats.wire_events = self.stats.wire_events.saturating_add(u32::from(events));
    }

    pub(super) fn record(
        &mut self,
        verdict: Verdict,
        reason: CycleReason,
        tick: u64,
        cycle_ticks: Option<u32>,
    ) {
        self.diagnostic.sequence = self.diagnostic.sequence.saturating_add(1);
        self.diagnostic.verdict = Some(verdict);
        self.diagnostic.reason = Some(reason);
        if matches!(verdict, Verdict::Verified | Verdict::Unobserved) {
            self.last_cycle_ticks = cycle_ticks;
        }

        match verdict {
            Verdict::Verified => {
                self.stats.verified = self.stats.verified.saturating_add(1);
                self.push_verdict(1, tick);
            }
            Verdict::Slip => {
                self.stats.slipped = self.stats.slipped.saturating_add(1);
                self.push_verdict(2, tick);
            }
            Verdict::Lost => {
                self.stats.lost = self.stats.lost.saturating_add(1);
                self.push_verdict(3, tick);
            }
            Verdict::Unobserved => {
                self.stats.unobserved = self.stats.unobserved.saturating_add(1);
            }
            Verdict::Delayed => {
                self.stats.delayed = self.stats.delayed.saturating_add(1);
            }
            Verdict::Paused => {
                self.stats.paused = self.stats.paused.saturating_add(1);
            }
        }
    }

    pub(super) fn push_verdict(&mut self, code: u32, tick: u64) {
        self.verdicts = ((self.verdicts << 2) | code) & VERDICT_MASK;
        self.verdict_count = self.verdict_count.saturating_add(1).min(VERDICT_WINDOW);

        let mut slips = 0;
        let mut lost = 0;
        for index in 0..self.verdict_count {
            match (self.verdicts >> (u32::from(index) * 2)) & 0b11 {
                2 => slips += 1,
                3 => lost += 1,
                _ => {}
            }
        }
        if slips < 3 && lost < 2 {
            return;
        }

        let trip = self.trips.saturating_add(1);
        self.trips = trip;
        let cooldown = match trip {
            1 => tick.saturating_add(80),
            2 => tick.saturating_add(160),
            _ => u64::MAX,
        };
        self.off_until = Some(OffUntil {
            reason: OffReason::UnstableTiming,
            tick: cooldown,
        });
        self.verdicts = 0;
        self.verdict_count = 0;
    }
}
