use std::path::PathBuf;

use super::types::ReloadWarning;
pub(crate) struct CatalogPending {
    pub root: PathBuf,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub failed: Vec<script_js::LoadFailure>,
    pub set_fingerprint: String,
}

enum PendingReloadKindInner {
    Manual,
    Catalog(CatalogPending),
}

#[derive(Debug)]
pub struct PendingReloadKind(PendingReloadKindInner);

impl std::fmt::Debug for PendingReloadKindInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Manual => f.write_str("Manual"),
            Self::Catalog(pending) => f
                .debug_struct("Catalog")
                .field("root", &pending.root)
                .field("added", &pending.added)
                .field("removed", &pending.removed)
                .field("failed", &pending.failed)
                .field("set_fingerprint", &pending.set_fingerprint)
                .finish(),
        }
    }
}

impl PendingReloadKind {
    pub const MANUAL: Self = Self(PendingReloadKindInner::Manual);

    pub(crate) fn catalog(pending: CatalogPending) -> Self {
        Self(PendingReloadKindInner::Catalog(pending))
    }

    pub fn is_manual(&self) -> bool {
        matches!(self.0, PendingReloadKindInner::Manual)
    }

    pub fn is_catalog(&self) -> bool {
        matches!(self.0, PendingReloadKindInner::Catalog(_))
    }

    pub(crate) fn as_catalog(&self) -> Option<&CatalogPending> {
        match &self.0 {
            PendingReloadKindInner::Catalog(pending) => Some(pending),
            PendingReloadKindInner::Manual => None,
        }
    }

    pub(crate) fn into_catalog(self) -> Option<CatalogPending> {
        match self.0 {
            PendingReloadKindInner::Catalog(pending) => Some(pending),
            PendingReloadKindInner::Manual => None,
        }
    }
}

#[derive(Debug)]
pub struct PendingReload {
    pub(crate) warning: ReloadWarning,
    pub(crate) prepared: Vec<script_js::PreparedCard>,
    pub(super) warmed: Vec<script_js::PreparedCard>,
    pub(crate) kind: PendingReloadKind,
}

impl PendingReload {
    /// The warning published for this candidate.
    pub fn warning(&self) -> &ReloadWarning {
        &self.warning
    }

    /// Prepared cards waiting to apply.
    #[cfg(any(test, feature = "test-support"))]
    pub fn prepared(&self) -> &[script_js::PreparedCard] {
        &self.prepared
    }

    /// Manual vs catalog refresh.
    pub fn kind(&self) -> &PendingReloadKind {
        &self.kind
    }

    pub(super) fn take_warmed(&mut self) -> Vec<script_js::PreparedCard> {
        std::mem::take(&mut self.warmed)
    }
}
