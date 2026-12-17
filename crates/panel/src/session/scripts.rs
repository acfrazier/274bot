//! Quester paths and script run control of the focused slot.

use super::*;
use frontend_core::command::{
    CatalogCommand, NavigationCommand, PreferencesCommand, RunCommand, ScriptsCommand,
};

/// Whether a Quest Paths submit reads the folder from the edit buffer (a
/// commit) or keeps the last submitted/saved folder (a checkbox toggle).
pub(crate) enum QuesterFolderCommit {
    Committed,
    Reuse,
}

impl From<bool> for QuesterFolderCommit {
    fn from(value: bool) -> Self {
        if value {
            Self::Committed
        } else {
            Self::Reuse
        }
    }
}

impl Session {
    /// Submit a Quest Paths form change. The folder is read only on commit; a checkbox toggle
    /// keeps the last submitted (or saved) folder. Durable-only: a failed write restores the
    /// saved source.
    pub(crate) fn persist_quester_paths_change(
        &mut self,
        enabled: bool,
        folder_committed: impl Into<QuesterFolderCommit>,
    ) -> Result<(), String> {
        let folder_committed = match folder_committed.into() {
            QuesterFolderCommit::Committed => true,
            QuesterFolderCommit::Reuse => false,
        };
        let folder = if folder_committed {
            PathBuf::from(self.quester_paths_folder_edit.as_str())
        } else if let Some(submitted) = &self.quester_folder_submitted {
            PathBuf::from(submitted.as_str())
        } else {
            self.quester_paths.settings().folder().to_path_buf()
        };
        if folder_committed {
            self.quester_folder_submitted = Some(self.quester_paths_folder_edit.clone());
        }
        self.setting_drafts.quester_enabled = Some(enabled);
        let result =
            self.persist_quester_paths(frontend_core::QuesterPathsView::new(enabled, folder));
        self.settle_setting_drafts();
        result
    }

    pub(crate) fn persist_quester_paths(
        &mut self,
        after: frontend_core::QuesterPathsView,
    ) -> Result<(), String> {
        let selected = self.selected_game_data();
        self.core.stage_quester_paths(after, true, selected);
        match self.submit(
            OperatorCommand::Preferences(PreferencesCommand::Navigation(
                NavigationCommand::SetQuesterPaths,
            )),
            Targets::Application,
        ) {
            Some(submitted) => match self.core.command_failure(submitted.request()) {
                Some(error) => Err(error.to_string()),
                None => Ok(()),
            },
            None => Err(self.error.clone().unwrap_or_default()),
        }
    }

    /// Quest Paths checkbox state: the operator's pending choice, else the saved switch.
    pub(crate) fn quester_enabled_shown(&self) -> bool {
        self.setting_drafts
            .quester_enabled
            .unwrap_or_else(|| self.quester_paths.settings().enabled())
    }

    pub(crate) fn start_quester_paths_reload(&mut self) {
        let selected = self.selected_game_data();
        self.core.stage_quester_reload(selected);
        self.submit(
            OperatorCommand::Preferences(PreferencesCommand::Navigation(
                NavigationCommand::ReloadQuesterPaths,
            )),
            Targets::Application,
        );
    }

    pub(crate) fn poll_quester_paths_reload(&mut self) {
        let selected = self.selected_game_data();
        self.advance_quester_paths_reload(selected);
    }

    pub(crate) fn advance_quester_paths_reload(
        &mut self,
        selected: Option<Arc<api::game_data::SelectedGameData>>,
    ) {
        self.core
            .advance_quester_paths(&mut self.quester_paths, selected);
    }

    /// The focused slot's script state; `Idle` when nothing is focused or there is no script.
    pub fn focused_script_state(&self) -> ScriptRunState {
        let Some(name) = self.focused_name() else {
            return ScriptRunState::Idle;
        };
        self.core.script_state(&name)
    }

    /// Whether the focused script is Idle with the named self-stop reason.
    #[cfg(feature = "live-harness")]
    pub fn script_self_stop_observed(&self, needle: &str) -> bool {
        let Some(name) = self.focused_name() else {
            return false;
        };
        self.core.live_script_self_stop_observed(&name, needle)
    }

    /// The focused slot's script `last_error`; `None` when there is none or nothing is focused.
    pub fn focused_script_last_error(&self) -> Option<String> {
        let name = self.focused_name()?;
        self.core.script_last_error(&name)
    }

    #[cfg(feature = "js")]
    /// Merged operator bag for the Browse-selected JS card (schema, overrides, scenario inject).
    pub fn merged_settings_bag(
        &self,
        source: CardSource,
        name: &str,
        schema: SchemaRef<'_>,
    ) -> serde_json::Map<String, serde_json::Value> {
        self.scripts.operator_bag(source, name, schema)
    }

    /// Scenario inject overrides, merged last when the selected script starts.
    pub fn set_script_settings_inject(
        &mut self,
        inject: Option<serde_json::Map<String, serde_json::Value>>,
    ) {
        self.scripts.set_inject(inject);
    }

    #[cfg(all(feature = "js", feature = "live-harness"))]
    /// Schema defaults, then overrides, then inject; inject keys survive an empty schema.
    /// `None` only when the merged bag is empty.
    fn pending_settings_bag(
        &self,
        source: CardSource,
        name: &str,
        schema: SchemaRef<'_>,
    ) -> Option<serde_json::Map<String, serde_json::Value>> {
        let merged = self.merged_settings_bag(source, name, schema);
        if merged.is_empty() {
            None
        } else {
            Some(merged)
        }
    }

    #[cfg(all(feature = "js", feature = "live-harness"))]
    /// [`Self::pending_settings_bag`] for a loaded card by lookup.
    pub(super) fn pending_card_settings_bag(
        &self,
        source: CardSource,
        lookup: &str,
    ) -> Option<serde_json::Map<String, serde_json::Value>> {
        let card = self.scripts.card(source, lookup)?;
        self.pending_settings_bag(source, lookup, card.schema())
    }

    /// Start the Browse-selected script on the focused slot. Refused while the slot's script is
    /// already active (backstop for the disabled Start button); errors set [`Session::error`].
    pub fn script_start_selected(&mut self) {
        let Some(name) = self.focused_name() else {
            self.refuse_command(
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::StartScript)),
                &[],
                Some(ErrorNeed::FocusedBot),
                "script: no focused profile",
            );
            return;
        };
        match self.script_start_focused(&name) {
            Ok(()) => self.clear_message(),
            Err(e) => self.error = Some(format!("script: {e}")),
        }
    }

    /// Pause the focused slot's script, or Resume when it is Paused; the button label follows
    /// [`script_pause_enabled`].
    pub fn script_toggle_pause(&mut self) {
        let Some(name) = self.focused_name() else {
            return;
        };
        if self.core.has_play() {
            let row = if self.core.script_paused(&name) {
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::ResumeScript))
            } else {
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::PauseScript))
            };
            self.submit(row, Targets::Profile(&name));
        }
    }

    /// Stop the focused slot's script (teardown hook). A queued Start for the selected bot is
    /// cancelled even without a play session.
    pub fn script_stop(&mut self) {
        let Some(name) = self.focused_name() else {
            return;
        };
        self.scripts.stage_cancel_queued("cancelled");
        self.submit(
            OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::CancelQueuedStart)),
            Targets::Profile(&name),
        );
        self.apply_script_notice();
        if self.core.has_play() {
            self.submit(
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::StopScript)),
                Targets::Profile(&name),
            );
        }
    }

    /// The `index`-th button of the paint `frame` for the focused slot. The core decides the
    /// action; a control bound to another profile or an ended run is refused, not retargeted.
    pub fn script_paint_activate(&mut self, frame: &PaintFrame, index: usize) {
        let Some(name) = self.focused_name() else {
            return;
        };
        let Some(input) = frame.view().activate(index) else {
            return;
        };
        self.scripts.stage_paint_input(input);
        self.submit(
            OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ScriptPaintInput)),
            Targets::Profile(&name),
        );
    }

    /// Persistent strip/rail/tabs selection; the paint exists only for the focused bot.
    pub fn script_paint_select(&mut self, key: &str, select_name: &str, generation: u64) {
        let Some(name) = self.focused_name() else {
            return;
        };
        self.scripts
            .stage_paint_input(frontend_core::scripts::PaintInput::select(
                key.to_owned(),
                select_name.to_owned(),
                generation,
            ));
        self.submit(
            OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ScriptPaintInput)),
            Targets::Profile(&name),
        );
    }

    /// Overlay generation for the path overlay's rising-edge refresh.
    pub fn route_gen(&self) -> u64 {
        self.route_gen
    }

    /// Status-row walk cell: `"—"` when nothing is queued, else the dest as `"x z level"`.
    pub fn walk_status_text(&self) -> String {
        match self.map_desk.walk_dest() {
            Some(d) => format!("{} {} {}", d.x, d.z, d.level),
            None => "—".into(),
        }
    }
}
