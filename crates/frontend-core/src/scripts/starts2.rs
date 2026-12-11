use api::identity::Settlement;
use serde_json::Map;

use crate::command::{CommandFailure, Completion, FailureKind};
use crate::operations::OperationId;
use crate::session::{ArmMirror, OperatorSession, StartSettled};

use super::start_admit::{QueuedStart, StartPermit, START_ADMIT_PER_FRAME};
use super::start_tally::Outcome;
use super::util::{
    arm_flags, script_active, sel_from_assignment, slot_names, wall_member, withdrawn_terminal,
};
#[cfg(feature = "js")]
use super::Notice;
use super::{
    LogTo, PendingCard, ScriptStartError, ScriptStartErrorKind, Scripts, StartAttempt, StartKind,
};

impl Scripts {
    /// Stop all. Every live run gets its Stop request before this command
    /// does any other work, so no run starts another tick while the rest
    /// stop (ADR 0023 item 29).
    pub(crate) fn stop_all_with_receipt<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
    ) -> (usize, Option<OperationId>) {
        let names = if core.play().is_some() {
            slot_names(core)
        } else {
            Vec::new()
        };
        core.post_script_stops(&names);
        let cancelled = self.admit.drain();
        for entry in &cancelled {
            self.withdraw_start(&entry.profile, "cancelled");
        }
        let mut cancelled_any = !cancelled.is_empty();
        #[cfg(feature = "js")]
        {
            cancelled_any |= self.cancel_js_start_preparations();
        }
        #[cfg(feature = "luau")]
        {
            cancelled_any |= self.cancel_luau_start_preparations();
        }
        cancelled_any |= self.withdraw_assignment_restarts(None, "cancelled");
        if cancelled_any {
            self.publish_bulk();
        }
        self.publish_start_places(core);
        let (stopped, operation) = if core.play().is_none() {
            (0, None)
        } else {
            let (operation, stopped) = core.stop_scripts(&names);
            (stopped, Some(operation))
        };
        #[cfg(feature = "js")]
        self.invalidate_reload_work("catalog import validation was cancelled");
        let report = format!("Stop all: stopped {stopped}");
        if self.last_bulk_report.as_deref() != Some(report.as_str()) {
            self.last_bulk_report = Some(report);
            if stopped > 0 || cancelled_any {
                self.clear_notice();
            }
        }
        (stopped, operation)
    }

    #[cfg(feature = "js")]
    fn cancel_js_start_preparations(&mut self) -> bool {
        let preparing = self.cancel_all_start_preparations();
        for (profile, _, tallied) in &preparing {
            self.cancel_preparation(profile, *tallied);
        }
        let pending_marked = self
            .cancel_pending_catalog_assignment(None)
            .unwrap_or_default();
        for profile in &pending_marked {
            self.withdraw_start(profile, "cancelled");
        }
        !preparing.is_empty() || !pending_marked.is_empty()
    }

    #[cfg(feature = "luau")]
    fn cancel_luau_start_preparations(&mut self) -> bool {
        let preparing = self.cancel_all_luau_start_preparations();
        for (profile, _, tallied) in &preparing {
            self.cancel_preparation(profile, *tallied);
        }
        !preparing.is_empty()
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    fn cancel_preparation(&mut self, profile: &str, tallied: bool) {
        if tallied {
            if let Some(tally) = &mut self.tally {
                tally.retract_unstarted(profile);
            }
            self.withdraw_start(profile, "cancelled");
        } else {
            self.start_command_skips
                .push((profile.to_string(), "cancelled".to_string()));
        }
    }

    /// The running Start all / marked-Start report, or the last Stop all
    /// report when that came later.
    pub fn last_bulk_report(&self) -> Option<&str> {
        self.last_bulk_report.as_deref()
    }
    pub(super) fn settle_starts<Io>(&mut self, core: &mut OperatorSession<Io>) {
        for StartSettled {
            slot: name,
            outcome,
            ..
        } in core.take_settled_starts()
        {
            let command_outcome = outcome.clone();
            let Some(pending) = self.starts.remove(&name) else {
                self.settle_start_commands(core, &name, command_outcome);
                continue;
            };
            if matches!(&outcome, Some(script::StartOutcome::Ready)) {
                self.sync.clear_restart_badge(&name);
            }
            if pending.kind == StartKind::RestartSettings {
                self.record_restart_settings_failure(&command_outcome);
            }
            match outcome {
                Some(script::StartOutcome::Ready) if pending.kind == StartKind::RestartSettings => {
                }
                Some(script::StartOutcome::Ready) => {
                    self.settle_ready_start(core, &name, pending.card)
                }
                Some(script::StartOutcome::Failed(error)) => {
                    let diagnostic = self.start_failure_diagnostic(pending.card, error);
                    self.report_start_failure(&name, pending.kind, pending.tallied, diagnostic);
                }
                Some(script::StartOutcome::Rejected(error)) => {
                    self.report_start_failure(
                        &name,
                        pending.kind,
                        pending.tallied,
                        error.to_string(),
                    );
                }
                Some(script::StartOutcome::Cancelled) | None => {}
            }
            self.settle_start_commands(core, &name, command_outcome);
        }
    }

    fn record_restart_settings_failure(&mut self, command_outcome: &Option<script::StartOutcome>) {
        if self.restart_settings_failure.is_some() {
            return;
        }
        match command_outcome {
            Some(script::StartOutcome::Failed(reason)) => {
                self.restart_settings_failure = Some(reason.clone());
            }
            Some(script::StartOutcome::Rejected(reason)) => {
                self.restart_settings_failure = Some(reason.to_string());
            }
            _ => {}
        }
    }

    fn settle_ready_start<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        name: &str,
        card: PendingCard,
    ) {
        match card {
            PendingCard::Compiled(id) => self.settle_compiled_ready(core, name, id),
            #[cfg(feature = "js")]
            PendingCard::Loaded(card) => self.settle_loaded_ready(core, name, card),
            #[cfg(feature = "luau")]
            PendingCard::Luau(card) => {
                self.persist_assignment_with_action(core, name, card.assignment(), "Start");
            }
        }
    }

    fn settle_compiled_ready<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        name: &str,
        id: script::CompiledId,
    ) {
        let key = script::compiled_identity_key(id);
        let _ = self.upsert_profile_settings(core, name, ArmMirror::none(), "Start", |settings| {
            settings.script_assignment = Some(script::compiled_assignment(id));
            if settings.script_settings.get(&key).is_none_or(Map::is_empty) {
                let schema_version = if settings.script_settings.contains_key(&key) {
                    1
                } else {
                    script::compiled_card(id)
                        .expect("registered card")
                        .schema_version
                };
                settings.script_settings.insert(
                    key,
                    vault::CompiledSettingsRecord {
                        schema_version,
                        values: Map::new(),
                    }
                    .into_entry(),
                );
            }
        });
    }

    #[cfg(feature = "js")]
    fn settle_loaded_ready<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        name: &str,
        card: Box<script_js::JsCard>,
    ) {
        let key = card.identity_key();
        let had_failure = self.js.load_failure(&key).is_some();
        let current = self.load_failure_line();
        let listing = self
            .shown
            .take_if(|shown| had_failure && Some(&*shown) == current.as_ref());
        let _ = self.js.record_start_result(&card, Ok(()));
        if let Some(shown) = listing {
            let with = self.load_failure_line();
            self.shown.clone_from(&with);
            self.notice = Some(Notice::retract(shown, with));
        }
        self.persist_assignment_with_action(core, name, card.assignment(), "Start");
    }

    fn start_failure_diagnostic(&mut self, card: PendingCard, error: String) -> String {
        match card {
            #[cfg(feature = "js")]
            PendingCard::Loaded(card) => self
                .js
                .record_start_result(
                    &card,
                    Err(script::StartLoadError::RuntimeLoad(error.clone())),
                )
                .err()
                .unwrap_or(error),
            PendingCard::Compiled(_) => error,
            #[cfg(feature = "luau")]
            PendingCard::Luau(_) => error,
        }
    }

    fn settle_start_commands<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        outcome: Option<script::StartOutcome>,
    ) {
        let Some(commands) = self.pending_start_commands.remove(profile) else {
            return;
        };
        for command in commands {
            let (terminal, detail): (Settlement<Completion, CommandFailure>, Option<String>) =
                match outcome.as_ref() {
                    Some(script::StartOutcome::Ready) => {
                        (Settlement::Completed(Completion::Done), None)
                    }
                    Some(script::StartOutcome::Failed(reason)) => (
                        Settlement::Failed(CommandFailure::Failed(FailureKind::StartFailed)),
                        Some(reason.clone()),
                    ),
                    Some(script::StartOutcome::Rejected(reason)) => (
                        Settlement::Failed(CommandFailure::Failed(FailureKind::StartFailed)),
                        Some(reason.to_string()),
                    ),
                    Some(script::StartOutcome::Cancelled) | None => (
                        Settlement::Cancelled(api::identity::Cancellation::Superseded),
                        None,
                    ),
                };
            core.settle_later(
                command.request,
                command.subject,
                terminal,
                detail.as_deref(),
            );
        }
    }

    /// Settle the Start commands of profiles whose Start failed or was skipped
    /// without a slot terminal, so no report waits on a Start that will not run.
    pub(super) fn settle_start_command_failures<Io>(&mut self, core: &mut OperatorSession<Io>) {
        for (profile, reason) in std::mem::take(&mut self.start_command_failures) {
            let Some(commands) = self.pending_start_commands.remove(&profile) else {
                continue;
            };
            for command in commands {
                core.settle_later(
                    command.request,
                    command.subject,
                    Settlement::Failed(CommandFailure::Failed(FailureKind::StartFailed)),
                    Some(&reason),
                );
            }
        }
        for (profile, reason) in std::mem::take(&mut self.start_command_skips) {
            let Some(commands) = self.pending_start_commands.remove(&profile) else {
                continue;
            };
            let terminal = withdrawn_terminal(&reason);
            for command in commands {
                core.settle_later(
                    command.request,
                    command.subject,
                    terminal.clone(),
                    Some(&reason),
                );
            }
        }
        for (command, reason) in std::mem::take(&mut self.withdrawn_restart_commands) {
            core.settle_later(
                command.request,
                command.subject,
                withdrawn_terminal(&reason),
                Some(&reason),
            );
        }
    }

    /// A Start that failed during setup. Its operation already logged the
    /// failure on the bot.
    pub(super) fn report_start_failure(
        &mut self,
        name: &str,
        kind: StartKind,
        tallied: bool,
        diagnostic: String,
    ) {
        match kind {
            #[cfg(feature = "js")]
            StartKind::Reload => {
                self.show(format!("reload: {name}: {diagnostic}"));
                return;
            }
            StartKind::Start | StartKind::RestartSettings => {}
        }
        let message = format!("script: {diagnostic}");
        if tallied
            && self
                .tally
                .as_ref()
                .is_some_and(|t| t.outcome(name).is_some())
        {
            self.tally_record(name, Outcome::Failed(diagnostic.clone()), LogTo::None);
            self.publish_bulk();
        } else {
            self.show(message.clone());
        }
        self.start_command_failures
            .push((name.to_string(), diagnostic));
        self.start_failures.push((name.to_string(), message));
    }

    pub(super) fn admit_ready<Io>(&mut self, core: &mut OperatorSession<Io>) {
        let mut granted = 0;
        while granted < START_ADMIT_PER_FRAME {
            if self.admit.poll() != StartPermit::Grant {
                break;
            }
            let Some(entry) = self.admit.take_head() else {
                break;
            };
            if self.dispatch_queued(core, entry) {
                granted += 1;
            }
        }
    }

    /// `true` when `start_sel` ran (counts against the frame budget).
    fn dispatch_queued<Io>(&mut self, core: &mut OperatorSession<Io>, entry: QueuedStart) -> bool {
        if let Some(reason) = self.queued_start_block_reason(core, &entry) {
            self.drop_queued(&entry, reason);
            return false;
        }
        let catalog = self.admit_catalog.clone();
        let tallied = entry.kind != StartKind::RestartSettings;
        let outcome = self.start_sel(
            core,
            StartAttempt {
                profile: &entry.profile,
                sel: &entry.sel,
                catalog_root: catalog.as_deref(),
                kind: entry.kind,
                tallied,
            },
        );
        match outcome {
            Ok(_) if tallied => self.credit_started(&entry.profile),
            Ok(_) => {}
            Err(error) if error.kind() == ScriptStartErrorKind::Waiting => {
                self.hold_queued_start(entry, &error, tallied);
                return true;
            }
            Err(error) if tallied => self.credit_failed(&entry.profile, &error.to_string()),
            Err(error) => self.show(format!("Restart failed for {}: {error}", entry.profile)),
        }
        true
    }

    fn queued_start_block_reason<Io>(
        &self,
        core: &OperatorSession<Io>,
        entry: &QueuedStart,
    ) -> Option<&'static str> {
        if !wall_member(core, &entry.profile) || core.removal_pending(&entry.profile) {
            return Some("removed");
        }
        if script_active(core, &entry.profile) {
            return Some("already active");
        }
        if entry.assigned.as_ref().is_some_and(|required| {
            Self::assignment(core, &entry.profile)
                .as_ref()
                .and_then(sel_from_assignment)
                .as_ref()
                != Some(required)
        }) {
            return Some("reassigned");
        }
        let (has_arm, latched_now) = arm_flags(core, &entry.profile);
        let arm_lost = entry.had_arm && !has_arm;
        let latch_new = !entry.latched && latched_now;
        if arm_lost || latch_new {
            return Some(if arm_lost {
                "disconnected"
            } else {
                "logged out"
            });
        }
        None
    }

    fn hold_queued_start(&mut self, entry: QueuedStart, error: &ScriptStartError, tallied: bool) {
        if tallied {
            self.tally_record(
                &entry.profile,
                Outcome::Held(error.to_string()),
                LogTo::Slot,
            );
            self.publish_bulk();
        }
        self.admit.return_head(entry);
    }

    fn drop_queued(&mut self, entry: &QueuedStart, reason: &str) {
        if entry.kind == StartKind::RestartSettings {
            self.show(format!("Skipped {}: {reason}", entry.profile));
        } else {
            self.credit_skipped(&entry.profile, reason);
        }
    }

    /// Credit a Start that left the queue through [`Self::start_sel`].
    pub(super) fn credit_queue_outcome(
        &mut self,
        from_queue: bool,
        profile: &str,
        outcome: Result<(), &str>,
    ) {
        if !from_queue {
            return;
        }
        match outcome {
            Ok(()) => self.credit_started(profile),
            Err(error) => self.credit_failed(profile, error),
        }
    }

    fn credit_started(&mut self, profile: &str) {
        self.tally_record(profile, Outcome::Started, LogTo::None);
        self.publish_bulk();
    }

    fn credit_failed(&mut self, profile: &str, error: &str) {
        self.tally_record(profile, Outcome::Failed(error.to_string()), LogTo::Slot);
        self.publish_bulk();
        self.start_command_failures
            .push((profile.to_string(), error.to_string()));
    }

    pub(super) fn credit_skipped(&mut self, profile: &str, reason: &str) {
        self.withdraw_start(profile, reason);
        self.publish_bulk();
    }

    /// A Start that left the queue or its preparation without running:
    /// its tally row says why, and its command settles on the next poll.
    fn withdraw_start(&mut self, profile: &str, reason: &str) {
        self.tally_record(profile, Outcome::Skipped(reason.to_string()), LogTo::Slot);
        self.start_command_skips
            .push((profile.to_string(), reason.to_string()));
    }
    #[cfg(any(feature = "js", feature = "luau"))]
    /// The permit was credited, but the worker had not dispatched a script.
    pub(super) fn skip_unstarted_tally(&mut self, profile: &str, reason: &str) {
        if let Some(tally) = &mut self.tally {
            tally.retract_unstarted(profile);
        }
        self.credit_skipped(profile, reason);
    }

    /// Show the running tally when its text changed (never a planned
    /// action's: its result line reports it).
    pub(crate) fn publish_bulk(&mut self) {
        let Some(tally) = self.tally.as_ref() else {
            return;
        };
        let report = tally.report();
        if self.last_bulk_report.as_deref() == Some(report.as_str()) {
            return;
        }
        let quiet = tally.quiet();
        self.last_bulk_report = Some(report.clone());
        if !quiet {
            self.show(report);
        }
    }

    pub(crate) fn publish_start_places<Io>(&mut self, core: &mut OperatorSession<Io>) {
        if !self.admit.take_publish() {
            return;
        }
        core.publish_start_queue(|name| self.admit.status(name));
    }
}
