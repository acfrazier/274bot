//! Panel preference polling, member persistence and launch effects.

use super::*;

impl Session {
    /// Poll accepted panel writes and adopt the first cached snapshot.
    pub(crate) fn poll_panel_preferences(&mut self) {
        self.follow_core_preferences();
        #[cfg(feature = "luau")]
        {
            self.luau_setting.follow(&self.preferences);
            if self.luau_setting.prompt().is_none() {
                self.luau_confirmation_submitted = false;
            }
        }
        self.expire_panel_write_errors(Instant::now());
        self.settle_panel_writes();
        self.adopt_document_preferences();
    }

    /// Completed writes end in request order (the order the writer made
    /// them durable), whatever order their results are read in. Only the
    /// newest durable choice of each launch setting takes effect.
    fn settle_panel_writes(&mut self) {
        let mut durable_effects = Vec::new();
        let mut index = 0;
        while index < self.panel_preference_writes.len() {
            let outcome = match &mut self.panel_preference_writes[index].update {
                Update::Durable => Some(Ok(())),
                Update::Queued(update) => update.poll(),
            };
            let Some(outcome) = outcome else {
                index += 1;
                continue;
            };
            let write = self.panel_preference_writes.remove(index);
            match outcome {
                Ok(()) => {
                    self.clear_succeeded_panel_members(&write.members);
                    for member in &write.members {
                        self.note_panel_setting(
                            member,
                            frontend_core::SettingEventState::Saved,
                            None,
                        );
                    }
                    if let Some(effect) = write.effect {
                        durable_effects.retain(|older: &LaunchEffect| !effect.supersedes(older));
                        durable_effects.push(effect);
                    }
                }
                Err(error) => self.fail_panel_members(&write.members, &error),
            }
        }
        for effect in durable_effects {
            self.apply_launch_effect(effect);
        }
    }

    /// Adopt the cached document and rebase the panel-owned members over
    /// it; startup selection is a between-command effect read lazily here.
    fn adopt_document_preferences(&mut self) {
        if let Ok(document) = self.preferences.document() {
            self.clear_cached_nav_members(&document);
            self.adopt_panel_preferences(&document);
            // Every later durable version rebases the panel-owned members over the new document,
            // keeping pending previews. Focus changes rebase too, so the controls show the saved
            // document at once.
            if self.preferences_ready {
                let version = self
                    .preferences
                    .snapshot()
                    .ok()
                    .map(|snapshot| snapshot.version());
                let context = (version, self.core.selected().is_some());
                if context != self.panel_rebased {
                    self.panel_rebased = context;
                    self.rebase_panel_members();
                }
            }
            // Startup selection is a between-command effect. Lazy policy
            // reads may adopt preferences, but must not replace a command's
            // captured profile or map context.
            if self.startup_focus_pending.is_some() && self.core.prepare_startup() {
                if let Some(focus) = self.startup_focus_pending.take() {
                    self.apply_startup_focus(focus);
                }
            }
        }
    }

    pub(crate) fn panel_preferences_ready(&self) -> bool {
        self.preferences_ready
    }

    /// Why the preferences did not load (their path, the cause and the
    /// remedy), while they are refused: the settings windows show it where
    /// they would show "Loading preferences…".
    pub(crate) fn preferences_refused(&self) -> Option<&str> {
        self.core.preference_error()
    }

    /// Whether a core-owned or panel-owned preference write is still pending.
    pub(crate) fn preferences_pending(&self) -> bool {
        self.core.preferences_pending() || !self.panel_preference_writes.is_empty()
    }

    /// The newest panel-write failure of the focused view (the global config
    /// shows it).
    pub(crate) fn panel_preference_write_error(&self) -> Option<PanelWriteFailure<'_>> {
        let focused = self.core.selected();
        self.preference_write_errors
            .iter()
            .rev()
            .find(|error| error.owner.shows_for(focused))
            .map(|error| PanelWriteFailure {
                text: error.text.as_str(),
                outcome_unknown: error.outcome_unknown,
            })
    }

    /// The retained failure of the panel-owned setting whose members lie
    /// under `prefix`, shown at that setting (a bot's raster or memory
    /// failure only while that bot is focused).
    pub(crate) fn panel_member_error(&self, prefix: &[&str]) -> Option<&str> {
        let focused = self.core.selected();
        self.preference_write_errors
            .iter()
            .rev()
            .find(|error| error.owner.shows_for(focused) && under_prefix(&error.path, prefix))
            .map(|error| error.text.as_str())
    }

    /// Whether a panel-owned write of a member under `prefix` is accepted
    /// and not yet settled: the setting's control says "Saving…" (a bot's
    /// raster or memory choice only while that bot is focused).
    pub(crate) fn panel_member_pending(&self, prefix: &[&str]) -> bool {
        let focused = self.core.selected();
        self.pending_panel_members
            .iter()
            .any(|member| member.owner.shows_for(focused) && under_prefix(&member.path, prefix))
    }

    /// Starts recording saved-setting transitions for the headed recorder's settings sidecar;
    /// until then a transition costs one bool check and records nothing.
    pub(crate) fn watch_setting_events(&mut self) {
        self.record_setting_events = true;
        self.core.watch_setting_events(true);
    }

    /// The panel-owned members' transitions and overflow status since the
    /// last call.
    pub(crate) fn take_panel_setting_events(&mut self) -> (Vec<frontend_core::SettingEvent>, bool) {
        (
            std::mem::take(&mut self.setting_events),
            std::mem::take(&mut self.setting_events_overflowed),
        )
    }

    /// Record one panel-owned member's transition. The queue is bounded
    /// like the core's; overflow is reported with the next drained batch.
    pub(super) fn note_panel_setting(
        &mut self,
        member: &PanelPreferenceMember,
        state: frontend_core::SettingEventState,
        error: Option<&str>,
    ) {
        self.note_panel_setting_for(&member.path, &member.owner, state, error);
    }

    pub(super) fn note_panel_setting_for(
        &mut self,
        path: &[String],
        owner: &FeedbackOwner,
        state: frontend_core::SettingEventState,
        error: Option<&str>,
    ) {
        if !self.record_setting_events {
            return;
        }
        if self.setting_events.len() >= PANEL_SETTING_EVENTS_CAP {
            self.setting_events_overflowed = true;
            return;
        }
        let path = path.join(".");
        let setting = match owner {
            FeedbackOwner::Panel => path,
            FeedbackOwner::Bot(Some(profile)) => format!("bot:{profile}:{path}"),
            FeedbackOwner::Bot(None) => format!("bot:unfocused:{path}"),
        };
        self.setting_events.push(frontend_core::SettingEvent::new(
            setting,
            state,
            error.map(str::to_owned),
        ));
    }

    /// Submit one exact panel-owned preference member without waiting.
    pub(crate) fn persist_panel_member(
        &mut self,
        path: &[&str],
        value: Option<serde_json::Value>,
    ) -> Result<(), String> {
        if !self.persist_ui {
            return Ok(());
        }
        self.submit_panel_member(path, value, None).map(|_| ())
    }

    /// Submits a remembered launch choice, which takes effect only once its write is durable
    /// (at once when the run saves nothing). `false` when the write was refused; the failure
    /// shows at the setting.
    pub(super) fn choose_launch(
        &mut self,
        path: &[&str],
        value: Option<serde_json::Value>,
        effect: LaunchEffect,
    ) -> bool {
        if !self.persist_ui {
            self.apply_launch_effect(effect);
            return true;
        }
        match self.submit_panel_member(path, value, Some(effect.clone())) {
            Ok(PanelSubmit::Done) => true,
            Ok(PanelSubmit::Pending(request)) => {
                self.launch_previews.show(request, effect);
                true
            }
            Err(_) => false,
        }
    }

    /// Apply what a remembered launch choice does now that it is durable.
    fn apply_launch_effect(&mut self, effect: LaunchEffect) {
        match effect {
            LaunchEffect::ServerRevision(revision) => {
                // A profile bound while the save was pending keeps what it
                // bound with: the revision changes only for the next session.
                if self.launcher.bound().is_none() {
                    self.ui.server_revision = revision;
                    self.launcher.bump_generation();
                }
            }
            LaunchEffect::Raster { raster, profile } => self.apply_raster_choice(raster, profile),
            LaunchEffect::Lowmem { lowmem, profile } => self.apply_lowmem_choice(lowmem, profile),
        }
    }

    /// The request a panel-owned write became: durable already (nothing was
    /// left to wait for), or queued under its identity.
    fn submit_panel_member(
        &mut self,
        path: &[&str],
        value: Option<serde_json::Value>,
        effect: Option<LaunchEffect>,
    ) -> Result<PanelSubmit, String> {
        let member = self.build_panel_member(path, value.clone(), effect.as_ref());
        // A new write of the member is the action that resolves its failure.
        self.clear_resolved_member_failures(&member);
        self.pending_panel_members.push(member.clone());
        let patch = match PreferencePatch::member(path, value) {
            Ok(patch) => patch,
            Err(error) => {
                self.fail_panel_members(std::slice::from_ref(&member), &error);
                return Err(error.to_string());
            }
        };
        if patch.is_empty() {
            // The document already holds the value: there is nothing to wait for.
            self.pending_panel_members
                .retain(|pending| pending.request != member.request);
            if let Some(effect) = effect {
                self.apply_launch_effect(effect);
            }
            return Ok(PanelSubmit::Done);
        }
        match self.preferences.begin_patch(patch) {
            Ok(Update::Durable) => {
                self.clear_succeeded_panel_members(std::slice::from_ref(&member));
                self.note_panel_setting(&member, frontend_core::SettingEventState::Saved, None);
                if let Some(effect) = effect {
                    self.apply_launch_effect(effect);
                }
                Ok(PanelSubmit::Done)
            }
            Ok(update @ Update::Queued(_)) => {
                let request = member.request;
                self.note_panel_setting(&member, frontend_core::SettingEventState::Pending, None);
                self.panel_preference_writes.push(PanelPreferenceWrite {
                    update,
                    members: vec![member],
                    effect,
                });
                Ok(PanelSubmit::Pending(request))
            }
            Err(error) => {
                self.fail_panel_members(std::slice::from_ref(&member), &error);
                Err(error.to_string())
            }
        }
    }

    /// The next panel write identity and the member it carries.
    fn build_panel_member(
        &mut self,
        path: &[&str],
        value: Option<serde_json::Value>,
        effect: Option<&LaunchEffect>,
    ) -> PanelPreferenceMember {
        self.panel_request_seq += 1;
        PanelPreferenceMember {
            request: self.panel_request_seq,
            path: path.iter().map(|part| (*part).to_owned()).collect(),
            value,
            owner: FeedbackOwner::of(effect),
        }
    }

    /// A new write of the member is the action that resolves its failure.
    fn clear_resolved_member_failures(&mut self, member: &PanelPreferenceMember) {
        let failures_before = self.preference_write_errors.len();
        self.preference_write_errors
            .retain(|error| error.path != member.path || error.owner != member.owner);
        if self.preference_write_errors.len() != failures_before {
            self.note_panel_setting(member, frontend_core::SettingEventState::Cleared, None);
        }
    }

    pub(crate) fn persist_panel_serializable<T: serde::Serialize + ?Sized>(
        &mut self,
        path: &[&str],
        value: &T,
    ) -> Result<(), String> {
        match serde_json::to_value(value) {
            Ok(value) => self.persist_panel_member(path, Some(value)),
            Err(error) => {
                let member = PanelPreferenceMember {
                    request: 0,
                    path: path.iter().map(|part| (*part).to_owned()).collect(),
                    value: None,
                    owner: FeedbackOwner::Panel,
                };
                let message = error.to_string();
                self.set_preference_write_error(&member, &message, false, Instant::now());
                self.note_panel_setting(
                    &member,
                    frontend_core::SettingEventState::Failed,
                    Some(&message),
                );
                Err(message)
            }
        }
    }

    /// Retain a shared Nav command's value over refreshes until its durable
    /// view catches up. The panel does not save these core-owned members.
    pub(crate) fn remember_nav_preference(&mut self, key: &'static str, value: bool) {
        self.pending_nav_members.insert(key, value);
    }
}
