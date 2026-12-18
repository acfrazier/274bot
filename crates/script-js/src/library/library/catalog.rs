/// Why a bounded pre-submission snapshot of the library did not fit.
///
/// Returned at the `script` crate boundary by
/// [`JsLibrary::catalog_preparation_snapshot`]. The `Display` text of every
/// variant is the message that method returned as `String` before, so
/// operator-visible wording is unchanged. `Clone` is needed: the
/// `frontend-core` coordinator both retains and returns the failure.

#[derive(Debug, Clone, thiserror::Error)]
pub enum CatalogSnapshotError {
    /// Accumulating the snapshot exceeded its byte budget.
    #[error("catalog snapshot is too large")]
    SnapshotTooLarge,
    /// The registry index file size did not fit `usize`.
    #[error("catalog registry index size overflow")]
    RegistryIndexSizeOverflow,
    /// Estimating retained origins exceeded the source budget.
    #[error("catalog source estimate is too large")]
    SourceEstimateTooLarge,
    /// One card's retained metadata did not fit `usize`.
    #[error("catalog card metadata is too large")]
    CardMetadataTooLarge,
    /// The snapshot passed the 8 MiB metadata bound.
    #[error("catalog card metadata exceeds the 8 MiB snapshot bound")]
    CardMetadataExceedsSnapshotBound,
    /// Scaling the source budget overflowed.
    #[error("catalog source charge overflow")]
    SourceChargeOverflow,
    /// The snapshot left no room for source input.
    #[error("catalog snapshot exceeds the input charge bound")]
    SnapshotExceedsInputBound,
    /// Adding the source limit to the snapshot overflowed.
    #[error("catalog input charge overflow")]
    InputChargeOverflow,
    /// Scaling the scratch budget overflowed.
    #[error("catalog scratch charge overflow")]
    ScratchChargeOverflow,
    /// Scaling the result budget overflowed.
    #[error("catalog result charge overflow")]
    ResultChargeOverflow,
}

/// Why the catalog worker reported a failure.
///
/// Returned at the `script` crate boundary as the `Err` output of
/// [`CatalogPreparationSnapshot::cooperative_diff`] and
/// [`CatalogPreparationSnapshot::cooperative_prepare`]. The `Display` text of
/// every variant is the message the worker returned as `String` before, so
/// operator-visible wording is unchanged. A worker panic is not here: it
/// surfaces as [`crate::preparation::PreparationError`]. `Clone` is needed:
/// the `frontend-core` coordinator both retains and returns the failure.

#[derive(Debug, Clone, thiserror::Error)]
pub enum CatalogWorkerError {
    /// The registry index could not be read or parsed.
    #[error("$RS2B0T registry {path}: {reason}")]
    Registry { path: String, reason: String },
    /// The registry holds more than 4096 registrations.
    #[error("catalog has more than 4096 registrations")]
    TooManyRegistrations,
    /// Sizing one registry card overflowed.
    #[error("catalog registry size overflow")]
    RegistrySizeOverflow,
    /// Retained registry metadata passed its charged input bound.
    #[error("catalog registry metadata exceeds its charged input bound")]
    RegistryMetadataExceedsInputBound,
    /// Retained catalog inputs passed their charged input bound.
    #[error("catalog inputs exceed the charged input bound")]
    InputsExceedInputBound,
    /// The source graph holds more than 8192 files.
    #[error("catalog source graph exceeds 8192 files")]
    TooManySourceFiles,
    /// Retained sources passed their charged input bound.
    #[error("catalog sources exceed the charged input bound")]
    SourcesExceedInputBound,
    /// Retained sources passed their bounded input limit.
    #[error("catalog sources exceed the bounded input limit")]
    SourcesExceedBoundedInputLimit,
    /// A file-backed source failure carried by `CatalogSourceError`. The
    /// bounded-input path only produces `Aggregate`; this preserves the
    /// message if a file failure ever reaches the worker.
    #[error("{reason}")]
    SourceFile { reason: String },
    /// One source imports more than 128 sibling modules.
    #[error("catalog source {relative} has more than 128 sibling modules")]
    TooManySiblings { relative: String },
    /// Sizing the sibling index overflowed.
    #[error("catalog sibling index size overflow")]
    SiblingIndexSizeOverflow,
    /// Scratch use passed its charged scratch bound.
    #[error("catalog preparation scratch exceeds its charged scratch bound")]
    ScratchExceedsBound,
    /// The sibling graph holds more than 8192 sibling modules.
    #[error("catalog source graph exceeds 8192 sibling modules")]
    TooManySiblingModules,
    /// A parsed registration is missing from the diff.
    #[error("catalog {name}: parsed registration is missing")]
    ParsedRegistrationMissing { name: String },
    /// An existing card snapshot is missing.
    #[error("catalog {name}: existing card snapshot is missing")]
    ExistingSnapshotMissing { name: String },
    /// A bounded card lookup failed.
    #[error("catalog {name}: {reason}")]
    CardBounded { name: String, reason: String },
    /// Sizing the failure index overflowed.
    #[error("catalog failure index size overflow")]
    FailureIndexSizeOverflow,
    /// The diff worker ran past completion.
    #[error("catalog diff work completed more than once")]
    DiffCompletedMoreThanOnce,
    /// The preparation worker ran past completion.
    #[error("catalog preparation work completed more than once")]
    PreparationCompletedMoreThanOnce,
    /// Counting candidates overflowed.
    #[error("catalog candidate count overflow")]
    CandidateCountOverflow,
    /// Sizing the preparation result overflowed.
    #[error("catalog result size overflow")]
    ResultSizeOverflow,
    /// The preparation result passed its charged result bound.
    #[error("prepared catalog result exceeds its charged result bound")]
    PreparedResultExceedsBound,
    /// Sizing a prepared card overflowed.
    #[error("prepared catalog card size overflow")]
    PreparedCardSizeOverflow,
    /// Sizing a load failure overflowed.
    #[error("catalog failure size overflow")]
    FailureSizeOverflow,
    /// Result accounting underflowed.
    #[error("catalog result size accounting underflow")]
    ResultSizeUnderflow,
    /// An unchanged candidate index is invalid.
    #[error("catalog unchanged candidate index is invalid")]
    UnchangedCandidateIndexInvalid,
    /// Sizing scratch use overflowed.
    #[error("catalog scratch size overflow")]
    ScratchSizeOverflow,
    /// A card task ran past completion. `CardPreparationTask::step` reports
    /// every other failure as a per-card outcome; its only `Err` is this
    /// already-complete invariant.
    #[error("card preparation task is already complete")]
    CardTaskAlreadyComplete,
    /// Sizing the diff overflowed.
    #[error("catalog diff size overflow")]
    DiffSizeOverflow,
    /// Diff accounting underflowed.
    #[error("catalog diff size accounting underflow")]
    DiffSizeUnderflow,
    /// The diff passed its charged result bound.
    #[error("catalog diff exceeds its charged result bound")]
    DiffExceedsResultBound,
    /// A fingerprint insertion disappeared.
    #[error("catalog fingerprint insertion disappeared")]
    FingerprintInsertionDisappeared,
    /// An incoming insertion disappeared.
    #[error("catalog incoming insertion disappeared")]
    IncomingInsertionDisappeared,
    /// The diff or its usage is unavailable.
    #[error("catalog diff state is unavailable")]
    DiffStateUnavailable,
}

#[path = "catalog/analyze.rs"]
mod analyze;
#[path = "catalog/apply.rs"]
mod apply;
#[path = "catalog/bounds.rs"]
mod bounds;
#[path = "catalog/prepare.rs"]
mod prepare;
#[path = "catalog/register.rs"]
mod register;
#[path = "catalog/snapshot.rs"]
mod snapshot;
#[path = "catalog/sources.rs"]
mod sources;
#[path = "catalog/usage.rs"]
mod usage;

use analyze::*;
pub use apply::*;
use bounds::*;
use prepare::*;
pub(super) use sources::*;
use usage::*;

use std::collections::HashSet;

use super::*;

const MAX_CATALOG_INPUT_BYTES: usize = 64 * 1024 * 1024;

const MAX_CATALOG_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;

const MAX_CATALOG_SOURCE_BYTES: usize = MAX_CATALOG_INPUT_BYTES - MAX_CATALOG_SNAPSHOT_BYTES;

const MAX_CATALOG_SCRATCH_BYTES: usize = 32 * 1024 * 1024;

const MAX_CATALOG_RESULT_BYTES: usize = 32 * 1024 * 1024;

const MAX_CATALOG_INDEX_BYTES: usize = 8 * 1024 * 1024;

const MAX_CATALOG_CARDS: usize = 4096;

const MAX_CATALOG_FILES: usize = 8192;

const MIN_CATALOG_SOURCE_BUDGET_BYTES: usize = MAX_PREPARATION_SOURCE_BYTES + 1024 * 1024;

const CATALOG_SOURCE_GROWTH_FACTOR: usize = 2;

const CATALOG_SCRATCH_GROWTH_FACTOR: usize = 4;

const CATALOG_RESULT_GROWTH_FACTOR: usize = 2;

/// Immutable catalog owner snapshot for the one admitted catalogue demand.
/// It contains card metadata and stored hashes only, never the live library,
/// source text, or compiled JavaScript.

#[derive(Debug)]
pub struct CatalogPreparationSnapshot {
    root: PathBuf,
    cache_root: PathBuf,
    existing: HashMap<String, CardPreparationTemplate>,
    fingerprints: HashMap<String, String>,
    source_limit_bytes: usize,
    input_bytes: usize,
    scratch_bytes: usize,
    result_bytes: usize,
}

#[derive(Debug)]
pub struct CatalogPreparationResult {
    pub diff: CatalogDiff,
    pub prepared: Vec<PreparedCard>,
    pub warmed: Vec<PreparedCard>,
    pub prepare_failed: Vec<LoadFailure>,
}

#[derive(Debug)]
struct CatalogIncoming {
    card: script::card::RegistryCard,
    path: PathBuf,
    origin: Option<String>,
    addition: Option<CatalogAddedCard>,
}

#[derive(Debug)]
struct CatalogAddedCard {
    checked: CheckedLoad,
    sha256: String,
    unloadable: Option<UnloadReason>,
}

impl JsLibrary {
    /// Publish the root whose catalogue was successfully filled or refreshed.
    pub fn set_catalog_root(&mut self, root: &Path) {
        self.catalog_root = Some(root.to_path_buf());
    }

    /// Capture bounded metadata needed to diff and prepare the current
    /// catalogue without carrying the live library into WorkAdmission.
    pub fn catalog_preparation_snapshot(
        &self,
        root: &Path,
    ) -> Result<CatalogPreparationSnapshot, CatalogSnapshotError> {
        let mut existing = HashMap::new();
        let mut fingerprints = HashMap::new();
        let mut snapshot_bytes = self.snapshot_base_bytes(root)?;
        let mut measured_source_bytes = measured_registry_index_bytes(root)?;
        for card in self
            .cards
            .iter()
            .filter(|card| card.source == ScriptSource::Catalog)
        {
            add_catalog_bytes(&mut measured_source_bytes, card.origin.capacity())
                .map_err(|_| CatalogSnapshotError::SourceEstimateTooLarge)?;
            let template = CardPreparationTemplate::from_card(card);
            self.charge_catalog_card(&mut snapshot_bytes, card, &template, &mut fingerprints)?;
            existing.entry(card.name.clone()).or_insert(template);
        }
        charge_map_storage(&mut snapshot_bytes, &existing, &fingerprints)?;
        if snapshot_bytes > MAX_CATALOG_SNAPSHOT_BYTES {
            return Err(CatalogSnapshotError::CardMetadataExceedsSnapshotBound);
        }
        let (source_limit_bytes, input_bytes, scratch_bytes, result_bytes) =
            snapshot_budgets(measured_source_bytes, snapshot_bytes)?;
        Ok(CatalogPreparationSnapshot {
            root: root.to_path_buf(),
            cache_root: self.cache.root().to_path_buf(),
            existing,
            fingerprints,
            source_limit_bytes,
            input_bytes,
            scratch_bytes,
            result_bytes,
        })
    }

    fn snapshot_base_bytes(&self, root: &Path) -> Result<usize, CatalogSnapshotError> {
        let mut snapshot_bytes = std::mem::size_of::<CatalogPreparationSnapshot>();
        add_capacity(&mut snapshot_bytes, root.as_os_str().len())
            .ok_or(CatalogSnapshotError::SnapshotTooLarge)?;
        add_capacity(&mut snapshot_bytes, self.cache.root().as_os_str().len())
            .ok_or(CatalogSnapshotError::SnapshotTooLarge)?;
        Ok(snapshot_bytes)
    }

    fn charge_catalog_card(
        &self,
        snapshot_bytes: &mut usize,
        card: &JsCard,
        template: &CardPreparationTemplate,
        fingerprints: &mut HashMap<String, String>,
    ) -> Result<(), CatalogSnapshotError> {
        add_capacity(
            snapshot_bytes,
            template
                .retained_bytes()
                .ok_or(CatalogSnapshotError::CardMetadataTooLarge)?,
        )
        .ok_or(CatalogSnapshotError::SnapshotTooLarge)?;
        add_capacity(snapshot_bytes, card.name.capacity())
            .ok_or(CatalogSnapshotError::SnapshotTooLarge)?;
        let identity_key = card.identity_key();
        if let Some(fingerprint) = self.fingerprints.get(&identity_key) {
            add_capacity(
                snapshot_bytes,
                identity_key
                    .capacity()
                    .checked_add(fingerprint.capacity())
                    .ok_or(CatalogSnapshotError::SnapshotTooLarge)?,
            )
            .ok_or(CatalogSnapshotError::SnapshotTooLarge)?;
            fingerprints.insert(identity_key, fingerprint.clone());
        }
        Ok(())
    }
}

fn measured_registry_index_bytes(root: &Path) -> Result<usize, CatalogSnapshotError> {
    let mut total = 0usize;
    for candidate in [
        crate::library::rs2b0t_registry::registry_index_path(root),
        root.join("src/bot/scripts/builtins.ts"),
    ] {
        if let Ok(metadata) = std::fs::metadata(&candidate) {
            if metadata.is_file() {
                let len = usize::try_from(metadata.len())
                    .map_err(|_| CatalogSnapshotError::RegistryIndexSizeOverflow)?;
                total = total.max(len.min(MAX_CATALOG_INDEX_BYTES));
            }
        }
    }
    Ok(total)
}

fn charge_map_storage(
    snapshot_bytes: &mut usize,
    existing: &HashMap<String, CardPreparationTemplate>,
    fingerprints: &HashMap<String, String>,
) -> Result<(), CatalogSnapshotError> {
    add_capacity(
        snapshot_bytes,
        catalog_map_storage_bytes(
            existing.capacity(),
            std::mem::size_of::<(String, CardPreparationTemplate)>(),
        )
        .ok_or(CatalogSnapshotError::SnapshotTooLarge)?,
    )
    .ok_or(CatalogSnapshotError::SnapshotTooLarge)?;
    add_capacity(
        snapshot_bytes,
        catalog_map_storage_bytes(
            fingerprints.capacity(),
            std::mem::size_of::<(String, String)>(),
        )
        .ok_or(CatalogSnapshotError::SnapshotTooLarge)?,
    )
    .ok_or(CatalogSnapshotError::SnapshotTooLarge)?;
    Ok(())
}

fn snapshot_budgets(
    measured_source_bytes: usize,
    snapshot_bytes: usize,
) -> Result<(usize, usize, usize, usize), CatalogSnapshotError> {
    let source_limit_bytes = catalog_source_budget(measured_source_bytes, snapshot_bytes)?;
    let input_bytes = snapshot_bytes
        .checked_add(source_limit_bytes)
        .ok_or(CatalogSnapshotError::InputChargeOverflow)?;
    let scratch_bytes = catalog_scratch_budget(source_limit_bytes)?;
    let result_bytes = catalog_result_budget(source_limit_bytes)?;
    Ok((source_limit_bytes, input_bytes, scratch_bytes, result_bytes))
}
