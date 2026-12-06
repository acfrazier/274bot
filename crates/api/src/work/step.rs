use super::*;

/// Monotonic clock read at every checkpoint. An `Instant` is a snapshot and
/// deliberately does not implement this trait, so a deadline cannot go stale
/// mid-slice.
pub trait MonotonicClock {
    /// Current monotonic instant.
    fn now(&self) -> Instant;
}

/// The process monotonic clock: every read is a fresh [`Instant::now`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SystemClock;

impl MonotonicClock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// A progress snapshot a job reported through
/// [`StepContext::publish_progress`]. The service stamps the identity and
/// sequence; the job never assigns either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgressReport {
    phase: u16,
    completed: u32,
    total: Option<u32>,
}

impl ProgressReport {
    /// Family phase index.
    pub const fn phase(self) -> u16 {
        self.phase
    }

    /// Completed units of `total`, if known.
    pub const fn completed(self) -> u32 {
        self.completed
    }

    /// Total units, or `None` when unknown.
    pub const fn total(self) -> Option<u32> {
        self.total
    }
}

/// Live cancellation read at every checkpoint. The service registers it after
/// its custody state selects it, so a revocation is seen at the next checkpoint
/// without waiting for the step to return. Custody stays authoritative; a
/// source only publishes that selection to the worker.
pub trait CancellationSource: Sync {
    /// The registered cancellation, if any.
    fn cancellation(&self) -> Option<Cancellation>;
}

/// Lock-free [`CancellationSource`]: an atomic holding the first registered
/// [`Cancellation`]. Registration is first-wins and idempotent.
#[derive(Debug, Default)]
pub struct SharedCancellation(AtomicU8);

impl SharedCancellation {
    const NONE: u8 = 0;

    /// No cancellation registered.
    pub const fn new() -> Self {
        Self(AtomicU8::new(Self::NONE))
    }

    /// Register `reason` unless a cancellation already stands; the standing
    /// one is returned as the error and is never replaced.
    pub fn register(&self, reason: Cancellation) -> Result<(), Cancellation> {
        match self.0.compare_exchange(
            Self::NONE,
            Self::encode(reason),
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => Ok(()),
            Err(standing) => Err(Self::decode(standing)
                .expect("a SharedCancellation holds only encoded cancellations")),
        }
    }

    const fn encode(reason: Cancellation) -> u8 {
        match reason {
            Cancellation::Operator => 1,
            Cancellation::Superseded => 2,
            Cancellation::ScopeInvalidated => 3,
            Cancellation::Shutdown => 4,
        }
    }

    const fn decode(code: u8) -> Option<Cancellation> {
        match code {
            1 => Some(Cancellation::Operator),
            2 => Some(Cancellation::Superseded),
            3 => Some(Cancellation::ScopeInvalidated),
            4 => Some(Cancellation::Shutdown),
            _ => None,
        }
    }
}

impl CancellationSource for SharedCancellation {
    fn cancellation(&self) -> Option<Cancellation> {
        Self::decode(self.0.load(Ordering::Acquire))
    }
}

/// Borrowed only for this `step` call; a job must not retain it across a yield.
/// `P` is the family's [`WorkFamilySpec::Phase`], so a job can only report its
/// own phases.
pub struct StepContext<'a, P: WorkPhase> {
    clock: &'a dyn MonotonicClock,
    deadline: Deadline,
    remaining_units: u32,
    allowance: u32,
    cancel: &'a dyn CancellationSource,
    units_this_slice: u32,
    yield_seen: bool,
    continued_after_yield: bool,
    progress: Option<ProgressReport>,
    phase: PhantomData<fn(P)>,
}

impl<'a, P: WorkPhase> StepContext<'a, P> {
    /// A context for one slice. `cancel` is the job's live revocation
    /// source, shared with the registering service; a revocation registered
    /// during the step is visible at the next checkpoint.
    pub fn new(
        clock: &'a dyn MonotonicClock,
        budget: SliceBudget,
        cancel: &'a dyn CancellationSource,
    ) -> Self {
        Self {
            clock,
            deadline: budget.deadline(),
            remaining_units: budget.units().get(),
            allowance: budget.units().get(),
            cancel,
            units_this_slice: 0,
            yield_seen: false,
            continued_after_yield: false,
            progress: None,
            phase: PhantomData,
        }
    }

    /// Observe cancellation (read live from the shared source), the clock,
    /// and the current slice budget.
    pub fn checkpoint(&mut self) -> Checkpoint {
        let decision = if let Some(reason) = self.cancel.cancellation() {
            Checkpoint::Cancel(reason)
        } else if self.deadline.expired(self.clock.now()) || self.remaining_units == 0 {
            Checkpoint::Yield
        } else {
            Checkpoint::Continue
        };
        if !matches!(decision, Checkpoint::Continue) {
            self.yield_seen = true;
        }
        decision
    }

    /// Consume one work unit from the allowance, then checkpoint.
    pub fn consume_unit(&mut self) -> Checkpoint {
        if self.yield_seen {
            self.continued_after_yield = true;
        }
        self.units_this_slice = self.units_this_slice.saturating_add(1);
        self.remaining_units = self.remaining_units.saturating_sub(1);
        self.checkpoint()
    }

    /// Report replaceable progress in this family's phases. The service stamps
    /// the identity and sequence and publishes the latest report when the slice
    /// returns; a later report in the same slice replaces an earlier one.
    /// Progress takes no terminal custody and is not an acknowledgement.
    pub fn publish_progress(&mut self, phase: P, completed: u32, total: Option<u32>) {
        self.progress = Some(ProgressReport {
            phase: phase.index(),
            completed,
            total,
        });
    }

    /// The latest report of this slice, for the service to stamp and
    /// publish.
    pub const fn reported_progress(&self) -> Option<ProgressReport> {
        self.progress
    }

    /// Units consumed during this invocation.
    pub const fn units_this_slice(&self) -> u32 {
        self.units_this_slice
    }

    /// Whether this invocation already saw Yield/Cancel and then did more
    /// work.
    pub const fn continued_after_yield(&self) -> bool {
        self.continued_after_yield
    }

    /// Whether this invocation consumed more units than the allowance.
    /// One unit per checkpoint holds by construction of [`Self::consume_unit`];
    /// this flags units beyond the allowance.
    pub const fn exceeded_allowance(&self) -> bool {
        self.units_this_slice > self.allowance
    }

    /// The clock's current instant.
    pub fn now(&self) -> Instant {
        self.clock.now()
    }

    /// The slice deadline.
    pub const fn deadline(&self) -> Deadline {
        self.deadline
    }
}

impl<P: WorkPhase> fmt::Debug for StepContext<'_, P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StepContext")
            .field("now", &self.clock.now())
            .field("deadline", &self.deadline)
            .field("remaining_units", &self.remaining_units)
            .field("units_this_slice", &self.units_this_slice)
            .field("progress", &self.progress)
            .finish_non_exhaustive()
    }
}
