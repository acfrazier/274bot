//! Persisting and projecting settings, preferences feedback and error display.

use super::*;

impl TuiSession {
    /// Persist the settings popup's changes onto the profile it was opened
    /// for (the operator vault) and mirror guardian and memory settings onto
    /// a running slot's arm. Refusals and later failures show on the line
    /// and in the popup; `Saved <name>.` shows once the write is durable.
    pub(super) fn persist_settings(&mut self, app: &mut TuiApp) {
        let Some(name) = app.settings_profile.clone() else {
            // The popup opened with no bot focused, so it has no profile to
            // save the edit on; the next pump binds the bot focused later.
            let missing = Unavailable::NoFocusedBot;
            self.refuse_command(
                app,
                OperatorCommand::SetGuardian,
                &[],
                missing.need(),
                &format!("settings: {}", missing.text()),
            );
            return;
        };
        let changed_policies = self
            .core
            .profile(&name)
            .map(|profile| {
                frontend_core::GUARDIAN_EVENTS
                    .iter()
                    .filter_map(|(event, _)| {
                        let policy = app.settings.random_event_policy(event);
                        (profile.random_event_policy(event) != policy).then_some((*event, policy))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        // Field edit, not a whole-settings replacement: the popup owns the
        // guardian fields, the memory row and the cure poison row, and
        // each row lands through its own write (the form tracks the latest).
        let lowmem = app.settings.lowmem();
        let random_events = app.settings.random_events();
        let lamp_skill = app.settings.lamp_skill().to_string();
        let lamp_auto = app.settings.lamp_auto();
        let lowmem_changed = self
            .core
            .profile(&name)
            .is_some_and(|p| p.lowmem() != lowmem);
        let cure_poison = app.settings.survival().cure_poison();
        let cure_poison_changed = self
            .core
            .profile(&name)
            .is_some_and(|p| p.survival().cure_poison() != cure_poison);
        if lowmem_changed {
            let mode = if lowmem {
                api::lifecycle::MemoryMode::Low
            } else {
                api::lifecycle::MemoryMode::High
            };
            if let Err(error) = self.submit_with(
                app,
                OperatorCommand::SetMemoryMode(mode),
                Targets::Profile(&name),
            ) {
                app.error = Some(format!("settings: {error}"));
            }
        }
        self.core
            .stage_guardian(GuardianEdit::fields(random_events, &lamp_skill, lamp_auto));
        if let Err(error) =
            self.submit_with(app, OperatorCommand::SetGuardian, Targets::Profile(&name))
        {
            app.error = Some(format!("settings: {error}"));
        }
        for (event, policy) in changed_policies {
            self.core
                .stage_guardian(GuardianEdit::policy(event, policy));
            if let Err(error) =
                self.submit_with(app, OperatorCommand::SetGuardian, Targets::Profile(&name))
            {
                app.error = Some(format!("settings: {error}"));
            }
        }
        if cure_poison_changed {
            self.core
                .stage_survival(SurvivalEdit::cure_poison(cure_poison));
            if let Err(error) =
                self.submit_with(app, OperatorCommand::SetSurvival, Targets::Profile(&name))
            {
                app.error = Some(format!("settings: {error}"));
            }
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
        use frontend_core::NavPreference;
        let after = frontend_core::WalkGlobalsView::new(app.nav, app.script_scope_notice_ack);
        let now = after.globals();
        let mut failure = None;
        for preference in dirty {
            let command = match preference {
                NavPreference::AllowTeleports => {
                    OperatorCommand::SetNavPreference(*preference, now.allow_teleports())
                }
                NavPreference::AllowWilderness => {
                    OperatorCommand::SetNavPreference(*preference, now.allow_wilderness())
                }
                NavPreference::AllowBankFetch => {
                    OperatorCommand::SetNavPreference(*preference, now.allow_bank_fetch())
                }
                NavPreference::AllowPrereqDialogue => {
                    OperatorCommand::SetNavPreference(*preference, now.allow_prereq_dialogue())
                }
                NavPreference::AllowQuestStart => {
                    OperatorCommand::SetNavPreference(*preference, now.allow_quest_start())
                }
                NavPreference::AllowDangerZones => {
                    OperatorCommand::SetDangerLevel(now.danger_level())
                }
                NavPreference::ScriptScopeNoticeAck => {
                    OperatorCommand::SetNavPreference(*preference, after.script_scope_notice_ack())
                }
                NavPreference::PauseScriptOnManualWalkAbort => OperatorCommand::SetNavPreference(
                    *preference,
                    app.pause_script_on_manual_walk_abort,
                ),
                NavPreference::ShowSpecialAreas => {
                    OperatorCommand::SetNavPreference(*preference, app.map.layers.wilderness)
                }
            };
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
                // A `--live` run keeps its settings ephemeral: say so, once, at
                // the shared command boundary, and show the saved value again.
                const REASON: &str = "settings are not saved in a --live run";
                self.core
                    .refuse_unsubmitted(OperatorCommand::SetPvpStartFights(on), &[], REASON);
                app.error = Some(format!("settings: start fights with players: {REASON}"));
                app.pvp_start_fights.refuse();
            } else {
                match self.submit_raw_with(
                    app,
                    OperatorCommand::SetPvpStartFights(on),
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
        let command = OperatorCommand::SetNavPreference(
            frontend_core::NavPreference::PauseScriptOnManualWalkAbort,
            pause,
        );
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
                    .nav_preference(frontend_core::NavPreference::PauseScriptOnManualWalkAbort)
                    .unwrap_or(true);
            }
        }
        self.project_setting_feedback(app);
    }

    /// Set the global pause policy before binding or arming a TUI live run
    /// (`SetNavPreference`).
    #[cfg(all(test, feature = "js"))]
    pub(super) fn set_pause_script_on_manual_walk_abort(
        &mut self,
        enabled: bool,
    ) -> Result<(), String> {
        let command = OperatorCommand::SetNavPreference(
            frontend_core::NavPreference::PauseScriptOnManualWalkAbort,
            enabled,
        );
        self.submit(command, Targets::Application).map(|_| ())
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
            OperatorCommand::SetMapBakeChoice(choice),
            Targets::Application,
        ) {
            app.error = Some(format!("settings: {error}"));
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
                .submit_with(app, OperatorCommand::SetQuesterPaths, Targets::Application)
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
            OperatorCommand::ReloadQuesterPaths,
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

    /// Refuse `command` before the app can submit it (nothing focused,
    /// nothing picked). The refusal logs at the shared command boundary like
    /// every other refused command, then shows like [`Self::show_refusal`].
    pub(super) fn refuse_command(
        &mut self,
        app: &mut TuiApp,
        command: OperatorCommand,
        bots: &[&str],
        need: Option<ErrorNeed>,
        reason: &str,
    ) {
        self.core.refuse_unsubmitted(command, bots, reason);
        self.show_refusal(app, need, reason);
    }

    /// Show `reason` on the message line; the line clears when the action
    /// that supplies `need` happens ([`Self::clear_resolved_error`]).
    pub(super) fn show_refusal(&mut self, app: &mut TuiApp, need: Option<ErrorNeed>, reason: &str) {
        app.error = Some(reason.to_owned());
        if let Some(need) = need {
            self.error_expiry.waits_for(need, reason);
        }
    }

    /// Clear the message line when the need it waits for now holds: the
    /// action that resolves a message clears it at once, whichever action it
    /// was. Called after a focus change and once per tick.
    pub(super) fn clear_resolved_error(&mut self, app: &mut TuiApp) {
        let Some(need) = self.error_expiry.waiting_need() else {
            return;
        };
        let met = need.met(app);
        self.error_expiry.resolve(&mut app.error, |_| met);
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
        use frontend_core::{NavPreference as N, Setting as S, SettingStatus};
        const SHOWN: [frontend_core::Setting; 15] = [
            S::Nav(N::AllowTeleports),
            S::Nav(N::AllowWilderness),
            S::Nav(N::AllowBankFetch),
            S::Nav(N::AllowPrereqDialogue),
            S::Nav(N::AllowQuestStart),
            S::DangerRouting,
            S::Nav(N::PauseScriptOnManualWalkAbort),
            S::Nav(N::ScriptScopeNoticeAck),
            S::Nav(N::ShowSpecialAreas),
            S::MapBake,
            S::QuesterPaths,
            S::Notice(frontend_core::OperatorNotice::ExperimentalLuau),
            S::LuauRuntime,
            S::Notice(frontend_core::OperatorNotice::BackgroundBots),
            S::SessionLog,
        ];
        for setting in SHOWN {
            app.show_setting_status(setting, self.core.setting_status(setting));
        }
        // The Load order has no row of its own in the popup: its failure
        // shows once on the message line (which clears it by the shared
        // rule), and again when a later write fails.
        let order_failure = match self.core.setting_status(S::ProfileOrder) {
            SettingStatus::Failed(text) => Some(text),
            SettingStatus::Saved | SettingStatus::Pending => None,
        };
        if order_failure != self.shown_order_failure.as_deref() {
            self.shown_order_failure = order_failure.map(str::to_owned);
            if let Some(text) = order_failure {
                app.error = Some(text.to_owned());
            }
        }
        // While a save waits for the database, the message line says why.
        let wait = self.core.preference_wait_cause();
        if wait != self.shown_wait {
            self.shown_wait = wait;
            if let Some(cause) = wait {
                app.error = Some(cause.to_owned());
            }
        }
        let pending = |setting| matches!(self.core.setting_status(setting), SettingStatus::Pending);
        app.set_pending_settings(crate::app::PendingSettings {
            all: !self.persist_ui,
            teleports: pending(S::Nav(N::AllowTeleports)),
            wilderness: pending(S::Nav(N::AllowWilderness)),
            bank_fetch: pending(S::Nav(N::AllowBankFetch)),
            prereq_dialogue: pending(S::Nav(N::AllowPrereqDialogue)),
            quest_start: pending(S::Nav(N::AllowQuestStart)),
            danger: pending(S::DangerRouting),
            scope_ack: pending(S::Nav(N::ScriptScopeNoticeAck)),
            pause: pending(S::Nav(N::PauseScriptOnManualWalkAbort)),
            special_areas: pending(S::Nav(N::ShowSpecialAreas)),
            map_bake: pending(S::MapBake),
            quester: pending(S::QuesterPaths),
            load_order: pending(S::ProfileOrder),
            luau_runtime: pending(S::LuauRuntime),
            luau_notice: pending(S::Notice(frontend_core::OperatorNotice::ExperimentalLuau)),
        });
    }
}
