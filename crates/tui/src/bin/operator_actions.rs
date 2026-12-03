//! Tutorial skip, background acknowledgement, session log, special areas and quit.

use super::*;

impl TuiSession {
    /// The core's per-pump tutorial work, then its skip enablement for the
    /// focused bot. The TUI has no capture channel, so the core never clicks
    /// a probe's reply box here (`frontend_core::session::tutorial`).
    pub(super) fn pump_tutorial(&mut self, app: &mut TuiApp) {
        let class = self.play_class();
        let owned = self.file_owned();
        if let Err(error) = self.core.pump_tutorial(class, owned, &mut self.map_desk) {
            app.error = Some(error);
        }
        app.tutorial_skip = self.core.tutorial_skip(class).map(|_| ());
    }

    /// Skip tutorial: one `SkipTutorial` for the bot the core's enablement
    /// names. A key that found it refused was refused earlier
    /// (`Command::availability`); this asks again, so a change between the
    /// two still refuses in the core's words at the command boundary.
    pub(super) fn skip_tutorial(&mut self, app: &mut TuiApp) {
        let class = self.play_class();
        let name = match self.core.tutorial_skip(class) {
            Ok(name) => name.to_owned(),
            Err(refusal) => {
                let bot = app.focused_name();
                self.refuse_command(
                    app,
                    OperatorCommand::SkipTutorial,
                    bot.as_deref().as_slice(),
                    crate::commands::Unavailable::TutorialSkip(refusal).need(),
                    refusal.line(),
                );
                return;
            }
        };
        let submitted = self.submit_raw(OperatorCommand::SkipTutorial, Targets::Profile(&name));
        if let Err(error) = self.core.tutorial_skip_outcome(&submitted) {
            self.show_refusal(app, None, &error);
        }
        app.tutorial_skip = self.core.tutorial_skip(class).map(|_| ());
    }

    /// "Got it": the acknowledgement is durable-only. It hides the notice
    /// when the saved value holds it ([`Self::refresh_background_notice`]);
    /// a pending or failed write leaves the notice up with its state beside
    /// it.
    pub(super) fn ack_background_bots(&mut self, app: &mut TuiApp) {
        if self.persist_ui {
            self.core
                .stage_notice(frontend_core::OperatorNotice::BackgroundBots);
            if let Err(error) =
                self.submit_raw(OperatorCommand::AcknowledgeNotice, Targets::Application)
            {
                app.error = Some(error.to_string());
            }
            frontend_core::resources::clear_background_bots_ack_error(&mut app.error);
            self.ack_checked_at = None;
            self.project_setting_feedback(app);
            self.notice_sig = None;
            self.refresh_background_notice(app, Instant::now());
        } else {
            self.notice_sig = None;
            app.background_notice = None;
        }
    }

    /// Save or acknowledge the experimental Luau setting through core.
    pub(super) fn set_luau_setting(
        &mut self,
        app: &mut TuiApp,
        action: frontend_core::luau_prefs::LuauAction,
    ) {
        let command = match action {
            frontend_core::luau_prefs::LuauAction::Enable => OperatorCommand::SetLuauRuntime(true),
            frontend_core::luau_prefs::LuauAction::AcknowledgeAndEnable => {
                self.core
                    .stage_notice(frontend_core::OperatorNotice::ExperimentalLuau);
                OperatorCommand::AcknowledgeNotice
            }
            frontend_core::luau_prefs::LuauAction::Disable => {
                OperatorCommand::SetLuauRuntime(false)
            }
        };
        if let Err(error) = self.submit_with(app, command, Targets::Application) {
            app.error = Some(error);
        }
        self.project_setting_feedback(app);
    }

    fn refresh_ack_cache(&mut self, now: Instant) {
        if self
            .ack_checked_at
            .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1))
        {
            self.background_bots_acked =
                frontend_core::resources::background_bots_acked(&self.preferences);
            self.ack_checked_at = Some(now);
        }
    }

    pub(super) fn refresh_background_notice(&mut self, app: &mut TuiApp, now: Instant) {
        if !self.persist_ui {
            self.notice_sig = None;
            app.background_notice = None;
            return;
        }
        if self.notice_feedback.as_ref()
            != app.setting_feedback(Setting::Notice(
                frontend_core::OperatorNotice::BackgroundBots,
            ))
        {
            // The write settled: read the durable acknowledgement now.
            self.ack_checked_at = None;
        }
        self.refresh_ack_cache(now);
        let background = self.core.background_bot_count();
        if self.background_bots_acked || background == 0 {
            self.notice_sig = None;
            self.notice_feedback = None;
            app.background_notice = None;
            return;
        }
        // The notice leaves only when the durable acknowledgement is held:
        // while the write is pending, and after it failed, the notice stays
        // and says so beside "Got it".
        let generation = self.core.resource_generation();
        let setting = Setting::Notice(frontend_core::OperatorNotice::BackgroundBots);
        if self.notice_sig != Some((background, generation))
            || self.notice_feedback.as_ref() != app.setting_feedback(setting)
        {
            let feedback = app.setting_feedback(setting).cloned();
            let mut text = background_ack_text(background, self.core.resources());
            match &feedback {
                Some(SettingFeedback::Pending) => text.push_str(" — saving…"),
                Some(SettingFeedback::Failed(failure)) => {
                    text.push_str(" — ");
                    text.push_str(failure);
                }
                None => {}
            }
            app.background_notice = Some(text);
            self.notice_sig = Some((background, generation));
            self.notice_feedback = feedback;
        }
    }

    /// Follow the core's shared projection: refresh the fleet model, then
    /// copy the fleet counts, the selected slot's detail and the resource
    /// meter, each only when it moved since the last copy.
    pub(super) fn copy_projection(&mut self, app: &mut TuiApp) {
        app.fleet_model.refresh(&self.core);
        app.fleet_model.sync_card_label(&self.scripts, &self.core);
        self.project_fleet_result(app);
        let view = self.core.fleet_view();
        if self.copied_rows.replace(view.rows_generation()) != Some(view.rows_generation()) {
            app.counts = view.counts();
        }
        if self.copied_view.replace(view.generation()) != Some(view.generation()) {
            view.copy_detail_into(&mut app.detail);
        }
        let meter = self.core.resource_generation();
        if self.copied_meter.replace(meter) != Some(meter) {
            app.resources.copy_from(self.core.resources());
        }
        let capacity = self.core.capacity_generation();
        if self.copied_capacity.replace(capacity) != Some(capacity) {
            match self.core.capacity_notice() {
                Some(notice) => {
                    let line = app.capacity.get_or_insert_with(String::new);
                    line.clear();
                    line.push_str(notice.notice_text());
                }
                None => app.capacity = None,
            }
        }
    }
}

impl TuiSession {
    /// Save the rows the log view shows (`SaveLog`). The write runs off the
    /// UI thread; the log pane's status line follows it.
    pub(super) fn save_log(&mut self, app: &mut TuiApp) {
        let focused = app.focused_name();
        let (path, text) = app.log.save_request(focused.as_deref());
        self.core.stage_log_save(path, text);
        match self.submit_with(app, OperatorCommand::SaveLog, Targets::Application) {
            Ok(submitted) => match self.core.log_save(submitted.request()) {
                Some(ticket) => app.log.saving(ticket),
                None => app.log.status = Some("save log: the write did not start".into()),
            },
            Err(error) => app.log.status = Some(error),
        }
    }

    /// Turn the session log file on or off (`SetSessionLog`). The saved
    /// choice and the file are two states, and the log pane's status line
    /// follows both whoever changed them ([`Self::refresh_session_log_status`]).
    pub(super) fn set_session_log(&mut self, app: &mut TuiApp, on: bool) {
        match self.submit_with(
            app,
            OperatorCommand::SetSessionLog(on),
            Targets::Application,
        ) {
            Ok(_) => {
                self.project_setting_feedback(app);
                self.refresh_session_log_status(app);
            }
            Err(error) => app.log.status = Some(error),
        }
    }

    /// The log pane's status line follows the session file every frame from
    /// the setting's feedback state and the sink's own phase: "saving…",
    /// the core's retained failure for the shared error timeout, the open
    /// path, then "off". Text is rebuilt only when the stage or failure
    /// moved, and the line is cleared only when it still holds text this
    /// put there, so a save-log status is never taken away.
    pub(super) fn refresh_session_log_status(&mut self, app: &mut TuiApp) {
        use frontend_core::log_file::SessionFilePhase;
        let (key, failure) = match app.setting_feedback(Setting::SessionLog) {
            Some(SettingFeedback::Pending) => (SessionFileKey::Saving, None),
            Some(SettingFeedback::Failed(failure)) => {
                (SessionFileKey::Failure, Some(failure.as_str()))
            }
            None => match frontend_core::log_file::session_file_phase() {
                SessionFilePhase::Off => (SessionFileKey::Off, None),
                SessionFilePhase::Opening => (SessionFileKey::Opening, None),
                SessionFilePhase::Writing => (SessionFileKey::Writing, None),
                // The failure left with its timeout: nothing more to say.
                SessionFilePhase::Failed => (SessionFileKey::Quiet, None),
            },
        };
        let shown = &self.session_file_shown;
        let unchanged = key == shown.key
            && failure.is_none_or(|failure| shown.text.as_deref() == Some(failure));
        if unchanged {
            return;
        }
        let was_open = match key {
            SessionFileKey::Opening | SessionFileKey::Writing => true,
            SessionFileKey::Off => false,
            _ => shown.was_open,
        };
        let text = match key {
            SessionFileKey::Saving => Some("session file: saving…".to_owned()),
            SessionFileKey::Failure => failure.map(str::to_owned),
            SessionFileKey::Opening | SessionFileKey::Writing => {
                let status = frontend_core::log_file::session_file_status();
                let path = status
                    .path()
                    .map_or_else(String::new, |path| path.display().to_string());
                Some(if key == SessionFileKey::Opening {
                    format!("session file opening {path}")
                } else {
                    format!("session file {path}")
                })
            }
            SessionFileKey::Off => shown.was_open.then(|| "session file off".to_owned()),
            SessionFileKey::Quiet => None,
        };
        match &text {
            Some(text) => app.log.status = Some(text.clone()),
            None => {
                if app.log.status.is_some() && app.log.status == self.session_file_shown.text {
                    app.log.status = None;
                }
            }
        }
        self.session_file_shown = SessionFileShown {
            key,
            text,
            was_open,
        };
    }

    /// Save the map's special-areas overlay choice (`SetNavPreference`),
    /// which the panel shares; a refused save shows its reason.
    pub(super) fn set_special_areas(&mut self, app: &mut TuiApp, on: bool) {
        let command =
            OperatorCommand::SetNavPreference(frontend_core::NavPreference::ShowSpecialAreas, on);
        match self.submit_with(app, command, Targets::Application) {
            Ok(_) => {
                if app
                    .error
                    .as_deref()
                    .is_some_and(|error| error.starts_with("map wilderness:"))
                {
                    app.error = None;
                }
            }
            Err(error) => app.error = Some(format!("map wilderness: {error}")),
        }
        self.project_setting_feedback(app);
    }

    /// Dismiss the Quester Paths status line (`AcknowledgeNotice`).
    pub(super) fn dismiss_paths_notice(&mut self, app: &mut TuiApp) {
        self.core
            .stage_notice(frontend_core::OperatorNotice::QuesterPaths);
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::AcknowledgeNotice,
            Targets::Application,
        ) {
            app.error = Some(error);
        }
    }

    /// Quit (`Quit`): every member's slot shuts down and the play closes
    /// before the terminal is torn down. Nothing loaded is not an error.
    pub(super) fn quit(&mut self, app: &mut TuiApp) {
        match self.submit_raw(OperatorCommand::Quit, Targets::Everyone) {
            Ok(_) | Err(SubmitError::NoTarget(_)) => {}
            Err(error) => app.error = Some(error.to_string()),
        }
        app.quit = true;
    }
}
