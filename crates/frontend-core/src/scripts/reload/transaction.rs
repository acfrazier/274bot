use std::path::PathBuf;
use std::sync::Arc;

use super::apply::CatalogValidation;
use super::helpers::catalog_set_fingerprint;
use super::types::CatalogFailure;
use super::validation::{
    ManualValidation, PreparationJob, PreparationRequest, ValidationBatch, ValidationContext,
    ValidationJob, ValidationKind,
};
use super::{
    CatalogError, PendingReload, ReloadOutcome, ReloadWarning, CATALOG_IMPORT_CANCELLED_NOTICE,
    RELOAD_CONTEXT_CHANGED_NOTICE,
};
use crate::launch::BoundProfile;
use crate::scripts::{sel_from_assignment, CardSource, ScriptChoice, Scripts};
use crate::session::OperatorSession;

impl Scripts {
    /// Whether reload preparation or validation is still running or queued.
    pub fn reload_validation_pending(&self) -> bool {
        self.reload.preparation.is_some() || self.reload.validation.is_some()
    }

    /// The terminal result of the latest reload or catalog refresh.
    pub fn take_reload_outcome(&mut self) -> Option<ReloadOutcome> {
        self.reload.outcome.take()
    }

    pub(crate) fn reload_outcome(&self) -> Option<&ReloadOutcome> {
        self.reload.outcome.as_ref()
    }

    /// The warning awaiting confirmation, if any.
    pub fn reload_warning(&self) -> Option<&ReloadWarning> {
        self.reload
            .pending
            .as_ref()
            .map(|pending| pending.warning())
    }

    pub fn pending_reload(&self) -> Option<&PendingReload> {
        self.reload.pending.as_ref()
    }

    /// A Reload warning awaits confirmation (a cheap check for button
    /// labels; the confirm itself re-checks the candidate against disk).
    pub fn reload_awaiting_confirm(&self) -> bool {
        self.reload
            .pending
            .as_ref()
            .is_some_and(|pending| pending.kind.is_manual())
    }

    /// The next catalog Refresh confirms the warning shown.
    pub fn catalog_refresh_confirm(&self) -> bool {
        self.reload.catalog_confirm
    }

    pub fn catalog_refresh_report(&self) -> Option<&str> {
        self.reload.catalog_report.as_deref()
    }

    pub(super) fn finish_reload(&mut self, outcome: ReloadOutcome) {
        self.reload.outcome = Some(outcome);
    }

    pub(super) fn fail_reload(&mut self, prefix: &str, error: String) {
        self.show(format!("{prefix}: {error}"));
        self.finish_reload(ReloadOutcome::failed(error));
    }

    /// The card a Reload of `profile` targets: its pending Browse
    /// selection, else `heading`, else its assignment. Compiled cards have
    /// nothing to reload.
    pub fn reload_target<Io>(
        &self,
        core: &OperatorSession<Io>,
        profile: Option<&str>,
        heading: Option<&ScriptChoice>,
    ) -> Option<(CardSource, String)> {
        let heading = heading.map(ScriptChoice::as_script);
        let profile = profile?;
        let sel = self
            .pending_browse
            .get(profile)
            .map(|sel| sel.as_script().clone())
            .or_else(|| heading.cloned())
            .or_else(|| assignment_selection(core, profile))?;
        match sel {
            script::ScriptSel::Loaded(source, lookup) => {
                Some((CardSource::from_script(source), lookup))
            }
            script::ScriptSel::Compiled(_) => None,
        }
    }

    /// Whether the next Reload of `target` confirms a shown warning.
    pub fn reload_confirmation_pending(&self, target: Option<&(CardSource, String)>) -> bool {
        target.is_some_and(|(source, lookup)| self.manual_pending_binds(source.to_script(), lookup))
    }

    pub(super) fn submit_preparation(&mut self, request: PreparationRequest) {
        let epoch = self.reload.generation;
        match request {
            PreparationRequest::Manual {
                snapshot,
                manual,
                confirming,
            } => {
                self.submit_manual_preparation(epoch, snapshot, manual, confirming);
            }
            PreparationRequest::Catalog { snapshot, root } => {
                self.submit_catalog_preparation(epoch, snapshot, root);
            }
            PreparationRequest::CatalogConfirmation { snapshot, root } => {
                self.submit_catalog_confirmation(epoch, snapshot, root);
            }
        }
    }

    fn preparation_input(
        &mut self,
        epoch: u64,
        input_bytes: usize,
        scratch_bytes: usize,
        result_bytes: usize,
        prefix: &str,
    ) -> Option<script::preparation::PreparationInput> {
        match script::preparation::PreparationInput::new(
            epoch,
            input_bytes,
            scratch_bytes,
            result_bytes,
        ) {
            Ok(input) => Some(input),
            Err(error) => {
                self.fail_reload(prefix, error.to_string());
                None
            }
        }
    }

    fn submit_manual_preparation(
        &mut self,
        epoch: u64,
        snapshot: Arc<script_js::CardPreparationSnapshot>,
        manual: ManualValidation,
        confirming: bool,
    ) {
        let Some(input) = self.preparation_input(
            epoch,
            snapshot.input_bytes(),
            snapshot.scratch_bytes(),
            snapshot.result_bytes(),
            "reload",
        ) else {
            return;
        };
        let work = Arc::clone(&snapshot).cooperative_prepare();
        match script::preparation::submit_cooperative(
            script::preparation::PreparationKind::Card,
            api::identity::Scope::Process,
            input,
            work,
        ) {
            Ok(task) => {
                self.reload.preparation = Some(PreparationJob::Manual {
                    epoch,
                    task,
                    manual,
                    confirming,
                });
            }
            Err(script::preparation::PreparationError::Refused(
                api::work::SubmissionRefusal::Full,
            )) => {
                self.reload.preparation =
                    Some(PreparationJob::Pending(PreparationRequest::Manual {
                        snapshot,
                        manual,
                        confirming,
                    }));
            }
            Err(error) => self.fail_reload("reload", error.to_string()),
        }
    }

    fn submit_catalog_preparation(
        &mut self,
        epoch: u64,
        snapshot: Arc<script_js::CatalogPreparationSnapshot>,
        root: PathBuf,
    ) {
        let Some(input) = self.preparation_input(
            epoch,
            snapshot.input_bytes(),
            snapshot.scratch_bytes(),
            snapshot.result_bytes(),
            "Refresh catalog",
        ) else {
            return;
        };
        let work = Arc::clone(&snapshot).cooperative_prepare();
        match script::preparation::submit_cooperative(
            script::preparation::PreparationKind::Catalogue,
            api::identity::Scope::Process,
            input,
            work,
        ) {
            Ok(task) => {
                self.reload.preparation = Some(PreparationJob::Catalog { epoch, task, root });
            }
            Err(script::preparation::PreparationError::Refused(
                api::work::SubmissionRefusal::Full,
            )) => {
                self.reload.preparation =
                    Some(PreparationJob::Pending(PreparationRequest::Catalog {
                        snapshot,
                        root,
                    }));
            }
            Err(error) => self.fail_reload("Refresh catalog", error.to_string()),
        }
    }

    fn submit_catalog_confirmation(
        &mut self,
        epoch: u64,
        snapshot: Arc<script_js::CatalogPreparationSnapshot>,
        root: PathBuf,
    ) {
        let Some(input) = self.preparation_input(
            epoch,
            snapshot.input_bytes(),
            snapshot.scratch_bytes(),
            snapshot.result_bytes(),
            "Refresh catalog",
        ) else {
            return;
        };
        let work = Arc::clone(&snapshot).cooperative_diff();
        match script::preparation::submit_cooperative(
            script::preparation::PreparationKind::Catalogue,
            api::identity::Scope::Process,
            input,
            work,
        ) {
            Ok(task) => {
                self.reload.preparation =
                    Some(PreparationJob::CatalogConfirmation { epoch, task, root });
            }
            Err(script::preparation::PreparationError::Refused(
                api::work::SubmissionRefusal::Full,
            )) => {
                self.reload.preparation = Some(PreparationJob::Pending(
                    PreparationRequest::CatalogConfirmation { snapshot, root },
                ));
            }
            Err(error) => self.fail_reload("Refresh catalog", error.to_string()),
        }
    }

    pub(in crate::scripts) fn poll_reload_preparation<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
    ) {
        if matches!(
            self.reload.preparation.as_ref(),
            Some(PreparationJob::Pending(_))
        ) {
            if let Some(PreparationJob::Pending(request)) = self.reload.preparation.take() {
                self.submit_preparation(request);
            }
        }
        let Some(job) = self.reload.preparation.as_ref() else {
            return;
        };
        let Some(epoch) = self.preparation_epoch(job) else {
            return;
        };
        let finished = self.preparation_finished(job);
        let stale = epoch != self.reload.generation;
        if stale {
            self.reload.preparation = None;
        }
        if !stale && finished {
            let Some(job) = self.reload.preparation.take() else {
                return;
            };
            self.finish_prepared_job(core, job);
        }
    }

    fn preparation_epoch(&self, job: &PreparationJob) -> Option<u64> {
        match job {
            PreparationJob::Pending(_) => None,
            PreparationJob::Manual { epoch, .. }
            | PreparationJob::Catalog { epoch, .. }
            | PreparationJob::CatalogConfirmation { epoch, .. } => Some(*epoch),
        }
    }

    fn preparation_finished(&self, job: &PreparationJob) -> bool {
        match job {
            PreparationJob::Pending(_) => false,
            PreparationJob::Manual { task, .. } => task.is_finished(),
            PreparationJob::Catalog { task, .. } => task.is_finished(),
            PreparationJob::CatalogConfirmation { task, .. } => task.is_finished(),
        }
    }

    fn finish_prepared_job<Io>(&mut self, core: &mut OperatorSession<Io>, job: PreparationJob) {
        match job {
            PreparationJob::Pending(_) => unreachable!(),
            PreparationJob::Manual {
                task,
                manual,
                confirming,
                ..
            } => {
                self.finish_manual_job(core, task, manual, confirming);
            }
            PreparationJob::Catalog { task, root, .. } => {
                self.finish_catalog_job(core, task, root);
            }
            PreparationJob::CatalogConfirmation { task, root, .. } => {
                self.finish_catalog_confirmation_job(core, task, root);
            }
        }
    }

    fn finish_manual_job<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        task: script::preparation::PreparedTask<Result<script_js::CardPreparationOutcome, String>>,
        manual: ManualValidation,
        confirming: bool,
    ) {
        match task.join() {
            Ok(Ok(outcome)) => self.complete_manual_preparation(core, manual, confirming, outcome),
            Ok(Err(error)) => self.fail_manual_join(confirming, error),
            Err(error) => self.fail_manual_join(confirming, error.to_string()),
        }
    }

    fn fail_manual_join(&mut self, confirming: bool, error: String) {
        self.clear_pending_if_confirming(confirming);
        self.fail_reload("reload", error);
    }

    fn clear_pending_if_confirming(&mut self, confirming: bool) {
        if confirming {
            self.reload.clear_pending();
        }
    }

    fn finish_catalog_job<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        task: script::preparation::PreparedTask<
            Result<script_js::CatalogPreparationResult, script_js::CatalogWorkerError>,
        >,
        root: PathBuf,
    ) {
        match task.join() {
            Ok(Ok(result)) => self.complete_catalog_preparation(core, root, result),
            Ok(Err(error)) => self.fail_reload("Refresh catalog", error.to_string()),
            Err(error) => self.fail_reload("Refresh catalog", error.to_string()),
        }
    }

    fn finish_catalog_confirmation_job<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        task: script::preparation::PreparedTask<
            Result<script_js::CatalogDiff, script_js::CatalogWorkerError>,
        >,
        root: PathBuf,
    ) {
        match task.join() {
            Ok(Ok(diff)) => self.complete_catalog_confirmation(core, root, diff),
            Ok(Err(error)) => self.fail_reload("Refresh catalog", error.to_string()),
            Err(error) => self.fail_reload("Refresh catalog", error.to_string()),
        }
    }

    fn complete_manual_preparation<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        mut manual: ManualValidation,
        confirming: bool,
        outcome: script_js::CardPreparationOutcome,
    ) {
        match outcome {
            script_js::CardPreparationOutcome::Confirmed if confirming => {
                let outcome = self.commit_manual_pending(core);
                self.finish_reload(outcome);
            }
            script_js::CardPreparationOutcome::Confirmed => {
                self.fail_reload("reload", "unexpected confirmation result".into());
            }
            script_js::CardPreparationOutcome::Unchanged => {
                self.clear_pending_if_confirming(confirming);
                self.show(script::NOTHING_CHANGED_RELOAD);
                self.finish_reload(ReloadOutcome::NOTHING_CHANGED);
            }
            script_js::CardPreparationOutcome::Prepared(prepared) => {
                manual.fingerprint.clone_from(&prepared.fingerprint);
                match self.spawn_validation(vec![prepared], ValidationKind::Manual(manual)) {
                    Ok(()) => self.clear_notice(),
                    Err(error) => self.fail_reload("reload", error),
                }
            }
            script_js::CardPreparationOutcome::Failed { error, failure } => {
                self.js.record_failure(failure);
                self.clear_pending_if_confirming(confirming);
                self.fail_reload("reload", error);
            }
        }
    }

    fn complete_catalog_preparation<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        root: PathBuf,
        result: script_js::CatalogPreparationResult,
    ) {
        let script_js::CatalogPreparationResult {
            diff,
            prepared,
            warmed,
            prepare_failed,
        } = result;
        if diff.is_noop() && prepared.is_empty() && warmed.is_empty() && prepare_failed.is_empty() {
            self.reload.catalog_report = Some(script::NOTHING_CHANGED_CATALOG.into());
            self.show(script::NOTHING_CHANGED_CATALOG);
            self.finish_reload(ReloadOutcome::NOTHING_CHANGED);
            return;
        }
        for failure in &prepare_failed {
            self.js.record_failure(failure.clone());
        }
        let prepared_count = prepared.len();
        let mut candidates = Vec::with_capacity(prepared_count + warmed.len());
        candidates.extend(prepared);
        candidates.extend(warmed);
        if candidates.is_empty() {
            self.complete_catalog_validation(CatalogValidation {
                core,
                root,
                diff,
                prepared_count,
                prepare_failed,
                batch: Vec::new(),
            });
            return;
        }
        let had_prepare_failure = !prepare_failed.is_empty();
        let kind = ValidationKind::Catalog {
            root,
            diff,
            prepared_count,
            prepare_failed,
        };
        match self.spawn_validation(candidates, kind) {
            Ok(()) if !had_prepare_failure => self.clear_notice(),
            Ok(()) => {}
            Err(error) => self.fail_reload("Refresh catalog", error),
        }
    }
    fn complete_catalog_confirmation<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        root: PathBuf,
        diff: script_js::CatalogDiff,
    ) {
        let confirmed = self.reload.pending.as_ref().is_some_and(|pending| {
            if pending.warning.epoch != self.reload.generation {
                return false;
            }
            let Some(catalog) = pending.kind.as_catalog() else {
                return false;
            };
            catalog.root == root
                && catalog.added == diff.added
                && catalog.removed == diff.removed
                && catalog.set_fingerprint == catalog_set_fingerprint(&diff)
        });
        if confirmed {
            let outcome = self.commit_catalog_pending(core, diff);
            self.finish_reload(outcome);
        } else {
            self.reload.clear_pending();
            self.begin_refresh_catalog(core, &root);
        }
    }

    pub(in crate::scripts) fn refresh_reload_validation_context<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        profile: Option<&BoundProfile>,
    ) {
        let Some(change) = self
            .reload
            .set_validation_context(ValidationContext::resolve(core, profile))
        else {
            return;
        };
        let import_cancelled = matches!(&change.validation, Some(ValidationKind::CatalogImport(_)));
        self.cancel_catalog_import_validation(
            change.validation,
            "selected content changed during catalog validation",
        );
        if change.dropped_pending_work {
            api::host_log!(
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Info,
                "Script reload work was discarded because selected content changed."
            );
            self.show(if import_cancelled {
                CATALOG_IMPORT_CANCELLED_NOTICE
            } else {
                RELOAD_CONTEXT_CHANGED_NOTICE
            });
        }
    }

    pub(super) fn spawn_validation(
        &mut self,
        prepared: Vec<script_js::PreparedCard>,
        kind: ValidationKind,
    ) -> Result<(), String> {
        if self.reload.validation.is_some() {
            return Err("script validation already running".into());
        }
        let context = self
            .reload
            .validation_context
            .as_ref()
            .ok_or("missing selected game data")?;
        let (context_stamp, game_data, named_banks) = match context {
            ValidationContext::Missing { reason, .. } => return Err((*reason).into()),
            ValidationContext::Ready {
                stamp,
                game_data,
                named_banks,
                ..
            } => (*stamp, Arc::clone(game_data), Arc::clone(named_banks)),
        };
        let epoch = self.reload.generation;
        let receiver =
            script_js::LoadIsolate::validate_prepared_batch(prepared, game_data, named_banks)
                .map_err(|error| error.to_string())?;
        self.reload.validation = Some(ValidationJob {
            epoch,
            context: context_stamp,
            receiver,
            kind,
        });
        Ok(())
    }

    /// Fold a finished validation batch only for its reload generation and
    /// exact selected-content context.
    pub(in crate::scripts) fn poll_reload_validation<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
    ) {
        use std::sync::mpsc::TryRecvError;
        let batch = self
            .reload
            .validation
            .as_ref()
            .and_then(|job| match job.receiver.try_recv() {
                Ok(batch) => Some(Some(batch)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(None),
            });
        let Some(batch) = batch else {
            return;
        };
        let Some(job) = self.reload.validation.take() else {
            return;
        };
        if self.validation_batch_stale(&job) {
            self.cancel_catalog_import_validation(
                Some(job.kind),
                "selected content changed before catalog validation completed",
            );
            return;
        }
        let Some(batch) = batch else {
            let error = "script validation worker exited without a result".to_string();
            self.fail_missing_validation_result(job.kind, error);
            return;
        };
        self.settle_validation_batch(core, job.kind, batch);
    }

    fn validation_batch_stale(&self, job: &ValidationJob) -> bool {
        job.epoch != self.reload.generation
            || self
                .reload
                .validation_context
                .as_ref()
                .map(ValidationContext::stamp)
                != Some(job.context)
    }

    fn fail_missing_validation_result(&mut self, kind: ValidationKind, error: String) {
        match kind {
            ValidationKind::CatalogImport(validation) => self.settle_catalog_import(
                validation.root,
                Err(CatalogError(CatalogFailure::Validation(error))),
            ),
            _ => {
                self.show(error.clone());
                self.finish_reload(ReloadOutcome::failed(error));
            }
        }
    }

    fn settle_validation_batch<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        kind: ValidationKind,
        batch: ValidationBatch,
    ) {
        match kind {
            ValidationKind::Manual(manual) => self.complete_manual_validation(core, manual, batch),
            ValidationKind::Catalog {
                root,
                diff,
                prepared_count,
                prepare_failed,
            } => {
                self.complete_catalog_validation(CatalogValidation {
                    core,
                    root,
                    diff,
                    prepared_count,
                    prepare_failed,
                    batch,
                });
            }
            ValidationKind::CatalogImport(validation) => {
                self.complete_catalog_import_validation(validation, batch);
            }
        }
    }
}

pub(super) fn assignment_selection<Io>(
    core: &OperatorSession<Io>,
    profile: &str,
) -> Option<script::ScriptSel> {
    Scripts::assignment(core, profile).and_then(|a| sel_from_assignment(&a))
}
