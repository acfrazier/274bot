use super::*;

/// What may survive a yield. Forbidden items fail the job with a typed
/// cooperation violation; they are not silently kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ForbiddenRetain {
    /// A queue/UI/slot mutex guard.
    QueueMutexGuard,
    /// A mutable Client/world/script/UI borrow.
    ClientBorrow,
    /// A frame/render-workspace lease.
    FrameLease,
    /// A JavaScript engine handle.
    JsHandle,
    /// A live store transaction.
    StoreTransaction,
    /// A borrowed step context or stack reference.
    StepContextBorrow,
    /// A live operation file handle.
    LiveFileHandle,
    /// Responsibility for another owner's resource, including
    /// thread-bound [`crate::selected::FamilyPreparation`].
    OtherOwnerResource,
}

/// Allowed retained state across a yield.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AllowedRetain {
    /// Owned cursor/counter.
    Cursor,
    /// Bounded job-private scratch.
    Scratch,
    /// Immutable input/result lease.
    ImmutableLease,
    /// Typed identity/revision.
    Identity,
    /// Cancellation state.
    CancellationState,
    /// Path/checkpoint receipt for a partial on-disk artifact.
    CheckpointReceipt,
}

/// What the job still holds when it returns Yielded. All retained bytes
/// stay charged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RetainedState {
    forbidden: Option<ForbiddenRetain>,
    bytes: usize,
}

impl RetainedState {
    /// No forbidden items; `bytes` remain charged.
    pub const fn clean(bytes: usize) -> Self {
        Self {
            forbidden: None,
            bytes,
        }
    }

    /// A forbidden retain; the protocol fails the job.
    pub const fn forbidden(kind: ForbiddenRetain) -> Self {
        Self {
            forbidden: Some(kind),
            bytes: 0,
        }
    }

    /// Forbidden item, if any.
    pub const fn forbidden_item(self) -> Option<ForbiddenRetain> {
        self.forbidden
    }

    /// Retained bytes still charged.
    pub const fn bytes(self) -> usize {
        self.bytes
    }
}

/// A typed cooperation violation. It fails that job; it does not silently
/// monopolise another slice. A worker that never returns uses
/// [`crate::process_condition::ProcessServiceCode::WorkAdmissionUnavailable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum CooperativeViolation {
    /// Yielded state carried a prohibited guard/borrow/handle.
    #[error("cooperative job retained forbidden state {0:?}")]
    ForbiddenRetain(ForbiddenRetain),
    /// Units beyond the slice allowance.
    #[error("cooperative job exceeded its slice allowance")]
    UnboundedSlice,
    /// Checkpoint returned Yield and the job started another unit.
    #[error("cooperative job ignored checkpoint Yield")]
    IgnoredYield,
    /// Retained bytes exceeded the reserved charge.
    #[error("cooperative job retained more than its charge")]
    ChargeExceeded,
}

/// Error side of a job terminal: family error, a contained internal failure,
/// cooperation, or the process-unavailable failure of an accepted job.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JobError<E: fmt::Debug + std::error::Error> {
    /// Family-typed error.
    #[error(transparent)]
    Family(E),
    /// A returned job panic was caught and contained by its worker.
    #[error("background work job failed internally")]
    FailedInternally,
    /// The step violated the cooperative bound.
    #[error(transparent)]
    Cooperation(CooperativeViolation),
    /// Accepted job settled because WorkAdmission became unavailable.
    #[error("{}", .0.operator_text())]
    Unavailable(UnavailableTerminal),
}

/// The terminal of a job submitted under family `F`: its typed result or
/// its [`JobError`].
pub type JobSettlement<F> =
    Settlement<<F as WorkFamilySpec>::Output, JobError<<F as WorkFamilySpec>::Error>>;

/// Immediate result of cancel. `Requested` is not proof the worker returned or
/// released resources. Not an [`std::error::Error`]: `Requested` is a success path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    /// Revocation recorded; the service will not publish a late success.
    Requested,
    /// A terminal was already published; cancellation cannot rewrite it.
    AlreadyTerminal,
    /// Unknown or disagreeing identity/revision.
    StaleIdentity,
}

/// Ledger/protocol error. Used instead of [`CancelOutcome`] as an `Err`
/// type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LedgerError {
    /// Unknown or disagreeing identity/family/revision.
    #[error("work identity is stale or unknown")]
    StaleIdentity,
    /// A terminal was already published (an intent's cancellation selected
    /// first counts: see [`WorkerCustody::fail_unavailable`]).
    #[error("job already has a terminal")]
    AlreadyTerminal,
    /// The worker has not returned, so credit stays charged.
    #[error("worker has not returned")]
    WorkerNotReturned,
    /// Condition is not `WorkAdmissionUnavailable` for this incarnation.
    #[error("condition is not WorkAdmissionUnavailable for this ledger incarnation")]
    WrongCondition,
    /// Nothing has been published yet.
    #[error("terminal not published")]
    NotPublished,
    /// The terminal was already consumed.
    #[error("terminal already consumed")]
    AlreadyConsumed,
    /// A publication sequence could not advance.
    #[error("publication sequence exhausted")]
    SequenceExhausted,
}
