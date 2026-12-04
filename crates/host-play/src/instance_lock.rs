//! The mandatory startup permit over the local-state root's exclusive lock.

use crate::local_state::{RootUse, StateRoot, StateRootLockError};

/// The process's exclusive root lock, or an unbound library-test session.
#[derive(Debug)]
pub enum InstancePermit {
    Locked(RootUse),
    #[cfg(any(test, feature = "test-support"))]
    SkipLock,
}

impl InstancePermit {
    /// Construct an unbound library-test session, not a product startup.
    #[cfg(any(test, feature = "test-support"))]
    pub fn skip() -> Self {
        Self::SkipLock
    }

    /// Share the locked descriptor with this process's state service.
    pub fn root_use(&self) -> Option<RootUse> {
        match self {
            Self::Locked(root_use) => Some(root_use.clone()),
            #[cfg(any(test, feature = "test-support"))]
            Self::SkipLock => None,
        }
    }
}

/// Acquire the mandatory startup lock before opening any saved state.
pub fn resolve_instance_permit() -> Result<InstancePermit, StateRootLockError> {
    let root = StateRoot::new(script::bot_home().join(".274bot"));
    resolve_instance_permit_for(&root)
}

/// Acquire the startup lock for the composition root's resolved state path.
pub fn resolve_instance_permit_for(root: &StateRoot) -> Result<InstancePermit, StateRootLockError> {
    RootUse::acquire(root).map(InstancePermit::Locked)
}
