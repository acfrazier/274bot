use api::identity::Settlement;

use crate::command::{CommandFailure, Completion, FailureKind, Subject};
use crate::session::OperatorSession;

use super::live::{LiveDelivery, SettingsWrite};
use super::staging::{PendingApplicationCommand, PendingApplicationWait};
use super::starts::SettingsCard;
use super::util::sel_from_assignment;
use super::Scripts;

impl Scripts {
    fn settle_pending_application_commands<Io>(&mut self, core: &mut OperatorSession<Io>) {
        #[cfg(feature = "js")]
        self.collect_catalog_import_receipt();
        let pending = std::mem::take(&mut self.pending_application_commands);
        for command in pending {
            let result = self.pending_command_settlement(&command);
            if let Some((terminal, detail)) = result {
                core.settle_later(
                    command.request,
                    Subject::Application,
                    terminal,
                    detail.as_deref(),
                );
            } else if !self.settle_idle_command(core, &command) {
                self.pending_application_commands.push(command);
            }
        }
        #[cfg(feature = "js")]
        self.clear_idle_catalog_results();
    }

    #[cfg(feature = "js")]
    fn collect_catalog_import_receipt(&mut self) {
        self.retain_catalog_fill_result();
        let import_pending = self
            .pending_application_commands
            .iter()
            .any(|pending| pending.wait == PendingApplicationWait::CatalogImport);
        if let Some((root, result)) = import_pending
            .then(|| self.take_catalog_import_result())
            .flatten()
        {
            let result = result.map_err(|error| error.to_string());
            self.catalog_import_command_result = Some(result.clone());
            self.catalog_import_update = Some((root, result));
        }
    }

    fn pending_command_settlement(
        &mut self,
        command: &PendingApplicationCommand,
    ) -> Option<(Settlement<Completion, CommandFailure>, Option<String>)> {
        match command.wait {
            #[cfg(feature = "js")]
            PendingApplicationWait::CatalogFill => self.catalog_fill_settlement(),
            #[cfg(feature = "js")]
            PendingApplicationWait::CatalogImport => self.catalog_import_settlement(),
            #[cfg(feature = "js")]
            PendingApplicationWait::Reload => self.reload_settlement(),
            PendingApplicationWait::RestartSettings => self.restart_settings_settlement(),
        }
    }

    #[cfg(feature = "js")]
    fn catalog_fill_settlement(
        &self,
    ) -> Option<(Settlement<Completion, CommandFailure>, Option<String>)> {
        self.catalog_fill_update
            .as_ref()
            .map(|result| match result {
                Ok(()) => (Settlement::Completed(Completion::Done), None),
                Err(reason) => (
                    Settlement::Failed(CommandFailure::Failed(FailureKind::JobFailed)),
                    Some(reason.clone()),
                ),
            })
    }

    #[cfg(feature = "js")]
    fn catalog_import_settlement(
        &self,
    ) -> Option<(Settlement<Completion, CommandFailure>, Option<String>)> {
        self.catalog_import_command_result
            .as_ref()
            .map(|result| match result {
                Ok(_) => (Settlement::Completed(Completion::Done), None),
                Err(reason) => (
                    Settlement::Failed(CommandFailure::Failed(FailureKind::JobFailed)),
                    Some(reason.clone()),
                ),
            })
    }

    #[cfg(feature = "js")]
    fn reload_settlement(
        &self,
    ) -> Option<(Settlement<Completion, CommandFailure>, Option<String>)> {
        let outcome = self.reload_outcome()?;
        let Some(reason) = outcome.failure() else {
            return Some((Settlement::Completed(Completion::Done), None));
        };
        Some((
            Settlement::Failed(CommandFailure::Failed(FailureKind::JobFailed)),
            Some(reason.to_owned()),
        ))
    }

    fn restart_settings_settlement(
        &mut self,
    ) -> Option<(Settlement<Completion, CommandFailure>, Option<String>)> {
        if self.starts_pending() {
            return None;
        }
        match self.restart_settings_failure.take() {
            Some(reason) => Some((
                Settlement::Failed(CommandFailure::Failed(FailureKind::StartFailed)),
                Some(reason),
            )),
            None => Some((Settlement::Completed(Completion::Done), None)),
        }
    }

    fn settle_idle_command<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        command: &PendingApplicationCommand,
    ) -> bool {
        #[cfg(feature = "js")]
        {
            if command.wait == PendingApplicationWait::Reload && !self.reload_validation_pending() {
                core.settle_later(
                    command.request,
                    Subject::Application,
                    Settlement::Cancelled(api::identity::Cancellation::Operator),
                    None,
                );
                return true;
            }
            if matches!(
                command.wait,
                PendingApplicationWait::CatalogFill | PendingApplicationWait::CatalogImport
            ) && !self.catalog_work_pending()
            {
                core.settle_later(
                    command.request,
                    Subject::Application,
                    Settlement::Completed(Completion::Done),
                    None,
                );
                return true;
            }
        }
        #[cfg(not(feature = "js"))]
        let _ = (core, command);
        false
    }

    #[cfg(feature = "js")]
    fn clear_idle_catalog_results(&mut self) {
        if !self
            .pending_application_commands
            .iter()
            .any(|pending| pending.wait == PendingApplicationWait::CatalogImport)
        {
            self.catalog_import_command_result = None;
        }
        if self.pending_catalog_assignment_commands.is_empty()
            && !self
                .pending_application_commands
                .iter()
                .any(|pending| pending.wait == PendingApplicationWait::CatalogFill)
        {
            self.catalog_fill_update = None;
        }
    }

    /// Fold what settled since the last frame: reload validation, Load Starts and
    /// parameter writes. Call once per UI frame, after [`OperatorSession::poll`].
    pub fn poll<Io>(&mut self, core: &mut OperatorSession<Io>) {
        self.poll_with_profile(core, None);
    }

    /// Whether asynchronous script validation, transpile, catalog, Luau prep,
    /// or settings persistence work is still in flight for the UI poll loop.
    pub fn has_pending_work(&self) -> bool {
        if !self.pending_application_commands.is_empty()
            || !self.pending_assignment_writes.is_empty()
            || !self.pending_start_commands.is_empty()
            || !self.starts.is_empty()
            || !self.admit.is_empty()
        {
            return true;
        }
        #[cfg(any(feature = "js", feature = "luau"))]
        if !self.operator_setting_saves.is_empty() {
            return true;
        }
        #[cfg(feature = "luau")]
        if !self.luau_import_updates.is_empty() || !self.luau_start_work.is_empty() {
            return true;
        }
        #[cfg(feature = "js")]
        if self.has_pending_js_work() {
            return true;
        }
        false
    }

    #[cfg(feature = "js")]
    fn has_pending_js_work(&self) -> bool {
        self.reload_validation_pending()
            || self.catalog_work_pending()
            || self.transpile_pending()
            || self.external_loader_transpile_pending()
            || self.start_preparation_pending()
            || self.async_work.catalog_persist_pending()
            || self.pending_catalog_deferred_save.is_some()
            || self.pending_file_cards_persist.is_some()
            || !self.transpile_queue.is_empty()
            || !self.pending_catalog_assignment_commands.is_empty()
    }

    pub fn poll_with_profile<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: Option<&crate::launch::BoundProfile>,
    ) {
        #[cfg(feature = "js")]
        self.refresh_reload_validation_context(core, profile);
        #[cfg(not(feature = "js"))]
        let _ = profile;
        #[cfg(feature = "luau")]
        self.restore_luau_when_ready(core);
        #[cfg(feature = "luau")]
        self.poll_luau_import_updates();
        #[cfg(any(feature = "js", feature = "luau"))]
        self.poll_operator_settings();
        self.settle_parameter_edits(core);
        #[cfg(feature = "luau")]
        self.poll_luau_work(core);
        #[cfg(feature = "js")]
        self.poll_js_work(core);
        self.release_stopped_restarts(core);
        if !self.admit.is_empty() {
            self.admit_ready(core);
        }
        #[cfg(feature = "luau")]
        self.retire_luau_start_cache();
        self.publish_start_places(core);
        self.settle_starts(core);
        self.settle_start_command_failures(core);
        self.settle_pending_application_commands(core);
        while let Some(write) = core.take_script_assignment_write() {
            self.settle_assignment_write(core, write);
        }
        for write in core.take_settings_writes() {
            self.settle_settings_write(core, write);
        }
        self.pump_copy_queues(core);
        self.sync.observe_restart_activation(core);
        if let Some(summary) = self.sync.take_settled_summary() {
            self.show(summary);
        }
    }

    #[cfg(feature = "js")]
    fn poll_js_work<Io>(&mut self, core: &mut OperatorSession<Io>) {
        self.poll_catalogue_saves(core);
        self.poll_script_work(core);
        self.pump_transpile_queue(core);
        self.settle_pending_catalog_assignment_commands(core);
        self.poll_reload_preparation(core);
        self.poll_reload_validation(core);
        self.poll_catalogue_saves(core);
    }

    fn settle_settings_write<Io>(&mut self, core: &mut OperatorSession<Io>, write: SettingsWrite) {
        let is_sync_write = self.sync.tracks_write(write.op);
        if write.result.delivery() == Some(&LiveDelivery::RESTART_REQUIRED) {
            let card = self.restart_required_card(core, &write);
            if let Some(card) = card {
                self.note_restart_required(core, &write, &card);
                if !is_sync_write {
                    self.sync
                        .queue_single_restart_prompt(write.op, card, &write.profile);
                }
            }
        } else {
            self.settings_cards.remove(&write.op);
        }
        let sync_outcome = self.sync.record(&write);
        if let Some((op, outcome)) = sync_outcome {
            core.set_outcome(op, &write.profile, outcome);
        }
    }

    fn restart_required_card<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        write: &SettingsWrite,
    ) -> Option<SettingsCard> {
        if let Some(card) = self.settings_cards.remove(&write.op) {
            return Some(card);
        }
        self.assignment_restart_card(core, &write.profile)
    }

    fn assignment_restart_card<Io>(
        &self,
        core: &mut OperatorSession<Io>,
        profile: &str,
    ) -> Option<SettingsCard> {
        let assignment = Self::assignment(core, profile)?;
        Some(SettingsCard {
            selection: sel_from_assignment(&assignment)?,
            name: assignment.display_name,
        })
    }

    fn note_restart_required<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        write: &SettingsWrite,
        card: &SettingsCard,
    ) {
        let status = core
            .play()
            .and_then(|play| play.script_native_status(&write.profile));
        self.sync.note_restart_required(
            &write.profile,
            &card.selection,
            status.as_deref().map(|status| status.active_settings),
        );
    }
}
