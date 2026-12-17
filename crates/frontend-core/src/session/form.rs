//! Profile-form and rs2b0t profile-import rows of the command seam.

use crate::command::{FormCommand, ProfileCommand};
use api::identity::RequestId;

use super::commands::{Applied, Submitted};
#[cfg(feature = "js")]
use crate::command::FailureKind;
use crate::command::{
    FormClose, OperatorCommand, ProfileDraftField, Rejection, SkipReason, SubjectKind,
};
use crate::models::Models;
use crate::profile_editor::{FormLeave, FormOpen};
use crate::rs2b0t_import::ConflictPolicy;
#[cfg(feature = "js")]
use crate::rs2b0t_import::Stage as ImportStage;
use crate::surface::SlotSurface;
use crate::OperatorSession;

/// One profile-form or profile-import row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FormRow {
    Open,
    OpenNew,
    Edit(ProfileDraftField),
    Discard,
    KeepEditing,
    Close(FormClose),
    ImportPath,
    ImportPreview,
    ImportPolicy(ConflictPolicy),
    ImportIncludeUnusable(bool),
    ImportBack,
    ImportDeletePrompt(bool),
    ImportDeleteExport,
}

impl FormRow {
    fn command(self) -> OperatorCommand {
        match self {
            Self::Open => {
                OperatorCommand::Profile(ProfileCommand::Form(FormCommand::OpenProfileForm))
            }
            Self::OpenNew => {
                OperatorCommand::Profile(ProfileCommand::Form(FormCommand::OpenNewProfileForm))
            }
            Self::Edit(field) => {
                OperatorCommand::Profile(ProfileCommand::Form(FormCommand::EditProfileDraft(field)))
            }
            Self::Discard => {
                OperatorCommand::Profile(ProfileCommand::Form(FormCommand::DiscardProfileEdits))
            }
            Self::KeepEditing => {
                OperatorCommand::Profile(ProfileCommand::Form(FormCommand::KeepEditing))
            }
            Self::Close(close) => {
                OperatorCommand::Profile(ProfileCommand::Form(FormCommand::CloseProfileForm(close)))
            }
            Self::ImportPath
            | Self::ImportPreview
            | Self::ImportPolicy(_)
            | Self::ImportIncludeUnusable(_)
            | Self::ImportBack
            | Self::ImportDeletePrompt(_)
            | Self::ImportDeleteExport => self.import_command(),
        }
    }

    /// The import-row half of [`FormRow::command`]; `command` routes every
    /// import row through here.
    fn import_command(self) -> OperatorCommand {
        match self {
            Self::ImportPath => OperatorCommand::Profile(ProfileCommand::Import(
                crate::command::ImportCommand::EditProfileImportPath,
            )),
            Self::ImportPreview => OperatorCommand::Profile(ProfileCommand::Import(
                crate::command::ImportCommand::PreviewProfileImport,
            )),
            Self::ImportPolicy(policy) => OperatorCommand::Profile(ProfileCommand::Import(
                crate::command::ImportCommand::SetProfileImportPolicy(policy),
            )),
            Self::ImportIncludeUnusable(on) => OperatorCommand::Profile(ProfileCommand::Import(
                crate::command::ImportCommand::SetProfileImportIncludeUnusable(on),
            )),
            Self::ImportBack => OperatorCommand::Profile(ProfileCommand::Import(
                crate::command::ImportCommand::ReturnToProfileImportPath,
            )),
            Self::ImportDeletePrompt(on) => OperatorCommand::Profile(ProfileCommand::Import(
                crate::command::ImportCommand::SetProfileImportDeletePrompt(on),
            )),
            Self::ImportDeleteExport => OperatorCommand::Profile(ProfileCommand::Import(
                crate::command::ImportCommand::DeleteProfileImportExport,
            )),
            Self::Open
            | Self::OpenNew
            | Self::Edit(_)
            | Self::Discard
            | Self::KeepEditing
            | Self::Close(_) => unreachable!("command() routes import rows through import_command"),
        }
    }
}

impl<Io> OperatorSession<Io> {
    pub(super) fn form_row<S: SlotSurface<Io = Io>>(
        &mut self,
        row: FormRow,
        request: RequestId,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let command = row.command();
        if command.subject() == SubjectKind::Application {
            if !self.app_admitted(request) {
                return;
            }
            let applied = self.apply_form_row(row, None, surface);
            self.settle_app(request, command, applied, submitted);
        } else {
            let names = self.admitted_names(request);
            for name in &names {
                let applied = self.apply_form_row(row, Some(name), surface);
                self.settle_member(request, command, name, applied, submitted);
            }
            self.release_names(names);
        }
    }

    fn apply_form_row<S: SlotSurface<Io = Io>>(
        &mut self,
        row: FormRow,
        name: Option<&str>,
        surface: &mut S,
    ) -> Applied {
        let mut models = surface.models();
        match row {
            FormRow::Open => self.form_open(name, &mut models),
            FormRow::OpenNew => self.form_open_new(&mut models),
            FormRow::Edit(_) => self.form_edit(&mut models),
            FormRow::Discard => self.form_discard(&mut models),
            FormRow::KeepEditing => self.form_keep_editing(&mut models),
            FormRow::Close(close) => self.form_close(close, &mut models),
            rest => self.apply_import_row(rest, &mut models),
        }
    }

    /// The profile-form Open row for `name`: the editor takes the open, or
    /// the form-save model records the change.
    fn form_open(&mut self, name: Option<&str>, models: &mut Models<'_>) -> Applied {
        let Some(name) = name else {
            return not_applicable();
        };
        if self.profile(name).is_none() {
            return Applied::Rejected(
                Rejection::UnknownProfile,
                Some(format!("profile form: no profile {name}")),
            );
        }
        if let Some(editor) = models.editor.as_deref_mut() {
            return match editor.request_open(self, name) {
                FormOpen::Opened | FormOpen::Kept => Applied::Done,
                FormOpen::Staged => Applied::Skipped(SkipReason::DecisionStaged),
            };
        }
        if let Some(save) = models.form_save.as_deref_mut() {
            save.form_changed();
            return Applied::Done;
        }
        no_model()
    }

    /// The profile-form OpenNew row: a blank draft, through the editor or
    /// the form-save model.
    fn form_open_new(&mut self, models: &mut Models<'_>) -> Applied {
        if let Some(editor) = models.editor.as_deref_mut() {
            return match editor.request_open(self, "") {
                FormOpen::Opened | FormOpen::Kept => Applied::Done,
                FormOpen::Staged => Applied::Skipped(SkipReason::DecisionStaged),
            };
        }
        if let Some(save) = models.form_save.as_deref_mut() {
            save.form_changed();
            return Applied::Done;
        }
        no_model()
    }

    /// The profile-form Edit row: one keystroke in an open draft.
    fn form_edit(&mut self, models: &mut Models<'_>) -> Applied {
        if let Some(editor) = models.editor.as_deref_mut() {
            if !editor.is_open() {
                return not_applicable();
            }
            editor.edited();
            return Applied::Done;
        }
        if let Some(save) = models.form_save.as_deref_mut() {
            save.edited();
            return Applied::Done;
        }
        no_model()
    }

    /// The profile-form Discard row: drops the staged edits.
    fn form_discard(&mut self, models: &mut Models<'_>) -> Applied {
        let Some(editor) = models.editor.as_deref_mut() else {
            return no_model();
        };
        if editor.discard(self).is_some() {
            Applied::Done
        } else {
            not_staged()
        }
    }

    /// The profile-form KeepEditing row: keeps staged edits past a leave
    /// prompt.
    fn form_keep_editing(&mut self, models: &mut Models<'_>) -> Applied {
        let Some(editor) = models.editor.as_deref_mut() else {
            return no_model();
        };
        if editor.pending().is_none() {
            return not_staged();
        }
        editor.keep_editing();
        Applied::Done
    }

    /// The profile-form Close row: closes the form or the whole window,
    /// staging a leave prompt when the draft is dirty.
    fn form_close(&mut self, close: FormClose, models: &mut Models<'_>) -> Applied {
        if let Some(editor) = models.editor.as_deref_mut() {
            if !editor.is_open() {
                return match close {
                    FormClose::Window => Applied::Done,
                    FormClose::Form => not_applicable(),
                };
            }
            let leave = match close {
                FormClose::Form => FormLeave::CloseForm,
                FormClose::Window => FormLeave::CloseWindow,
            };
            return if editor.request_close(self, leave) {
                Applied::Done
            } else {
                Applied::Skipped(SkipReason::DecisionStaged)
            };
        }
        if let Some(save) = models.form_save.as_deref_mut() {
            save.form_changed();
            return Applied::Done;
        }
        no_model()
    }

    /// The rs2b0t profile-import rows. Without the `js` feature the import
    /// factory does not exist, so every import row is refused.
    #[cfg(feature = "js")]
    fn apply_import_row(&mut self, row: FormRow, models: &mut Models<'_>) -> Applied {
        match row {
            FormRow::ImportPath => self.import_path(models),
            FormRow::ImportPreview => self.import_preview(models),
            FormRow::ImportPolicy(policy) => self.import_policy(policy, models),
            FormRow::ImportIncludeUnusable(include) => {
                self.import_include_unusable(include, models)
            }
            FormRow::ImportBack => self.import_back(models),
            FormRow::ImportDeletePrompt(on) => self.import_delete_prompt(on, models),
            FormRow::ImportDeleteExport => self.import_delete_export(models),
            _ => unreachable!("apply_form_row routes only import rows through apply_import_row"),
        }
    }

    /// The import path row: stages the rs2b0t import, closing an open
    /// profile form first when its edits are clean.
    #[cfg(feature = "js")]
    fn import_path(&mut self, models: &mut Models<'_>) -> Applied {
        if models.import.is_none() {
            return no_model();
        }
        if let Some(editor) = models.editor.as_deref_mut() {
            if editor.is_open() {
                if editor.dirty(self) || editor.saving(self) {
                    editor.stage_leave(self, FormLeave::OpenImport, "", "import rs2b0t profiles");
                    return Applied::Skipped(SkipReason::DecisionStaged);
                }
                editor.close();
            }
        }
        Applied::Done
    }

    /// The import preview row: runs the staged rs2b0t import path.
    #[cfg(feature = "js")]
    fn import_preview(&mut self, models: &mut Models<'_>) -> Applied {
        let Some(scripts) = models.scripts.as_deref() else {
            return no_model();
        };
        let Some(import) = models.import.as_deref_mut() else {
            return no_model();
        };
        if import.stage() != ImportStage::Path {
            return not_applicable();
        }
        match import.preview(self, scripts) {
            Ok(()) => Applied::Done,
            Err(error) => Applied::Rejected(Rejection::NotApplicable, Some(error.to_string())),
        }
    }

    /// The import policy row: sets one hostile random's response policy.
    #[cfg(feature = "js")]
    fn import_policy(&mut self, policy: ConflictPolicy, models: &mut Models<'_>) -> Applied {
        let Some(scripts) = models.scripts.as_deref() else {
            return no_model();
        };
        let Some(import) = models.import.as_deref_mut() else {
            return no_model();
        };
        if import.stage() != ImportStage::Preview {
            return not_applicable();
        }
        import.set_policy(self, scripts, policy);
        Applied::Done
    }

    /// The import include-unusable row: toggles whether unusable profiles
    /// join the import.
    #[cfg(feature = "js")]
    fn import_include_unusable(&mut self, include: bool, models: &mut Models<'_>) -> Applied {
        let Some(scripts) = models.scripts.as_deref() else {
            return no_model();
        };
        let Some(import) = models.import.as_deref_mut() else {
            return no_model();
        };
        if import.stage() != ImportStage::Preview {
            return not_applicable();
        }
        import.set_include_unusable(self, scripts, include);
        Applied::Done
    }

    /// The import back row: returns from the preview to the path stage.
    #[cfg(feature = "js")]
    fn import_back(&mut self, models: &mut Models<'_>) -> Applied {
        let Some(import) = models.import.as_deref_mut() else {
            return no_model();
        };
        if import.stage() != ImportStage::Preview {
            return not_applicable();
        }
        import.back();
        Applied::Done
    }

    /// The import delete-prompt row: asks (or cancels) the confirm-delete
    /// prompt for the staged import.
    #[cfg(feature = "js")]
    fn import_delete_prompt(&mut self, on: bool, models: &mut Models<'_>) -> Applied {
        let Some(import) = models.import.as_deref_mut() else {
            return no_model();
        };
        if on {
            if !import.can_delete(self) {
                return not_applicable();
            }
            import.ask_delete();
        } else {
            import.cancel_delete();
        }
        Applied::Done
    }

    /// The import delete-export row: confirms the staged delete of the
    /// import export.
    #[cfg(feature = "js")]
    fn import_delete_export(&mut self, models: &mut Models<'_>) -> Applied {
        let Some(import) = models.import.as_deref_mut() else {
            return no_model();
        };
        if !import.delete_asked() {
            return not_staged();
        }
        if !import.can_delete(self) {
            return not_applicable();
        }
        match import.confirm_delete(self) {
            Ok(()) => Applied::Done,
            Err(error) => Applied::Failed(FailureKind::WriteFailed, Some(error.to_string())),
        }
    }

    /// Without the `js` feature the rs2b0t import factory does not exist,
    /// so every import row is refused.
    #[cfg(not(feature = "js"))]
    fn apply_import_row(&mut self, _row: FormRow, _models: &mut Models<'_>) -> Applied {
        Applied::Rejected(
            Rejection::NotApplicable,
            Some(
                script::surface::SurfaceError::NoFactory(script::surface::SurfaceKind::Js)
                    .to_string(),
            ),
        )
    }
}

fn no_model() -> Applied {
    Applied::Rejected(
        Rejection::NoModel,
        Some("form row requires its frontend model".into()),
    )
}

fn not_staged() -> Applied {
    Applied::Rejected(
        Rejection::NotStaged,
        Some("form row has no staged input".into()),
    )
}

fn not_applicable() -> Applied {
    Applied::Rejected(
        Rejection::NotApplicable,
        Some("form row does not apply in the current state".into()),
    )
}
