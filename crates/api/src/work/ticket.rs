use super::*;

/// Identity-bound ticket returned by a successful submit, typed by the family
/// spec `F` it was submitted under. The service mints tickets; composing one by
/// hand grants nothing. The service records each spec's `TypeId`, so operations
/// under another spec type (even one with the same family) return `StaleIdentity`.
pub struct WorkTicket<F: WorkFamilySpec> {
    identity: WorkIdentity,
    revision: InputRevision,
    family: PhantomData<fn() -> F>,
}

impl<F: WorkFamilySpec> WorkTicket<F> {
    /// Compose a ticket. Nested identities must already agree on
    /// [`WorkIdentity`].
    pub const fn new(identity: WorkIdentity, revision: InputRevision) -> Self {
        Self {
            identity,
            revision,
            family: PhantomData,
        }
    }

    /// Job correlation envelope.
    pub const fn identity(self) -> WorkIdentity {
        self.identity
    }

    /// Registered family.
    pub const fn family(self) -> WorkFamily {
        F::FAMILY
    }

    /// Input revision.
    pub const fn revision(self) -> InputRevision {
        self.revision
    }

    /// Host-minted job id.
    pub const fn job(self) -> RequestId {
        self.identity.job()
    }

    /// Originating scope.
    pub const fn scope(self) -> Scope {
        self.identity.scope()
    }
}

impl<F: WorkFamilySpec> Clone for WorkTicket<F> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<F: WorkFamilySpec> Copy for WorkTicket<F> {}

impl<F: WorkFamilySpec> PartialEq for WorkTicket<F> {
    fn eq(&self, other: &Self) -> bool {
        self.identity == other.identity && self.revision == other.revision
    }
}

impl<F: WorkFamilySpec> Eq for WorkTicket<F> {}

impl<F: WorkFamilySpec> Hash for WorkTicket<F> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.identity.hash(state);
        self.revision.hash(state);
    }
}

impl<F: WorkFamilySpec> fmt::Debug for WorkTicket<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkTicket")
            .field("identity", &self.identity)
            .field("family", &F::FAMILY)
            .field("revision", &self.revision)
            .finish()
    }
}

/// Checked upper bound reserved at submit: retained input/state, peak scratch,
/// terminal/result bytes and operation handles. Immutable backing leases stay
/// charged in their owner ledger, not copied per job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WorkCharge {
    input_bytes: usize,
    scratch_bytes: usize,
    result_bytes: usize,
    operation_handles: u32,
}

impl WorkCharge {
    /// A charge of the four bounded quantities.
    pub const fn new(
        input_bytes: usize,
        scratch_bytes: usize,
        result_bytes: usize,
        operation_handles: u32,
    ) -> Self {
        Self {
            input_bytes,
            scratch_bytes,
            result_bytes,
            operation_handles,
        }
    }

    /// Input/state bytes.
    pub const fn input_bytes(self) -> usize {
        self.input_bytes
    }

    /// Peak scratch bytes.
    pub const fn scratch_bytes(self) -> usize {
        self.scratch_bytes
    }

    /// Terminal/result bytes.
    pub const fn result_bytes(self) -> usize {
        self.result_bytes
    }

    /// Operation handles; close before yielding.
    pub const fn operation_handles(self) -> u32 {
        self.operation_handles
    }

    /// Bytes counted against the ledger (input + scratch + result), or
    /// `None` when the sum cannot be represented: such a charge is refused
    /// with [`SubmissionRefusal::InvalidArgument`], never saturated.
    pub const fn total_bytes(self) -> Option<usize> {
        match self.input_bytes.checked_add(self.scratch_bytes) {
            Some(partial) => partial.checked_add(self.result_bytes),
            None => None,
        }
    }
}

/// Finite shared job and handle bounds, plus a bounded-family byte cap.
/// Declared-only families retain checked custody accounting without consuming
/// that byte cap. Their domain-specific per-job bounds still apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmissionBounds {
    max_jobs: NonZeroUsize,
    max_bytes: NonZeroUsize,
    max_handles: NonZeroU32,
}

impl AdmissionBounds {
    /// Finite, nonzero job/byte/handle caps.
    pub const fn new(
        max_jobs: NonZeroUsize,
        max_bytes: NonZeroUsize,
        max_handles: NonZeroU32,
    ) -> Self {
        Self {
            max_jobs,
            max_bytes,
            max_handles,
        }
    }

    /// Job-slot cap (queued + executing + yielded + unconsumed terminal).
    pub const fn max_jobs(self) -> NonZeroUsize {
        self.max_jobs
    }

    /// Byte cap for bounded families, including yielded and terminal custody.
    pub const fn max_bytes(self) -> NonZeroUsize {
        self.max_bytes
    }

    /// Operation-handle cap.
    pub const fn max_handles(self) -> NonZeroU32 {
        self.max_handles
    }
}

/// Why [`WorkAdmission::try_submit`] refused. Full is temporary capacity.
/// Unavailable means process restart. Neither is accepted, queued elsewhere
/// or completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SubmissionRefusal {
    /// Temporary capacity pressure: retry after a capacity notice or a
    /// later ordinary demand turn. Not Unavailable.
    #[error("work admission full")]
    Full,
    /// The service is stopping; no new job is accepted.
    #[error("work admission stopping")]
    Stopping,
    /// The OS refused this request's thread. No job was accepted or lost.
    #[error("work admission could not start the request thread")]
    ThreadStartFailed,
    /// The identity, or the conditions ledger it was checked against,
    /// belongs to another process incarnation.
    #[error("work admission invalid authority")]
    InvalidAuthority,
    /// The request cannot be represented: a duplicate or reused job id, a
    /// job id outside the host namespace, or a charge whose sum cannot be
    /// represented.
    #[error("work admission invalid argument")]
    InvalidArgument,
    /// Process-level [`crate::process_condition::ProcessServiceCode::WorkAdmissionUnavailable`].
    #[error("work admission unavailable: {}", .0.operator_text())]
    Unavailable(UnavailableRefusal),
}

/// A refused submission. The job is returned to the caller with the refusal.
#[derive(Debug)]
pub struct Refused<J> {
    refusal: SubmissionRefusal,
    job: J,
}

impl<J> Refused<J> {
    /// Hand `job` back with `refusal`.
    pub const fn new(refusal: SubmissionRefusal, job: J) -> Self {
        Self { refusal, job }
    }

    /// Why.
    pub const fn refusal(&self) -> SubmissionRefusal {
        self.refusal
    }

    /// The job, still the caller's.
    pub const fn job(&self) -> &J {
        &self.job
    }

    /// Take the job back.
    pub fn into_job(self) -> J {
        self.job
    }

    /// The refusal and the job.
    pub fn into_parts(self) -> (SubmissionRefusal, J) {
        (self.refusal, self.job)
    }
}

/// Accepted-job state: `Queued → Executing → Yielded → Executing`, then
/// exactly one terminal. Yielded is a resumable cursor, not cancellation,
/// not operator-run pause, not restart from the first phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JobState {
    /// Accepted, not yet executing.
    Queued,
    /// The worker is inside a slice.
    Executing,
    /// The worker owns a resumable cursor; the job is eligible for later
    /// dispatch.
    Yielded,
}

/// Finite slice allowance: nonzero units and an absolute monotonic deadline.
/// The deadline is checked against the live [`MonotonicClock`], not a snapshot
/// taken at slice start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SliceBudget {
    units: NonZeroU32,
    deadline: Deadline,
}

impl SliceBudget {
    /// A finite slice.
    pub const fn new(units: NonZeroU32, deadline: Deadline) -> Self {
        Self { units, deadline }
    }

    /// Work-unit allowance for this invocation.
    pub const fn units(self) -> NonZeroU32 {
        self.units
    }

    /// Absolute monotonic slice deadline.
    pub const fn deadline(self) -> Deadline {
        self.deadline
    }
}

/// Checkpoint result. A job must honour it; calling checkpoint and
/// ignoring Yield is not cooperation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checkpoint {
    /// Perform at most one more declared unit, then checkpoint again.
    Continue,
    /// Save the next cursor and return [`StepOutcome::Yielded`] before
    /// another unit.
    Yield,
    /// Stop new work and enter the cancellation terminal path. Cleanup
    /// itself stays bounded.
    Cancel(Cancellation),
}

/// Outcome of one [`CooperativeJob::step`].
#[derive(Debug, PartialEq, Eq)]
pub enum StepOutcome<R, E> {
    /// Cursor saved; eligible for later dispatch.
    Yielded,
    /// Family result. Domain outcomes such as NoPath stay in `R`.
    Completed(R),
    /// Family error.
    Failed(E),
}
