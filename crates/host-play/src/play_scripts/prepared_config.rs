//! Prepared native-card configuration wrapper.
use std::sync::Arc;

/// One prepared native-card configuration ready to commit.
pub struct PreparedScriptConfig {
    config: Arc<script::native::PreparedConfig>,
}

impl PreparedScriptConfig {
    pub(super) fn new(config: Arc<script::native::PreparedConfig>) -> Self {
        Self { config }
    }

    /// Consume and return the prepared config.
    pub fn commit(
        self,
        _identity: api::identity::WorkIdentity,
    ) -> Result<Arc<script::native::PreparedConfig>, script::native::StartError> {
        Ok(self.config)
    }
}
