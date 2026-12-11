use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ModalRoots {
    AnyOpenRoot,
    PathRoots(Arc<[i32]>),
}

/// Permission to close observed main-interface roots.
///
/// Compatibility `Modals.close` uses every open root. A compiled Quester Path
/// carries only roots its selected operations can open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModalCloseCapability {
    roots: ModalRoots,
}

impl ModalCloseCapability {
    /// Permit the compatibility API to close any open main interface.
    pub fn any_open_root() -> Self {
        Self {
            roots: ModalRoots::AnyOpenRoot,
        }
    }

    /// Permit no main-interface close.
    pub fn none() -> Self {
        Self {
            roots: ModalRoots::PathRoots(Arc::from([])),
        }
    }

    /// Build the root set compiled from a Quester Path's operations.
    pub(crate) fn from_path_roots(roots: Vec<i32>) -> Self {
        Self {
            roots: ModalRoots::PathRoots(Arc::from(roots)),
        }
    }

    /// Whether this capability permits closing the observed root.
    pub fn allows(&self, root: i32) -> bool {
        if root == -1 {
            return false;
        }
        match &self.roots {
            ModalRoots::AnyOpenRoot => true,
            ModalRoots::PathRoots(roots) => roots.contains(&root),
        }
    }

    /// Whether the observed root is no longer the authorized close target.
    pub fn target_closed(&self, target_root: i32, observed_root: i32) -> bool {
        self.allows(target_root) && target_root != observed_root
    }

    /// Whether this capability contains no closeable roots.
    pub fn is_empty(&self) -> bool {
        matches!(&self.roots, ModalRoots::PathRoots(roots) if roots.is_empty())
    }
}
