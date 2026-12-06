//! Start and configuration error types for native cards.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    Busy,
    /// A typed refusal from preparation; temporary Full is retried first.
    WorkRefused(api::work::SubmissionRefusal),
    Unavailable(Arc<str>),
    Facts(FactError),
    Config(ConfigError),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub field: Arc<str>,
    pub code: Arc<str>,
    pub message: Arc<str>,
}

impl ConfigError {
    pub fn new(field: &str, code: &str, message: impl Into<Arc<str>>) -> Self {
        Self {
            field: field.into(),
            code: code.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => f.write_str("script already active: stop it first"),
            Self::WorkRefused(refusal) => write!(f, "preparation refused: {refusal}"),
            Self::Unavailable(reason) => f.write_str(reason),
            Self::Facts(error) => write!(f, "selected facts: {error:?}"),
            Self::Config(error) => write!(f, "{}: {} ({})", error.field, error.message, error.code),
        }
    }
}

impl std::error::Error for StartError {}

