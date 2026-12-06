use crate::scripts::CardSource;

/// Why a catalog fill or import request failed.
///
/// Returned at the `frontend-core` crate boundary by
/// [`Scripts::request_catalog_fill`], [`Scripts::request_catalog_import`],
/// [`Scripts::take_catalog_import_result`] and
/// [`Scripts::fill_catalog_blocking`]. Existing failures preserve their
/// caller-visible text; validation failures report the selected-context
/// reason directly.
///
/// The failure kind stays private behind this opaque newtype, following the
/// existing `ImportError` newtype in `rs2b0t_import`: state crossing the
/// frontend-core seam goes through accessors, not public fields. The
/// bounded library snapshot and the catalog worker's own failures are
/// modeled in `script-js` ([`script_js::CatalogSnapshotError`],
/// [`script_js::CatalogWorkerError`]) and wrapped here through `From`:
/// they cross from `script-js` into `frontend-core`, so the crate-boundary
/// rule needs a `thiserror` kind on each side. WorkAdmission admission and
/// join failures stay on this side as their `Display` text, so no `script`
/// preparation type crosses the seam, even in a private field. A
/// submission failure is stored once as the async receipt, and the
/// requesting method returns it from that receipt, so one owner holds the
/// error and no `Clone` is needed.
pub struct CatalogError(pub(super) CatalogFailure);

impl std::fmt::Debug for CatalogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.0, f)
    }
}

impl std::fmt::Display for CatalogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for CatalogError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

impl CatalogError {
    pub(super) fn persistence(message: String) -> Self {
        Self(CatalogFailure::Persistence(message))
    }
}

impl From<script_js::CatalogSnapshotError> for CatalogError {
    fn from(error: script_js::CatalogSnapshotError) -> Self {
        Self(CatalogFailure::Snapshot(error))
    }
}

impl From<api::work::SubmissionRefusal> for CatalogError {
    fn from(error: api::work::SubmissionRefusal) -> Self {
        Self(CatalogFailure::Charge(error))
    }
}

impl From<script::preparation::PreparationError> for CatalogError {
    fn from(error: script::preparation::PreparationError) -> Self {
        Self(CatalogFailure::Preparation(error.to_string()))
    }
}

impl From<script_js::CatalogWorkerError> for CatalogError {
    fn from(error: script_js::CatalogWorkerError) -> Self {
        Self(CatalogFailure::Worker(error))
    }
}
/// Failure details kept private behind [`CatalogError`].
#[derive(Debug, thiserror::Error)]
pub(super) enum CatalogFailure {
    /// Another root's catalog work is already queued or running.
    #[error("catalog preparation is already pending for another root")]
    BusyForAnotherRoot,
    /// A catalog fill or import is already queued or running.
    #[error("catalog preparation is already pending")]
    Busy,
    /// The previous import settled but its receipt was never collected.
    #[error("the previous catalog import result has not been collected")]
    UncollectedImportResult,
    /// The bounded pre-submission snapshot of the library did not fit.
    #[error(transparent)]
    Snapshot(script_js::CatalogSnapshotError),
    /// The admission charge for the catalog job was refused.
    #[error(transparent)]
    Charge(api::work::SubmissionRefusal),
    /// WorkAdmission refused, failed, or lost the catalog job. The payload
    /// is the preparation failure's `Display` text, so no `script` error
    /// type crosses the crate boundary. `Full` never reaches here: it is
    /// retained as pending work and retried.
    #[error("{0}")]
    Preparation(String),
    /// Runtime validation could not start or did not complete with the selected content.
    #[error("{0}")]
    Validation(String),
    /// The catalog worker reported a failure (registry, source graph, diff).
    #[error(transparent)]
    Worker(script_js::CatalogWorkerError),
    /// A saved catalogue reference could not be written.
    #[error("{0}")]
    Persistence(String),
}

#[derive(Debug)]
pub struct ReloadWarning {
    pub(crate) identity_key: String,
    pub(crate) source: script::ScriptSource,
    pub(crate) lookup: String,
    pub(crate) fingerprint: String,
    pub(crate) epoch: u64,
    pub(crate) running: Vec<String>,
    pub(crate) paused: Vec<String>,
    pub(crate) paused_during_prep: Vec<String>,
    pub(crate) affected_generations: Vec<(String, u64)>,
}

impl ReloadWarning {
    /// Card identity this warning is bound to.
    pub fn identity_key(&self) -> &str {
        &self.identity_key
    }

    /// Script source of the candidate.
    pub fn source(&self) -> CardSource {
        CardSource::from_script(self.source)
    }

    /// Library lookup name.
    pub fn lookup(&self) -> &str {
        &self.lookup
    }

    /// Candidate fingerprint.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Reload generation this warning belongs to.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Running slots that would be replaced.
    pub fn running(&self) -> &[String] {
        &self.running
    }

    /// Paused slots that would be replaced.
    pub fn paused(&self) -> &[String] {
        &self.paused
    }

    /// Slots that paused during prepare.
    pub fn paused_during_prep(&self) -> &[String] {
        &self.paused_during_prep
    }

    /// Affected (slot, generation) pairs.
    pub fn affected_generations(&self) -> &[(String, u64)] {
        &self.affected_generations
    }
}

/// Shown when selected content changes and discards reload work.
pub const RELOAD_CONTEXT_CHANGED_NOTICE: &str = "Selected content changed. Try the reload again.";

/// Shown when selected content changes and cancels a catalog import: the
/// import applied nothing, and a retry checks the catalog again.
pub const CATALOG_IMPORT_CANCELLED_NOTICE: &str =
    "Import cancelled: selected content changed. The catalog will be checked again.";

/// One card's reported result when its size puts it above the validation
/// caps: release/0.2.9 loaded such a card without checking it.
pub(super) const CATALOG_CARD_NOT_CHECKED: &str = "not checked: too large to check";
