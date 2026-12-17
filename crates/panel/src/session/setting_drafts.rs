//! Walk-permission, PvP and capture-device settings: drafts, notices and devices.

use super::*;
use frontend_core::command::{CombatCommand, PreferencesCommand};

impl Session {
    /// Refresh the durable policy before rendering or admitting a manual walk.
    pub(crate) fn refresh_walk_permissions(&mut self) {
        self.adopt_panel_preferences_if_ready();
        self.prune_pending_nav_members();
        self.walk_permissions = self.core.refresh_walk_globals();
        self.follow_pvp_start_fights();
        apply_walk_permissions_to_nav(
            &mut self.ui.nav,
            self.walk_permissions,
            &mut self.pending_nav_members,
        );
        self.route_through_zones = self
            .walk_permissions
            .danger_this_walk(self.route_through_zones);
    }

    /// The "Start fights with players" setting via `SetPvpStartFights`: the row shows the new
    /// value at once; a refused or failed save shows its reason and the saved value again.
    pub(crate) fn set_pvp_start_fights(&mut self, on: bool) {
        self.pvp_start_fights.begin(on);
        let Some(submitted) = self.submit(
            frontend_core::OperatorCommand::Preferences(PreferencesCommand::Combat(
                CombatCommand::SetPvpStartFights(on),
            )),
            frontend_core::Targets::Application,
        ) else {
            self.pvp_start_fights.refuse();
            return;
        };
        self.pvp_start_fights.submitted(submitted.request());
        self.follow_pvp_start_fights();
    }

    /// Toggle whether unlocked vault profiles are hard-locked out as friendly targets.
    pub(crate) fn set_treat_vault_friendly(&mut self, on: bool) {
        self.setting_drafts.treat_vault_friendly = Some(on);
        if self
            .submit(
                frontend_core::OperatorCommand::Preferences(PreferencesCommand::Combat(
                    CombatCommand::SetTreatVaultProfilesAsFriendly(on),
                )),
                frontend_core::Targets::Application,
            )
            .is_none()
        {
            self.setting_drafts.treat_vault_friendly = None;
        }
    }

    /// Save the combat-engine choice; the row shows it at once, and a refused or failed save
    /// shows its reason and the saved choice again.
    pub(crate) fn set_combat_engine(&mut self, preference: frontend_core::CombatEnginePreference) {
        self.core.stage_combat_engine(preference.clone());
        self.setting_drafts.combat_engine = Some(preference);
        if self
            .submit(
                frontend_core::OperatorCommand::Preferences(PreferencesCommand::Combat(
                    CombatCommand::SetCombatEngine,
                )),
                frontend_core::Targets::Application,
            )
            .is_none()
        {
            self.setting_drafts.combat_engine = None;
        }
        self.setting_drafts.combat_policy_path_dirty = false;
    }

    /// Stage and submit an external friendly character name.
    pub(crate) fn add_extra_friendly_name(&mut self, raw: String) {
        self.core.stage_extra_friendly_name(raw);
        if self
            .submit(
                frontend_core::OperatorCommand::Preferences(PreferencesCommand::Combat(
                    CombatCommand::AddExtraFriendlyName,
                )),
                frontend_core::Targets::Application,
            )
            .is_some()
        {
            self.setting_drafts.friendly_name_edit.clear();
        }
    }

    /// Stage and remove an external friendly character name.
    pub(crate) fn remove_extra_friendly_name(&mut self, name: &str) {
        self.core.stage_extra_friendly_name(name.to_owned());
        let _ = self.submit(
            frontend_core::OperatorCommand::Preferences(PreferencesCommand::Combat(
                CombatCommand::RemoveExtraFriendlyName,
            )),
            frontend_core::Targets::Application,
        );
    }

    /// Once per frame: settle the click's command in the shared view rule
    /// ([`frontend_core::PvpSettingView::follow`]), show a failure on the
    /// banner, and clear that line when a later save succeeds.
    pub(crate) fn follow_pvp_start_fights(&mut self) {
        match self.pvp_start_fights.follow(&self.core) {
            Some(frontend_core::PvpWrite::Failed) => {
                self.error = Some(self.pvp_start_fights.failure(&self.core).to_owned());
            }
            Some(frontend_core::PvpWrite::Saved)
                if self
                    .error
                    .as_deref()
                    .is_some_and(frontend_core::is_start_fights_error) =>
            {
                self.error = None;
            }
            Some(frontend_core::PvpWrite::Saved) => {}
            None => {}
        }
    }

    /// Reconciles saved operator settings into the lent models and the panel's mirrors, drafts
    /// and capture devices. A startup refusal shows on the banner until it clears.
    pub(super) fn follow_core_preferences(&mut self) {
        {
            let (core, mut surface) = self.core_and_surface();
            core.poll_preferences(&mut surface);
        }
        self.core.project_startup_error(&mut self.error);
        self.settle_setting_drafts();
        self.sync_capture_devices();
    }

    /// Drop each unsettled draft whose write is no longer pending (it landed
    /// or failed: the control then shows the saved value), and mirror the
    /// saved values the panel keeps in its own view model.
    pub(crate) fn settle_setting_drafts(&mut self) {
        self.clear_settled_drafts();
        self.settle_quester_folder();
        self.mirror_saved_values();
        self.adopt_preferences_document();
        self.settle_notice_windows();
    }

    /// Drop each unsettled draft whose write is no longer pending (it landed
    /// or failed: the control then shows the saved value).
    fn clear_settled_drafts(&mut self) {
        use frontend_core::{Setting, SettingStatus};
        let pending = |core: &OperatorSession<SlotIo>, setting| {
            matches!(core.setting_status(setting), SettingStatus::Pending)
        };
        let core = &self.core;
        let drafts = &mut self.setting_drafts;
        if !pending(core, Setting::Draw(DrawSwitch::CaptureInput)) {
            drafts.capture = None;
        }
        if !pending(core, Setting::Draw(DrawSwitch::SidecarFullRate)) {
            drafts.sidecar_50 = None;
        }
        if !pending(core, Setting::Draw(DrawSwitch::FocusedFullRate)) {
            drafts.focused_50 = None;
        }
        if !pending(core, Setting::QuesterPaths) {
            drafts.quester_enabled = None;
        }
        if !pending(core, Setting::MapBake) {
            drafts.map_bake = None;
        }
        if !pending(core, Setting::ViewportResidency) {
            drafts.viewport_residency = None;
        }
        if !pending(core, Setting::SessionLog) {
            drafts.session_log = None;
        }
        if !pending(core, Setting::FriendlyTargets) {
            drafts.treat_vault_friendly = None;
        }
        if !pending(core, Setting::CombatEngine) {
            drafts.combat_engine = None;
        }
        self.prune_pending_nav_members();
    }

    /// The Quest Paths folder write ended: the field shows the saved folder
    /// (what landed, or the prior one when it failed) unless the operator
    /// has typed something newer; a clean field also follows another
    /// process's save.
    fn settle_quester_folder(&mut self) {
        use frontend_core::{Setting, SettingStatus};
        if !matches!(
            self.core.setting_status(Setting::QuesterPaths),
            SettingStatus::Pending
        ) {
            if let Some(submitted) = self.quester_folder_submitted.take() {
                if self.quester_paths_folder_edit == submitted {
                    self.quester_paths_folder_dirty = false;
                    self.quester_paths_folder_edit = self
                        .quester_paths
                        .settings()
                        .folder()
                        .to_string_lossy()
                        .into_owned();
                }
            }
        }
        if !self.quester_paths_folder_dirty && self.quester_folder_submitted.is_none() {
            let folder = self.quester_paths.settings().folder();
            if Path::new(&self.quester_paths_folder_edit) != folder {
                self.quester_paths_folder_edit = folder.to_string_lossy().into_owned();
            }
        }
    }

    /// Mirror the saved values the panel keeps in its own view model.
    fn mirror_saved_values(&mut self) {
        self.ui.capture = self.draw.capture();
        self.ui.sidecar_50 = self.draw.sidecar_50();
        self.ui.focused_50 = self.draw.focused_50();
        self.ui.map_bake = self.map_desk.bake_gate().choice();
        self.ui.viewport_residency = self.core.viewport_residency();
    }

    /// Adopt the saved document's display flags, and rebase the shared Nav
    /// members when a new version arrived.
    fn adopt_preferences_document(&mut self) {
        if let Ok(document) = self.preferences.document() {
            self.ui.session_log_file = document
                .get(frontend_core::log_file::SESSION_LOG_KEY)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            self.ui.background_bots_ack = document
                .get("background_bots_ack")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            self.ui.render_all_warning_ack = document
                .get(frontend_core::session::RENDER_ALL_WARNING_ACK_KEY)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let version = self
                .preferences
                .snapshot()
                .ok()
                .map(|snapshot| snapshot.version());
            if version != self.nav_rebased {
                self.nav_rebased = version;
                self.rebase_shared_nav_members();
            }
        }
    }

    /// A notice window closes once its acknowledgement is durable; a failed write leaves it open
    /// with the failure beside its buttons. Render-all's "Don't show again" applies only then.
    pub(super) fn settle_notice_windows(&mut self) {
        use frontend_core::{OperatorNotice, Setting, SettingStatus};
        if self.background_ack_open
            && self.ui.background_bots_ack
            && !matches!(
                self.core
                    .setting_status(Setting::Notice(OperatorNotice::BackgroundBots)),
                SettingStatus::Pending
            )
        {
            self.background_ack_open = false;
        }
        if self.wall.render_all_confirming
            && !matches!(
                self.core
                    .setting_status(Setting::Notice(OperatorNotice::RenderAllWarning)),
                SettingStatus::Pending
            )
        {
            self.wall.render_all_confirming = false;
            if self.ui.render_all_warning_ack {
                self.wall.render_all_warn_open = false;
                self.set_render_all(true);
            }
        }
    }

    /// The capture-input devices follow the saved capture preference: on
    /// attaches the focused slot's drain, off detaches user input. They
    /// change when the draw mirror changes, never at a submit.
    pub(super) fn sync_capture_devices(&mut self) {
        let (capture, pane_open, name) = {
            let focus = self.focus.lock().expect("focus lock is never poisoned");
            (focus.capture, focus.game_pane_open, focus.focused.clone())
        };
        if self.capture_devices == Some(capture) {
            if capture && pane_open {
                if let Some(name) = name.as_deref() {
                    self.ensure_capture_attached(name);
                }
            }
            return;
        }
        self.capture_devices = Some(capture);
        if capture && pane_open {
            match name.as_deref() {
                Some(name) => self.capture_on(name),
                None => self.map_desk.set_input_sender(None),
            }
        } else if capture {
            self.map_desk.set_input_sender(None);
        } else {
            self.capture_off();
        }
        if let Some(name) = name {
            self.core.wake_slot(&name);
        }
    }
}
