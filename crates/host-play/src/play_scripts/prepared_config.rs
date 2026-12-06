//! Prepared native-card configuration and its Quester registry commit.
use std::sync::Arc;

/// One prepared native-card configuration; an optional Quester registry is
/// published only after the WorkAdmission result is consumed by its owner.
pub struct PreparedScriptConfig {
    config: Arc<script::native::PreparedConfig>,
    registry: Option<script::quester::registry::PreparedRegistry>,
}

impl PreparedScriptConfig {
    pub(super) fn new(
        config: Arc<script::native::PreparedConfig>,
        registry: Option<script::quester::registry::PreparedRegistry>,
    ) -> Self {
        Self { config, registry }
    }

    /// Commit a current Quester snapshot after the caller's operation and run
    /// identity fences pass. A stale or cancelled result is dropped instead.
    pub fn commit(
        self,
        identity: api::identity::WorkIdentity,
    ) -> Result<Arc<script::native::PreparedConfig>, script::native::StartError> {
        if let Some(registry) = self.registry {
            script::quester::registry::commit_snapshot(registry, identity, identity).map_err(
                |error| {
                    script::native::StartError::Unavailable(
                        format!(
                            "{}: {}",
                            error.code,
                            error.detail.as_deref().unwrap_or("Path reload failed")
                        )
                        .into(),
                    )
                },
            )?;
        }
        Ok(self.config)
    }
}
