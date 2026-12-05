use std::path::PathBuf;
use std::sync::Arc;

use crate::scripts::StartKind;

use super::outcome::ReloadOutcome;
use super::pending::PendingReload;
use super::types::CatalogError;
use super::validation::{
    PreparationJob, ReloadContextChange, ValidationContext, ValidationJob, ValidationKind,
};

/// Operator preparations that share the process WorkAdmission worker. Pending
/// variants retain one bounded snapshot for retry when admission is Full.
#[derive(Default)]
pub(in crate::scripts) struct ScriptWorkState {
    pub(super) next_generation: u64,
    pub(super) catalog_generation: u64,
    pub(super) catalog: Option<CatalogJob>,
    pub(super) catalog_fill_result: Option<Result<(), CatalogError>>,
    pub(super) catalog_import_result: Option<(PathBuf, Result<usize, CatalogError>)>,
    pub(super) starts: std::collections::HashMap<String, StartPreparation>,
    pub(super) transpile_generation: u64,
    pub(super) transpile: Option<TranspileJob>,
    pub(super) transpile_result: Option<TranspileResult>,
    pub(super) pending_marked_action: Option<crate::marked::PendingCatalogAssignment>,
}

pub(super) enum CatalogPersistStage {
    SavingRoot {
        stored_root: PathBuf,
        op: api::local_state::PendingCatalogueOp<api::local_state::StoreVersion>,
    },
    WaitingPriorDefer,
    SavingDeferred {
        op: api::local_state::PendingCatalogueOp<api::local_state::StoreVersion>,
    },
}

pub(super) enum CatalogJob {
    FillPending {
        generation: u64,
        root: PathBuf,
        snapshot: Arc<script_js::CatalogPreparationSnapshot>,
    },
    FillRunning {
        generation: u64,
        root: PathBuf,
        task: script::preparation::PreparedTask<
            Result<script_js::CatalogDiff, script_js::CatalogWorkerError>,
        >,
    },
    ImportPending {
        generation: u64,
        root: PathBuf,
        snapshot: Arc<script_js::CatalogPreparationSnapshot>,
    },
    ImportRunning {
        generation: u64,
        root: PathBuf,
        task: script::preparation::PreparedTask<
            Result<script_js::CatalogPreparationResult, script_js::CatalogWorkerError>,
        >,
    },
    ImportPersisting {
        generation: u64,
        root: PathBuf,
        count: usize,
        not_checked: Vec<String>,
        stage: CatalogPersistStage,
    },
}

#[derive(Clone)]
pub(super) struct StartDemand {
    pub(super) selection: script::ScriptSel,
    pub(super) kind: StartKind,
    pub(super) tallied: bool,
    pub(super) catalog_root: Option<PathBuf>,
    pub(super) assignment: Option<script::ScriptSel>,
    pub(super) had_arm: bool,
    pub(super) latched: bool,
}

pub(super) struct StartPreparation {
    pub(super) generation: u64,
    pub(super) demand: StartDemand,
    pub(super) stage: StartStage,
}

pub(super) enum StartStage {
    WaitingCatalog,
    Pending {
        snapshot: Arc<script_js::CardPreparationSnapshot>,
    },
    Running {
        snapshot: Arc<script_js::CardPreparationSnapshot>,
        task: script::preparation::PreparedTask<Result<script_js::CardPreparationOutcome, String>>,
    },
    Ready {
        card: Box<script_js::JsCard>,
        siblings: Vec<(String, String)>,
        bag: Option<serde_json::Map<String, serde_json::Value>>,
        fingerprint: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TranspileClient {
    PanelQueue,
    ExternalLoader,
    LiveSetup,
}

pub(super) enum TranspileJob {
    Pending {
        generation: u64,
        client: TranspileClient,
        source: script::ScriptSource,
        lookup: String,
        snapshot: Arc<script_js::CardPreparationSnapshot>,
    },
    Running {
        generation: u64,
        client: TranspileClient,
        source: script::ScriptSource,
        lookup: String,
        snapshot: Arc<script_js::CardPreparationSnapshot>,
        task: script::preparation::PreparedTask<Result<script_js::CardPreparationOutcome, String>>,
    },
}

/// Why preparing one card's JavaScript failed. Callers show the sentence;
/// the cause stays private.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error(transparent)]
pub struct TranspileError(pub(super) TranspileFault);

/// The cause of a [`TranspileError`].
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum TranspileFault {
    /// The card could not be snapshotted, prepared or committed; the
    /// sentence is the one the script layer reports.
    #[error("{0}")]
    Preparation(String),
    /// The shared worker refused the job or lost it.
    #[error("{0}")]
    Worker(String),
    /// The card changed while it was being prepared.
    #[error("card changed while it was being prepared")]
    CardChanged,
    /// Preparation finished but the card holds no JavaScript.
    #[error("card preparation produced no JavaScript")]
    NoJavaScript,
    /// The worker returned a confirmation instead of a preparation.
    #[error("unexpected confirmation result")]
    UnexpectedConfirmation,
    /// Another client's card preparation result is still uncollected.
    #[error("another client has an uncollected card preparation result")]
    ResultUncollected,
    /// The job ended without leaving a result.
    #[error("card preparation finished without a result")]
    NoResult,
}

/// Why a marked assignment could not wait for catalog preparation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AssignmentDeferError {
    /// Another assignment already waits for the catalog.
    #[error("an assignment is already waiting for catalog preparation")]
    AlreadyWaiting,
}

pub(super) struct TranspileResult {
    pub(super) generation: u64,
    pub(super) client: TranspileClient,
    pub(super) source: script::ScriptSource,
    pub(super) lookup: String,
    pub(super) result: Result<(), TranspileError>,
}

impl ScriptWorkState {
    pub(super) fn next_generation(&mut self) -> u64 {
        self.next_generation = self.next_generation.wrapping_add(1);
        self.next_generation
    }

    pub(in crate::scripts) fn catalog_persist_pending(&self) -> bool {
        matches!(self.catalog, Some(CatalogJob::ImportPersisting { .. }))
    }
}

/// Reload transaction state. `generation` fences every prepared candidate
/// and validation result: Cancel and Stop all bump it.
#[derive(Default)]
pub(in crate::scripts) struct ReloadState {
    pub(super) generation: u64,
    pub(super) preparation: Option<PreparationJob>,
    pub(super) validation: Option<ValidationJob>,
    pub(super) validation_context: Option<ValidationContext>,
    pub(super) pending: Option<PendingReload>,
    pub(super) catalog_confirm: bool,
    pub(super) catalog_report: Option<String>,
    pub(super) outcome: Option<ReloadOutcome>,
}

impl ReloadState {
    pub(super) fn clear_pending(&mut self) {
        self.pending = None;
        self.catalog_confirm = false;
    }

    pub(super) fn install(&mut self, pending: PendingReload) {
        self.catalog_confirm = pending.kind.is_catalog();
        self.pending = Some(pending);
    }

    /// Discard a candidate in preparation or awaiting confirmation.
    pub(super) fn invalidate(&mut self) -> Option<ValidationKind> {
        self.generation = self.generation.wrapping_add(1);
        self.preparation = None;
        let validation = self.validation.take().map(|job| job.kind);
        self.clear_pending();
        validation
    }
    pub(super) fn set_validation_context(
        &mut self,
        context: ValidationContext,
    ) -> Option<ReloadContextChange> {
        let Some(current) = self.validation_context.as_ref() else {
            self.validation_context = Some(context);
            return None;
        };
        if current.same_as(&context) {
            return None;
        }
        let dropped_pending_work = self.preparation.is_some()
            || self.validation.is_some()
            || self.pending.is_some()
            || self.catalog_confirm;
        let validation = self.invalidate();
        self.outcome = None;
        self.catalog_report = None;
        self.validation_context = Some(context);
        Some(ReloadContextChange {
            validation,
            dropped_pending_work,
        })
    }
}
