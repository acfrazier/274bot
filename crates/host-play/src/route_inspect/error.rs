//! Error type for route inspection jobs.

#[derive(Debug, thiserror::Error)]
pub(super) enum InspectJobError {
    #[error("inspection retained-byte arithmetic overflowed")]
    ChargeOverflow,
    #[error("inspection retained-byte charge exceeds the 192 MiB endpoint bound")]
    ChargeLimit,
    #[error("inspection allocation was refused")]
    AllocationRefused,
    #[error("inspection search cursor rejected its bounded request")]
    SearchCursor,
    #[error("inspection search returned an unexpected outcome")]
    WrongOutcome,
}

impl From<std::collections::TryReserveError> for InspectJobError {
    fn from(_: std::collections::TryReserveError) -> Self {
        Self::AllocationRefused
    }
}
