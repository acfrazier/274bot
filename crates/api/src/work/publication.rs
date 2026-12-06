use super::*;

/// Bounded, replaceable progress snapshot. Sequence increases within the same
/// job; totals may be absent. Progress is not an acknowledgement or terminal.
/// Non-replaceable domain facts use their own receipt/event protocol.
///
/// [`Clone`] is needed to copy the snapshot into a [`crate::identity::Publication`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkProgress {
    identity: WorkIdentity,
    sequence: u64,
    phase: u16,
    completed: u32,
    total: Option<u32>,
}

impl WorkProgress {
    /// A progress snapshot. `sequence` must increase for later snapshots
    /// of the same job.
    pub const fn new(
        identity: WorkIdentity,
        sequence: u64,
        phase: u16,
        completed: u32,
        total: Option<u32>,
    ) -> Self {
        Self {
            identity,
            sequence,
            phase,
            completed,
            total,
        }
    }

    /// Job identity.
    pub const fn identity(&self) -> WorkIdentity {
        self.identity
    }

    /// Sequence within this job.
    pub const fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Family-defined phase.
    pub const fn phase(&self) -> u16 {
        self.phase
    }

    /// Completed units of `total`, if known.
    pub const fn completed(&self) -> u32 {
        self.completed
    }

    /// Total units, or `None` when unknown.
    pub const fn total(&self) -> Option<u32> {
        self.total
    }
}

/// Capacity snapshot published before a capacity notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkCapacity {
    jobs: usize,
    bytes: usize,
    handles: u32,
}

impl WorkCapacity {
    /// Empty ledger.
    pub const EMPTY: Self = Self {
        jobs: 0,
        bytes: 0,
        handles: 0,
    };

    /// A snapshot of occupied slots, bytes and handles.
    pub const fn new(jobs: usize, bytes: usize, handles: u32) -> Self {
        Self {
            jobs,
            bytes,
            handles,
        }
    }

    /// Occupied job slots.
    pub const fn jobs(self) -> usize {
        self.jobs
    }

    /// All declared custody bytes, including families without a global byte cap.
    pub const fn bytes(self) -> usize {
        self.bytes
    }

    /// Occupied handles.
    pub const fn handles(self) -> u32 {
        self.handles
    }
}

/// The three service publications: capacity (every admission and release), the
/// latest progress snapshot, and the identity of the job whose terminal was most
/// recently published. Each publishes its state before notifying; a reader woken
/// by a notice reads that sequence or a later one.
#[derive(Debug)]
pub struct WorkPublications {
    capacity: Publication<WorkCapacity>,
    progress: Publication<Option<WorkProgress>>,
    terminal: Publication<Option<WorkIdentity>>,
}

impl WorkPublications {
    /// Empty publications for `scope`.
    pub fn new(scope: Scope) -> Self {
        Self {
            capacity: Publication::new(scope, WorkCapacity::EMPTY),
            progress: Publication::new(scope, None),
            terminal: Publication::new(scope, None),
        }
    }

    /// Occupied capacity after the latest admission or release.
    pub const fn capacity(&self) -> &Publication<WorkCapacity> {
        &self.capacity
    }

    /// The latest progress snapshot of any job.
    pub const fn progress(&self) -> &Publication<Option<WorkProgress>> {
        &self.progress
    }

    /// The job whose terminal was most recently published.
    pub const fn terminal(&self) -> &Publication<Option<WorkIdentity>> {
        &self.terminal
    }
}
