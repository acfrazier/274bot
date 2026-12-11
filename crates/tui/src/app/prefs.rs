use frontend_core::{NavPreference, WalkGlobalsView};

use crate::overlay::Modal;

use super::types::{PendingSettings, SettingFeedback, TuiApp};

impl TuiApp {
    /// Bind the shared process-service preferences. Every draft follows the
    /// durable value on each refresh, except while its own change is
    /// unsubmitted or its write is pending ([`Self::set_pending_settings`]).
    pub fn restore_preferences(&mut self, preferences: frontend_core::UiPreferences) {
        self.shared_preferences = Some(preferences.share());
        if !preferences.ready() {
            let view = WalkGlobalsView::read(&preferences);
            self.walk_permissions = view;
            self.nav = view.globals();
            return;
        }
        self.preferences_adopted = true;
        self.quester_paths_controller.restore(&preferences);
        self.follow_saved_drafts(&preferences);
        self.refresh_walk_permissions();
    }

    /// Which saved settings have a write the core still holds pending (or
    /// every one of them, for a run that saves nothing): their drafts are
    /// the operator's change, not yet the durable value.
    pub(crate) fn set_pending_settings(&mut self, pending: PendingSettings) {
        self.pending = pending;
    }

    /// Whether the saved Load order is being written: the message line
    /// says so while it is the only thing to say.
    pub(crate) fn load_order_saving(&self) -> bool {
        self.pending.load_order
    }

    /// Whether the draft of `preference` is held: unsubmitted, or its write
    /// is pending.
    pub(crate) fn holds(&self, preference: NavPreference) -> bool {
        let pending = match preference {
            NavPreference::AllowTeleports
            | NavPreference::AllowWilderness
            | NavPreference::AllowBankFetch
            | NavPreference::AllowPrereqDialogue
            | NavPreference::AllowQuestStart
            | NavPreference::AllowDangerZones => self.walk_pending(preference),
            NavPreference::ScriptScopeNoticeAck => self.pending.scope_ack,
            NavPreference::ShowSpecialAreas => self.pending.special_areas,
            NavPreference::PauseScriptOnManualWalkAbort => {
                self.pending.pause || self.pause_script_on_manual_walk_abort_dirty
            }
        };
        let dirty = self.nav_preferences_dirty.contains(&preference);
        self.pending.all || pending || dirty
    }

    fn walk_pending(&self, preference: NavPreference) -> bool {
        match preference {
            NavPreference::AllowTeleports => self.pending.teleports,
            NavPreference::AllowWilderness => self.pending.wilderness,
            NavPreference::AllowBankFetch => self.pending.bank_fetch,
            NavPreference::AllowPrereqDialogue => self.pending.prereq_dialogue,
            NavPreference::AllowQuestStart => self.pending.quest_start,
            NavPreference::AllowDangerZones => self.pending.danger,
            _ => false,
        }
    }

    /// Drafts of the saved settings that are not walk permissions follow
    /// their durable values: the manual-walk pause, the map-bake choice, the
    /// special-areas overlay and the Quester source (the controller holds
    /// the source the core adopted from the snapshot).
    fn follow_saved_drafts(&mut self, preferences: &frontend_core::UiPreferences) {
        if !(self.pending.all || self.pending.quester || self.quester_paths_dirty) {
            let settings = self.quester_paths_controller.settings();
            let enabled = settings.enabled();
            let follow_folder =
                !self.settings_state.folder_changed && !self.settings_state.folder_editing;
            let folder_differs = self.quester_paths.folder() != settings.folder();
            let folder = (follow_folder && folder_differs).then(|| settings.folder().to_path_buf());
            self.quester_paths.set_enabled(enabled);
            if let Some(folder) = folder {
                self.quester_paths.set_folder(folder);
            }
        }
        if !self.holds(NavPreference::PauseScriptOnManualWalkAbort) {
            self.pause_script_on_manual_walk_abort = frontend_core::nav_preference(
                preferences,
                NavPreference::PauseScriptOnManualWalkAbort,
            )
            .unwrap_or(true);
        }
        if !(self.pending.all || self.pending.map_bake || self.map_bake_dirty) {
            self.map_bake = frontend_core::load_map_bake_choice(preferences);
        }
        if !(self.pending.all || self.pending.viewport_residency || self.viewport_residency_dirty) {
            self.viewport_residency = frontend_core::load_viewport_residency(preferences);
        }
        if !(self.pending.all || self.pending.friendly_targets || self.friendly_request.is_some()) {
            self.friendly_targets = frontend_core::load_friendly_target_config(preferences);
        }
        self.look.follow(
            frontend_core::load_tui_theme(preferences),
            frontend_core::load_tui_simple_mode(preferences),
        );
        self.follow_luau_drafts(preferences);
        if !self.holds(NavPreference::ShowSpecialAreas) {
            self.map.restore_persisted_wilderness(preferences);
        }
    }

    fn follow_luau_drafts(&mut self, preferences: &frontend_core::UiPreferences) {
        if self.pending.luau_runtime || self.pending.luau_notice {
            return;
        }
        self.luau_setting.follow(preferences);
        let first_enable_open = matches!(
            &self.modal,
            Some(Modal::Confirm(confirm))
                if confirm.kind == crate::overlay::ConfirmKind::Luau(
                    frontend_core::luau_prefs::LuauPrompt::FirstEnable
                )
        );
        let disable_open = matches!(
            &self.modal,
            Some(Modal::Confirm(confirm))
                if confirm.kind == crate::overlay::ConfirmKind::Luau(
                    frontend_core::luau_prefs::LuauPrompt::Disable
                )
        );
        if (first_enable_open && self.luau_setting.enabled())
            || (disable_open && !self.luau_setting.enabled())
        {
            self.luau_setting.cancel();
            self.modal = None;
        } else if first_enable_open || disable_open {
            if let Some(Modal::Confirm(confirm)) = self.modal.as_mut() {
                confirm.luau_setting_waiting = false;
            }
        }
    }

    /// Refresh all TUI views of the shared walk permissions from their
    /// durable source; an unbound app uses its local values for isolated
    /// widgets. Preferences not read yet, or refused, still give the
    /// effective fail-closed values, so a refused save shows the saved
    /// value again.
    pub(crate) fn refresh_walk_permissions(&mut self) {
        if !self.preferences_adopted {
            if let Some(preferences) = self
                .shared_preferences
                .as_ref()
                .filter(|prefs| prefs.ready())
            {
                self.restore_preferences(preferences.share());
            }
        }
        let view = self.shared_preferences.as_ref().map_or(
            WalkGlobalsView::new(self.nav, self.script_scope_notice_ack),
            WalkGlobalsView::read,
        );
        if let Some(preferences) = self.shared_preferences.as_ref() {
            self.pvp_start_fights
                .adopt(frontend_core::pvp_start_fights(preferences).ok());
        }
        self.adopt_walk_permissions(view);
        let adopted = self.preferences_adopted;
        if let Some(preferences) = self
            .shared_preferences
            .as_ref()
            .filter(|prefs| !adopted || prefs.ready())
            .map(frontend_core::UiPreferences::share)
        {
            self.follow_saved_drafts(&preferences);
        }
    }

    /// Adopt `view`, the durable walk permissions the core just read, into
    /// every TUI view of them (the edit buffer, the acknowledgements, the
    /// one-shot zone grant and an open parameters popup); a held draft
    /// (an unsettled operator change) stays.
    pub(crate) fn adopt_walk_permissions(&mut self, view: WalkGlobalsView) {
        let next = view.globals();
        self.nav = self.build_nav(&next);
        self.script_scope_notice_ack = if self.holds(NavPreference::ScriptScopeNoticeAck) {
            self.script_scope_notice_ack
        } else {
            view.script_scope_notice_ack()
        };
        self.walk_permissions = view;
        if !view.danger_this_walk(true) {
            self.map_route_through_zones = false;
        }
        if self.params_state.open {
            self.params_state.walk_permissions = view;
        }
    }

    fn build_nav(&self, next: &frontend_core::WalkGlobals) -> frontend_core::WalkGlobals {
        let keep = |pref: NavPreference, draft: bool, nxt: bool| {
            if self.holds(pref) {
                draft
            } else {
                nxt
            }
        };
        frontend_core::WalkGlobals {
            allow_teleports: keep(
                NavPreference::AllowTeleports,
                self.nav.allow_teleports(),
                next.allow_teleports(),
            ),
            allow_wilderness: keep(
                NavPreference::AllowWilderness,
                self.nav.allow_wilderness(),
                next.allow_wilderness(),
            ),
            allow_bank_fetch: keep(
                NavPreference::AllowBankFetch,
                self.nav.allow_bank_fetch(),
                next.allow_bank_fetch(),
            ),
            allow_danger_zones: keep(
                NavPreference::AllowDangerZones,
                self.nav.allow_danger_zones(),
                next.allow_danger_zones(),
            ),
            allow_prereq_dialogue: keep(
                NavPreference::AllowPrereqDialogue,
                self.nav.allow_prereq_dialogue(),
                next.allow_prereq_dialogue(),
            ),
            allow_quest_start: keep(
                NavPreference::AllowQuestStart,
                self.nav.allow_quest_start(),
                next.allow_quest_start(),
            ),
        }
    }

    pub(crate) fn shared_preferences(&self) -> Option<&frontend_core::UiPreferences> {
        self.shared_preferences.as_ref()
    }

    /// What is shown beside `setting`: `None` once it is saved.
    pub fn setting_feedback(&self, setting: frontend_core::Setting) -> Option<&SettingFeedback> {
        self.setting_feedback
            .iter()
            .find(|(shown, _)| *shown == setting)
            .map(|(_, feedback)| feedback)
    }

    /// Show `status` beside `setting` (the core's state of it). Allocates
    /// only when the failure text changed.
    pub(crate) fn show_setting_status(
        &mut self,
        setting: frontend_core::Setting,
        status: frontend_core::SettingStatus<'_>,
    ) {
        let position = self
            .setting_feedback
            .iter()
            .position(|(shown, _)| *shown == setting);
        let next = match status {
            frontend_core::SettingStatus::Saved => {
                if let Some(position) = position {
                    self.setting_feedback.swap_remove(position);
                }
                return;
            }
            frontend_core::SettingStatus::Pending => SettingFeedback::Pending,
            frontend_core::SettingStatus::Failed(text) => {
                if let Some(position) = position {
                    if matches!(&self.setting_feedback[position].1, SettingFeedback::Failed(shown) if shown == text)
                    {
                        return;
                    }
                }
                SettingFeedback::Failed(text.to_owned())
            }
        };
        match position {
            Some(position) => self.setting_feedback[position].1 = next,
            None => self.setting_feedback.push((setting, next)),
        }
    }
}
