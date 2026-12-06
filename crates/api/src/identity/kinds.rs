use super::*;

/// Which identity or sequence space refused to advance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdentityKind {
    /// Slot worker incarnations ([`SlotKeyMinter`]).
    Slot,
    /// Session epochs within one slot ([`SessionKey::next`]).
    SessionEpoch,
    /// Operator runs within one slot ([`RunKey::next_run`]).
    Run,
    /// Execution generations within one run ([`ExecutionId::next_generation`]).
    ExecutionGeneration,
    /// Host-minted request ids ([`RequestIdMinter`]).
    HostRequest,
    /// Publication sequences ([`Publication::publish`]).
    PublishSequence,
}

impl IdentityKind {
    /// Stable lower-case label for logs and errors.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Slot => "slot",
            Self::SessionEpoch => "session epoch",
            Self::Run => "run",
            Self::ExecutionGeneration => "execution generation",
            Self::HostRequest => "host request",
            Self::PublishSequence => "publication sequence",
        }
    }
}

impl fmt::Display for IdentityKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// The namespace a [`RequestId`] was minted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RequestNamespace {
    /// Isolate-minted: the adapter `Handle`, unique per run (§25 R5-1.2).
    Isolate,
    /// Host-minted: native cards, host-originated sessions and background
    /// work; unique within the process incarnation (§26 §2.2).
    Host,
}

impl fmt::Display for RequestNamespace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Isolate => "isolate",
            Self::Host => "host",
        })
    }
}

/// Why an identity could not be minted, advanced or composed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum IdentityError {
    /// The space has no unused value left; it never wraps or reuses.
    #[error("{0} identity space exhausted: refusing to reuse a generation")]
    Exhausted(IdentityKind),
    /// A raw request id does not lie in the namespace it was claimed for.
    #[error("request id {raw} is outside the {namespace} namespace")]
    OutOfNamespace {
        /// The offending raw value.
        raw: u64,
        /// The namespace the caller claimed.
        namespace: RequestNamespace,
    },
    /// An isolate-minted request id is unique only within its run, so a work
    /// identity correlating one must name that run or execution.
    #[error("an isolate-minted request id needs a run or execution scope")]
    IsolateRequestWithoutRun,
    /// A job id must be host-minted: only the host namespace is unique within
    /// the process incarnation (§26 §2.2), so an isolate-minted id, unique
    /// only per run, names no job.
    #[error("request id {raw} is isolate-minted and cannot name a job")]
    JobIdNotHostMinted {
        /// The offending raw value.
        raw: u64,
    },
}

pub(crate) fn checked_next(kind: IdentityKind, value: u64) -> Result<u64, IdentityError> {
    value.checked_add(1).ok_or(IdentityError::Exhausted(kind))
}

/// Mint the value after `last`, refusing on overflow. `last` holds the last
/// value minted, so the whole space up to `u64::MAX` is usable.
pub(crate) fn mint_atomic(
    kind: IdentityKind,
    last: &AtomicU64,
) -> Result<NonZeroU64, IdentityError> {
    let previous = last
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |last| {
            last.checked_add(1)
        })
        .map_err(|_| IdentityError::Exhausted(kind))?;
    NonZeroU64::new(previous.wrapping_add(1)).ok_or(IdentityError::Exhausted(kind))
}
