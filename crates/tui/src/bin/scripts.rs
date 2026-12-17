//! Script start, polling, reload, pause/stop and load.

use super::*;
#[cfg(any(feature = "js", feature = "luau"))]
use frontend_core::command::CatalogCommand;
#[cfg(feature = "js")]
use frontend_core::command::ProfileCommand;
use frontend_core::command::{RunCommand, ScriptsCommand};

impl TuiSession {
    /// Show the script coordinator's latest notice on the strip.
    pub(super) fn apply_script_notice(&mut self, app: &mut TuiApp) {
        if let Some(notice) = self.scripts.take_notice() {
            notice.apply(&mut app.error);
        }
    }

    /// Operator Start on the focused profile: stage its selected card, then
    /// submit selection and Start as separate command rows.
    pub(super) fn script_start(&mut self, app: &mut TuiApp, sel: &ScriptChoice) {
        let Some(name) = app.focused_name() else {
            self.refuse_command(
                app,
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::StartScript)),
                &[],
                Unavailable::NoFocusedBot.need(),
                "script: no focused profile",
            );
            return;
        };
        if let Err(error) = self.stage_script_card(app, sel, &name) {
            app.error = Some(error);
            return;
        }
        #[cfg(feature = "js")]
        match self.start_catalog_root() {
            Ok(root) => self.scripts.stage_start_catalog_root(root),
            Err(error) => {
                app.error = Some(error);
                return;
            }
        }
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::StartScript)),
            Targets::Profile(&name),
        ) {
            app.error = Some(format!("script: {error}"));
            self.apply_script_notice(app);
            return;
        }
        #[cfg(feature = "js")]
        self.scripts.show_load_failures();

        self.apply_script_notice(app);
    }

    fn stage_script_card(
        &mut self,
        app: &mut TuiApp,
        sel: &ScriptChoice,
        name: &str,
    ) -> Result<(), String> {
        self.scripts.stage_browse_pick(sel.duplicate());
        self.submit_with(
            app,
            OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::PickBrowseCard)),
            Targets::Application,
        )?;
        self.submit_with(
            app,
            OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::SelectScriptCard)),
            Targets::Profile(name),
        )?;
        Ok(())
    }

    /// Fold settled catalog/reload validation, Start setup and parameter
    /// writes after the core poll. Called once per pump.
    pub(super) fn poll_scripts(&mut self, app: &mut TuiApp) {
        let profile = self.bound().map(frontend_core::launch::BoundProfile::share);
        self.scripts
            .poll_with_profile(&mut self.core, profile.as_ref());
        #[cfg(feature = "js")]
        self.poll_catalog_import_update(app);
        #[cfg(feature = "js")]
        self.poll_profile_import_preview(app);
        self.scripts.take_start_failures();
        self.apply_script_notice(app);
        #[cfg(feature = "js")]
        {
            app.reload_confirm = self.scripts.reload_awaiting_confirm();
        }
        self.sync_settings_sync_report(app);
        self.sync_restart_badge(app);
        self.sync_restart_prompt(app);
    }

    /// Fold a finished catalog import into the app: on success the popup
    /// closes, the message line says what was imported and Browse opens on
    /// the first new card; on failure the popup stays open and shows why.
    #[cfg(feature = "js")]
    fn poll_catalog_import_update(&mut self, app: &mut TuiApp) {
        let Some((root, result)) = self.scripts.take_catalog_import_update() else {
            return;
        };
        let popup_was_open = self.rs2b0t_catalog_open;
        match result {
            Err(reason) => {
                if popup_was_open {
                    app.catalog_import_failed(reason);
                } else {
                    app.catalog_import_failed(reason.clone());
                    app.error = Some(format!("Catalog import failed: {reason}"));
                }
            }
            Ok(count) => {
                app.catalog_import_deferred = false;
                self.rs2b0t_catalog_dir.clone_from(&root);
                app.rs2b0t_catalog_dir.clone_from(&root);
                self.rs2b0t_catalog_open = false;
                app.rs2b0t_catalog_open = false;
                app.catalog_import_done(popup_was_open);
                app.error = Some(format!("Imported {count} cards from {}", root.display()));
            }
        }
    }

    #[cfg(feature = "js")]
    fn poll_profile_import_preview(&mut self, app: &mut TuiApp) {
        if !self.profile_import_preview_pending || self.scripts.catalog_work_pending() {
            return;
        }
        self.profile_import_preview_pending = false;
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Profile(ProfileCommand::Import(
                frontend_core::command::ImportCommand::PreviewProfileImport,
            )),
            Targets::Application,
        ) {
            app.error = Some(error);
        }
        self.show_profile_import(app);
    }

    fn sync_settings_sync_report(&self, app: &mut TuiApp) {
        let (Some(shown), Some(report)) = (
            app.params_state.report.as_mut(),
            self.scripts.last_settings_sync(),
        ) else {
            return;
        };
        if shown != report.summary() {
            shown.clear();
            shown.push_str(report.summary());
        }
    }

    fn sync_restart_badge(&self, app: &mut TuiApp) {
        let badge = app
            .focused_str()
            .and_then(|profile| self.restart_badge_for(app, profile));
        app.params_state.restart_badge = badge;
    }

    fn restart_badge_for(&self, app: &TuiApp, profile: &str) -> Option<String> {
        app.params_card()
            .filter(|selection| self.scripts.restart_required_for(profile, selection))
            .map(|_| "Restart required to apply saved settings.".to_string())
    }

    fn sync_restart_prompt(&mut self, app: &mut TuiApp) {
        let visible = app.modal.as_ref().and_then(restart_settings_of);
        let pending = self
            .scripts
            .pending_restart_prompt()
            .map(|prompt| (prompt.operation(), prompt.profiles().len()));
        let replace = self.restart_prompt_replacement(app, visible.as_ref(), pending.as_ref());
        if replace {
            if let Some(prompt) = self.scripts.pending_restart_prompt() {
                app.confirm(ConfirmKind::RestartSettings {
                    op: prompt.operation(),
                    target_count: prompt.profiles().len(),
                    summary: prompt.summary(),
                });
            }
        }
    }

    fn restart_prompt_replacement(
        &mut self,
        app: &mut TuiApp,
        visible: Option<&(frontend_core::OperationId, usize)>,
        pending: Option<&(frontend_core::OperationId, usize)>,
    ) -> bool {
        match (visible, pending) {
            (Some((current, n)), Some((next, next_n))) if current == next && n == next_n => false,
            (Some(_), Some(_)) => true,
            (Some(_), None) => {
                app.modal = None;
                false
            }
            (None, Some(_)) if app.modal.is_none() => true,
            _ => false,
        }
    }

    /// Reload the focused heading's card, or confirm a shown warning.
    #[cfg(feature = "js")]
    pub(super) fn script_reload(&mut self, app: &mut TuiApp) {
        let focused = app.focused_name();
        let target =
            self.scripts
                .reload_target(&self.core, focused.as_deref(), app.script_sel.as_ref());
        let command = if self.scripts.reload_confirmation_pending(target.as_ref()) {
            OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ConfirmReload))
        } else {
            OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ReloadScripts))
        };
        self.scripts.stage_reload_target(target);
        if let Err(error) = self.submit_with(app, command, Targets::Application) {
            app.error = Some(error);
        }
        app.reload_confirm = self.scripts.reload_awaiting_confirm();
        self.apply_script_notice(app);
    }

    #[cfg(feature = "js")]
    pub(super) fn script_reload_cancel(&mut self, app: &mut TuiApp) {
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::CancelReload)),
            Targets::Application,
        ) {
            app.error = Some(error);
        }
        app.reload_confirm = false;
        self.apply_script_notice(app);
    }

    /// Pause or resume the focused slot's script (toggle like the panel).
    pub(super) fn script_toggle_pause(&mut self, app: &mut TuiApp) {
        if let Some(name) = app.focused_name() {
            let row = if self.core.script_paused(&name) {
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::ResumeScript))
            } else {
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::PauseScript))
            };
            if let Err(error) = self.submit(row, Targets::Profile(&name)) {
                app.error = Some(error);
            }
        }
    }

    /// Stop the focused slot's script.
    pub(super) fn script_stop(&mut self, app: &mut TuiApp) {
        if let Some(name) = app.focused_name() {
            self.scripts.stage_cancel_queued("cancelled");
            if let Err(error) = self.submit_with(
                app,
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::CancelQueuedStart)),
                Targets::Profile(&name),
            ) {
                app.error = Some(error);
            }
            self.apply_script_notice(app);
            if let Err(error) = self.submit(
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::StopScript)),
                Targets::Profile(&name),
            ) {
                app.error = Some(error);
            }
        }
    }

    /// Load a local script file into the library, select it for Start,
    /// and persist the store. Errors land on the strip.
    #[cfg(any(feature = "js", feature = "luau"))]
    pub(super) fn script_load(&mut self, app: &mut TuiApp, path: &Path) {
        self.scripts.stage_load_file(path.to_path_buf());
        match self.submit_with(
            app,
            OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::LoadScriptFile)),
            Targets::Application,
        ) {
            Ok(_) => {
                app.script_sel = self.scripts.browse_selection().map(ScriptChoice::duplicate);
                app.browse_changed = true;
                #[cfg(feature = "js")]
                {
                    app.error = self.scripts.publish_load_failures();
                }
                #[cfg(not(feature = "js"))]
                {
                    app.error = None;
                }
                if let Some(parent) = path.parent().map(Path::to_path_buf) {
                    #[cfg(feature = "js")]
                    {
                        self.script_load_last_dir = Some(parent.clone());
                    }
                    app.script_load_last_dir = Some(parent);
                }
            }
            Err(error) => {
                #[cfg(feature = "js")]
                {
                    app.error = if self.scripts.load_failure_count() > 1 {
                        self.scripts.publish_load_failures()
                    } else {
                        Some(format!("script: {error}"))
                    };
                    let _ = self.show_load_refusal(app);
                }
                #[cfg(not(feature = "js"))]
                {
                    let detail = self.show_load_refusal(app);
                    app.error = Some(detail.unwrap_or_else(|| format!("script: {error}")));
                }
            }
        }
        self.apply_script_notice(app);
    }

    /// Copy the recorded load failures into the app's list rows, and drop the
    /// selection back into range (the list closes when none is left).
    #[cfg(feature = "js")]
    pub(super) fn refresh_failure_rows(&self, app: &mut TuiApp) {
        if self.scripts.load_failure_count() == 0 && app.script_failures.is_empty() {
            return;
        }
        app.script_failures = self
            .scripts
            .load_failures()
            .map(crate::script_failures::LoadFailureRow::from_view)
            .collect();
        match app.script_failures.len().checked_sub(1) {
            Some(last) => app.failure_sel = app.failure_sel.min(last),
            None => {
                app.script_failures_open = false;
                app.failure_sel = 0;
            }
        }
    }

    /// Open the load-failure list on a refused Load when JavaScript is
    /// enabled, or return its detailed diagnostic for the message line.
    #[cfg(any(feature = "js", feature = "luau"))]
    fn show_load_refusal(&mut self, app: &mut TuiApp) -> Option<String> {
        let refusal = self.scripts.latest_load_refusal()?;
        #[cfg(feature = "js")]
        {
            self.refresh_failure_rows(app);
            app.show_load_failure(refusal.identity_key());
            None
        }
        #[cfg(not(feature = "js"))]
        {
            let _ = app;
            Some(refusal.copyable_text())
        }
    }
}

fn restart_settings_of(modal: &Modal) -> Option<(frontend_core::OperationId, usize)> {
    match modal {
        Modal::Confirm(confirm) => match &confirm.kind {
            ConfirmKind::RestartSettings {
                op, target_count, ..
            } => Some((*op, *target_count)),
            _ => None,
        },
        _ => None,
    }
}
