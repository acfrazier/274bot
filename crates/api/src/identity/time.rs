use super::*;

/// An absolute monotonic deadline. Never a relative timeout: every wait
/// re-checks the same instant after every wake (§20 L5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Deadline(Instant);

impl Deadline {
    /// A deadline at `instant`.
    pub const fn at(instant: Instant) -> Self {
        Self(instant)
    }

    /// A deadline `after` from `now`.
    pub fn after(now: Instant, after: Duration) -> Self {
        Self(now + after)
    }

    /// The instant.
    pub const fn instant(self) -> Instant {
        self.0
    }

    /// Whether `now` has reached the deadline.
    pub fn expired(self, now: Instant) -> bool {
        now >= self.0
    }

    /// Time left at `now`, zero once expired.
    pub fn remaining(self, now: Instant) -> Duration {
        self.0.saturating_duration_since(now)
    }

    /// The earlier of two deadlines.
    pub fn earlier(self, other: Self) -> Self {
        if other.0 < self.0 {
            other
        } else {
            self
        }
    }
}

/// Active-work time: time a run spent eligible to act. It does not advance
/// while the run is paused, held, not ready or in recovery, so family
/// deadlines measured in it are never spent by a hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ActiveTime(Duration);

impl ActiveTime {
    /// No active time yet.
    pub const ZERO: Self = Self(Duration::ZERO);

    /// The accumulated duration.
    pub const fn as_duration(self) -> Duration {
        self.0
    }

    /// This time plus `after`, saturating.
    pub fn saturating_add(self, after: Duration) -> Self {
        Self(self.0.saturating_add(after))
    }
}

/// The clock that produces [`ActiveTime`]: it accumulates monotonic time only
/// across spans its owner marked eligible.
#[derive(Debug, Default)]
pub struct ActiveClock {
    elapsed: Duration,
    eligible_since: Option<Instant>,
}

impl ActiveClock {
    /// A clock with no active time and no open span.
    pub const fn new() -> Self {
        Self {
            elapsed: Duration::ZERO,
            eligible_since: None,
        }
    }

    /// Record whether the run is eligible to act at `now`. An open eligible
    /// span closes and is banked when eligibility ends; a new span opens when
    /// it begins. Repeating the same state changes nothing.
    pub fn observe(&mut self, now: Instant, eligible: bool) {
        match (self.eligible_since, eligible) {
            (Some(since), false) => {
                self.elapsed += now.saturating_duration_since(since);
                self.eligible_since = None;
            }
            (None, true) => self.eligible_since = Some(now),
            _ => {}
        }
    }

    /// Active time at `now`: the banked spans plus the open one, if any.
    pub fn now(&self, now: Instant) -> ActiveTime {
        ActiveTime(
            self.elapsed
                + self
                    .eligible_since
                    .map_or(Duration::ZERO, |since| now.saturating_duration_since(since)),
        )
    }

    /// Whether an eligible span is open.
    pub const fn is_eligible(&self) -> bool {
        self.eligible_since.is_some()
    }
}

/// Monotonic time elapsed since this process incarnation's origin (§26 §3.1
/// `detected_at`). Not active-work time and not a wall-clock timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ProcessTime(Duration);

impl ProcessTime {
    /// The origin itself.
    pub const ZERO: Self = Self(Duration::ZERO);

    /// The elapsed duration.
    pub const fn as_duration(self) -> Duration {
        self.0
    }
}

/// The monotonic origin of a process incarnation, from which
/// [`ProcessTime`] is measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessOrigin(Instant);

impl ProcessOrigin {
    /// An origin at `instant`.
    pub const fn at(instant: Instant) -> Self {
        Self(instant)
    }

    /// An origin at the current instant.
    pub fn now() -> Self {
        Self(Instant::now())
    }

    /// Process time at `now`, zero for instants before the origin.
    pub fn elapsed(self, now: Instant) -> ProcessTime {
        ProcessTime(now.saturating_duration_since(self.0))
    }
}

/// Durable chronology: whole seconds since the Unix epoch, the only clock a
/// durable record may carry (today `slot_bank_memory::unix_now`). Never used
/// for deadlines or active time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DurableTimestamp(u64);

impl DurableTimestamp {
    /// A timestamp from whole seconds since the Unix epoch.
    pub const fn from_unix_seconds(seconds: u64) -> Self {
        Self(seconds)
    }

    /// A timestamp for `time`, or `None` before the epoch.
    pub fn from_system_time(time: SystemTime) -> Option<Self> {
        time.duration_since(UNIX_EPOCH)
            .ok()
            .map(|since| Self(since.as_secs()))
    }

    /// The current wall-clock timestamp; the epoch itself if the clock is
    /// set before it.
    pub fn now() -> Self {
        Self::from_system_time(SystemTime::now()).unwrap_or(Self(0))
    }

    /// Whole seconds since the Unix epoch.
    pub const fn unix_seconds(self) -> u64 {
        self.0
    }
}
