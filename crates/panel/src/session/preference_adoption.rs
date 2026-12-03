//! Adopting the persisted panel preferences and settling pending members.

use super::*;

impl Session {
    /// A shared Nav value the operator changed stays over refreshes only
    /// while its command's write is pending; a write that failed or never
    /// started leaves the durable value showing again.
    pub(super) fn prune_pending_nav_members(&mut self) {
        let core = &self.core;
        let special_areas = &mut self.special_areas_dropped;
        let mut dropped_any = false;
        self.pending_nav_members.retain(|key, _| {
            let pending = matches!(
                core.setting_status(nav_member_setting(key)),
                frontend_core::SettingStatus::Pending
            );
            if !pending {
                dropped_any = true;
                if *key == "show_special_areas" {
                    *special_areas = true;
                }
            }
            pending
        });
        if dropped_any {
            self.rebase_shared_nav_members();
        }
    }

    /// The two shared Nav members the panel holds beside the walk grants (the
    /// special-areas overlay and the manual-walk pause) take the saved value,
    /// except where the operator's own change is still pending.
    pub(super) fn rebase_shared_nav_members(&mut self) {
        let saved = match self.preferences.document() {
            Ok(document) => crate::ui_state::load_snapshot(&self.preferences.path(), &document),
            Err(_) if !self.preferences_ready => self.unadopted_panel_state(),
            Err(_) => return,
        };
        let saved = match saved {
            Ok(saved) => saved.nav,
            Err(error) => {
                self.report_ui_state_error(error);
                return;
            }
        };
        if !self.pending_nav_members.contains_key("show_special_areas") {
            self.ui.nav.show_special_areas = saved.show_special_areas;
        }
        if !self
            .pending_nav_members
            .contains_key("pause_script_on_manual_walk_abort")
        {
            self.ui.nav.pause_script_on_manual_walk_abort = saved.pause_script_on_manual_walk_abort;
        }
    }

    /// Saved panel preferences while no durable document is adopted (the store is unread or
    /// refused): the defaults this panel started with, which are the values in effect.
    fn unadopted_panel_state(
        &self,
    ) -> Result<crate::ui_state::PanelUiState, crate::ui_state::PanelUiStateError> {
        crate::ui_state::load(&self.preferences)
    }

    fn report_ui_state_error(&mut self, error: crate::ui_state::PanelUiStateError) {
        let message = error.to_string();
        process_log(Level::Error, &message);
        self.error = Some(message);
    }

    pub(super) fn load_ui_state(&mut self) -> Option<crate::ui_state::PanelUiState> {
        match crate::ui_state::load(&self.preferences) {
            Ok(state) => Some(state),
            Err(error) => {
                self.report_ui_state_error(error);
                None
            }
        }
    }

    /// Whether a pending special-areas preview was dropped since the last
    /// call (its write ended): the map's own toggle then follows the saved
    /// value instead of submitting its stale choice again.
    pub(crate) fn take_special_areas_dropped(&mut self) -> bool {
        std::mem::take(&mut self.special_areas_dropped)
    }

    pub(super) fn adopt_panel_preferences_if_ready(&mut self) {
        if self.preferences_ready {
            return;
        }
        // The core adopts the durable snapshot into the draw policy, the
        // bake gate and the Quester source before the panel's own view does.
        self.follow_core_preferences();
        let Ok(document) = self.preferences.document() else {
            return;
        };
        self.adopt_panel_preferences(&document);
    }

    pub(super) fn adopt_panel_preferences(
        &mut self,
        document: &serde_json::Map<String, serde_json::Value>,
    ) {
        if self.preferences_ready {
            return;
        }
        let state = match crate::ui_state::load_snapshot(&self.preferences.path(), document) {
            Ok(state) => state,
            Err(error) => {
                self.report_ui_state_error(error);
                return;
            }
        };
        self.ui = crate::ui_state::apply_pending_members(
            state,
            self.pending_panel_members
                .iter()
                .filter(|member| !crate::ui_state::is_launch_choice(&member.path))
                .map(|member| (member.path.as_slice(), &member.value)),
        );
        apply_pending_nav_members(&mut self.ui.nav, &self.pending_nav_members);
        self.preferences_ready = true;

        let preserve_folder_draft = self.quester_paths_folder_dirty;
        if !preserve_folder_draft {
            self.quester_paths_folder_edit = self
                .quester_paths
                .settings()
                .folder()
                .to_string_lossy()
                .into_owned();
        }
        self.ui.capture = self.draw.capture();
        self.ui.sidecar_50 = self.draw.sidecar_50();
        self.ui.focused_50 = self.draw.focused_50();
        self.ui.map_bake = self.map_desk.bake_gate().choice();
        #[cfg(feature = "js")]
        {
            self.script_load_dir = crate::script_picker::default_load_browse_dir(
                self.ui.script_load_last_dir.as_deref(),
            );
            self.rs2b0t_catalog_dir = crate::script_picker::default_load_browse_dir(
                self.ui.script_catalog_last_dir.as_deref(),
            );
        }

        self.clear_cached_nav_members(document);
    }

    /// A panel-owned write became durable: its request ends and an older failure at the setting
    /// is resolved. Requests are matched by identity, never by the value they carry.
    pub(super) fn clear_succeeded_panel_members(&mut self, members: &[PanelPreferenceMember]) {
        for member in members {
            self.launch_previews.settle(member.request);
            self.pending_panel_members
                .retain(|pending| pending.request != member.request);
            let mut cleared = false;
            self.preference_write_errors.retain(|error| {
                let keep = error.path != member.path
                    || error.owner != member.owner
                    || error.request > member.request;
                cleared |= !keep;
                keep
            });
            if cleared {
                self.note_panel_setting(member, frontend_core::SettingEventState::Cleared, None);
            }
        }
        self.rebase_panel_members();
    }

    /// A panel-owned write was refused or failed: its request ends and the control shows the
    /// latest durable value again. The failure stays at the setting until a later write lands
    /// or the error timeout passes.
    pub(super) fn fail_panel_members(
        &mut self,
        members: &[PanelPreferenceMember],
        error: &PreferenceError,
    ) {
        let now = Instant::now();
        let text = error.to_string();
        for member in members {
            self.launch_previews.settle(member.request);
            self.pending_panel_members
                .retain(|pending| pending.request != member.request);
            self.set_preference_write_error(member, &text, error.outcome_unknown(), now);
            self.note_panel_setting(
                member,
                frontend_core::SettingEventState::Failed,
                Some(&text),
            );
        }
        self.rebase_panel_members();
    }

    /// Rebases the panel view over the saved preferences, with the previews of pending requests
    /// laid on top. Before a document is adopted the base is the defaults in effect.
    pub(super) fn rebase_panel_members(&mut self) {
        if !self.persist_ui {
            return;
        }
        let document = match self.preferences.document() {
            Ok(document) if self.preferences_ready => Some(document),
            Err(_) if !self.preferences_ready => None,
            _ => return,
        };
        let saved = match &document {
            Some(document) => crate::ui_state::load_snapshot(&self.preferences.path(), document),
            None => self.unadopted_panel_state(),
        };
        let saved = match saved {
            Ok(saved) => saved,
            Err(error) => {
                self.report_ui_state_error(error);
                return;
            }
        };
        self.ui = crate::ui_state::rebased(
            &self.ui,
            saved,
            self.pending_panel_members
                .iter()
                .map(|member| (member.path.as_slice(), &member.value)),
            self.core.selected().is_some(),
        );
        let Some(document) = document else {
            return;
        };
        // The server revision the next session binds with follows a durable
        // value another process saved (while this panel has no choice of its
        // own pending and no profile is bound).
        let durable = document
            .get("server_revision")
            .and_then(serde_json::Value::as_u64)
            .and_then(|revision| u16::try_from(revision).ok())
            .filter(|revision| matches!(revision, 274 | 289 | 377));
        if let Some(durable) = durable {
            if self.launch_previews.server_revision().is_none()
                && self.launcher.bound().is_none()
                && durable != self.ui.server_revision
            {
                self.ui.server_revision = durable;
                self.launcher.bump_generation();
            }
        }
    }

    /// Shows a panel-owned write's failure at its setting. A save whose COMMIT ended in a disk
    /// error the database could not settle may be stored, so it is worded as unknown, never as
    /// not saved.
    pub(super) fn set_preference_write_error(
        &mut self,
        member: &PanelPreferenceMember,
        error: &str,
        outcome_unknown: bool,
        now: Instant,
    ) {
        let request = member.request;
        let text = if outcome_unknown {
            format!("Preferences save outcome unknown: {error}")
        } else {
            format!("Preferences not saved: {error}")
        };
        match self
            .preference_write_errors
            .iter_mut()
            .find(|shown| shown.path == member.path && shown.owner == member.owner)
        {
            // A newer request's failure already shows: it stays.
            Some(shown) if shown.request > request => {}
            Some(shown) => {
                shown.request = request;
                shown.text = text;
                shown.outcome_unknown = outcome_unknown;
                shown.since = now;
            }
            None => self.preference_write_errors.push(PanelWriteError {
                path: member.path.clone(),
                owner: member.owner.clone(),
                request,
                text,
                outcome_unknown,
                since: now,
            }),
        }
    }

    /// Drop every panel-write failure that has stood for the error timeout.
    pub(crate) fn expire_panel_write_errors(&mut self, now: Instant) {
        let mut index = 0;
        while index < self.preference_write_errors.len() {
            if now.saturating_duration_since(self.preference_write_errors[index].since)
                >= frontend_core::ERROR_MESSAGE_TIMEOUT
            {
                let error = self.preference_write_errors.remove(index);
                self.note_panel_setting_for(
                    &error.path,
                    &error.owner,
                    frontend_core::SettingEventState::Cleared,
                    None,
                );
            } else {
                index += 1;
            }
        }
    }

    pub(super) fn clear_cached_nav_members(
        &mut self,
        document: &serde_json::Map<String, serde_json::Value>,
    ) {
        for key in ["show_special_areas", "pause_script_on_manual_walk_abort"] {
            let stored = document
                .get("nav")
                .and_then(serde_json::Value::as_object)
                .and_then(|nav| nav.get(key))
                .and_then(serde_json::Value::as_bool);
            if self
                .pending_nav_members
                .get(key)
                .is_some_and(|pending| Some(*pending) == stored)
            {
                self.pending_nav_members.remove(key);
            }
        }
    }
}
