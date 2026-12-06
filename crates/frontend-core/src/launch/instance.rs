//! The instance lock retained by the operator session, taken over the
//! composition root's state root.

use std::sync::Arc;

/// The instance lock retained by the operator session.
pub struct InstancePermit(host_play::InstancePermit);

impl InstancePermit {
    /// Construct an unbound library-test session, not a product startup.
    #[cfg(any(test, feature = "test-support"))]
    pub fn skip() -> Self {
        Self(host_play::InstancePermit::skip())
    }

    pub(crate) fn into_host(self) -> host_play::InstancePermit {
        self.0
    }

    pub(crate) fn root_use(&self) -> Option<host_play::local_state::RootUse> {
        self.0.root_use()
    }
    /// Open the local-state service over the composition root's resolved
    /// path while sharing this permit's root lease.
    pub fn open_local_state(
        &self,
        root: &host_play::local_state::StateRoot,
        frontend: host_play::local_state::Frontend,
    ) -> Arc<host_play::local_state::LocalStateService> {
        host_play::local_state::LocalStateService::open_process_with(
            root.clone(),
            frontend,
            self.root_use(),
        )
    }
}

pub use host_play::local_state::StateRootLockError;

/// Take the exclusive state-root lock before opening saved state.
pub fn acquire_instance() -> Result<InstancePermit, StateRootLockError> {
    host_play::resolve_instance_permit().map(InstancePermit)
}
/// Take the exclusive state-root lock at the composition root's path.
pub fn acquire_instance_for(
    root: &host_play::local_state::StateRoot,
) -> Result<InstancePermit, StateRootLockError> {
    host_play::resolve_instance_permit_for(root).map(InstancePermit)
}
