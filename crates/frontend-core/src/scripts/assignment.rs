use std::path::PathBuf;

use api::identity::Settlement;
use vault::ScriptAssignment;

use crate::command::{CommandFailure, Completion, FailureKind, Subject};
use crate::operations::OperationId;
use crate::session::{ArmMirror, OperatorSession, ScriptAssignmentWrite};

use super::util::script_active;
use super::{sel_from_assignment, LogTo, Outcome, ScriptChoice, ScriptSettingsLog, Scripts};

#[cfg(feature = "js")]
#[derive(Debug)]
pub(super) struct PendingCatalogAssignmentCommand {
    pub(super) request: api::identity::RequestId,
    pub(super) subject: Subject,
    pub(super) profile: String,
    pub(super) selection: ScriptChoice,
    pub(super) catalog_root: Option<PathBuf>,
    pub(super) restart: bool,
}

/// One Assign or Assign & restart member: the row's request and subject,
/// the bot, its card and the catalogue root the card resolves against.
#[derive(Debug)]
pub(crate) struct PendingAssignmentWrite {
    pub(crate) request: api::identity::RequestId,
    pub(crate) subject: Subject,
    pub(crate) profile: String,
    pub(crate) selection: ScriptChoice,
    pub(crate) catalog_root: Option<PathBuf>,
    pub(crate) restart: bool,
}

#[derive(Debug)]
pub(crate) enum AssignmentCommandResult {
    Done,
    Operation(OperationId),
    Later,
    Skipped(crate::command::SkipReason),
    Rejected(String),
}

impl Scripts {
    #[cfg(feature = "js")]
    pub(crate) fn defer_assignment_command(
        &mut self,
        request: api::identity::RequestId,
        subject: Subject,
        profile: String,
        selection: ScriptChoice,
        catalog_root: Option<PathBuf>,
        restart: bool,
    ) {
        self.pending_catalog_assignment_commands
            .push(PendingCatalogAssignmentCommand {
                request,
                subject,
                profile,
                selection,
                catalog_root,
                restart,
            });
    }

    pub(crate) fn dispatch_assignment_command<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        command: PendingAssignmentWrite,
    ) -> AssignmentCommandResult {
        let PendingAssignmentWrite {
            request,
            subject,
            profile,
            selection,
            catalog_root,
            restart,
        } = command;
        if restart {
            self.open_tally("Assign & restart");
            self.tally_record(&profile, Outcome::Queued, LogTo::None);
            self.publish_bulk();
        }
        if !restart && script_active(core, &profile) {
            return AssignmentCommandResult::Skipped(crate::command::SkipReason::ScriptActive);
        }
        let selected_script = selection.as_script().clone();
        let assignment = match self.assignment_for(&selected_script, catalog_root.as_deref()) {
            Ok(Some(assignment)) => assignment,
            Ok(None) => {
                return self.defer_or_refuse_assignment(
                    request,
                    subject,
                    profile,
                    selection,
                    catalog_root,
                    restart,
                )
            }
            Err(reason) => {
                if restart {
                    self.fail_assignment_restart(&profile, &reason);
                }
                return AssignmentCommandResult::Rejected(reason);
            }
        };
        self.clear_pending_browse(&profile);
        let log_action = if restart {
            "Assign & restart"
        } else {
            "Assign"
        };
        let write = if restart {
            self.queue_assignment_with_mirror(
                core,
                &profile,
                assignment,
                log_action,
                ArmMirror::script_assignment(),
            )
        } else {
            self.queue_assignment(core, &profile, assignment, log_action)
        };
        self.finish_assignment_write(
            core,
            write,
            PendingAssignmentWrite {
                request,
                subject,
                profile,
                selection,
                catalog_root,
                restart,
            },
        )
    }

    fn defer_or_refuse_assignment(
        &mut self,
        request: api::identity::RequestId,
        subject: Subject,
        profile: String,
        selection: ScriptChoice,
        catalog_root: Option<PathBuf>,
        restart: bool,
    ) -> AssignmentCommandResult {
        #[cfg(feature = "js")]
        {
            self.defer_assignment_command(
                request,
                subject,
                profile,
                selection,
                catalog_root,
                restart,
            );
            AssignmentCommandResult::Later
        }
        #[cfg(not(feature = "js"))]
        {
            let _ = (request, subject, profile, selection, catalog_root, restart);
            AssignmentCommandResult::Rejected(
                script::surface::SurfaceError::NoFactory(script::surface::SurfaceKind::Js)
                    .to_string(),
            )
        }
    }

    fn finish_assignment_write<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        write: Result<Option<OperationId>, String>,
        command: PendingAssignmentWrite,
    ) -> AssignmentCommandResult {
        let PendingAssignmentWrite {
            request,
            subject,
            profile,
            selection,
            catalog_root,
            restart,
        } = command;
        match write {
            Ok(Some(op)) if restart => {
                self.pending_assignment_writes.entry(op).or_default().push(
                    PendingAssignmentWrite {
                        request,
                        subject,
                        profile,
                        selection,
                        catalog_root,
                        restart: true,
                    },
                );
                AssignmentCommandResult::Later
            }
            Ok(Some(op)) => AssignmentCommandResult::Operation(op),
            Ok(None) if restart => {
                self.start_assigned_command(
                    core,
                    PendingAssignmentWrite {
                        request,
                        subject,
                        profile,
                        selection,
                        catalog_root,
                        restart: true,
                    },
                );
                AssignmentCommandResult::Later
            }
            Ok(None) => AssignmentCommandResult::Done,
            Err(reason) => {
                if restart {
                    self.fail_assignment_restart(&profile, &reason);
                }
                AssignmentCommandResult::Rejected(reason)
            }
        }
    }

    /// `profile`'s last successful assignment (as saved, staged edits
    /// included).
    pub(crate) fn assignment<Io>(
        core: &OperatorSession<Io>,
        profile: &str,
    ) -> Option<ScriptAssignment> {
        core.vault()
            .and_then(|v| v.get(profile))
            .and_then(|p| p.settings.script_assignment.clone())
    }

    /// The display name of `profile`'s last successful assignment.
    pub fn assignment_name<'a, Io>(
        core: &'a OperatorSession<Io>,
        profile: &str,
    ) -> Option<&'a str> {
        core.vault()
            .and_then(|v| v.get(profile))
            .and_then(|p| p.settings.script_assignment.as_ref())
            .map(|a| a.display_name.as_str())
    }

    /// `profile`'s last successful assignment (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn profile_assignment<Io>(
        core: &OperatorSession<Io>,
        profile: &str,
    ) -> Option<ScriptAssignment> {
        Self::assignment(core, profile)
    }

    /// The card a profile's script heading names: its pending Browse
    /// selection, else its last successful assignment.
    pub fn heading<Io>(&self, core: &OperatorSession<Io>, profile: &str) -> Option<ScriptChoice> {
        if let Some(sel) = self.pending_browse.get(profile) {
            return Some(sel.duplicate());
        }
        Self::assignment(core, profile)
            .and_then(|a| sel_from_assignment(&a))
            .map(ScriptChoice::from_script)
    }

    /// The label of [`Self::heading`], borrowed (no copy): the pending
    /// Browse selection's label, else the assignment's display name.
    pub fn heading_label<'a, Io>(
        &'a self,
        core: &'a OperatorSession<Io>,
        profile: &str,
    ) -> Option<&'a str> {
        if let Some(sel) = self.pending_browse.get(profile) {
            return Some(sel.label());
        }
        Self::assignment_name(core, profile)
    }

    /// Whether `profile`'s Browse selection differs from its assignment.
    pub fn heading_is_pending<Io>(&self, core: &OperatorSession<Io>, profile: &str) -> bool {
        let Some(pending) = self.pending_browse.get(profile) else {
            return false;
        };
        match Self::assignment(core, profile) {
            None => true,
            Some(asg) => sel_from_assignment(&asg).as_ref() != Some(pending.as_script()),
        }
    }

    pub(crate) fn set_pending_browse(&mut self, profile: &str, sel: ScriptChoice) {
        self.pending_browse.insert(profile.to_string(), sel);
    }

    pub fn pending_browse(&self, profile: &str) -> Option<&ScriptChoice> {
        self.pending_browse.get(profile)
    }

    /// Stage `profile`'s settings and queue their durable write.
    pub(super) fn upsert_profile_settings<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        mirror: ArmMirror,
        log_action: &'static str,
        edit: impl FnOnce(&mut vault::ProfileSettings),
    ) -> Result<OperationId, String> {
        let setting_identity = mirror.script_settings_identity();
        let result = core.vault().map(|vault| {
            if mirror.is_native_settings() {
                core.profile_for_edit(profile).cloned()
            } else {
                vault.get(profile).cloned()
            }
        });
        let result = match result {
            None => Err("script: vault locked".to_string()),
            Some(None) => Err(format!("script: no profile {profile}")),
            Some(Some(mut row)) => {
                let audit = setting_identity
                    .as_deref()
                    .map(|identity| self.script_settings_log(identity, log_action));
                edit(&mut row.settings);
                let result = core.save_profile_with_log_action(row, mirror, "script", log_action);
                if let (Ok(op), Some(audit)) = (result.as_ref(), audit) {
                    core.track_script_settings_log(*op, audit);
                }
                result
            }
        };
        if let Err(error) = &result {
            self.show(error.clone());
        }
        result
    }

    pub(super) fn script_settings_log(
        &self,
        identity: &str,
        action: &'static str,
    ) -> ScriptSettingsLog {
        if let Some(name) = identity.strip_prefix("compiled:") {
            if let Some(card) = script::compiled_id(name).and_then(script::compiled_card) {
                return ScriptSettingsLog {
                    identity: identity.to_string(),
                    card: card.name.to_string(),
                    action,
                    schema: (card.schema)().to_vec(),
                };
            }
        }
        #[cfg(feature = "js")]
        if let Some((source, lookup)) = identity.split_once(':') {
            if let Some(card) =
                script::parse_source_kind(source).and_then(|source| self.js.get(source, lookup))
            {
                return ScriptSettingsLog {
                    identity: identity.to_string(),
                    card: card.name.clone(),
                    action,
                    schema: card.settings_schema.clone(),
                };
            }
        }
        ScriptSettingsLog {
            identity: identity.to_string(),
            card: identity.to_string(),
            action,
            schema: Vec::new(),
        }
    }

    /// Save `profile`'s last successful assignment. Re-starting the same
    /// card writes nothing.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn persist_assignment<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        assignment: ScriptAssignment,
    ) -> bool {
        self.persist_assignment_with_action(core, profile, assignment, "assignment")
    }

    pub(crate) fn queue_assignment<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        assignment: ScriptAssignment,
        log_action: &'static str,
    ) -> Result<Option<OperationId>, String> {
        self.queue_assignment_with_mirror(core, profile, assignment, log_action, ArmMirror::none())
    }

    pub(super) fn queue_assignment_with_mirror<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        assignment: ScriptAssignment,
        log_action: &'static str,
        mirror: ArmMirror,
    ) -> Result<Option<OperationId>, String> {
        if Self::assignment(core, profile).as_ref() == Some(&assignment) {
            return Ok(None);
        }
        self.upsert_profile_settings(core, profile, mirror, log_action, |settings| {
            settings.script_assignment = Some(assignment);
        })
        .map(Some)
    }

    pub(crate) fn persist_assignment_with_action<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        assignment: ScriptAssignment,
        log_action: &'static str,
    ) -> bool {
        self.queue_assignment(core, profile, assignment, log_action)
            .is_ok()
    }

    #[cfg(feature = "js")]
    pub(crate) fn mark_assignment_unavailable<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        reason: impl Into<String>,
    ) {
        let reason = reason.into();
        let _ = self.upsert_profile_settings(
            core,
            profile,
            ArmMirror::none(),
            "unavailable",
            |settings| {
                if let Some(asg) = settings.script_assignment.as_mut() {
                    asg.unavailable = Some(reason);
                }
            },
        );
    }
    pub(super) fn settle_assignment_write<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        write: ScriptAssignmentWrite,
    ) {
        let Some(commands) = self.pending_assignment_writes.remove(&write.op()) else {
            return;
        };
        let failure = if write.result().is_failed() {
            Some(
                write
                    .result()
                    .error()
                    .unwrap_or("profile assignment write failed"),
            )
        } else if write.result().is_superseded() {
            Some("profile assignment was superseded")
        } else {
            None
        };
        for command in commands {
            if let Some(reason) = failure {
                if command.restart {
                    self.fail_assignment_restart(&command.profile, reason);
                }
                core.settle_later(
                    command.request,
                    command.subject,
                    Settlement::Failed(CommandFailure::Failed(FailureKind::WriteFailed)),
                    Some(reason),
                );
            } else if command.restart {
                self.start_assigned_command(core, command);
            } else {
                core.settle_later(
                    command.request,
                    command.subject,
                    Settlement::Completed(Completion::Done),
                    None,
                );
            }
        }
    }

    pub(super) fn fail_assignment_restart(&mut self, profile: &str, reason: &str) {
        self.tally_record(profile, Outcome::Failed(reason.to_owned()), LogTo::None);
        self.publish_bulk();
    }

    pub(super) fn start_assigned_command<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        command: PendingAssignmentWrite,
    ) {
        let state = core.play().map_or(script::RunState::Idle, |play| {
            play.script_state(&command.profile)
        });
        let stopping = matches!(
            state,
            script::RunState::Starting | script::RunState::Running | script::RunState::Paused
        );
        if stopping {
            core.stop_script(&command.profile);
        }
        match self.queue_restart(
            core,
            &command.profile,
            command.selection.as_script().clone(),
            stopping || state == script::RunState::Stopping,
        ) {
            Ok(()) => {
                self.register_start_command(command.profile, command.request, command.subject);
                self.admit_starts(core, command.catalog_root.as_deref());
            }
            Err(reason) => {
                self.fail_assignment_restart(&command.profile, &reason);
                core.settle_later(
                    command.request,
                    command.subject,
                    Settlement::Failed(CommandFailure::Failed(FailureKind::StartFailed)),
                    Some(&reason),
                );
            }
        }
    }
}
