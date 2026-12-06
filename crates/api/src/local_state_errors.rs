//! Local-state refusal classification: why a neutral value was refused before
//! admission, why a durable write failed after admission, and the neutral code
//! that carries both.

use crate::bank_memory::HintRowsError;
use crate::process_condition::{ProcessServiceCode, Recoverability};

use super::{LocalStateDomain, StoreVersion};

/// Why a neutral value was refused, before admission. Every field is
/// bounded: no free text ever drives a classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum ValidationReason {
    /// A required name or key is empty.
    #[error("empty name")]
    Empty,
    /// A name, key or value exceeds its bound.
    #[error("value too long")]
    TooLong,
    /// A name or key carries a byte outside its alphabet.
    #[error("unsafe characters")]
    BadChars,
    /// A document's schema or content marker is not the frozen one.
    #[error("schema mismatch")]
    Schema,
    /// A document carries another account, profile or scope.
    #[error("identity mismatch")]
    Identity,
    /// More rows than the domain cap.
    #[error("too many rows")]
    TooManyRows,
    /// A row count that is not positive.
    #[error("non-positive count")]
    NonPositiveCount,
    /// Row ids out of order.
    #[error("ids out of order")]
    Unsorted,
    /// A duplicate row id.
    #[error("duplicate id")]
    DuplicateId,
}

impl From<HintRowsError> for ValidationReason {
    fn from(error: HintRowsError) -> Self {
        match error {
            HintRowsError::TooManyRows => ValidationReason::TooManyRows,
            HintRowsError::NonPositiveCount => ValidationReason::NonPositiveCount,
            HintRowsError::Unsorted => ValidationReason::Unsorted,
            HintRowsError::DuplicateId => ValidationReason::DuplicateId,
        }
    }
}

/// Why a durable write failed after admission. The store stays visible and dirty
/// and is never silently overwritten. Bad input is refused before staging as a
/// [`ValidationReason`], not here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum FailureReason {
    /// The store or journal reported an I/O error.
    #[error("store I/O error")]
    Io,
    /// The committed document's schema or import version is not the frozen
    /// one.
    #[error("unusable schema in the durable store")]
    Schema,
    /// The file uses a saved-data shape older than the supported 0.2.8 format.
    #[error("saved data is in a format from before 0.2.8")]
    UnsupportedSavedFormat,
    /// The staged write carried another account, profile or scope.
    #[error("identity mismatch in the staged write")]
    Identity,
    /// The store is dirty from an earlier conflict or crash and an explicit
    /// recovery has not run.
    #[error("dirty store")]
    Dirty,
    /// A checksum or import-ledger check failed after commit began.
    #[error("checksum failure")]
    Checksum,
}

impl FailureReason {
    /// Every failure reason, for exhaustive checks.
    pub const ALL: [FailureReason; 6] = [
        FailureReason::Io,
        FailureReason::Schema,
        FailureReason::UnsupportedSavedFormat,
        FailureReason::Identity,
        FailureReason::Dirty,
        FailureReason::Checksum,
    ];
}

/// The neutral classification of a local-state refusal or failure. Scripts and
/// reports match on this instead of text. All fields are bounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum ErrorCode {
    /// The submission was refused before admission: fix the input, never
    /// restart the process for it.
    #[error("invalid {domain} value: {reason}")]
    Validation {
        /// The domain that refused the value.
        domain: LocalStateDomain,
        /// Why.
        reason: ValidationReason,
    },
    /// An expected-version write lost: another writer committed first.
    /// Retry against the found version.
    #[error("version conflict: expected {expected}, found {found}")]
    Conflict {
        /// The version the submission was written against.
        expected: StoreVersion,
        /// The version that is actually current.
        found: StoreVersion,
    },
    /// The cache is still hydrating (cold start, import or readback
    /// pending): retry on a later turn, never read the disk on a tick.
    #[error("{domain} is not ready")]
    NotReady {
        /// The domain that is still hydrating.
        domain: LocalStateDomain,
    },
    /// A bounded submission was refused for capacity: retry after a capacity
    /// notification or a later ordinary demand turn. Acceptance is never
    /// durability.
    #[error("{domain} is busy")]
    Busy {
        /// The domain that refused the submission.
        domain: LocalStateDomain,
    },
    /// A post-admission durable failure: the store failed an admitted write. It
    /// stays visible and dirty until an explicit recovery runs; it is neither a
    /// silent overwrite nor a process outage. A superseded submission is not a
    /// failure: it settles as `Settlement::Cancelled` with
    /// [`Cancellation::Superseded`](crate::identity::Cancellation::Superseded).
    #[error("durable {domain} failure: {reason}")]
    Failed {
        /// The domain whose write failed.
        domain: LocalStateDomain,
        /// Why the store failed it. Bounded: no free text ever drives a
        /// classification.
        reason: FailureReason,
    },
    /// A process service is unavailable. Retries do not restore it; only a process
    /// restart does. The operator text is [`ProcessServiceCode::operator_text`].
    #[error("{0}")]
    ProcessService(ProcessServiceCode),
}

impl From<ProcessServiceCode> for ErrorCode {
    fn from(code: ProcessServiceCode) -> Self {
        ErrorCode::ProcessService(code)
    }
}

impl ErrorCode {
    /// How a refusal or failure recovers. Process-service codes are
    /// [`RestartRequired`](Recoverability::RestartRequired); `Busy` is
    /// [`TransientCapacity`](Recoverability::TransientCapacity). The rest are neither:
    /// fix bad input, retry a conflict against `found`, retry a cold domain once
    /// ready, or run explicit recovery after a durable failure.
    pub const fn recoverability(self) -> Option<Recoverability> {
        match self {
            ErrorCode::ProcessService(_) => Some(Recoverability::RestartRequired),
            ErrorCode::Busy { .. } => Some(Recoverability::TransientCapacity),
            ErrorCode::Validation { .. }
            | ErrorCode::Conflict { .. }
            | ErrorCode::NotReady { .. }
            | ErrorCode::Failed { .. } => None,
        }
    }

    /// The domain this code concerns, if it concerns one domain.
    pub const fn domain(self) -> Option<LocalStateDomain> {
        match self {
            ErrorCode::Validation { domain, .. }
            | ErrorCode::NotReady { domain }
            | ErrorCode::Busy { domain }
            | ErrorCode::Failed { domain, .. } => Some(domain),
            ErrorCode::Conflict { .. } | ErrorCode::ProcessService(_) => None,
        }
    }

    /// The operator text for a process-service code, or `None` for domain codes.
    pub const fn operator_text(self) -> Option<&'static str> {
        match self {
            ErrorCode::ProcessService(code) => Some(code.operator_text()),
            _ => None,
        }
    }
}
