use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::scripts::{expected_for_explicit_write, Scripts};

use super::helpers::not_checked_line;
use super::types::CatalogFailure;
use super::types::CATALOG_CARD_NOT_CHECKED;
use super::validation::{CatalogImportValidation, ValidationBatch, ValidationKind};
use super::work::{CatalogJob, CatalogPersistStage};
use super::CatalogError;

impl Scripts {
    /// Whether a catalog fill or import has been submitted or retained for a
    /// bounded WorkAdmission retry.
    pub fn catalog_work_pending(&self) -> bool {
        self.async_work.catalog.is_some()
    }

    /// Queue the first source-only catalog scan. The caller may retry this
    /// method after a hard refusal; Full is retained internally.
    pub(crate) fn request_catalog_fill(&mut self, root: &Path) -> Result<(), CatalogError> {
        if self.catalog_root.as_deref() == Some(root) && self.catalog_filled {
            return Ok(());
        }
        if let Some(job) = self.async_work.catalog.as_ref() {
            let same_root = match job {
                CatalogJob::FillPending { root: active, .. }
                | CatalogJob::FillRunning { root: active, .. }
                | CatalogJob::ImportPending { root: active, .. }
                | CatalogJob::ImportRunning { root: active, .. }
                | CatalogJob::ImportPersisting { root: active, .. } => active.as_path() == root,
            };
            if !same_root {
                return Err(CatalogError(CatalogFailure::BusyForAnotherRoot));
            }
            return Ok(());
        }
        if self.async_work.catalog_import_result.is_some() {
            return Err(CatalogError(CatalogFailure::UncollectedImportResult));
        }
        let snapshot = Arc::new(self.js.catalog_preparation_snapshot(root)?);
        let generation = self.async_work.next_generation();
        self.async_work.catalog_generation = generation;
        self.async_work.catalog_fill_result = None;
        self.async_work.catalog = Some(CatalogJob::FillPending {
            generation,
            root: root.to_path_buf(),
            snapshot,
        });
        self.submit_catalog_job();
        self.async_work.catalog_fill_result.take().unwrap_or(Ok(()))
    }

    /// Queue an explicit catalog import with bounded preparation and runtime
    /// validation for changed cards.
    pub(crate) fn request_catalog_import(&mut self, root: &Path) -> Result<(), CatalogError> {
        if self.async_work.catalog.is_some() {
            return Err(CatalogError(CatalogFailure::Busy));
        }
        if self.async_work.catalog_import_result.is_some() {
            return Err(CatalogError(CatalogFailure::UncollectedImportResult));
        }
        let snapshot = Arc::new(self.js.catalog_preparation_snapshot(root)?);
        let generation = self.async_work.next_generation();
        self.async_work.catalog_generation = generation;
        self.async_work.catalog_fill_result = None;
        self.async_work.catalog = Some(CatalogJob::ImportPending {
            generation,
            root: root.to_path_buf(),
            snapshot,
        });
        self.submit_catalog_job();
        match self.async_work.catalog_import_result.take() {
            Some((_, result)) => result.map(|_| ()),
            None => Ok(()),
        }
    }

    /// Take the settled import receipt, if any: the root and registered
    /// catalog-card count. A new fill or import is refused until collected.
    pub fn take_catalog_import_result(&mut self) -> Option<(PathBuf, Result<usize, CatalogError>)> {
        self.async_work.catalog_import_result.take()
    }

    pub(crate) fn take_catalog_fill_result(&mut self) -> Option<Result<(), CatalogError>> {
        self.async_work.catalog_fill_result.take()
    }
    /// Synchronous receipt for non-interactive live setup before its session
    /// begins pumping. Interactive callers use `request_catalog_fill` and
    /// advance it from `Scripts::poll`.
    pub fn fill_catalog_blocking(&mut self, root: &Path) -> Result<(), CatalogError> {
        self.request_catalog_fill(root)?;
        while self.catalog_work_pending() {
            self.poll_catalog_job();
            if self.catalog_work_pending() {
                std::thread::yield_now();
            }
        }
        self.async_work.catalog_fill_result.take().unwrap_or(Ok(()))
    }
    /// Submit the queued catalog job to WorkAdmission. A submission failure
    /// is stored once as the async receipt; the requesting method returns it
    /// from that receipt, so one owner holds the error.
    fn submit_catalog_job(&mut self) {
        let Some(job) = self.async_work.catalog.take() else {
            return;
        };
        match job {
            CatalogJob::FillPending {
                generation,
                root,
                snapshot,
            } => {
                self.submit_fill_pending(generation, root, snapshot);
            }
            CatalogJob::ImportPending {
                generation,
                root,
                snapshot,
            } => {
                self.submit_import_pending(generation, root, snapshot);
            }
            CatalogJob::FillRunning {
                generation,
                root,
                task,
            } => {
                self.async_work.catalog = Some(CatalogJob::FillRunning {
                    generation,
                    root,
                    task,
                });
            }
            CatalogJob::ImportRunning {
                generation,
                root,
                task,
            } => {
                self.async_work.catalog = Some(CatalogJob::ImportRunning {
                    generation,
                    root,
                    task,
                });
            }
            CatalogJob::ImportPersisting {
                generation,
                root,
                count,
                not_checked,
                stage,
            } => {
                self.async_work.catalog = Some(CatalogJob::ImportPersisting {
                    generation,
                    root,
                    count,
                    not_checked,
                    stage,
                });
            }
        }
    }

    fn submit_fill_pending(
        &mut self,
        generation: u64,
        root: PathBuf,
        snapshot: Arc<script_js::CatalogPreparationSnapshot>,
    ) {
        let input = match script::preparation::PreparationInput::new(
            generation,
            snapshot.input_bytes(),
            snapshot.scratch_bytes(),
            snapshot.result_bytes(),
        ) {
            Ok(input) => input,
            Err(error) => {
                self.record_catalog_submit_failure(root, false, CatalogError::from(error));
                return;
            }
        };
        let work = Arc::clone(&snapshot).cooperative_diff();
        match script::preparation::submit_cooperative(
            script::preparation::PreparationKind::Catalogue,
            api::identity::Scope::Process,
            input,
            work,
        ) {
            Ok(task) => {
                self.async_work.catalog = Some(CatalogJob::FillRunning {
                    generation,
                    root,
                    task,
                });
            }
            Err(script::preparation::PreparationError::Refused(
                api::work::SubmissionRefusal::Full,
            )) => {
                self.async_work.catalog = Some(CatalogJob::FillPending {
                    generation,
                    root,
                    snapshot,
                });
            }
            Err(error) => {
                self.record_catalog_submit_failure(root, false, CatalogError::from(error));
            }
        }
    }

    fn submit_import_pending(
        &mut self,
        generation: u64,
        root: PathBuf,
        snapshot: Arc<script_js::CatalogPreparationSnapshot>,
    ) {
        let input = match script::preparation::PreparationInput::new(
            generation,
            snapshot.input_bytes(),
            snapshot.scratch_bytes(),
            snapshot.result_bytes(),
        ) {
            Ok(input) => input,
            Err(error) => {
                self.record_catalog_submit_failure(root, true, CatalogError::from(error));
                return;
            }
        };
        let work = Arc::clone(&snapshot).cooperative_prepare();
        match script::preparation::submit_cooperative(
            script::preparation::PreparationKind::Catalogue,
            api::identity::Scope::Process,
            input,
            work,
        ) {
            Ok(task) => {
                self.async_work.catalog = Some(CatalogJob::ImportRunning {
                    generation,
                    root,
                    task,
                });
            }
            Err(script::preparation::PreparationError::Refused(
                api::work::SubmissionRefusal::Full,
            )) => {
                self.async_work.catalog = Some(CatalogJob::ImportPending {
                    generation,
                    root,
                    snapshot,
                });
            }
            Err(error) => {
                self.record_catalog_submit_failure(root, true, CatalogError::from(error));
            }
        }
    }

    fn record_catalog_submit_failure(&mut self, root: PathBuf, import: bool, error: CatalogError) {
        if import {
            self.show(format!("Import catalog: {error}"));
            self.async_work.catalog_import_result = Some((root, Err(error)));
        } else {
            self.show(format!("$RS2B0T registry: {error}"));
            self.async_work.catalog_fill_result = Some(Err(error));
        }
    }

    pub(super) fn poll_catalog_job(&mut self) {
        if matches!(
            self.async_work.catalog,
            Some(CatalogJob::ImportPersisting { .. })
        ) {
            self.poll_catalog_import_persist();
            return;
        }
        let Some(job) = self.take_ready_catalog_job() else {
            return;
        };
        match job {
            CatalogJob::FillRunning {
                generation,
                root,
                task,
            } if generation == self.async_work.catalog_generation => {
                self.finish_catalog_fill(root, task);
            }
            CatalogJob::ImportRunning {
                generation,
                root,
                task,
            } if generation == self.async_work.catalog_generation => {
                self.finish_catalog_import(root, task);
            }
            CatalogJob::FillRunning { .. }
            | CatalogJob::ImportRunning { .. }
            | CatalogJob::FillPending { .. }
            | CatalogJob::ImportPending { .. }
            | CatalogJob::ImportPersisting { .. } => {}
        }
    }

    fn take_ready_catalog_job(&mut self) -> Option<CatalogJob> {
        let finished = match self.async_work.catalog.as_ref() {
            Some(CatalogJob::FillRunning { task, .. }) => task.is_finished(),
            Some(CatalogJob::ImportRunning { task, .. }) => task.is_finished(),
            Some(
                CatalogJob::FillPending { .. }
                | CatalogJob::ImportPending { .. }
                | CatalogJob::ImportPersisting { .. },
            ) => false,
            None => return None,
        };
        if !finished {
            if matches!(
                self.async_work.catalog.as_ref(),
                Some(CatalogJob::FillPending { .. } | CatalogJob::ImportPending { .. })
            ) {
                self.submit_catalog_job();
            }
            return None;
        }
        self.async_work.catalog.take()
    }

    fn finish_catalog_fill(
        &mut self,
        root: PathBuf,
        task: script::preparation::PreparedTask<
            Result<script_js::CatalogDiff, script_js::CatalogWorkerError>,
        >,
    ) {
        match task.join() {
            Ok(Ok(diff)) => {
                self.js.apply_catalog_diff(diff);
                self.js.set_catalog_root(&root);
                self.catalog_root = Some(root);
                self.catalog_filled = true;
                self.async_work.catalog_fill_result = Some(Ok(()));
            }
            Ok(Err(error)) => self.fail_catalog_fill(CatalogError::from(error)),
            Err(error) => self.fail_catalog_fill(CatalogError::from(error)),
        }
    }

    fn finish_catalog_import(
        &mut self,
        root: PathBuf,
        task: script::preparation::PreparedTask<
            Result<script_js::CatalogPreparationResult, script_js::CatalogWorkerError>,
        >,
    ) {
        match task.join() {
            Ok(Ok(result)) => self.complete_catalog_import_preparation(root, result),
            Ok(Err(error)) => {
                self.record_catalog_submit_failure(root, true, CatalogError::from(error))
            }
            Err(error) => self.record_catalog_submit_failure(root, true, CatalogError::from(error)),
        }
    }

    fn poll_catalog_import_persist(&mut self) {
        let Some(CatalogJob::ImportPersisting {
            generation,
            root,
            count,
            not_checked,
            stage,
        }) = self.async_work.catalog.take()
        else {
            return;
        };
        if generation != self.async_work.catalog_generation {
            return;
        }
        let context = ImportPersistContext {
            generation,
            root,
            count,
            not_checked,
        };
        match stage {
            CatalogPersistStage::SavingRoot { stored_root, op } => {
                self.poll_catalog_root_save(context, stored_root, op);
            }
            CatalogPersistStage::WaitingPriorDefer => {
                self.advance_catalog_import_defer(
                    context.generation,
                    context.root,
                    context.count,
                    context.not_checked,
                );
            }
            CatalogPersistStage::SavingDeferred { op } => {
                self.poll_catalog_deferred_save(context, op);
            }
        }
    }

    fn poll_catalog_root_save(
        &mut self,
        context: ImportPersistContext,
        stored_root: PathBuf,
        mut op: api::local_state::PendingCatalogueOp<api::local_state::StoreVersion>,
    ) {
        match op.poll() {
            None => {
                self.async_work.catalog = Some(CatalogJob::ImportPersisting {
                    generation: context.generation,
                    root: context.root,
                    count: context.count,
                    not_checked: context.not_checked,
                    stage: CatalogPersistStage::SavingRoot { stored_root, op },
                });
            }
            Some(Ok(version)) => {
                self.stored_catalog_root = Ok(api::local_state::CatalogueComponent {
                    version,
                    value: Some(stored_root),
                });
                self.advance_catalog_import_defer(
                    context.generation,
                    context.root,
                    context.count,
                    context.not_checked,
                );
            }
            Some(Err(error)) => {
                self.settle_catalog_import_with_unchecked(
                    context.root,
                    Err(CatalogError::persistence(format!(
                        "catalog root: rs2b0t-path: {error}"
                    ))),
                    &context.not_checked,
                );
            }
        }
    }

    fn poll_catalog_deferred_save(
        &mut self,
        context: ImportPersistContext,
        mut op: api::local_state::PendingCatalogueOp<api::local_state::StoreVersion>,
    ) {
        match op.poll() {
            None => {
                self.async_work.catalog = Some(CatalogJob::ImportPersisting {
                    generation: context.generation,
                    root: context.root,
                    count: context.count,
                    not_checked: context.not_checked,
                    stage: CatalogPersistStage::SavingDeferred { op },
                });
            }
            Some(Ok(version)) => {
                self.stored_catalog_deferred = Ok(api::local_state::CatalogueComponent {
                    version,
                    value: false,
                });
                self.settle_catalog_import_with_unchecked(
                    context.root,
                    Ok(context.count),
                    &context.not_checked,
                );
            }
            Some(Err(error)) => {
                self.settle_catalog_import_with_unchecked(
                    context.root,
                    Err(CatalogError::persistence(format!("catalog defer: {error}"))),
                    &context.not_checked,
                );
            }
        }
    }

    fn advance_catalog_import_defer(
        &mut self,
        generation: u64,
        root: PathBuf,
        count: usize,
        not_checked: Vec<String>,
    ) {
        if self.pending_catalog_deferred_save.is_some() {
            self.async_work.catalog = Some(CatalogJob::ImportPersisting {
                generation,
                root,
                count,
                not_checked,
                stage: CatalogPersistStage::WaitingPriorDefer,
            });
            return;
        }
        let expected = match expected_for_explicit_write(&self.stored_catalog_deferred) {
            Ok(expected) => expected,
            Err(error) => {
                self.settle_catalog_import_with_unchecked(
                    root,
                    Err(CatalogError::persistence(format!("catalog defer: {error}"))),
                    &not_checked,
                );
                return;
            }
        };
        let op = self.js.references().submit_save_deferred(expected, false);
        self.async_work.catalog = Some(CatalogJob::ImportPersisting {
            generation,
            root,
            count,
            not_checked,
            stage: CatalogPersistStage::SavingDeferred { op },
        });
    }

    fn fail_catalog_fill(&mut self, error: CatalogError) {
        self.show(format!("$RS2B0T registry: {error}"));
        self.async_work.catalog_fill_result = Some(Err(error));
    }

    fn complete_catalog_import_preparation(
        &mut self,
        root: PathBuf,
        result: script_js::CatalogPreparationResult,
    ) {
        let script_js::CatalogPreparationResult {
            diff,
            prepared,
            warmed,
            prepare_failed,
        } = result;
        let prepared_count = prepared.len();
        let candidate_count = prepared_count + warmed.len();
        let mut candidates = Vec::with_capacity(candidate_count);
        candidates.extend(prepared);
        candidates.extend(warmed);
        if candidates.is_empty() {
            self.apply_and_persist_catalog_import(
                root,
                script_js::CatalogPreparationResult {
                    diff,
                    prepared: candidates,
                    warmed: Vec::new(),
                    prepare_failed,
                },
                Vec::new(),
            );
            return;
        }
        let validation = CatalogImportValidation {
            root,
            diff,
            prepared_count,
            prepare_failed,
            remaining: candidates,
            validated_count: 0,
            prepared: Vec::with_capacity(prepared_count),
            warmed: Vec::with_capacity(candidate_count.saturating_sub(prepared_count)),
            not_checked: Vec::new(),
        };
        if self.spawn_catalog_import_batch(validation) {
            self.clear_notice();
        }
    }

    fn spawn_catalog_import_batch(&mut self, mut validation: CatalogImportValidation) -> bool {
        if validation
            .remaining
            .first()
            .is_some_and(|card| !script_js::validation_card_fits(card))
        {
            let card = validation.remaining.remove(0);
            return self.complete_catalog_import_validation(
                validation,
                vec![(card, script_js::CardValidation::NotChecked)],
            );
        }
        let root = validation.root.clone();
        let batch_len = match script_js::validation_batch_prefix_len(&validation.remaining) {
            Ok(0) => {
                self.settle_catalog_import(
                    root,
                    Err(CatalogError(CatalogFailure::Validation(
                        "catalog validation produced an empty batch".into(),
                    ))),
                );
                return false;
            }
            Ok(batch_len) => batch_len,
            Err(error) => {
                self.settle_catalog_import(
                    root,
                    Err(CatalogError(CatalogFailure::Validation(error.to_string()))),
                );
                return false;
            }
        };
        let remaining = validation.remaining.split_off(batch_len);
        let batch = std::mem::replace(&mut validation.remaining, remaining);
        match self.spawn_validation(batch, ValidationKind::CatalogImport(validation)) {
            Ok(()) => true,
            Err(error) => {
                self.settle_catalog_import(
                    root,
                    Err(CatalogError(CatalogFailure::Validation(error))),
                );
                false
            }
        }
    }

    pub(super) fn complete_catalog_import_validation(
        &mut self,
        mut validation: CatalogImportValidation,
        batch: ValidationBatch,
    ) -> bool {
        let candidate_count = batch.len();
        for (index, (candidate, result)) in batch.into_iter().enumerate() {
            let is_prepared = validation.validated_count + index < validation.prepared_count;
            match result {
                script_js::CardValidation::Validated => {
                    if is_prepared {
                        validation.prepared.push(candidate);
                    } else {
                        validation.warmed.push(candidate);
                    }
                }
                script_js::CardValidation::NotChecked => {
                    self.show(format!(
                        "catalog {}: {CATALOG_CARD_NOT_CHECKED}",
                        candidate.card.name
                    ));
                    validation.not_checked.push(candidate.card.name.clone());
                    if is_prepared {
                        validation.prepared.push(candidate);
                    } else {
                        validation.warmed.push(candidate);
                    }
                }
                script_js::CardValidation::Failed(error) => {
                    self.js.record_prepared_failure(&candidate, &error);
                    if let Some(failure) = self
                        .js
                        .load_failure(&candidate.card.identity_key())
                        .cloned()
                    {
                        validation.prepare_failed.push(failure);
                    }
                    self.show(format!("catalog {}: {error}", candidate.card.name));
                }
            }
        }
        validation.validated_count += candidate_count;
        if !validation.remaining.is_empty() {
            return self.spawn_catalog_import_batch(validation);
        }
        let root = validation.root;
        self.apply_and_persist_catalog_import(
            root,
            script_js::CatalogPreparationResult {
                diff: validation.diff,
                prepared: validation.prepared,
                warmed: validation.warmed,
                prepare_failed: validation.prepare_failed,
            },
            validation.not_checked,
        );
        false
    }

    pub(super) fn settle_catalog_import(
        &mut self,
        root: PathBuf,
        result: Result<usize, CatalogError>,
    ) {
        self.settle_catalog_import_with_unchecked(root, result, &[]);
    }

    fn settle_catalog_import_with_unchecked(
        &mut self,
        root: PathBuf,
        result: Result<usize, CatalogError>,
        not_checked: &[String],
    ) {
        match &result {
            Ok(_) if self.js.load_failure_count() > 0 => {
                if not_checked.is_empty() {
                    self.show_load_failures();
                } else {
                    let failures = self.publish_load_failures().unwrap_or_default();
                    self.show(format!("{failures}; {}", not_checked_line(not_checked)));
                }
            }
            Ok(count) if !not_checked.is_empty() => self.show(format!(
                "Catalog imported: {count} cards; {}",
                not_checked_line(not_checked)
            )),
            Ok(count) => self.show(format!("Catalog imported: {count} cards")),
            Err(error) => self.show(format!("Import catalog: {error}")),
        }
        self.async_work.catalog_import_result = Some((root, result));
    }

    pub(super) fn cancel_catalog_import_validation(
        &mut self,
        kind: Option<ValidationKind>,
        reason: &str,
    ) {
        let Some(ValidationKind::CatalogImport(validation)) = kind else {
            return;
        };
        self.settle_catalog_import(
            validation.root,
            Err(CatalogError(CatalogFailure::Validation(reason.into()))),
        );
    }

    pub(in crate::scripts) fn invalidate_reload_work(&mut self, reason: &str) {
        let invalidated = self.reload.invalidate();
        self.cancel_catalog_import_validation(invalidated, reason);
    }

    fn apply_and_persist_catalog_import(
        &mut self,
        root: PathBuf,
        result: script_js::CatalogPreparationResult,
        not_checked: Vec<String>,
    ) {
        let script_js::CatalogPreparationResult {
            diff,
            prepared,
            warmed,
            prepare_failed,
        } = result;
        self.js.apply_catalog_diff(diff);
        for failure in prepare_failed {
            self.js.record_failure(failure);
        }
        for item in prepared.into_iter().chain(warmed) {
            self.js.commit_prepared_in_memory(item, true);
        }
        self.js.set_catalog_root(&root);
        self.catalog_root = Some(root.clone());
        self.catalog_filled = true;
        let count = self
            .js
            .cards()
            .iter()
            .filter(|card| card.source == script::ScriptSource::Catalog)
            .count();
        let stored_root = match script_js::canonical_catalog_root(&root) {
            Ok(stored_root) => stored_root,
            Err(error) => {
                self.settle_catalog_import_with_unchecked(
                    root,
                    Err(CatalogError::persistence(format!("catalog root: {error}"))),
                    &not_checked,
                );
                return;
            }
        };
        let expected = match expected_for_explicit_write(&self.stored_catalog_root) {
            Ok(expected) => expected,
            Err(error) => {
                self.settle_catalog_import_with_unchecked(
                    root,
                    Err(CatalogError::persistence(format!(
                        "catalog root: rs2b0t-path: {error}"
                    ))),
                    &not_checked,
                );
                return;
            }
        };
        let op = self
            .js
            .references()
            .submit_save_root(expected, Some(stored_root.clone()));
        self.async_work.catalog = Some(CatalogJob::ImportPersisting {
            generation: self.async_work.catalog_generation,
            root,
            count,
            not_checked,
            stage: CatalogPersistStage::SavingRoot { stored_root, op },
        });
    }
}

struct ImportPersistContext {
    generation: u64,
    root: PathBuf,
    count: usize,
    not_checked: Vec<String>,
}
