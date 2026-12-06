//! Why a profile operation failed: the submission refusal and the profile
//! error's private causes.

/// Why a preparation job was not submitted.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct SubmitError {
    full: bool,
    message: String,
}

impl SubmitError {
    pub(super) fn full() -> Self {
        Self {
            full: true,
            message: "background work is full".into(),
        }
    }

    pub(super) fn refused(message: String) -> Self {
        Self {
            full: false,
            message,
        }
    }

    /// The shared worker is at capacity; submit again on a later frame.
    /// Otherwise the job was refused for good.
    pub fn is_full(&self) -> bool {
        self.full
    }
}

/// Why a server-profile operation failed: a fixed sentence, or the
/// operator-facing sentence the lower layer (`host-play`) reports. Callers
/// show it; the cause stays private.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error(transparent)]
pub struct ProfileError(pub(super) ProfileFault);

/// The cause of a [`ProfileError`].
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum ProfileFault {
    /// A profile is already bound; the revision cannot change.
    #[error("server profile is already bound; restart to change revision")]
    AlreadyBound,
    /// No production server-profile inputs were configured.
    #[error("no production server profile was configured")]
    NotConfigured,
    /// No profile environment was configured.
    #[error("no profile environment was configured")]
    NoEnvironment,
    /// No process local-state service is bound to the launcher.
    #[error("no process local-state service is bound")]
    NoLocalState,
    /// No template has been prepared yet.
    #[error("server profile is not prepared")]
    NotPrepared,
    /// The session is not bound to a server profile.
    #[error("no bound server profile")]
    NotBound,
    /// The validated template belongs to another profile.
    #[error("validated template does not match the active server profile")]
    ValidationMismatch,
    /// The command-line profile inputs (flags, revision) are invalid.
    #[error("{0}")]
    Arguments(String),
    /// The configured inputs do not resolve to a server profile.
    #[error("{0}")]
    Resolve(String),
    /// Preparing or validating the client template failed.
    #[error("{0}")]
    Prepare(String),
    /// The shared preparation worker failed or lost the job.
    #[error("{0}")]
    Worker(String),
    /// The profile forbids bot operation.
    #[error("{0}")]
    BotOperationRefused(String),
    /// The profile's debug command catalogue is unavailable.
    #[cfg(feature = "debug-catalog")]
    #[error("{0}")]
    DebugCatalog(String),
}

impl ProfileError {
    /// The session is not bound to a server profile.
    pub fn not_bound() -> Self {
        Self(ProfileFault::NotBound)
    }

    /// A preparation that failed with `sentence` (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn prepare_failed_for_test(sentence: String) -> Self {
        Self(ProfileFault::Prepare(sentence))
    }

    /// Heap bytes the carried message owns.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn owned_bytes(&self) -> usize {
        match &self.0 {
            ProfileFault::Arguments(message)
            | ProfileFault::Resolve(message)
            | ProfileFault::Prepare(message)
            | ProfileFault::Worker(message)
            | ProfileFault::BotOperationRefused(message) => message.capacity(),
            #[cfg(feature = "debug-catalog")]
            ProfileFault::DebugCatalog(message) => message.capacity(),
            ProfileFault::NoLocalState
            | ProfileFault::AlreadyBound
            | ProfileFault::NotConfigured
            | ProfileFault::NoEnvironment
            | ProfileFault::NotPrepared
            | ProfileFault::NotBound
            | ProfileFault::ValidationMismatch => 0,
        }
    }
}
