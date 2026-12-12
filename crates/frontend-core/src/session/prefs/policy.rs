//! Writing the operator preferences: the draw policy, the shared navigation
//! preferences and danger level, the session log file, PvP and the map-bake
//! choice, each written through the process
//! local-state preferences document and settled by [`OperatorSession::after_write`].

use std::time::Instant;

use api::identity::RequestId;
use host_play::local_state::Update;

use super::super::commands::Applied;
use super::{no_model, no_store, not_accepted, DrawPolicy, PrefWriteWatch, SettingEventState};
use crate::command::{DrawSwitch, Rejection};
use crate::map_bake::MapBakeChoice;
use crate::nav_prefs::NavPreference;
use crate::setting::Setting;
use crate::surface::SlotSurface;
use crate::walk_permissions::{DangerLevel, WalkGlobalsView};
use crate::OperatorSession;

impl<Io> OperatorSession<Io> {
    /// Startup: bind the operator preferences to the session (the durable
    /// walk globals' store) and return the walk-permission view the front
    /// end shows. A readable store is adopted at once; a cold one adopts
    /// from [`Self::poll_preferences`] when its first snapshot is ready,
    /// and the view shown until then is provisional.
    pub fn adopt_operator_preferences(&mut self) -> WalkGlobalsView {
        let Some(preferences) = self.preferences() else {
            return WalkGlobalsView::default();
        };
        self.set_walk_globals_store(preferences.share());
        self.sync_snapshot();
        let view = WalkGlobalsView::read(&preferences);
        self.set_walk_globals(view.globals());
        view
    }

    /// Startup: this front end draws no game image (the TUI), so the
    /// capacity warning names the render policy `Headless`. A property of
    /// the front end, not an operator decision; `SetRenderAll` is the
    /// panel's choice between rendering every member and only the focused
    /// one.
    pub fn declare_headless_render(&mut self) {
        self.set_surface_capacity_render(crate::capacity::RenderPolicyLabel::Headless);
    }

    /// Re-read the durable walk globals (another process may have changed
    /// them) and project them onto the play session; the view for the
    /// front end. A pump: it adopts the stored decision, it makes none.
    pub fn refresh_walk_globals(&mut self) -> WalkGlobalsView {
        let Some(preferences) = self.preferences() else {
            return WalkGlobalsView::default();
        };
        let view = WalkGlobalsView::read(&preferences);
        self.set_walk_globals(view.globals());
        view
    }

    /// The saved value of a navigation preference, read from the bound
    /// preferences document now; `None` without one.
    pub fn nav_preference(&self, preference: NavPreference) -> Option<bool> {
        let preferences = self.preferences()?;
        crate::nav_prefs::nav_preference(&preferences, preference).ok()
    }

    /// The saved session-log-file preference; `None` without a bound
    /// preferences document.
    pub fn session_log_preference(&self) -> Option<bool> {
        self.preferences()
            .map(|preferences| crate::log_file::session_log_setting(&preferences))
    }

    /// The saved global PvP setting (`pvp.start_fights`); `None` while the
    /// preferences are unbound, cold or refused, or the member is malformed.
    pub fn pvp_start_fights(&self) -> Option<bool> {
        let preferences = self.preferences()?;
        crate::pvp_prefs::pvp_start_fights(&preferences).ok()
    }

    /// The saved combat engine; the legacy engine when unbound or cold.
    pub fn combat_engine_preference(&self) -> crate::combat_engine_prefs::CombatEnginePreference {
        self.preferences()
            .map(|prefs| crate::combat_engine_prefs::load_combat_engine_preference(&prefs))
            .unwrap_or_default()
    }

    /// The saved friend-or-foe combat target lockout config; defaults to
    /// `treat_vault_profiles_as_friendly = true` when unbound or cold.
    pub fn friendly_target_config(&self) -> crate::friendly_prefs::FriendlyTargetConfig {
        self.preferences()
            .map(|prefs| crate::friendly_prefs::load_friendly_target_config(&prefs))
            .unwrap_or_default()
    }

    /// The saved map-bake choice; `None` without a bound preferences
    /// document.
    pub fn map_bake_preference(&self) -> Option<MapBakeChoice> {
        self.preferences()
            .map(|preferences| crate::map_bake::load_map_bake_choice(&preferences))
    }

    /// The terminal of a saved-setting write that was accepted: `Done` for
    /// a write with nothing to wait for; otherwise the setting is pending
    /// and its command settles from the writer's terminal
    /// ([`Self::settle_pref_writes`]). Nothing is applied here: a saved
    /// setting takes effect from the latest durable snapshot
    /// ([`Self::poll_preferences`]), never from the submit.
    pub(super) fn after_write(
        &mut self,
        request: RequestId,
        setting: Setting,
        write: Update,
        what: &'static str,
    ) -> Applied {
        self.after_write_with(request, setting, write, what, None)
    }

    fn after_write_with(
        &mut self,
        request: RequestId,
        setting: Setting,
        write: Update,
        what: &'static str,
        residency_log: Option<crate::prefs::ViewportResidency>,
    ) -> Applied {
        match write {
            Update::Durable => {
                let had_failure = self.settings.failure(setting).is_some();
                self.settings.clear_failure(setting);
                if had_failure {
                    self.note_setting(setting, SettingEventState::Cleared);
                }
                self.note_setting(setting, SettingEventState::Saved);
                if let Some(residency) = residency_log {
                    self.apply_viewport_residency(residency, true);
                }
                Applied::Done
            }
            Update::Queued(queued) => {
                let had_failure = self.settings.failure(setting).is_some();
                self.settings.begin(setting);
                if had_failure {
                    self.note_setting(setting, SettingEventState::Cleared);
                }
                self.commands.watch_pref_write(PrefWriteWatch {
                    request,
                    queued,
                    setting,
                    what,
                    residency_log,
                });
                self.note_setting(setting, SettingEventState::Pending);
                Applied::Later
            }
        }
    }

    /// A write for `setting` was refused before it was accepted: the
    /// command's own failure, and the failure the setting shows.
    pub(super) fn refused(&mut self, setting: Setting, applied: Applied) -> Applied {
        if let Applied::Failed(_, Some(text)) | Applied::Rejected(_, Some(text)) = &applied {
            self.settings
                .fail_now(setting, format!("Not saved: {text}"), Instant::now());
            self.note_setting_failed(setting, text);
        }
        applied
    }

    /// Apply `switch` to the lent draw policy and tell the surface; the
    /// slots wake so a parked worker re-reads its draw state within a
    /// frame. `false` when this front end holds no draw model.
    pub(super) fn apply_draw<S: SlotSurface<Io = Io>>(
        &mut self,
        switch: DrawSwitch,
        on: bool,
        surface: &mut S,
    ) -> bool {
        {
            let mut models = surface.models();
            let Some(draw) = models.draw.as_deref_mut() else {
                return false;
            };
            draw.set(switch, on);
        }
        surface.draw_changed(switch, on);
        match switch {
            DrawSwitch::GameRenderer | DrawSwitch::CaptureInput => {
                if let Some(name) = self.selected.clone() {
                    self.wake_slot(&name);
                }
            }
            DrawSwitch::SidecarFullRate
            | DrawSwitch::FocusedFullRate
            | DrawSwitch::LiveFullRate => self.wake_all_slots(),
        }
        true
    }

    /// A saved draw switch is durable-only: the write is accepted and the
    /// policy changes when the latest snapshot holds the value. A run-only
    /// switch (the per-member renderer, this run's full rate) and every
    /// switch of a run that does not persist (a live harness run) apply at
    /// once.
    pub(super) fn set_draw<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        switch: DrawSwitch,
        on: bool,
        surface: &mut S,
    ) -> Applied {
        let persist = {
            let mut models = surface.models();
            let Some(draw) = models.draw.as_deref_mut() else {
                return no_model("draw policy");
            };
            draw.persist
        };
        match (persist, DrawPolicy::key(switch)) {
            (true, Some(key)) => {
                let setting = Setting::Draw(switch);
                match self.write_preference(key, serde_json::Value::Bool(on)) {
                    Ok(write) => self.after_write(request, setting, write, key),
                    Err(applied) => self.refused(setting, applied),
                }
            }
            _ => {
                self.apply_draw(switch, on, surface);
                Applied::Done
            }
        }
    }

    pub(in crate::session) fn apply_viewport_residency(
        &mut self,
        residency: crate::prefs::ViewportResidency,
        log_audit: bool,
    ) {
        self.viewport_residency = residency;
        if residency == crate::prefs::ViewportResidency::Headless {
            self.frames.set_scene_demand(None);
        }
        self.sync_capacity_render();
        self.wake_all_slots();
        if log_audit {
            api::host_log!(
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Info,
                "viewport residency set to {}",
                residency.as_str()
            );
        }
    }

    pub(super) fn set_viewport_residency<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        residency: crate::prefs::ViewportResidency,
        surface: &mut S,
    ) -> Applied {
        let prior = self
            .commands
            .pref_writes()
            .iter()
            .rev()
            .filter_map(|watch| watch.residency_log)
            .next()
            .unwrap_or(self.viewport_residency);
        let changed = prior != residency;
        let ephemeral = surface
            .models()
            .draw
            .as_deref()
            .is_some_and(|draw| !draw.persist);
        if ephemeral {
            self.ephemeral_viewport_residency = true;
            self.apply_viewport_residency(residency, changed);
            self.surface_viewport_residency = Some(residency);
            surface.residency_changed(residency);
            return Applied::Done;
        }
        let setting = Setting::ViewportResidency;
        let Some(preferences) = self.preferences() else {
            return self.refused(setting, no_store());
        };
        let log_target = changed.then_some(residency);
        match crate::prefs::persist_viewport_residency(&preferences, residency) {
            Ok(write) => {
                self.after_write_with(request, setting, write, "viewport residency", log_target)
            }
            Err(error) => self.refused(setting, not_accepted("viewport residency", &error)),
        }
    }

    pub(super) fn set_nav_preference(
        &mut self,
        request: RequestId,
        preference: NavPreference,
        on: bool,
    ) -> Applied {
        let setting = Setting::Nav(preference);
        let Some(preferences) = self.preferences() else {
            return self.refused(setting, no_store());
        };
        match crate::nav_prefs::write_nav_preference(&preferences, preference, on) {
            Ok(write) => self.after_write(request, setting, write, "navigation preference"),
            Err(error) => self.refused(setting, not_accepted("navigation preference", &error)),
        }
    }

    pub(super) fn set_danger_level(&mut self, request: RequestId, level: DangerLevel) -> Applied {
        let setting = Setting::DangerRouting;
        let Some(preferences) = self.preferences() else {
            return self.refused(setting, no_store());
        };
        match WalkGlobalsView::persist_danger(&preferences, level) {
            Ok(write) => self.after_write(request, setting, write, "danger routing"),
            Err(error) => self.refused(setting, not_accepted("danger routing", &error)),
        }
    }

    pub(super) fn set_session_log(&mut self, request: RequestId, on: bool) -> Applied {
        let setting = Setting::SessionLog;
        let Some(preferences) = self.preferences() else {
            return self.refused(setting, no_store());
        };
        match crate::log_file::persist_session_log_setting(&preferences, on) {
            Ok(write) => self.after_write(request, setting, write, "session file setting"),
            Err(error) => self.refused(setting, not_accepted("session file setting", &error)),
        }
    }

    pub(super) fn set_combat_engine(&mut self, request: RequestId) -> Applied {
        let setting = Setting::CombatEngine;
        let Some(preference) = self.commands.take_combat_engine() else {
            return self.refused(setting, super::not_staged("combat engine"));
        };
        if preference.mode == crate::combat_engine_prefs::CombatEngineMode::NeuralPolicy
            && !crate::combat_engine_prefs::neural_combat_available()
        {
            return self.refused(
                setting,
                Applied::Rejected(
                    Rejection::NotApplicable,
                    Some(crate::combat_engine_prefs::NEURAL_UNAVAILABLE_NOTE.into()),
                ),
            );
        }
        let Some(preferences) = self.preferences() else {
            return self.refused(setting, no_store());
        };
        match crate::combat_engine_prefs::write_combat_engine_preference(&preferences, &preference)
        {
            Ok(write) => self.after_write(request, setting, write, "combat engine"),
            Err(error) => self.refused(setting, not_accepted("combat engine", &error)),
        }
    }

    pub(super) fn set_pvp_start_fights(&mut self, request: RequestId, on: bool) -> Applied {
        let setting = Setting::PvpStartFights;
        let Some(preferences) = self.preferences() else {
            return self.refused(setting, no_store());
        };
        match crate::pvp_prefs::write_pvp_start_fights(&preferences, on) {
            Ok(write) => self.after_write(request, setting, write, "start fights with players"),
            Err(error) => self.refused(setting, not_accepted("start fights with players", &error)),
        }
    }

    pub(super) fn set_treat_vault_friendly(&mut self, request: RequestId, on: bool) -> Applied {
        let setting = Setting::FriendlyTargets;
        let Some(preferences) = self.preferences() else {
            return self.refused(setting, no_store());
        };
        match crate::friendly_prefs::write_treat_vault_profiles_as_friendly(&preferences, on) {
            Ok(write) => self.after_write(request, setting, write, "friendly target lockout"),
            Err(error) => self.refused(setting, not_accepted("friendly target lockout", &error)),
        }
    }

    pub(super) fn add_extra_friendly_name(&mut self, request: RequestId) -> Applied {
        let setting = Setting::FriendlyTargets;
        let Some(raw) = self.commands.take_extra_friendly_name() else {
            return self.refused(setting, super::not_staged("extra friendly player"));
        };
        let Some(preferences) = self.preferences() else {
            return self.refused(setting, no_store());
        };
        let mut cfg = crate::friendly_prefs::load_friendly_target_config(&preferences);
        if let Err(err) = cfg.add_extra_friendly_name(&raw) {
            return self.refused(
                setting,
                Applied::Rejected(Rejection::NotApplicable, Some(err.to_string())),
            );
        }
        match crate::friendly_prefs::write_extra_friendly_names(
            &preferences,
            cfg.extra_friendly_names(),
        ) {
            Ok(write) => self.after_write(request, setting, write, "friendly target lockout"),
            Err(error) => self.refused(setting, not_accepted("friendly target lockout", &error)),
        }
    }

    pub(super) fn remove_extra_friendly_name(&mut self, request: RequestId) -> Applied {
        let setting = Setting::FriendlyTargets;
        let Some(raw) = self.commands.take_extra_friendly_name() else {
            return self.refused(setting, super::not_staged("extra friendly player"));
        };
        let Some(preferences) = self.preferences() else {
            return self.refused(setting, no_store());
        };
        let mut cfg = crate::friendly_prefs::load_friendly_target_config(&preferences);
        let _ = cfg.remove_extra_friendly_name(&raw);
        match crate::friendly_prefs::write_extra_friendly_names(
            &preferences,
            cfg.extra_friendly_names(),
        ) {
            Ok(write) => self.after_write(request, setting, write, "friendly target lockout"),
            Err(error) => self.refused(setting, not_accepted("friendly target lockout", &error)),
        }
    }

    /// The bake gate (a lent model) takes the choice from the durable
    /// snapshot; the command's terminal reports the save.
    pub(super) fn set_map_bake_choice(
        &mut self,
        request: RequestId,
        choice: MapBakeChoice,
    ) -> Applied {
        let setting = Setting::MapBake;
        let Some(preferences) = self.preferences() else {
            return self.refused(setting, no_store());
        };
        match crate::map_bake::persist_map_bake_choice(&preferences, choice) {
            Ok(write) => self.after_write(request, setting, write, "map bake choice"),
            Err(error) => self.refused(setting, not_accepted("map bake choice", &error)),
        }
    }

    /// Write one top-level preference; the failure as the member's
    /// terminal.
    pub(super) fn write_preference(
        &self,
        key: &str,
        value: serde_json::Value,
    ) -> Result<Update, Applied> {
        let preferences = self.preferences().ok_or_else(no_store)?;
        preferences
            .begin_set(key, value)
            .map_err(|error| not_accepted(key, &error))
    }
}
