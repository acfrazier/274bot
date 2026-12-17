//! The new-profile form.

use super::*;
use frontend_core::command::{AccountCommand, FormCommand, ProfileCommand};

impl TuiSession {
    /// Open the shared profile form on its blank new-profile row behind the
    /// already-open overlay and show its fresh draft.
    pub(super) fn open_new_profile(&mut self, app: &mut TuiApp) {
        if let Err(error) = self.submit_raw_editor(
            app,
            OperatorCommand::Profile(ProfileCommand::Form(FormCommand::OpenNewProfileForm)),
            Targets::Application,
        ) {
            app.error = Some(error);
        }
        self.show_new_profile(app);
    }

    /// One key in the New profile overlay: typing edits the editor's draft,
    /// Enter on the password field saves it, Esc closes the form unless its
    /// save is still being written, when the overlay stays until it settles.
    pub(super) fn new_profile_key(&mut self, app: &mut TuiApp, key: crossterm::event::KeyEvent) {
        use crate::new_profile::NewProfileField;
        use crossterm::event::{KeyCode, KeyModifiers};

        let Some(Modal::NewProfile(view)) = app.modal.as_ref() else {
            return;
        };
        let field = view.field;
        let text = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);
        if key.code != KeyCode::Esc && self.profile_editor.saving(&self.core) {
            self.show_new_profile(app);
            return;
        }
        match key.code {
            KeyCode::Esc => {
                self.new_profile_esc(app);
                return;
            }
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                self.new_profile_cycle_field(app, field);
            }
            KeyCode::Enter if field == NewProfileField::Username => {
                self.new_profile_to_password(app);
            }
            KeyCode::Enter => {
                self.new_profile_save(app);
                return;
            }
            KeyCode::Backspace => self.new_profile_backspace(app, field),
            KeyCode::Char(c) if text => self.new_profile_char(app, field, c),
            _ => {}
        }
        self.show_new_profile(app);
    }

    fn new_profile_esc(&mut self, app: &mut TuiApp) {
        if self.profile_editor.saving(&self.core) {
            self.show_new_profile(app);
            return;
        }
        if let Err(error) = self.submit_raw_editor(
            app,
            OperatorCommand::Profile(ProfileCommand::Form(FormCommand::CloseProfileForm(
                frontend_core::command::FormClose::Form,
            ))),
            Targets::Application,
        ) {
            app.error = Some(error);
        }
        self.new_profile_pending = None;
        app.modal = None;
    }

    fn new_profile_cycle_field(
        &mut self,
        app: &mut TuiApp,
        field: crate::new_profile::NewProfileField,
    ) {
        if let Some(Modal::NewProfile(view)) = app.modal.as_mut() {
            view.field = field.other();
        }
    }

    fn new_profile_to_password(&mut self, app: &mut TuiApp) {
        use crate::new_profile::NewProfileField;
        if let Some(Modal::NewProfile(view)) = app.modal.as_mut() {
            view.field = NewProfileField::Password;
        }
    }

    fn new_profile_backspace(
        &mut self,
        app: &mut TuiApp,
        field: crate::new_profile::NewProfileField,
    ) {
        let (buffer, draft_field) = self.new_profile_draft(field);
        if buffer.pop().is_some() {
            self.submit_profile_draft_edit(app, draft_field);
        }
    }

    fn new_profile_char(
        &mut self,
        app: &mut TuiApp,
        field: crate::new_profile::NewProfileField,
        c: char,
    ) {
        let (buffer, draft_field) = self.new_profile_draft(field);
        buffer.push(c);
        self.submit_profile_draft_edit(app, draft_field);
    }

    fn new_profile_draft(
        &mut self,
        field: crate::new_profile::NewProfileField,
    ) -> (&mut String, frontend_core::command::ProfileDraftField) {
        use frontend_core::command::ProfileDraftField;
        match field {
            crate::new_profile::NewProfileField::Username => (
                self.profile_editor.username_mut(),
                ProfileDraftField::Username,
            ),
            crate::new_profile::NewProfileField::Password => (
                self.profile_editor.password_mut(),
                ProfileDraftField::Password,
            ),
        }
    }

    fn submit_profile_draft_edit(
        &mut self,
        app: &mut TuiApp,
        draft_field: frontend_core::command::ProfileDraftField,
    ) {
        if let Err(error) = self.submit_raw_editor(
            app,
            OperatorCommand::Profile(ProfileCommand::Form(FormCommand::EditProfileDraft(
                draft_field,
            ))),
            Targets::Application,
        ) {
            app.error = Some(error);
        }
    }

    /// Save the New profile form (`CreateProfile` over the editor's draft,
    /// with the password the operator typed). A refusal shows in the form;
    /// an accepted write settles in the pump, which closes the overlay.
    fn new_profile_save(&mut self, app: &mut TuiApp) {
        let username = self.profile_editor.draft().username().trim().to_string();
        match self.submit_raw_editor(
            app,
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::CreateProfile)),
            Targets::Application,
        ) {
            Ok(submitted) => {
                if submitted.operation().is_some() {
                    self.new_profile_pending = Some(username);
                }
            }
            Err(error) => app.error = Some(error),
        }
        self.show_new_profile(app);
    }

    /// Copy the editor's draft and save notice into the open overlay; the
    /// password is never copied, only its length for the mask, and the
    /// typing field stays the overlay's own.
    fn show_new_profile(&self, app: &mut TuiApp) {
        let Some(Modal::NewProfile(view)) = app.modal.as_mut() else {
            return;
        };
        let draft = self.profile_editor.draft();
        view.username.clear();
        view.username.push_str(draft.username());
        view.password_len = draft.password_len();
        view.error = self
            .profile_editor
            .save_state()
            .notice()
            .and_then(|notice| notice.error())
            .map(str::to_owned);
        view.saving = self.profile_editor.saving(&self.core);
    }

    /// Settle a New profile save the writer has finished: a durable one
    /// closes the overlay and queues its startup focus, a failed one keeps
    /// the form and its failure notice. Runs from the pump while this
    /// overlay is open — the two forms are never open at once — and a late
    /// settings-write failure still reaches the line through
    /// `take_write_failures`.
    pub(super) fn settle_new_profile(&mut self, app: &mut TuiApp) {
        let saved = self.profile_editor.settle(&mut self.core);
        self.show_new_profile(app);
        let Some(pending) = self.new_profile_pending.take() else {
            return;
        };
        if !saved.iter().any(|name| name == &pending) {
            if self.profile_editor.saving(&self.core) {
                self.new_profile_pending = Some(pending);
            }
            return;
        }
        if let Err(error) = self.submit_raw_editor(
            app,
            OperatorCommand::Profile(ProfileCommand::Form(FormCommand::CloseProfileForm(
                frontend_core::command::FormClose::Form,
            ))),
            Targets::Application,
        ) {
            app.error = Some(error);
        }
        if matches!(app.modal, Some(Modal::NewProfile(_))) {
            app.modal = None;
        }
        self.names = self
            .core
            .profiles()
            .map(|p| p.username().to_string())
            .collect();
        self.queue_startup_focus(&pending);
    }
}
