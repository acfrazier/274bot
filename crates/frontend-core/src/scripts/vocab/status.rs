//! A native card's published status.

use super::cards::CompiledCardId;

/// A native card's published status.
#[derive(Debug, Clone, Copy)]
pub struct StatusView<'a>(&'a script::native::ScriptStatus);

impl<'a> StatusView<'a> {
    pub(crate) fn new(status: &'a script::native::ScriptStatus) -> Self {
        Self(status)
    }

    /// A view over a native script status (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_script(status: &'a script::native::ScriptStatus) -> Self {
        Self(status)
    }

    pub(crate) fn status(&self) -> &'a script::native::ScriptStatus {
        self.0
    }

    /// The compiled card that published it.
    pub fn card(&self) -> CompiledCardId {
        CompiledCardId::from_script(self.0.card)
    }

    /// The settings revision the run applies.
    pub fn active_settings(&self) -> u64 {
        self.0.active_settings
    }

    /// A settings revision the run has not applied yet.
    pub fn pending_settings(&self) -> Option<u64> {
        self.0.pending_settings
    }

    /// The terminal failure's message, if the run failed.
    pub fn failure_message(&self) -> Option<&'a str> {
        self.0
            .failure
            .as_ref()
            .map(|failure| failure.message.as_ref())
    }
}
