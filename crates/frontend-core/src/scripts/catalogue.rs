#[cfg(feature = "js")]
use std::path::PathBuf;

#[cfg(feature = "js")]
use api::identity::Settlement;

#[cfg(feature = "js")]
use super::assignment::{PendingAssignmentWrite, PendingCatalogAssignmentCommand};
#[cfg(feature = "js")]
use crate::command::{CommandFailure, Completion, FailureKind, Rejection, Subject};
#[cfg(feature = "js")]
use crate::session::ArmMirror;
#[cfg(feature = "js")]
use crate::session::OperatorSession;

#[cfg(feature = "js")]
use super::CardSource;
use super::Scripts;
#[cfg(feature = "js")]
use super::TranspileError;

#[cfg(feature = "js")]
pub(super) fn expected_for_explicit_write<T>(
    hydrated: &Result<
        api::local_state::CatalogueComponent<T>,
        api::local_state::CatalogueReferenceError,
    >,
) -> Result<Option<api::local_state::StoreVersion>, api::local_state::CatalogueReferenceError> {
    match hydrated {
        Ok(component) => Ok(Some(component.version)),
        Err(api::local_state::CatalogueReferenceError::LegacySourceRefused { .. }) => Ok(None),
        Err(error) => Err(error.clone()),
    }
}

#[cfg(feature = "js")]
pub(super) struct PendingCatalogDeferredSave {
    deferred: bool,
    op: api::local_state::PendingCatalogueOp<api::local_state::StoreVersion>,
    commands: Vec<api::identity::RequestId>,
    queued: Option<(bool, Vec<api::identity::RequestId>)>,
}

#[cfg(feature = "js")]
enum FileCardsPersistStage {
    Hydrating(
        api::local_state::PendingCatalogueOp<
            api::local_state::CatalogueComponent<
                std::sync::Arc<[api::local_state::FileCardReference]>,
            >,
        >,
    ),
    Saving {
        plan: script_js::PlannedFileCardsSave,
        op: api::local_state::PendingCatalogueOp<api::local_state::StoreVersion>,
    },
}

#[cfg(feature = "js")]
pub(super) struct PendingFileCardsPersist {
    stage: FileCardsPersistStage,
    commands: Vec<api::identity::RequestId>,
    dirty: bool,
    queued_commands: Vec<api::identity::RequestId>,
}

#[cfg(feature = "js")]
#[derive(Debug)]
pub(super) struct TranspileEntry {
    source: CardSource,
    lookup: String,
    requests: Vec<api::identity::RequestId>,
}

impl Scripts {
    #[cfg(feature = "js")]
    pub(crate) fn queue_transpile_command(
        &mut self,
        request: api::identity::RequestId,
        source: CardSource,
        lookup: &str,
    ) -> Result<bool, String> {
        if self.js.get(source.to_script(), lookup).is_none() {
            return Err(format!("unavailable: {lookup}"));
        }
        if self.card_is_prepared(source, lookup) {
            return Ok(false);
        }
        self.enqueue_transpile(source, lookup.to_owned(), true, Some(request));
        Ok(true)
    }

    #[cfg(feature = "js")]
    pub(crate) fn queue_transpile_all_command(
        &mut self,
        request: api::identity::RequestId,
    ) -> Result<bool, String> {
        if self.transpile_all_request.is_some() {
            return Err("transpile all is already pending".into());
        }
        let need = self.cards_needing_transpile();
        if need.is_empty() {
            return Ok(false);
        }
        self.transpile_all_request = Some(request);
        self.transpile_all_failure = None;
        if self.transpile_queue.is_empty() {
            self.transpile_done = 0;
        }
        for (source, name) in need {
            self.enqueue_transpile(source, name, false, None);
        }
        self.transpile_total = self.transpile_queue.len();
        self.transpile_armed = true;
        Ok(true)
    }

    #[cfg(feature = "js")]
    pub fn transpile_front(&self) -> Option<(CardSource, &str)> {
        self.transpile_queue
            .front()
            .map(|entry| (entry.source, entry.lookup.as_str()))
    }

    #[cfg(feature = "js")]
    pub fn transpile_progress(&self) -> (usize, usize) {
        (self.transpile_done, self.transpile_total)
    }

    #[cfg(feature = "js")]
    fn enqueue_transpile(
        &mut self,
        source: CardSource,
        lookup: String,
        to_front: bool,
        request: Option<api::identity::RequestId>,
    ) {
        if self.transpile_queue.is_empty() {
            self.transpile_done = 0;
            self.transpile_total = 0;
        }
        if let Some(index) = self
            .transpile_queue
            .iter()
            .position(|entry| entry.source == source && entry.lookup == lookup)
        {
            if let Some(request) = request {
                self.transpile_queue[index].requests.push(request);
            }
            if to_front && index != 0 {
                if let Some(entry) = self.transpile_queue.remove(index) {
                    self.transpile_queue.push_front(entry);
                }
            }
        } else {
            let mut requests = Vec::new();
            if let Some(request) = request {
                requests.push(request);
            }
            let entry = TranspileEntry {
                source,
                lookup,
                requests,
            };
            if to_front {
                self.transpile_queue.push_front(entry);
            } else {
                self.transpile_queue.push_back(entry);
            }
        }
        self.transpile_total = self.transpile_queue.len();
        self.transpile_armed = true;
    }

    #[cfg(feature = "js")]
    pub fn take_catalog_import_update(&mut self) -> Option<(PathBuf, Result<usize, String>)> {
        self.catalog_import_update.take()
    }
    /// Whether the `$RS2B0T` catalog has been registered (or its first-run
    /// prompt handled) this session.
    #[cfg(feature = "js")]
    pub fn catalog_filled(&self) -> bool {
        self.catalog_filled
    }
    #[cfg(feature = "js")]
    /// Effective catalogue root: the environment override, then the saved
    /// root. Profile-specific runtime overrides take precedence at the caller.
    pub fn catalog_root(
        &self,
    ) -> Result<Option<PathBuf>, api::local_state::CatalogueReferenceError> {
        if let Some(root) = script::rs2b0t_env() {
            return Ok(Some(root));
        }
        self.stored_catalog_root
            .as_ref()
            .map(|component| component.value.clone())
            .map_err(Clone::clone)
    }

    #[cfg(feature = "js")]
    /// The hydrated or durably saved first-run import choice.
    pub fn catalog_import_deferred(
        &self,
    ) -> Result<bool, api::local_state::CatalogueReferenceError> {
        self.stored_catalog_deferred
            .as_ref()
            .map(|component| component.value)
            .map_err(Clone::clone)
    }

    #[cfg(feature = "js")]
    /// Whether a non-blocking catalogue reference save or lazy hydration is in flight.
    pub fn catalogue_save_pending(&self) -> bool {
        self.pending_catalog_deferred_save.is_some()
            || self.pending_file_cards_persist.is_some()
            || self.async_work.catalog_persist_pending()
    }

    #[cfg(feature = "js")]
    /// Queue a defer or clear choice without blocking the caller. The hydrated version
    /// is the CAS expected version (`None` after a legacy-source refusal at startup);
    /// the cached value advances only on durable settlement in [`Self::poll`].
    pub fn set_catalog_import_deferred(
        &mut self,
        deferred: bool,
    ) -> Result<(), api::local_state::CatalogueReferenceError> {
        self.queue_catalog_import_deferred(deferred, None)
    }

    #[cfg(feature = "js")]
    pub(crate) fn queue_catalog_import_deferred(
        &mut self,
        deferred: bool,
        command: Option<api::identity::RequestId>,
    ) -> Result<(), api::local_state::CatalogueReferenceError> {
        if let Some(pending) = self.pending_catalog_deferred_save.as_mut() {
            match pending.queued.as_mut() {
                Some((queued_deferred, commands)) => {
                    *queued_deferred = deferred;
                    if let Some(request) = command {
                        commands.push(request);
                    }
                }
                None => {
                    pending.queued = Some((deferred, command.into_iter().collect()));
                }
            }
            return Ok(());
        }
        let expected = expected_for_explicit_write(&self.stored_catalog_deferred)?;
        let op = self
            .js
            .references()
            .submit_save_deferred(expected, deferred);
        self.pending_catalog_deferred_save = Some(PendingCatalogDeferredSave {
            deferred,
            op,
            commands: command.into_iter().collect(),
            queued: None,
        });
        Ok(())
    }

    #[cfg(feature = "js")]
    pub(crate) fn queue_file_cards_persist(&mut self, command: Option<api::identity::RequestId>) {
        if let Some(pending) = self.pending_file_cards_persist.as_mut() {
            pending.dirty = true;
            if let Some(request) = command {
                pending.queued_commands.push(request);
            }
            return;
        }
        self.start_file_cards_persist(command.into_iter().collect());
    }

    #[cfg(feature = "js")]
    pub(crate) fn file_cards_persist_pending(&self) -> bool {
        self.pending_file_cards_persist.is_some()
    }

    #[cfg(feature = "js")]
    pub(crate) fn await_file_cards_persist(&mut self, request: api::identity::RequestId) {
        let Some(pending) = self.pending_file_cards_persist.as_mut() else {
            return;
        };
        if pending.dirty {
            pending.queued_commands.push(request);
        } else {
            pending.commands.push(request);
        }
    }

    #[cfg(feature = "js")]
    fn start_file_cards_persist(&mut self, commands: Vec<api::identity::RequestId>) {
        let stage = match self.js.plan_file_cards_save() {
            script_js::FileCardsSavePlan::Ready(plan) => {
                let op = self.js.submit_file_cards_save(&plan);
                FileCardsPersistStage::Saving { plan, op }
            }
            script_js::FileCardsSavePlan::NeedsHydration => {
                let op = self.js.references().submit_file_cards();
                FileCardsPersistStage::Hydrating(op)
            }
        };
        self.pending_file_cards_persist = Some(PendingFileCardsPersist {
            stage,
            commands,
            dirty: false,
            queued_commands: Vec::new(),
        });
    }

    #[cfg(feature = "js")]
    pub(super) fn poll_catalogue_saves<Io>(&mut self, core: &mut OperatorSession<Io>) {
        self.poll_deferred_save(core);
        self.poll_file_cards_persist(core);
    }

    #[cfg(feature = "js")]
    fn poll_deferred_save<Io>(&mut self, core: &mut OperatorSession<Io>) {
        let Some(mut pending) = self.pending_catalog_deferred_save.take() else {
            return;
        };
        match pending.op.poll() {
            None => {
                self.pending_catalog_deferred_save = Some(pending);
            }
            Some(Ok(version)) => {
                self.stored_catalog_deferred = Ok(api::local_state::CatalogueComponent {
                    version,
                    value: pending.deferred,
                });
                self.settle_deferred_done(core, std::mem::take(&mut pending.commands));
                if let Some((next_deferred, next_commands)) = pending.queued {
                    let op = self
                        .js
                        .references()
                        .submit_save_deferred(Some(version), next_deferred);
                    self.pending_catalog_deferred_save = Some(PendingCatalogDeferredSave {
                        deferred: next_deferred,
                        op,
                        commands: next_commands,
                        queued: None,
                    });
                }
            }
            Some(Err(error)) => {
                let detail = error.to_string();
                self.show(format!("catalog defer: {detail}"));
                self.settle_deferred_failed(core, std::mem::take(&mut pending.commands), &detail);
                if let Some((next_deferred, next_commands)) = pending.queued {
                    self.retry_deferred_save(core, next_deferred, next_commands);
                }
            }
        }
    }

    #[cfg(feature = "js")]
    fn retry_deferred_save<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        next_deferred: bool,
        next_commands: Vec<api::identity::RequestId>,
    ) {
        match expected_for_explicit_write(&self.stored_catalog_deferred) {
            Ok(expected) => {
                let op = self
                    .js
                    .references()
                    .submit_save_deferred(expected, next_deferred);
                self.pending_catalog_deferred_save = Some(PendingCatalogDeferredSave {
                    deferred: next_deferred,
                    op,
                    commands: next_commands,
                    queued: None,
                });
            }
            Err(next_error) => {
                let next_detail = next_error.to_string();
                self.settle_deferred_failed(core, next_commands, &next_detail);
            }
        }
    }

    #[cfg(feature = "js")]
    fn settle_deferred_done<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        commands: Vec<api::identity::RequestId>,
    ) {
        for request in commands {
            core.settle_later(
                request,
                Subject::Application,
                Settlement::Completed(Completion::Done),
                None,
            );
        }
    }

    #[cfg(feature = "js")]
    fn settle_deferred_failed<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        commands: Vec<api::identity::RequestId>,
        detail: &str,
    ) {
        for request in commands {
            core.settle_later(
                request,
                Subject::Application,
                Settlement::Failed(CommandFailure::Failed(FailureKind::WriteFailed)),
                Some(detail),
            );
        }
    }

    #[cfg(feature = "js")]
    fn poll_file_cards_persist<Io>(&mut self, core: &mut OperatorSession<Io>) {
        let Some(mut pending) = self.pending_file_cards_persist.take() else {
            return;
        };
        match pending.stage {
            FileCardsPersistStage::Hydrating(mut op) => match op.poll() {
                None => {
                    pending.stage = FileCardsPersistStage::Hydrating(op);
                    self.pending_file_cards_persist = Some(pending);
                }
                Some(Ok(component)) => {
                    self.js.apply_hydrated_file_references(component);
                    pending.commands.extend(pending.queued_commands);
                    self.start_file_cards_persist(pending.commands);
                }
                Some(Err(error)) => {
                    let reason = self.js.record_file_references_error(&error);
                    self.show(reason.clone());
                    let mut commands = pending.commands;
                    commands.extend(pending.queued_commands);
                    self.settle_deferred_failed(core, commands, &reason);
                }
            },
            FileCardsPersistStage::Saving { plan, mut op } => match op.poll() {
                None => {
                    pending.stage = FileCardsPersistStage::Saving { plan, op };
                    self.pending_file_cards_persist = Some(pending);
                }
                Some(Ok(version)) => {
                    self.js.apply_saved_file_references(version, plan);
                    self.settle_deferred_done(core, std::mem::take(&mut pending.commands));
                    if pending.dirty {
                        self.start_file_cards_persist(pending.queued_commands);
                    }
                }
                Some(Err(error)) => {
                    let reason = format!("catalogue file cards: {error}");
                    self.show(reason.clone());
                    self.settle_deferred_failed(
                        core,
                        std::mem::take(&mut pending.commands),
                        &reason,
                    );
                    if pending.dirty {
                        self.start_file_cards_persist(pending.queued_commands);
                    }
                }
            },
        }
    }
    #[cfg(feature = "js")]
    pub(super) fn pump_transpile_queue<Io>(&mut self, core: &mut OperatorSession<Io>) {
        let settled = if let Some((source, lookup, result)) = self.take_transpile_result() {
            let index = self
                .transpile_queue
                .iter()
                .position(|entry| entry.source == source && entry.lookup == lookup);
            if let Some(entry) = index.and_then(|index| self.transpile_queue.remove(index)) {
                self.finish_transpile_entry(core, entry, result);
            }
            true
        } else {
            false
        };
        let armed = std::mem::replace(&mut self.transpile_armed, false);
        if armed && !settled && !self.transpile_pending() {
            if let Some(entry) = self.transpile_queue.pop_front() {
                match self.request_transpile(entry.source, &entry.lookup) {
                    Ok(()) => self.transpile_queue.push_front(entry),
                    Err(reason) => self.finish_transpile_entry(core, entry, Err(reason)),
                }
            }
        }
        if self.transpile_queue.is_empty() {
            if let Some(request) = self.transpile_all_request.take() {
                let (terminal, detail) = match self.transpile_all_failure.take() {
                    Some(detail) => (
                        Settlement::Failed(CommandFailure::Failed(FailureKind::JobFailed)),
                        Some(detail),
                    ),
                    None => (Settlement::Completed(Completion::Done), None),
                };
                core.settle_later(request, Subject::Application, terminal, detail.as_deref());
                self.transpile_done = 0;
                self.transpile_total = 0;
            }
        } else {
            self.transpile_armed = true;
        }
    }

    #[cfg(feature = "js")]
    fn finish_transpile_entry<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        entry: TranspileEntry,
        result: Result<(), TranspileError>,
    ) {
        self.transpile_done = self.transpile_done.saturating_add(1);
        let (terminal, detail) = match result {
            Ok(()) => (Settlement::Completed(Completion::Done), None),
            Err(error) => {
                let reason = error.to_string();
                self.show(format!("Transpile {}: {reason}", entry.lookup));
                if self.transpile_all_request.is_some() && self.transpile_all_failure.is_none() {
                    self.transpile_all_failure = Some(reason.clone());
                }
                (
                    Settlement::Failed(CommandFailure::Failed(FailureKind::JobFailed)),
                    Some(reason),
                )
            }
        };
        for request in entry.requests {
            core.settle_later(
                request,
                Subject::Application,
                terminal.clone(),
                detail.as_deref(),
            );
        }
    }

    #[cfg(feature = "js")]
    pub(super) fn retain_catalog_fill_result(&mut self) {
        if self.catalog_fill_update.is_some() {
            return;
        }
        if let Some(result) = self.take_catalog_fill_result() {
            self.catalog_fill_update = Some(match result {
                Ok(()) => Ok(()),
                Err(error) => Err(error.to_string()),
            });
        }
    }

    #[cfg(feature = "js")]
    pub(super) fn settle_pending_catalog_assignment_commands<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
    ) {
        if self.pending_catalog_assignment_commands.is_empty() || self.catalog_work_pending() {
            return;
        }
        self.retain_catalog_fill_result();
        let pending = std::mem::take(&mut self.pending_catalog_assignment_commands);
        for command in pending {
            self.settle_catalog_assignment_command(core, command);
        }
    }

    #[cfg(feature = "js")]
    fn settle_catalog_assignment_command<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        command: PendingCatalogAssignmentCommand,
    ) {
        let catalog_failure = self
            .catalog_fill_update
            .as_ref()
            .and_then(|result| result.as_ref().err())
            .cloned();
        if let Some(reason) = catalog_failure {
            if command.restart {
                self.fail_assignment_restart(&command.profile, &reason);
            }
            core.settle_later(
                command.request,
                command.subject,
                Settlement::Failed(CommandFailure::Failed(FailureKind::JobFailed)),
                Some(&reason),
            );
            return;
        }
        let root = command
            .catalog_root
            .clone()
            .or_else(|| self.catalog_root.clone());
        let selection = command.selection.as_script().clone();
        let assignment = match self.assignment_for(&selection, root.as_deref()) {
            Ok(Some(assignment)) => assignment,
            Ok(None) => {
                self.pending_catalog_assignment_commands.push(command);
                return;
            }
            Err(reason) => {
                self.reject_catalog_assignment(core, command, &reason, Rejection::StartRefused);
                return;
            }
        };
        self.clear_pending_browse(&command.profile);
        let log_action = if command.restart {
            "Assign & restart"
        } else {
            "Assign"
        };
        match self.queue_assignment_with_mirror(
            core,
            &command.profile,
            assignment,
            log_action,
            ArmMirror::script_assignment(),
        ) {
            Ok(Some(op)) => {
                self.pending_assignment_writes
                    .entry(op)
                    .or_default()
                    .push(PendingAssignmentWrite {
                        request: command.request,
                        subject: command.subject,
                        profile: command.profile,
                        selection: command.selection,
                        catalog_root: command.catalog_root,
                        restart: command.restart,
                    })
            }
            Ok(None) if command.restart => self.start_assigned_command(
                core,
                PendingAssignmentWrite {
                    request: command.request,
                    subject: command.subject,
                    profile: command.profile,
                    selection: command.selection,
                    catalog_root: command.catalog_root,
                    restart: true,
                },
            ),
            Ok(None) => core.settle_later(
                command.request,
                command.subject,
                Settlement::Completed(Completion::Done),
                None,
            ),
            Err(reason) => {
                self.reject_catalog_assignment(core, command, &reason, Rejection::VaultRefused);
            }
        }
    }

    #[cfg(feature = "js")]
    fn reject_catalog_assignment<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        command: PendingCatalogAssignmentCommand,
        reason: &str,
        rejection: Rejection,
    ) {
        if command.restart {
            self.fail_assignment_restart(&command.profile, reason);
        }
        core.settle_later(
            command.request,
            command.subject,
            Settlement::Failed(CommandFailure::Rejected(rejection)),
            Some(reason),
        );
    }
}
