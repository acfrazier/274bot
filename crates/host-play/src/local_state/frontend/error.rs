//! The preference error: the typed failure a preference operation reports.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PreferenceError {
    /// The preference service refused or failed an operation with a typed code.
    #[error("preferences at {path}: {cause}")]
    Store {
        /// The preference key or file path associated with this error.
        path: Arc<str>,
        /// The bounded diagnostic cause.
        cause: Arc<str>,
        /// The neutral service code.
        code: ErrorCode,
    },
    /// The preference service cancelled an accepted request.
    #[error("preferences at {path}: {cause}")]
    Cancelled {
        /// The preference key or file path associated with this error.
        path: Arc<str>,
        /// The bounded cancellation diagnostic.
        cause: Arc<str>,
    },
    /// The service no longer retains the request's terminal result.
    #[error("preferences at {path}: {cause}")]
    ResultNotRetained {
        /// The preference key or file path associated with this error.
        path: Arc<str>,
        /// The bounded diagnostic cause.
        cause: Arc<str>,
    },
    /// A preference failure without a service error code.
    #[error("preferences at {path}: {cause}")]
    Other {
        /// The preference key or file path associated with this error.
        path: Arc<str>,
        /// The bounded diagnostic cause.
        cause: Arc<str>,
    },
    /// A save whose COMMIT ended in a disk error that the database could not
    /// settle (it could not be reopened, or held no row of the save): it may
    /// or may not be stored, and it was not retried (plan §4.2). The neutral
    /// code is the `Failed(Io)` of any store I/O failure.
    #[error("preferences at {path}: {cause}")]
    Unresolved {
        /// The preference key or file path associated with this error.
        path: Arc<str>,
        /// The bounded diagnostic cause.
        cause: Arc<str>,
        /// The neutral service code.
        code: ErrorCode,
    },
}

impl PreferenceError {
    pub(in crate::local_state) fn from_code(path: impl Into<String>, code: ErrorCode) -> Self {
        Self::Store {
            path: Arc::from(path.into()),
            cause: Arc::from(code.to_string()),
            code,
        }
    }

    pub(in crate::local_state) fn caused(
        path: impl Into<String>,
        cause: impl Into<String>,
    ) -> Self {
        Self::Other {
            path: Arc::from(path.into()),
            cause: Arc::from(cause.into()),
        }
    }

    pub(in crate::local_state) fn cancelled(
        path: impl Into<String>,
        cause: impl Into<String>,
    ) -> Self {
        Self::Cancelled {
            path: Arc::from(path.into()),
            cause: Arc::from(cause.into()),
        }
    }

    pub(in crate::local_state) fn result_not_retained(path: impl Into<String>) -> Self {
        Self::ResultNotRetained {
            path: Arc::from(path.into()),
            cause: Arc::from("the request's terminal result is no longer retained"),
        }
    }

    pub(in crate::local_state) fn from_cached(
        path: Arc<str>,
        cause: Arc<str>,
        code: Option<ErrorCode>,
    ) -> Self {
        match code {
            Some(code) => Self::Store { path, cause, code },
            None => Self::Other { path, cause },
        }
    }

    pub(in crate::local_state) fn validation(
        path: impl Into<String>,
        reason: ValidationReason,
        cause: impl Into<String>,
    ) -> Self {
        Self::Store {
            path: Arc::from(path.into()),
            cause: Arc::from(cause.into()),
            code: ErrorCode::Validation {
                domain: LocalStateDomain::Preferences,
                reason,
            },
        }
    }

    /// The preference key or file path associated with this error.
    pub fn path(&self) -> &str {
        match self {
            Self::Store { path, .. }
            | Self::Cancelled { path, .. }
            | Self::ResultNotRetained { path, .. }
            | Self::Other { path, .. }
            | Self::Unresolved { path, .. } => path,
        }
    }

    /// The bounded diagnostic cause.
    pub fn cause(&self) -> &str {
        match self {
            Self::Store { cause, .. }
            | Self::Cancelled { cause, .. }
            | Self::ResultNotRetained { cause, .. }
            | Self::Other { cause, .. }
            | Self::Unresolved { cause, .. } => cause,
        }
    }

    /// The neutral service code, when the failure came from the store.
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Store { code, .. } | Self::Unresolved { code, .. } => Some(*code),
            Self::Cancelled { .. } | Self::ResultNotRetained { .. } | Self::Other { .. } => None,
        }
    }

    /// Whether the save's outcome is unknown: its COMMIT ended in a disk
    /// error that the database could not settle, so the save may or may not
    /// be stored (plan §4.2). Such a save is neither done nor "not saved": a
    /// front end words it as unknown.
    pub fn outcome_unknown(&self) -> bool {
        matches!(self, Self::Unresolved { .. })
    }

    /// Whether this store was refused for a pre-0.2.8 saved-data shape.
    pub fn is_unsupported_saved_format(&self) -> bool {
        matches!(
            self.code(),
            Some(ErrorCode::Failed {
                domain: LocalStateDomain::Preferences,
                reason: FailureReason::UnsupportedSavedFormat,
            })
        )
    }

    /// Whether the preference document is still hydrating.
    pub fn is_not_ready(&self) -> bool {
        matches!(
            self,
            Self::Store {
                code: ErrorCode::NotReady { .. },
                ..
            }
        )
    }
}
