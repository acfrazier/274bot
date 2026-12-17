//! Profile-write and profile-delete dispatch: staging, import and the
//! rejection of a write the vault will not take.

use super::*;
use crate::command::{AccountCommand, ProfileCommand};

impl<Io> OperatorSession<Io> {
    pub(super) fn settle_profile_write_rejected(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        names: &[String],
        reason: Rejection,
        detail: String,
        submitted: &mut Submitted,
    ) {
        if command
            == OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::CreateProfile))
        {
            self.settle_app(
                request,
                command,
                Applied::Rejected(reason, Some(detail)),
                submitted,
            );
        } else {
            for name in names {
                self.settle_member(
                    request,
                    command,
                    name,
                    Applied::Rejected(reason, Some(detail.clone())),
                    submitted,
                );
            }
        }
    }

    pub(super) fn apply_staged_profile_write(
        &mut self,
        write: StagedProfileWrite,
    ) -> Result<OperationId, String> {
        match write.rename_from.as_deref() {
            Some(old) => {
                let old = old.to_string();
                self.rename_profile(&old, write.profile, write.mirror, write.label)
            }
            None if write.creating => self.create_profile(write.profile, write.mirror, write.label),
            None => self.save_profile(write.profile, write.mirror, write.label),
        }
    }

    pub(super) fn dispatch_profile_write<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        application_admitted: bool,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let names = self.write_names(request, command);
        if !self.write_admitted(command, application_admitted, &names) {
            self.release_names(names);
            return;
        }
        let mut models = surface.models();
        #[cfg(feature = "js")]
        if self.try_dispatch_imported_profile_write(
            request,
            command,
            &names,
            &mut models,
            submitted,
        ) {
            self.release_names(names);
            return;
        }
        let editor_submission = if models.editor.is_some() {
            let Some(scripts) = models.scripts.as_deref() else {
                self.settle_profile_write_rejected(
                    request,
                    command,
                    &names,
                    Rejection::NoModel,
                    "profile form save requires the script model".into(),
                    submitted,
                );
                self.release_names(names);
                return;
            };
            let editor = models.editor.as_deref_mut().expect("checked above");
            match editor.save(self, scripts, command) {
                Ok(submission) => Some(submission),
                Err(error) => {
                    let (reason, detail) = self.save_refusal(error, editor);
                    self.settle_profile_write_rejected(
                        request, command, &names, reason, detail, submitted,
                    );
                    self.release_names(names);
                    return;
                }
            }
        } else {
            None
        };
        match self.commands.profile_write.take() {
            Some(write) => {
                let (source, destination) = editor_submission
                    .unwrap_or_else(|| (write.rename_from.clone(), write.profile.username.clone()));
                let result = self.apply_staged_profile_write(write);
                self.notify_write_outcome(&mut models, &result, source.as_deref(), &destination);
                self.settle_form_write(request, command, result, submitted);
            }
            None => {
                self.settle_profile_write_rejected(
                    request,
                    command,
                    &names,
                    Rejection::NotStaged,
                    "nothing staged to save".into(),
                    submitted,
                );
            }
        }
        self.release_names(names);
    }

    #[cfg(feature = "js")]
    pub(super) fn try_dispatch_imported_profile_write(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        names: &[String],
        models: &mut crate::models::Models<'_>,
        submitted: &mut Submitted,
    ) -> bool {
        let imported = match models.import.as_deref_mut() {
            Some(import) => match import.take_staged_account(command) {
                Ok(imported) => imported,
                Err(error) => {
                    self.settle_profile_write_rejected(
                        request,
                        command,
                        names,
                        Rejection::NotStaged,
                        error.to_string(),
                        submitted,
                    );
                    return true;
                }
            },
            None => None,
        };
        let Some(crate::rs2b0t_import::StagedImportAccount {
            index,
            username,
            write,
        }) = imported
        else {
            return false;
        };
        let matches_target = if command
            == OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::CreateProfile))
        {
            write.profile.username.as_str() == username
        } else {
            names.len() == 1 && names[0].as_str() == username
        };
        if !matches_target {
            let reason =
                format!("profile import account {username} does not match the writer target");
            if let Some(import) = models.import.as_deref_mut() {
                import.record_write_result(index, Err(&reason));
            }
            self.settle_profile_write_rejected(
                request,
                command,
                names,
                Rejection::NotStaged,
                reason,
                submitted,
            );
            return true;
        }
        self.stage_profile_write(write);
        let write = self
            .commands
            .profile_write
            .take()
            .expect("the imported account was just staged");
        let result = self.apply_staged_profile_write(write);
        if let Some(import) = models.import.as_deref_mut() {
            import.record_write_result(
                index,
                match &result {
                    Ok(op) => Ok(*op),
                    Err(reason) => Err(reason),
                },
            );
        }
        self.settle_imported_write(request, command, &username, &result, submitted);
        true
    }

    pub(super) fn dispatch_delete_profile<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let mut models = surface.models();
        let names = self.admitted_names(request);
        for name in &names {
            if let Some(editor) = models.editor.as_deref_mut() {
                if !editor.before_delete(self, name) {
                    self.settle_member(
                        request,
                        command,
                        name,
                        Applied::Skipped(SkipReason::DecisionStaged),
                        submitted,
                    );
                    continue;
                }
            }
            let identity = self.profile_identity_or_synthetic(name);
            match self.vault_remove(name) {
                Ok(Some(op)) => {
                    if let Some(fleet) = models.fleet.as_deref_mut() {
                        fleet.remove_mark(identity);
                    }
                    submitted.operation = Some(op);
                    self.own_member_as(request, command, name, identity, op);
                }
                Ok(None) => self.settle_name(
                    request,
                    name,
                    Settlement::Completed(Completion::Skipped(SkipReason::ProfileUnavailable)),
                    None,
                ),
                Err(reason) => self.owner_result(request, command, name, Err(reason)),
            }
        }
        self.release_names(names);
    }

    /// The admitted writer names a `SaveProfile` row carries.
    fn write_names(&mut self, request: RequestId, command: OperatorCommand) -> Vec<String> {
        if command == OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SaveProfile))
        {
            self.admitted_names(request)
        } else {
            Vec::new()
        }
    }

    /// Whether a profile-write row may proceed: creation needs the
    /// application admitted, every other row needs its names.
    fn write_admitted(
        &self,
        command: OperatorCommand,
        application_admitted: bool,
        names: &[String],
    ) -> bool {
        if command
            == OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::CreateProfile))
        {
            application_admitted
        } else {
            !names.is_empty()
        }
    }

    /// Map a refused form save to the rejection and detail shown to the
    /// operator.
    fn save_refusal(
        &self,
        error: crate::SaveRefused,
        editor: &crate::profile_editor::ProfileEditor,
    ) -> (Rejection, String) {
        match error {
            crate::SaveRefused::StillSaving => (Rejection::ProfileSaving, error.to_string()),
            crate::SaveRefused::Refused => (
                Rejection::VaultRefused,
                editor
                    .save_state()
                    .notice()
                    .and_then(|notice| notice.error())
                    .unwrap_or("profile form save was refused")
                    .to_owned(),
            ),
        }
    }

    /// Tell the form model whether the staged write took or was refused.
    fn notify_write_outcome(
        &mut self,
        models: &mut crate::models::Models<'_>,
        result: &Result<OperationId, String>,
        source: Option<&str>,
        destination: &str,
    ) {
        match result {
            Ok(op) => {
                if let Some(editor) = models.editor.as_deref_mut() {
                    editor.submitted(self, *op, source, destination);
                } else if let Some(form_save) = models.form_save.as_deref_mut() {
                    form_save.submitted(self, *op, source, destination);
                }
            }
            Err(reason) => {
                if let Some(editor) = models.editor.as_deref_mut() {
                    editor.refused(reason.clone());
                } else if let Some(form_save) = models.form_save.as_deref_mut() {
                    form_save.refused(reason.clone());
                }
            }
        }
    }

    /// Settle the row an imported write came from with its result.
    #[cfg(feature = "js")]
    fn settle_imported_write(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        username: &str,
        result: &Result<OperationId, String>,
        submitted: &mut Submitted,
    ) {
        let applied = match result {
            Ok(op) => Applied::Operation(*op),
            Err(reason) => Applied::Rejected(rejection(reason), Some(reason.clone())),
        };
        if command
            == OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::CreateProfile))
        {
            self.settle_app(request, command, applied, submitted);
        } else {
            self.settle_member(request, command, username, applied, submitted);
        }
    }
}
