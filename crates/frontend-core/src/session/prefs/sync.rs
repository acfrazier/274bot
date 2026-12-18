//! The one reconciliation owner of saved settings: polling the durable
//! preferences snapshot, following it onto the lent models and the session
//! file, settling queued writes, and recording saved-setting transitions for
//! a watching front end.

use crate::nav_prefs::NavInterface;
use std::time::Instant;

#[cfg(any(test, feature = "test-support"))]
use std::time::Duration;

use api::identity::Settlement;

use super::{save_failure_text, DrawPolicy, Notice, SettingEvent, SettingEventState};
use crate::command::{CommandFailure, Completion, DrawSwitch, FailureKind, Subject};
use crate::nav_prefs::NavPreference;
use crate::quester_paths::QuesterPathsView;
use crate::setting::{Setting, SettingStatus};
use crate::setting_registry::PendingSettingMap;
use crate::surface::SlotSurface;
use crate::walk_permissions::WalkGlobalsView;
use crate::OperatorSession;

impl<Io> OperatorSession<Io> {
    /// Stage the notice the next [`crate::command::command::NoticesCommand::AcknowledgeNotice`]
    /// answers.
    pub fn stage_notice(&mut self, notice: Notice) {
        self.commands.stage_notice(notice);
    }

    /// What a front end shows beside `setting`: saved, pending (an
    /// accepted write has no terminal result yet) or the retained failure.
    /// Core state: closing and reopening a window or popup reconstructs it.
    pub fn setting_status(&self, setting: Setting) -> SettingStatus<'_> {
        self.settings.status(setting)
    }

    /// Every setting whose accepted write has no terminal result yet, read
    /// once per poll instead of one status read per setting.
    pub fn pending_settings(&self) -> PendingSettingMap {
        self.settings.pending()
    }

    /// The retained failure text of `setting`, if any.
    pub fn setting_failure(&self, setting: Setting) -> Option<&str> {
        self.settings.failure(setting)
    }

    /// Clear the retained failure of `setting`: the action that resolves it
    /// happened (the operator closed the notice that showed it, or fixed
    /// its cause). Otherwise it expires by itself after
    /// [`crate::ERROR_MESSAGE_TIMEOUT`].
    pub fn dismiss_setting_failure(&mut self, setting: Setting) {
        let had_failure = self.settings.failure(setting).is_some();
        self.settings.clear_failure(setting);
        if had_failure {
            self.note_setting(setting, SettingEventState::Cleared);
        }
    }

    /// When the earliest retained setting failure expires, for a front end
    /// that sleeps between frames.
    pub fn next_setting_expiry(&self) -> Option<Instant> {
        self.settings.next_expiry()
    }

    /// The one reconciliation owner of saved settings. Call it once per
    /// frame or tick, after [`Self::poll`] (or [`Self::poll_host`]) and
    /// before the front end reads its models, with the surface that lends
    /// them. It settles every accepted preference write by its own request
    /// (retaining a failure at its setting), then lets every model follow
    /// the latest durable snapshot once per durable version: the first
    /// readable snapshot is the startup adoption (nothing is saved over a
    /// cold store), a later one carries another process's change or this
    /// session's own write landing. A saved setting never takes effect from
    /// a submit: a draw switch, the bake gate, the Quester source, the walk
    /// grants, the manual-walk pause and the session file change here, from
    /// the durable value, so a pending or failed write changes nothing.
    pub fn poll_preferences<S: SlotSurface<Io = Io>>(&mut self, surface: &mut S) {
        self.poll_preferences_at(surface, Instant::now());
    }

    /// [`Self::poll_preferences`] at `now`.
    pub fn poll_preferences_at<S: SlotSurface<Io = Io>>(&mut self, surface: &mut S, now: Instant) {
        self.settle_pref_writes();
        self.poll_order_writes();
        if self.commands.watching_setting_events() {
            let settings = Setting::ALL;
            let failures = settings.map(|setting| self.settings.failure(setting).is_some());
            self.settings.expire(now);
            for (setting, had_failure) in settings.into_iter().zip(failures) {
                if had_failure && self.settings.failure(setting).is_none() {
                    self.note_setting(setting, SettingEventState::Cleared);
                }
            }
        } else {
            self.settings.expire(now);
        }
        let Some(snapshot) = self.sync_snapshot() else {
            return;
        };
        if self.models_version != Some(snapshot.version()) {
            let first = self.models_version.is_none();
            self.models_version = Some(snapshot.version());
            self.follow_models(&snapshot, first, surface);
        }
        self.poll_session_sink(now);
    }

    /// The session-owned state follows a new durable snapshot: the walk
    /// grants and their play projection, the manual-walk pause, the Load
    /// order and the session file.
    pub(in crate::session) fn follow_snapshot(
        &mut self,
        preferences: &crate::UiPreferences,
        snapshot: &crate::prefs::PreferenceSnapshot,
        first: bool,
    ) {
        let view = WalkGlobalsView::read(preferences);
        self.set_walk_globals(view.globals());
        if let Some(play) = self.play.as_ref() {
            play.set_friendly_target_config(crate::friendly_prefs::load_friendly_target_config(
                preferences,
            ));
            play.set_combat_engine_preference(
                crate::combat_engine_prefs::load_combat_engine_preference(preferences),
            );
        }
        let pause = crate::nav_prefs::nav_preference(
            preferences,
            NavPreference::Interface(NavInterface::PauseScriptOnManualWalkAbort),
        )
        .unwrap_or(true);
        self.set_pause_script_on_manual_walk_abort(pause);
        self.follow_profile_order(snapshot, first);
        self.follow_session_log(snapshot);
        if !self.ephemeral_viewport_residency {
            let residency = crate::prefs::viewport_residency_in(snapshot.document());
            if self.viewport_residency != residency {
                self.apply_viewport_residency(residency, false);
            }
        }
        self.preferences_adopted = true;
    }

    /// Open or close the session file when the durable preference says so.
    /// A sink that is off at startup is left alone.
    fn follow_session_log(&mut self, snapshot: &crate::prefs::PreferenceSnapshot) {
        let wanted = snapshot
            .document()
            .get(crate::log_file::SESSION_LOG_KEY)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let first = self.session_log_wanted.is_none();
        if self.session_log_wanted == Some(wanted) {
            return;
        }
        self.session_log_wanted = Some(wanted);
        self.session_sink_reported = false;
        if first && !wanted {
            return;
        }
        crate::log_file::apply_session_log(wanted);
    }

    /// A saved choice to write the session file is not yet a file that
    /// writes: the sink opens on its own thread. A failure to open it is a
    /// runtime-effect failure of a durable choice, and says so (once per
    /// choice; the preference itself stays saved).
    fn poll_session_sink(&mut self, now: Instant) {
        if self.session_log_wanted != Some(true) || self.session_sink_reported {
            return;
        }
        if let Some(cause) = crate::log_file::global_file_failure() {
            self.session_sink_reported = true;
            let error =
                format!("Saved, but the session file could not be opened or written: {cause}");
            self.settings
                .fail_now(Setting::SessionLog, error.clone(), now);
            self.note_setting_failed(Setting::SessionLog, &error);
        }
    }

    /// Every lent model follows the durable snapshot: the draw policy (a
    /// changed saved switch tells the surface and wakes the slots), the
    /// bake gate, the Quester source and the walk view. A model that is
    /// absent is skipped; a draw policy that does not persist (a live
    /// harness run) never follows the file.
    fn follow_models<S: SlotSurface<Io = Io>>(
        &mut self,
        snapshot: &crate::prefs::PreferenceSnapshot,
        first: bool,
        surface: &mut S,
    ) {
        let document = snapshot.document();
        for switch in [
            DrawSwitch::CaptureInput,
            DrawSwitch::SidecarFullRate,
            DrawSwitch::FocusedFullRate,
        ] {
            let saved = DrawPolicy::saved_in(document, switch);
            let differs = surface
                .models()
                .draw
                .as_deref()
                .is_some_and(|draw| draw.persist && draw.value(switch) != Some(saved));
            if differs {
                self.apply_draw(switch, saved, surface);
            }
        }
        self.follow_surface_residency(document, surface);
        let choice = crate::map_bake::choice_in(document);
        if let Some(desk) = surface.models().map.as_deref_mut() {
            if desk.bake_gate().choice() != choice {
                desk.bake_gate_mut().set_choice(choice);
            }
        }
        if let Some(paths) = surface.models().quester.as_deref_mut() {
            paths.adopt_durable(QuesterPathsView::read_document(document), first);
        }
        if let Some(preferences) = self.preferences() {
            let view = WalkGlobalsView::read(&preferences);
            if let Some(lent) = surface.models().walk_globals.as_deref_mut() {
                *lent = view;
            }
        }
    }

    fn follow_surface_residency<S: SlotSurface<Io = Io>>(
        &mut self,
        document: &serde_json::Map<String, serde_json::Value>,
        surface: &mut S,
    ) {
        let follow_residency = surface
            .models()
            .draw
            .as_deref()
            .is_none_or(|draw| draw.persist);
        if !follow_residency {
            self.ephemeral_viewport_residency = true;
            return;
        }
        let residency = crate::prefs::viewport_residency_in(document);
        if self.surface_viewport_residency != Some(residency) {
            self.surface_viewport_residency = Some(residency);
            surface.residency_changed(residency);
            self.wake_all_slots();
        }
    }

    /// Whether an accepted preferences save still awaits its terminal result.
    pub fn preferences_pending(&self) -> bool {
        self.commands.preferences_pending() || !self.order_writes.is_empty()
    }

    /// Wait for queued preference writes to settle without consuming the UI's result.
    #[cfg(any(test, feature = "test-support"))]
    pub fn wait_preference_writes_for_test(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        for write in self.commands.pref_writes() {
            let wait = deadline.saturating_duration_since(Instant::now());
            if !write.queued.wait_for_completion(wait) {
                return false;
            }
        }
        for write in &mut self.order_writes {
            let wait = deadline.saturating_duration_since(Instant::now());
            if !write.wait_for_completion(wait) {
                return false;
            }
        }
        true
    }

    /// Ask the session to record saved-setting transitions for this front
    /// end (drained with [`Self::take_setting_events`]). Off by default:
    /// while off, a transition costs one bool check and records nothing.
    /// Turning it off drops any undrained transitions.
    pub fn watch_setting_events(&mut self, watch: bool) {
        self.commands.set_watch_setting_events(watch);
    }

    /// Drain saved-setting transitions and report whether the bounded
    /// queue dropped any transitions before this call. Empty while watching
    /// is off.
    pub fn take_setting_events(&mut self) -> (Vec<SettingEvent>, bool) {
        self.commands.take_setting_events()
    }

    pub(in crate::session) fn note_setting(&mut self, setting: Setting, state: SettingEventState) {
        self.commands
            .note_setting_event(setting.identity(), state, None);
    }

    /// Record a failed setting write with its stable identity.
    pub(super) fn note_setting_failed(&mut self, setting: Setting, error: &dyn std::fmt::Display) {
        if self.commands.watching_setting_events() {
            let text = error.to_string();
            self.commands.note_setting_event(
                setting.identity(),
                SettingEventState::Failed,
                Some(text),
            );
        }
    }

    /// Poll every saved-setting write still queued on the writer thread and
    /// settle the command of each one that ended: `Done` when durable,
    /// `Failed(WriteFailed)` with the reason otherwise. A failure stays on
    /// its setting ([`Self::setting_status`]) until an action resolves it
    /// or the error timeout passes. Nothing to do, and nothing allocated,
    /// while none is queued.
    pub(in crate::session) fn settle_pref_writes(&mut self) {
        let now = Instant::now();
        let mut index = 0;
        while index < self.commands.pref_writes().len() {
            let Some(outcome) = self.commands.pref_writes()[index].queued.poll() else {
                index += 1;
                continue;
            };
            let watch = self.commands.pref_writes().swap_remove(index);
            let (terminal, detail) = match outcome {
                Ok(()) => {
                    let had_failure = self.settings.failure(watch.setting).is_some();
                    self.settings.succeed(watch.setting);
                    if had_failure {
                        self.note_setting(watch.setting, SettingEventState::Cleared);
                    }
                    self.note_setting(watch.setting, SettingEventState::Saved);
                    if let Some(residency) = watch.residency_log {
                        let applied = self
                            .preferences()
                            .and_then(|prefs| prefs.document().ok())
                            .map_or(residency, |doc| crate::prefs::viewport_residency_in(&doc));
                        self.apply_viewport_residency(applied, true);
                    }
                    (Settlement::Completed(Completion::Done), None)
                }
                Err(error) => {
                    self.settings
                        .fail(watch.setting, save_failure_text(None, &error), now);
                    self.note_setting_failed(watch.setting, &error);
                    if watch.setting == Setting::ProfileOrder
                        && !matches!(
                            self.settings.status(Setting::ProfileOrder),
                            SettingStatus::Pending
                        )
                    {
                        self.revert_profile_order();
                    }
                    (
                        Settlement::Failed(CommandFailure::Failed(FailureKind::WriteFailed)),
                        Some(if error.outcome_unknown() {
                            format!("{}: save outcome unknown: {error}", watch.what)
                        } else {
                            format!("{}: {error}", watch.what)
                        }),
                    )
                }
            };
            self.settle_later(
                watch.request,
                Subject::Application,
                terminal,
                detail.as_deref(),
            );
        }
    }
}
