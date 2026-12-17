//! Session-owned catalog discovery, file loading, and transpile warmup.
//!
//! This module keeps catalog and source preparation mechanics separate from
//! play, wall, focus, and slot lifecycle control while preserving Session's
//! public controls and their existing behavior.

#[cfg(any(feature = "js", feature = "luau"))]
use frontend_core::command::CatalogCommand;
use frontend_core::command::{RunCommand, ScriptsCommand};
#[cfg(any(feature = "js", feature = "luau"))]
use std::path::Path;
#[cfg(feature = "js")]
use std::path::PathBuf;

use frontend_core::{command::OperatorCommand, scripts::ScriptChoice, Targets};
#[cfg(feature = "js")]
use frontend_core::{
    launch::ProfileError,
    scripts::{paths, CardRuntime, CardSource, CatalogActionKind},
};

#[cfg(any(feature = "js", feature = "luau"))]
use crate::session::PanelWindow;
use crate::session::Session;
#[cfg(feature = "js")]
fn default_catalog_browse_dir(last: Option<&Path>) -> PathBuf {
    crate::script_picker::default_load_browse_dir(last)
}

#[cfg(feature = "js")]
/// Why the catalogue root could not be determined: the bound or configured
/// profile failed to resolve, or the saved root could not be read.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CatalogRootFailure {
    #[error(transparent)]
    Profile(#[from] ProfileError),
    #[error(transparent)]
    Root(#[from] api::local_state::CatalogueReferenceError),
}

impl Session {
    #[cfg(feature = "js")]
    pub(crate) fn catalog_root(&self) -> Result<Option<PathBuf>, CatalogRootFailure> {
        let configured = if self.launcher.bound().is_some() || self.launcher.configured() {
            self.launcher.catalog_root(self.ui.server_revision)?
        } else {
            None
        };
        if configured.is_some() {
            return Ok(configured);
        }
        self.scripts
            .catalog_root()
            .map_err(CatalogRootFailure::from)
    }

    pub(crate) fn submit_script_command(
        &mut self,
        command: OperatorCommand,
        targets: Targets<'_>,
    ) -> Option<frontend_core::Submitted> {
        let previous_validation_banner = self
            .error
            .as_deref()
            .is_some_and(|error| self.scripts.has_parameter_draft_error(error));
        let submitted = self.submit(command, targets)?;
        let error = submitted
            .operation()
            .and_then(|operation| self.core.failure(operation))
            .or_else(|| {
                self.core
                    .command_failure(submitted.request())
                    .map(str::to_owned)
            });
        if previous_validation_banner {
            self.error = None;
        }
        if let Some(error) = error {
            if !self.scripts.has_parameter_draft_error(&error) {
                self.error = Some(error);
            }
        }
        Some(submitted)
    }

    /// First Load/Browse: fill the JS library from the effective catalogue
    /// root exactly once per session. `$RS2B0T` and the saved root are read
    /// only here — never in [`Session::new`] — so boot and unit tests that
    /// merely construct a `Session` do not parse a real catalog or persist
    /// an environment override as the saved root. Source scanning and card
    /// preparation use WorkAdmission rather than the panel frame.
    #[cfg(feature = "js")]
    pub fn fill_rs2b0t_cards_once(&mut self) {
        if self.scripts.catalog_filled() {
            return;
        }
        match self.catalog_root() {
            Ok(root) => {
                self.scripts
                    .stage_catalog_action(CatalogActionKind::Fill, root);
                self.submit_script_command(
                    OperatorCommand::Scripts(ScriptsCommand::Catalog(
                        CatalogCommand::ImportCatalog,
                    )),
                    Targets::Application,
                );
            }
            Err(error) => self.refuse_command(
                OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ImportCatalog)),
                &[],
                None,
                &format!("catalog root: {error}"),
            ),
        }
    }

    /// Opening Browse: fill from `$RS2B0T`/persisted root, or prompt for a
    /// clone root, or honour a prior defer.
    #[cfg(feature = "js")]
    pub fn on_script_browse_open(&mut self) {
        if self.scripts.catalog_filled() || self.rs2b0t_browse_prompted {
            return;
        }
        let selected = match self.catalog_root() {
            Ok(selected) => selected,
            Err(error) => {
                self.refuse_command(
                    OperatorCommand::Scripts(ScriptsCommand::Catalog(
                        CatalogCommand::ImportCatalog,
                    )),
                    &[],
                    None,
                    &format!("catalog root: {error}"),
                );
                return;
            }
        };
        if selected.is_some() {
            self.scripts
                .stage_catalog_action(CatalogActionKind::Fill, selected);
            self.submit_script_command(
                OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ImportCatalog)),
                Targets::Application,
            );
            return;
        }
        self.rs2b0t_browse_prompted = true;
        match self.scripts.catalog_import_deferred() {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => self.error = Some(format!("catalog import deferral: {error}")),
        }
        self.open_rs2b0t_catalog_picker(true);
    }

    /// Open (or bring forward) the rs2b0t catalog folder picker. Only a
    /// closed picker is initialised: the last catalog folder, a clear
    /// search, and **Not now** when `defer_ok` (the first-run prompt).
    #[cfg(feature = "js")]
    pub fn open_rs2b0t_catalog_picker(&mut self, defer_ok: bool) {
        if !self.open_window(PanelWindow::ImportCatalog) {
            return;
        }
        self.rs2b0t_catalog_defer_ok = defer_ok;
        self.script_dialog_search.clear();
        self.rs2b0t_catalog_dir =
            default_catalog_browse_dir(self.ui.script_catalog_last_dir.as_deref());
    }

    /// Operator chose **Not now** on the first-run catalog prompt.
    #[cfg(feature = "js")]
    pub fn defer_rs2b0t_catalog(&mut self) {
        self.scripts.stage_defer_catalog(true);
        self.submit_script_command(
            OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::DeferCatalogImport)),
            Targets::Application,
        );
        self.rs2b0t_catalog_open = false;
    }

    /// Import catalog cards from a clone root that contains
    /// `src/bot/scripts/index.ts`. Preparation runs through WorkAdmission;
    /// the picker closes and the root is persisted when the result settles.
    #[cfg(feature = "js")]
    pub fn import_rs2b0t_catalog(&mut self, root: &Path) -> Result<(), String> {
        if !crate::script_picker::rs2b0t_root_has_index(root) {
            let reason = format!(
                "no catalog at {}",
                paths::registry_index_path(root).display()
            );
            self.refuse_command(
                OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ImportCatalog)),
                &[],
                None,
                &reason,
            );
            return Err(reason);
        }
        self.scripts
            .stage_catalog_action(CatalogActionKind::Import, Some(root.to_path_buf()));
        let Some(submitted) = self.submit_script_command(
            OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ImportCatalog)),
            Targets::Application,
        ) else {
            return Err(self
                .error
                .clone()
                .unwrap_or_else(|| "catalog import was not submitted".into()));
        };
        self.core
            .command_failure(submitted.request())
            .map_or(Ok(()), |error| Err(error.to_owned()))
    }

    /// The card currently at the front of the warmup queue, if any.
    #[cfg(feature = "js")]
    pub fn transpile_front(&self) -> Option<(CardSource, &str)> {
        self.scripts.transpile_front()
    }

    #[cfg(feature = "js")]
    pub fn transpile_progress(&self) -> (usize, usize) {
        self.scripts.transpile_progress()
    }

    /// Select a shared Browse card. Compiled cards only update the pending
    /// selection; loaded cards also queue their source for transpile.
    pub fn select_script_selection(&mut self, sel: ScriptChoice) {
        #[cfg(not(any(feature = "js", feature = "luau")))]
        if sel.compiled_id().is_none() {
            self.error = Some("script runtime unavailable".into());
            return;
        }
        self.scripts.stage_browse_pick(sel.duplicate());
        let Some(picked) = self.submit_script_command(
            OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::PickBrowseCard)),
            Targets::Application,
        ) else {
            return;
        };
        if self.core.command_failure(picked.request()).is_some() {
            return;
        }
        self.script_sel = Some(sel.duplicate());
        if let Some(profile) = self.focused_name() {
            self.submit_script_command(
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::SelectScriptCard)),
                Targets::Profile(&profile),
            );
        }
        #[cfg(feature = "js")]
        if let Some((source, lookup)) = sel.loaded_card().filter(|_| !self.is_luau_card(&sel)) {
            self.scripts.stage_transpile_target(source, lookup);
            self.submit_script_command(
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::PrepareScriptCard)),
                Targets::Application,
            );
        }
    }

    /// Whether `sel` picks a Luau card, shipped or imported: it has no JS
    /// source to transpile.
    #[cfg(feature = "js")]
    fn is_luau_card(&self, sel: &ScriptChoice) -> bool {
        self.scripts
            .browse_card(sel)
            .is_some_and(|card| card.kind() == CardRuntime::Luau)
    }

    /// Select a loaded card by its library lookup identity.
    #[cfg(feature = "js")]
    pub fn select_script_card(&mut self, source: CardSource, name: impl AsRef<str>) {
        self.select_script_selection(ScriptChoice::loaded(source, name.as_ref()));
    }

    /// Operator opted into warming every unwarmed card.
    #[cfg(feature = "js")]
    pub fn queue_transpile_all(&mut self) {
        self.submit_script_command(
            OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::TranspileAll)),
            Targets::Application,
        );
    }

    /// Load a local JS/TS or Luau file, select its Browse card for Start,
    /// and remember the parent directory. Errors set [`Session::error`].
    #[cfg(any(feature = "js", feature = "luau"))]
    pub fn load_script_file(&mut self, path: &Path) {
        if !path.is_file() {
            let reason = format!("script: not a file: {}", path.display());
            self.refuse_command(
                OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::LoadScriptFile)),
                &[],
                None,
                &reason,
            );
            return;
        }
        self.scripts.stage_load_file(path.to_path_buf());
        let Some(submitted) = self.submit_script_command(
            OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::LoadScriptFile)),
            Targets::Application,
        ) else {
            return;
        };
        if self.core.command_failure(submitted.request()).is_some() {
            return;
        }
        let Some(selection) = self.scripts.browse_selection().map(ScriptChoice::duplicate) else {
            return;
        };
        self.clear_message();
        self.script_sel = Some(selection.duplicate());
        if let Some(profile) = self.focused_name() {
            self.submit_script_command(
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::SelectScriptCard)),
                Targets::Profile(&profile),
            );
        }
        if let Some(parent) = path.parent() {
            self.ui.script_load_last_dir = Some(parent.to_path_buf());
            let _ = self.persist_panel_serializable(&["script_load_last_dir"], parent);
        }
        self.script_load_open = false;
    }

    /// Open the Load file browser at the last visited directory, else the
    /// process working directory (where the OS started the app). An open
    /// browser is only brought forward, keeping its folder and search.
    #[cfg(any(feature = "js", feature = "luau"))]
    pub fn open_script_load_browser(&mut self) {
        if !self.open_window(PanelWindow::LoadScript) {
            return;
        }
        self.script_load_dir =
            crate::script_picker::default_load_browse_dir(self.ui.script_load_last_dir.as_deref());
        self.script_load_sel = 0;
        self.script_dialog_search.clear();
    }
}

#[cfg(all(test, feature = "js", feature = "luau", feature = "neural-combat"))]
#[path = "session_catalog_tests.rs"]
mod tests;
