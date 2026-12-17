//! Persisting and projecting settings, preferences feedback and error display.

use super::*;
use frontend_core::command::{
    AccountCommand, CombatCommand, DisplayCommand, NavigationCommand, PreferencesCommand,
    ProfileCommand,
};
use frontend_core::nav_prefs::{NavInterface, NavWalk};

fn changed_guardian_policies(
    core: &OperatorSession<()>,
    app: &TuiApp,
    name: &str,
) -> Vec<(&'static str, frontend_core::profile_draft::GuardianPolicy)> {
    let Some(profile) = core.profile(name) else {
        return Vec::new();
    };
    frontend_core::GUARDIAN_EVENTS
        .iter()
        .filter_map(|(event, _)| {
            let policy = app.settings.random_event_policy(event);
            (profile.random_event_policy(event) != policy).then_some((*event, policy))
        })
        .collect()
}

fn walk_setting_command(
    preference: &frontend_core::NavPreference,
    after: &frontend_core::WalkGlobalsView,
    app: &TuiApp,
) -> OperatorCommand {
    use frontend_core::NavPreference;
    let now = after.globals();
    let enabled = match preference {
        NavPreference::Walk(NavWalk::AllowTeleports) => now.allow_teleports(),
        NavPreference::Walk(NavWalk::AllowWilderness) => now.allow_wilderness(),
        NavPreference::Walk(NavWalk::AllowBankFetch) => now.allow_bank_fetch(),
        NavPreference::Walk(NavWalk::AllowPrereqDialogue) => now.allow_prereq_dialogue(),
        NavPreference::Walk(NavWalk::AllowQuestStart) => now.allow_quest_start(),
        NavPreference::Walk(NavWalk::AllowDangerZones) => {
            return OperatorCommand::Preferences(PreferencesCommand::Navigation(
                NavigationCommand::SetDangerLevel(now.danger_level()),
            ))
        }
        NavPreference::Interface(NavInterface::PauseScriptOnManualWalkAbort) => {
            app.pause_script_on_manual_walk_abort
        }
        NavPreference::Interface(NavInterface::ShowSpecialAreas) => app.map.layers.wilderness,
    };
    OperatorCommand::Preferences(PreferencesCommand::Navigation(
        NavigationCommand::SetNavPreference(*preference, enabled),
    ))
}

fn project_pending_settings(core: &OperatorSession<()>, persist_ui: bool, app: &mut TuiApp) {
    use frontend_core::{NavPreference as N, Setting as S, SettingStatus};
    let pending = |setting| matches!(core.setting_status(setting), SettingStatus::Pending);
    app.set_pending_settings(crate::app::PendingSettings {
        all: !persist_ui,
        teleports: pending(S::Nav(N::Walk(NavWalk::AllowTeleports))),
        wilderness: pending(S::Nav(N::Walk(NavWalk::AllowWilderness))),
        bank_fetch: pending(S::Nav(N::Walk(NavWalk::AllowBankFetch))),
        prereq_dialogue: pending(S::Nav(N::Walk(NavWalk::AllowPrereqDialogue))),
        quest_start: pending(S::Nav(N::Walk(NavWalk::AllowQuestStart))),
        danger: pending(S::DangerRouting),
        pause: pending(S::Nav(N::Interface(
            NavInterface::PauseScriptOnManualWalkAbort,
        ))),
        special_areas: pending(S::Nav(N::Interface(NavInterface::ShowSpecialAreas))),
        map_bake: pending(S::MapBake),
        viewport_residency: pending(S::ViewportResidency),
        quester: pending(S::QuesterPaths),
        load_order: pending(S::ProfileOrder),
        friendly_targets: pending(S::FriendlyTargets),
        combat_engine: pending(S::CombatEngine),
    });
}

impl TuiSession {
    /// Persist the settings popup's changes onto the profile it was opened
    /// for (the operator vault) and mirror guardian and memory settings onto
    /// a running slot's arm. Refusals and later failures show on the line
    /// and in the popup; `Saved <name>.` shows once the write is durable.
    pub(super) fn persist_settings(&mut self, app: &mut TuiApp) {
        let Some(name) = app.settings_profile.clone() else {
            let missing = Unavailable::NoFocusedBot;
            self.refuse_command(
                app,
                OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SetGuardian)),
                &[],
                missing.need(),
                &format!("settings: {}", missing.text()),
            );
            return;
        };
        let changed_policies = changed_guardian_policies(&self.core, app, &name);
        self.persist_memory_mode(app, &name);
        self.persist_guardian(app, &name, changed_policies);
        self.persist_cure_poison(app, &name);
    }

    fn persist_memory_mode(&mut self, app: &mut TuiApp, name: &str) {
        let lowmem = app.settings.lowmem();
        let lowmem_changed = self
            .core
            .profile(name)
            .is_some_and(|p| p.lowmem() != lowmem);
        if !lowmem_changed {
            return;
        }
        let mode = if lowmem {
            api::lifecycle::MemoryMode::Low
        } else {
            api::lifecycle::MemoryMode::High
        };
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SetMemoryMode(mode))),
            Targets::Profile(name),
        ) {
            app.error = Some(format!("settings: {error}"));
        }
    }

    fn persist_guardian(
        &mut self,
        app: &mut TuiApp,
        name: &str,
        changed_policies: Vec<(&'static str, frontend_core::profile_draft::GuardianPolicy)>,
    ) {
        let random_events = app.settings.random_events();
        let lamp_skill = app.settings.lamp_skill().to_string();
        let lamp_auto = app.settings.lamp_auto();
        self.core
            .stage_guardian(GuardianEdit::fields(frontend_core::GuardianRandom {
                random_events,
                lamp_skill,
                lamp_auto,
            }));
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SetGuardian)),
            Targets::Profile(name),
        ) {
            app.error = Some(format!("settings: {error}"));
        }
        for (event, policy) in changed_policies {
            self.core
                .stage_guardian(GuardianEdit::policy(event, policy));
            if let Err(error) = self.submit_with(
                app,
                OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SetGuardian)),
                Targets::Profile(name),
            ) {
                app.error = Some(format!("settings: {error}"));
            }
        }
    }

    fn persist_cure_poison(&mut self, app: &mut TuiApp, name: &str) {
        let cure_poison = app.settings.survival().cure_poison();
        let changed = self
            .core
            .profile(name)
            .is_some_and(|p| p.survival().cure_poison() != cure_poison);
        if !changed {
            return;
        }
        self.core
            .stage_survival(SurvivalEdit::cure_poison(cure_poison));
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SetSurvival)),
            Targets::Profile(name),
        ) {
            app.error = Some(format!("settings: {error}"));
        }
    }

    /// Submit what the settings popup changed in the walk permissions
    /// (`SetNavPreference`, `SetDangerLevel`), then adopt the durable
    /// projection (the core hands it to the play session too) on every pump.
    pub(super) fn project_walk_globals(&mut self, app: &mut TuiApp) {
        let dirty = std::mem::take(&mut app.nav_preferences_dirty);
        if !dirty.is_empty() && self.persist_ui {
            self.persist_walk_globals(app, &dirty);
        }
        self.project_setting_feedback(app);
        app.refresh_walk_permissions();
        self.core.refresh_walk_globals();
    }

    /// One row per walk permission the operator changed since the last
    /// durable read: the buffer (`app.nav`, the acknowledgements) against
    /// the projection (`app.walk_permissions`).
    fn persist_walk_globals(&mut self, app: &mut TuiApp, dirty: &[frontend_core::NavPreference]) {
        let after = frontend_core::WalkGlobalsView::new(app.nav);
        let mut failure = None;
        for preference in dirty {
            let command = walk_setting_command(preference, &after, app);
            if let Err(error) = self.submit_with(app, command, Targets::Application) {
                failure = Some(error);
            }
        }
        match failure {
            None => {
                if app
                    .error
                    .as_deref()
                    .is_some_and(|error| error.starts_with("settings: walk permissions:"))
                {
                    app.error = None;
                }
            }
            Some(error) => app.error = Some(format!("settings: walk permissions: {error}")),
        }
    }

    /// Submit the global "Start fights with players" setting
    /// (`SetPvpStartFights`) the popup changed, then settle it in the shared
    /// view rule. A refused or failed save (at once or later) shows its reason,
    /// and the row shows the saved value again.
    pub(super) fn project_pvp_start_fights(&mut self, app: &mut TuiApp) {
        if let Some(on) = app.pvp_start_fights_request.take() {
            if !self.persist_ui {
                const REASON: &str = "settings are not saved in a --live run";
                self.core.refuse_unsubmitted(
                    OperatorCommand::Preferences(PreferencesCommand::Combat(
                        CombatCommand::SetPvpStartFights(on),
                    )),
                    &[],
                    REASON,
                );
                app.error = Some(format!("settings: start fights with players: {REASON}"));
                app.pvp_start_fights.refuse();
            } else {
                match self.submit_raw_with(
                    app,
                    OperatorCommand::Preferences(PreferencesCommand::Combat(
                        CombatCommand::SetPvpStartFights(on),
                    )),
                    Targets::Application,
                ) {
                    Ok(submitted) => app.pvp_start_fights.submitted(submitted.request()),
                    Err(error) => {
                        app.error = Some(format!("settings: start fights with players: {error}"));
                        app.pvp_start_fights.refuse();
                    }
                }
            }
        }
        match app.pvp_start_fights.follow(&self.core) {
            Some(frontend_core::PvpWrite::Failed) => {
                app.error = Some(format!(
                    "settings: {}",
                    app.pvp_start_fights.failure(&self.core)
                ));
            }
            Some(frontend_core::PvpWrite::Saved)
                if app
                    .error
                    .as_deref()
                    .is_some_and(frontend_core::is_start_fights_error) =>
            {
                app.error = None;
            }
            Some(frontend_core::PvpWrite::Saved) => {}
            None => {}
        }
    }

    /// Submit the shared manual-walk pause preference
    /// (`SetNavPreference`): the core applies it to the current and future
    /// slots once it is saved. A refused save shows its reason and the
    /// popup shows the stored value again.
    pub(super) fn project_manual_walk_pause(&mut self, app: &mut TuiApp) {
        if !std::mem::take(&mut app.pause_script_on_manual_walk_abort_dirty) || !self.persist_ui {
            return;
        }
        let pause = app.pause_script_on_manual_walk_abort;
        let command = OperatorCommand::Preferences(PreferencesCommand::Navigation(
            NavigationCommand::SetNavPreference(
                frontend_core::NavPreference::Interface(NavInterface::PauseScriptOnManualWalkAbort),
                pause,
            ),
        ));
        match self.submit_with(app, command, Targets::Application) {
            Ok(_) => {
                if app.error.as_deref().is_some_and(|error| {
                    error.starts_with("settings: pause script on manual movement:")
                }) {
                    app.error = None;
                }
            }
            Err(error) => {
                app.error = Some(format!(
                    "settings: pause script on manual movement: {error}"
                ));
                app.pause_script_on_manual_walk_abort = self
                    .core
                    .nav_preference(frontend_core::NavPreference::Interface(
                        NavInterface::PauseScriptOnManualWalkAbort,
                    ))
                    .unwrap_or(true);
            }
        }
        self.project_setting_feedback(app);
    }

    /// Set the global pause policy before binding or arming a TUI live run
    /// (`SetNavPreference`).
    #[cfg(all(test, feature = "js", feature = "live-harness"))]
    pub(super) fn set_pause_script_on_manual_walk_abort(
        &mut self,
        enabled: bool,
    ) -> Result<(), String> {
        let command = OperatorCommand::Preferences(PreferencesCommand::Navigation(
            NavigationCommand::SetNavPreference(
                frontend_core::NavPreference::Interface(NavInterface::PauseScriptOnManualWalkAbort),
                enabled,
            ),
        ));
        self.submit(command, Targets::Application).map(|_| ())
    }

    /// Save a changed TUI look (colour theme, simple layout) as members of
    /// the shared preferences that only the TUI reads, and settle the saves
    /// the writer accepted: a refused one shows the saved value again.
    pub(super) fn persist_look(&mut self, app: &mut TuiApp) {
        if !self.persist_ui {
            return;
        }
        if let Some(theme) = app.look.take_theme_write() {
            match frontend_core::persist_tui_theme(&self.preferences, theme) {
                Ok(update) => self.look_writes.push((LookKind::Theme, update)),
                Err(error) => {
                    app.error = Some(format!("settings: theme: {error}"));
                    app.look.release_theme();
                }
            }
        }
        if let Some(simple) = app.look.take_simple_write() {
            match frontend_core::persist_tui_simple_mode(&self.preferences, simple) {
                Ok(update) => self.look_writes.push((LookKind::SimpleMode, update)),
                Err(error) => {
                    app.error = Some(format!("settings: simple layout: {error}"));
                    app.look.release_simple();
                }
            }
        }
        self.settle_look_writes(app);
    }

    fn settle_look_writes(&mut self, app: &mut TuiApp) {
        let mut at = 0;
        while at < self.look_writes.len() {
            let (kind, update) = &mut self.look_writes[at];
            let kind = *kind;
            let settled = match update {
                frontend_core::prefs::Update::Queued(queued) => queued.poll(),
                frontend_core::prefs::Update::Durable => Some(Ok(())),
            };
            let Some(result) = settled else {
                at += 1;
                continue;
            };
            self.look_writes.swap_remove(at);
            if let Err(error) = result {
                app.error = Some(format!("settings: {error}"));
                match kind {
                    LookKind::Theme => app.look.release_theme(),
                    LookKind::SimpleMode => app.look.release_simple(),
                }
            }
        }
    }

    /// The remembered terrain-bake choice, shared with the panel through
    /// the process service's preferences (`SetMapBakeChoice`).
    pub(super) fn persist_map_bake(&mut self, app: &mut TuiApp) {
        if !self.persist_ui {
            return;
        }
        let choice = app.map_bake;
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Preferences(PreferencesCommand::Navigation(
                NavigationCommand::SetMapBakeChoice(choice),
            )),
            Targets::Application,
        ) {
            app.error = Some(format!("settings: {error}"));
        }
        self.project_setting_feedback(app);
    }

    /// The shared 3D viewport residency policy (`SetViewportResidency`).
    pub(super) fn persist_viewport_residency(&mut self, app: &mut TuiApp) {
        if !self.persist_ui {
            return;
        }
        let residency = app.viewport_residency;
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Preferences(PreferencesCommand::Display(
                DisplayCommand::SetViewportResidency(residency),
            )),
            Targets::Application,
        ) {
            app.error = Some(format!("settings: {error}"));
        }
        self.project_setting_feedback(app);
    }

    pub(super) fn project_friendly_targets(&mut self, app: &mut TuiApp) {
        use crate::app::FriendlySettingsRequest as Req;
        let Some(req) = app.friendly_request.take() else {
            return;
        };
        if !self.persist_ui {
            return;
        }
        let cmd = match req {
            Req::TreatVault(on) => OperatorCommand::Preferences(PreferencesCommand::Combat(
                CombatCommand::SetTreatVaultProfilesAsFriendly(on),
            )),
            Req::AddExtra(name) => {
                self.core.stage_extra_friendly_name(name);
                OperatorCommand::Preferences(PreferencesCommand::Combat(
                    CombatCommand::AddExtraFriendlyName,
                ))
            }
            Req::RemoveExtra(name) => {
                self.core.stage_extra_friendly_name(name);
                OperatorCommand::Preferences(PreferencesCommand::Combat(
                    CombatCommand::RemoveExtraFriendlyName,
                ))
            }
        };
        if let Err(error) = self.submit_with(app, cmd, Targets::Application) {
            app.error = Some(format!("settings: {error}"));
        }
        self.project_setting_feedback(app);
    }

    /// Submit the combat engine choice the popup changed (`SetCombatEngine`). A refused save
    /// shows its reason and the popup shows the saved choice again.
    pub(super) fn project_combat_engine(&mut self, app: &mut TuiApp) {
        if !std::mem::take(&mut app.combat_engine_dirty) || !self.persist_ui {
            return;
        }
        self.core.stage_combat_engine(app.combat_engine.clone());
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Preferences(PreferencesCommand::Combat(
                CombatCommand::SetCombatEngine,
            )),
            Targets::Application,
        ) {
            app.error = Some(format!("settings: combat engine: {error}"));
            app.combat_engine = self.core.combat_engine_preference();
        }
        self.project_setting_feedback(app);
    }

    /// Persist changed source settings and service the shared Path controller.
    pub(super) fn project_quester_paths(&mut self, app: &mut TuiApp) {
        let selected = self.bound().and_then(|profile| profile.game_data());
        self.project_quester_paths_with_game_data(app, selected);
    }

    fn project_quester_paths_with_game_data(
        &mut self,
        app: &mut TuiApp,
        selected: Option<Arc<api::game_data::SelectedGameData>>,
    ) {
        if std::mem::take(&mut app.quester_paths_dirty) {
            self.core.stage_quester_paths(
                frontend_core::quester_paths::QuesterPathsView::new(
                    app.quester_paths.enabled(),
                    app.quester_paths.folder().to_path_buf(),
                ),
                self.persist_ui,
                selected.clone(),
            );
            let failed = self
                .submit_with(
                    app,
                    OperatorCommand::Preferences(PreferencesCommand::Navigation(
                        NavigationCommand::SetQuesterPaths,
                    )),
                    Targets::Application,
                )
                .is_err();
            if failed {
                let enabled = app.quester_paths_controller.settings().enabled();
                let folder = app
                    .quester_paths_controller
                    .settings()
                    .folder()
                    .to_path_buf();
                app.quester_paths.set_enabled(enabled);
                app.quester_paths.set_folder(folder);
            }
            self.project_setting_feedback(app);
        }
        self.core
            .advance_quester_paths(&mut app.quester_paths_controller, selected);
    }

    /// Reload the Quester Paths (`ReloadQuesterPaths`): the controller's
    /// notice, shown in the settings popup, says why a reload did not
    /// start.
    pub(super) fn start_quester_paths_reload(&mut self, app: &mut TuiApp) {
        let selected = self.bound().and_then(|profile| profile.game_data());
        self.core.stage_quester_reload(selected);
        match self.submit_with(
            app,
            OperatorCommand::Preferences(PreferencesCommand::Navigation(
                NavigationCommand::ReloadQuesterPaths,
            )),
            Targets::Application,
        ) {
            Ok(_) => {}
            Err(_) if app.quester_paths_controller.notice_is_error() => {}
            Err(error) => app.error = Some(error),
        }
    }

    /// Clear the banner message once it has stood for
    /// [`frontend_core::ERROR_MESSAGE_TIMEOUT`] with nothing resolving or
    /// replacing it (the same rule as the panel's red line).
    pub(super) fn expire_error(&mut self, app: &mut TuiApp, now: Instant) {
        self.error_expiry
            .observe(&mut app.error, self.core.refusals(), now);
    }

    /// The pump's one preference reconciliation: accepted writes settle by
    /// request and every model follows the latest durable snapshot
    /// ([`OperatorSession::poll_preferences`]), then the popup and notices
    /// show each setting's pending and failed state beside it.
    pub(super) fn poll_preferences(&mut self, app: &mut TuiApp) {
        {
            let (core, mut surface) = self.core_and_surface_for_preferences(app);
            core.poll_preferences(&mut surface);
        }
        self.project_setting_feedback(app);
    }

    /// The surface [`Self::poll_preferences`] lends: the map desk and the
    /// Quester controller, the models the durable snapshot changes here.
    /// The walk grants reach the app through its own refresh, which keeps
    /// the operator's unsettled drafts.
    fn core_and_surface_for_preferences<'a>(
        &'a mut self,
        app: &'a mut TuiApp,
    ) -> (&'a mut OperatorSession<()>, TuiSurface<'a>) {
        (
            &mut self.core,
            TuiSurface {
                walk_cleared: &mut self.walk_reset,
                map_desk: &mut self.map_desk,
                models: frontend_core::Models::none()
                    .with_quester(&mut app.quester_paths_controller),
                frame_hook: None,
            },
        )
    }

    /// Copy the core's state of every saved setting the TUI shows into the
    /// app: what to show beside it (pending, or the retained failure) and
    /// which drafts are still the operator's own change.
    pub(super) fn project_setting_feedback(&mut self, app: &mut TuiApp) {
        use frontend_core::{NavPreference as N, Setting as S};
        const SHOWN: [frontend_core::Setting; 14] = [
            S::Nav(N::Walk(NavWalk::AllowTeleports)),
            S::Nav(N::Walk(NavWalk::AllowWilderness)),
            S::Nav(N::Walk(NavWalk::AllowBankFetch)),
            S::Nav(N::Walk(NavWalk::AllowPrereqDialogue)),
            S::Nav(N::Walk(NavWalk::AllowQuestStart)),
            S::DangerRouting,
            S::Nav(N::Interface(NavInterface::PauseScriptOnManualWalkAbort)),
            S::Nav(N::Interface(NavInterface::ShowSpecialAreas)),
            S::MapBake,
            S::ViewportResidency,
            S::QuesterPaths,
            S::CombatEngine,
            S::Notice(frontend_core::OperatorNotice::BackgroundBots),
            S::SessionLog,
        ];
        for setting in SHOWN {
            app.show_setting_status(setting, self.core.setting_status(setting));
        }
        self.project_message_line(app);
        project_pending_settings(&self.core, self.persist_ui, app);
    }

    fn project_message_line(&mut self, app: &mut TuiApp) {
        let order_failure = match self
            .core
            .setting_status(frontend_core::Setting::ProfileOrder)
        {
            frontend_core::SettingStatus::Failed(text) => Some(text),
            frontend_core::SettingStatus::Saved | frontend_core::SettingStatus::Pending => None,
        };
        if order_failure != self.shown_order_failure.as_deref() {
            self.shown_order_failure = order_failure.map(str::to_owned);
            if let Some(text) = order_failure {
                app.error = Some(text.to_owned());
            }
        }
        let wait = self.core.preference_wait_cause();
        if wait != self.shown_wait {
            self.shown_wait = wait;
            if let Some(cause) = wait {
                app.error = Some(cause.to_owned());
            }
        }
    }
}
