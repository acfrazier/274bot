//! rs2b0t catalog browsing and profile import.

use super::*;

impl TuiSession {
    #[cfg(feature = "js")]
    fn catalog_root(&self) -> Result<Option<PathBuf>, String> {
        if let Some(root) = self
            .bound()
            .and_then(|profile| profile.catalog_root().map(Path::to_path_buf))
        {
            return Ok(Some(root));
        }
        self.scripts
            .catalog_root()
            .map_err(|error| error.to_string())
    }

    /// Live harness bag: schema defaults + legacy overrides + inject.
    /// Empty schema still keeps inject keys (Thiever `target: Guard`).
    /// `None` only when the merged bag is empty.
    #[cfg(feature = "js")]
    pub(super) fn pending_settings_bag(
        &self,
        source: CardSource,
        name: &str,
    ) -> Option<serde_json::Map<String, serde_json::Value>> {
        let none = OwnedSchema::default();
        let schema = self
            .scripts
            .card(source, name)
            .map_or_else(|| none.as_ref(), |card| card.schema());
        let merged = self.scripts.operator_bag(source, name, schema);
        (!merged.is_empty()).then_some(merged)
    }

    #[cfg(feature = "js")]
    pub(super) fn default_catalog_browse_dir() -> PathBuf {
        let home = frontend_core::scripts::paths::bot_home();
        if home.as_os_str() == "." {
            PathBuf::from("/")
        } else {
            home
        }
    }

    #[cfg(feature = "js")]
    pub(super) fn fill_rs2b0t_cards_for_live_start(&mut self) -> Result<(), String> {
        if self.scripts.catalog_filled() {
            return Ok(());
        }
        let Some(root) = self.catalog_root()? else {
            self.scripts
                .stage_catalog_action(CatalogActionKind::Fill, None);
            let submitted = self
                .submit_raw(OperatorCommand::ImportCatalog, Targets::Application)
                .map_err(|error| error.to_string())?;
            if let Some(error) = self.core.command_failure(submitted.request()) {
                return Err(error.to_string());
            }
            return Ok(());
        };
        self.scripts
            .fill_catalog_blocking(&root)
            .map_err(|error| error.to_string())
    }

    /// Fill the JS library's cards from the known catalog root once.
    #[cfg(feature = "js")]
    pub(super) fn fill_rs2b0t_cards_once(&mut self, app: &mut TuiApp) {
        if self.scripts.catalog_filled() {
            return;
        }
        let root = match self.catalog_root() {
            Ok(root) => root,
            Err(error) => {
                app.error = Some(error);
                return;
            }
        };
        self.scripts
            .stage_catalog_action(CatalogActionKind::Fill, root);
        if let Err(error) =
            self.submit_with(app, OperatorCommand::ImportCatalog, Targets::Application)
        {
            app.error = Some(error);
        }
        self.apply_script_notice(app);
    }

    /// Opening Browse: fill from `$RS2B0T`/persisted root, or prompt for a
    /// clone root, or honour a prior defer (panel parity).
    #[cfg(feature = "js")]
    pub(super) fn on_script_browse_open(&mut self, app: &mut TuiApp) {
        if self.scripts.catalog_filled() {
            return;
        }
        let root = match self.catalog_root() {
            Ok(root) => root,
            Err(error) => {
                app.error = Some(error);
                return;
            }
        };
        self.scripts
            .stage_catalog_action(CatalogActionKind::Fill, root.clone());
        if let Err(error) =
            self.submit_with(app, OperatorCommand::ImportCatalog, Targets::Application)
        {
            app.error = Some(error);
            return;
        }
        self.apply_script_notice(app);
        if root.is_some() {
            return;
        }
        match self.scripts.catalog_import_deferred() {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => app.error = Some(format!("catalog import deferral: {error}")),
        }
        self.rs2b0t_catalog_open = true;
        self.rs2b0t_catalog_dir = Self::default_catalog_browse_dir();
        app.rs2b0t_catalog_open = true;
        app.rs2b0t_catalog_dir = self.rs2b0t_catalog_dir.clone();
        app.catalog_sel = 0;
    }

    #[cfg(feature = "js")]
    pub(super) fn defer_rs2b0t_catalog(&mut self, app: &mut TuiApp) {
        self.scripts.stage_defer_catalog(true);
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::DeferCatalogImport,
            Targets::Application,
        ) {
            app.error = Some(error);
        }
        self.rs2b0t_catalog_open = false;
        app.rs2b0t_catalog_open = false;
    }

    /// Run one step of the rs2b0t profile import on the shared flow, then
    /// show the result in the overlay.
    #[cfg(feature = "js")]
    pub(super) fn profile_import(&mut self, app: &mut TuiApp, action: ImportAction) {
        // Script names map through the catalog. If its first scan is still
        // running, hold this preview until the worker publishes the catalog.
        if let ImportAction::Preview(path) = &action {
            self.profile_import.path_mut().clone_from(path);
            if let Err(error) = self.submit_with(
                app,
                OperatorCommand::EditProfileImportPath,
                Targets::Application,
            ) {
                app.error = Some(error);
                self.show_profile_import(app);
                return;
            }
            if !self.scripts.catalog_filled() {
                match self.catalog_root() {
                    Ok(Some(root)) => {
                        self.scripts.stage_catalog_action(
                            frontend_core::scripts::CatalogActionKind::Fill,
                            Some(root),
                        );
                        if let Err(error) = self.submit_with(
                            app,
                            OperatorCommand::ImportCatalog,
                            Targets::Application,
                        ) {
                            app.error = Some(error);
                        }
                        if self.scripts.catalog_work_pending() {
                            self.profile_import_preview_pending = true;
                            self.show_profile_import(app);
                            return;
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        app.error = Some(error);
                        self.show_profile_import(app);
                        return;
                    }
                }
            }
            self.profile_import_preview_pending = false;
        }
        if self.profile_import_preview_pending && !matches!(&action, ImportAction::Close) {
            self.show_profile_import(app);
            return;
        }
        match action {
            ImportAction::Preview(_) => {
                if let Err(error) = self.submit_with(
                    app,
                    OperatorCommand::PreviewProfileImport,
                    Targets::Application,
                ) {
                    app.error = Some(error);
                }
            }
            ImportAction::Policy(policy) => {
                if let Err(error) = self.submit_with(
                    app,
                    OperatorCommand::SetProfileImportPolicy(policy),
                    Targets::Application,
                ) {
                    app.error = Some(error);
                }
            }
            ImportAction::IncludeUnusable(include) => {
                if let Err(error) = self.submit_with(
                    app,
                    OperatorCommand::SetProfileImportIncludeUnusable(include),
                    Targets::Application,
                ) {
                    app.error = Some(error);
                }
            }
            ImportAction::Confirm => {
                match self
                    .profile_import
                    .prepare_confirmation(&self.core, &self.scripts)
                {
                    Ok(()) => {
                        let planned = self
                            .profile_import
                            .planned_writes()
                            .map(|(index, name, command)| (index, name.to_owned(), command))
                            .collect::<Vec<_>>();
                        for (index, name, planned_command) in planned {
                            let staged = match planned_command {
                                OperatorCommand::CreateProfile => {
                                    self.profile_import.stage_create_account(index)
                                }
                                OperatorCommand::SaveProfile => {
                                    self.profile_import.stage_save_account(index)
                                }
                                _ => {
                                    self.refuse_command(
                                        app,
                                        planned_command,
                                        &[&name],
                                        None,
                                        &format!(
                                            "profile import account {name} has an unsupported writer"
                                        ),
                                    );
                                    break;
                                }
                            };
                            if let Err(error) = staged {
                                self.refuse_command(
                                    app,
                                    planned_command,
                                    &[&name],
                                    None,
                                    &format!("profile import: {error}"),
                                );
                                break;
                            }
                            let targets = if planned_command == OperatorCommand::CreateProfile {
                                Targets::Application
                            } else {
                                Targets::Profile(&name)
                            };
                            if let Err(error) = self.submit(planned_command, targets) {
                                app.error = Some(format!("profile import: {error}"));
                            }
                            self.profile_import.cancel_staged_account(index);
                        }
                    }
                    // Import replans the preview against the current vault
                    // before any account row exists; a refused replan is
                    // refused as the preview it repeats.
                    Err(error) => self.refuse_command(
                        app,
                        OperatorCommand::PreviewProfileImport,
                        &[],
                        None,
                        &format!("profile import: {error}"),
                    ),
                }
            }
            ImportAction::Back => {
                if let Err(error) = self.submit_with(
                    app,
                    OperatorCommand::ReturnToProfileImportPath,
                    Targets::Application,
                ) {
                    app.error = Some(error);
                }
            }
            ImportAction::AskDelete => {
                if let Err(error) = self.submit_with(
                    app,
                    OperatorCommand::SetProfileImportDeletePrompt(true),
                    Targets::Application,
                ) {
                    app.error = Some(error);
                }
            }
            ImportAction::CancelDelete => {
                if let Err(error) = self.submit_with(
                    app,
                    OperatorCommand::SetProfileImportDeletePrompt(false),
                    Targets::Application,
                ) {
                    app.error = Some(error);
                }
            }
            ImportAction::ConfirmDelete => {
                if let Err(error) = self.submit_with(
                    app,
                    OperatorCommand::DeleteProfileImportExport,
                    Targets::Application,
                ) {
                    app.error = Some(error);
                }
            }
            ImportAction::Close => {
                self.profile_import_preview_pending = false;
                self.profile_import = frontend_core::rs2b0t_import::ProfileImport::new();
                return;
            }
        }
        self.show_profile_import(app);
    }

    /// Copy the import flow into its open overlay; a closed overlay drops
    /// the flow (parsed file and passwords with it), a report follows its
    /// writes until they settle.
    #[cfg(feature = "js")]
    pub(super) fn project_profile_import(&mut self, app: &mut TuiApp) {
        match app.modal.as_ref() {
            Some(Modal::ProfileImport(view)) => {
                if view.stage == Stage::Report && !view.settled {
                    self.show_profile_import(app);
                }
            }
            _ if !self.profile_import.is_fresh() => {
                self.profile_import_preview_pending = false;
                self.profile_import = frontend_core::rs2b0t_import::ProfileImport::new();
            }
            _ => {}
        }
    }

    #[cfg(feature = "js")]
    pub(super) fn show_profile_import(&self, app: &mut TuiApp) {
        let Some(Modal::ProfileImport(view)) = app.modal.as_mut() else {
            return;
        };
        let flow = &self.profile_import;
        let stage = flow.stage();
        if view.stage != stage {
            view.scroll = 0;
        }
        view.stage = stage;
        view.path.clear();
        view.path.push_str(flow.path());
        view.lines = match stage {
            Stage::Path => Vec::new(),
            Stage::Preview => flow.preview_lines(),
            Stage::Report => flow.report_lines(&self.core),
        };
        view.error = flow.error().map(str::to_owned);
        view.policy = flow.policy();
        view.unusable = flow.plan().map_or(0, |plan| plan.unusable());
        view.include_unusable = flow.include_unusable();
        view.settled = flow.settled(&self.core);
        view.can_delete = flow.can_delete(&self.core);
        view.delete_asked = flow.delete_asked();
    }

    #[cfg(feature = "js")]
    pub(super) fn import_rs2b0t_catalog(
        &mut self,
        app: &mut TuiApp,
        root: &Path,
    ) -> Result<(), String> {
        if !rs2b0t_root_has_index(root) {
            return Err(format!(
                "no catalog at {}",
                frontend_core::scripts::paths::registry_index_path(root).display()
            ));
        }
        self.scripts
            .stage_catalog_action(CatalogActionKind::Import, Some(root.to_path_buf()));
        self.submit_with(app, OperatorCommand::ImportCatalog, Targets::Application)?;
        self.apply_script_notice(app);
        Ok(())
    }

    /// The catalog root a Start may fill the catalog from (first use only).
    #[cfg(feature = "js")]
    pub(super) fn start_catalog_root(&self) -> Result<Option<PathBuf>, String> {
        if self.scripts.catalog_filled() {
            Ok(None)
        } else {
            self.catalog_root()
        }
    }
}
