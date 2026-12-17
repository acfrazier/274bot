//! Session-side operator actions: load/login/logout, focus, chat and wire
//! input, and the play-class helpers.

use super::*;
use frontend_core::command::{
    CatalogCommand, MapCommand, RunCommand, ScriptsCommand, SessionCommand,
};

use crate::chat::ChatAction;
use frontend_core::scripts::PaintFrame;

impl TuiSession {
    /// Load `name` into the fleet and log it in (the TUI boot and `--live`
    /// intent). After a DC the slot re-handshakes only when `auto_login` is
    /// on.
    pub(super) fn load_and_login(&mut self, name: &str) -> bool {
        let failure = self
            .submit(
                OperatorCommand::Session(SessionCommand::Load),
                Targets::Profile(name),
            )
            .err()
            .or_else(|| {
                self.submit(
                    OperatorCommand::Session(SessionCommand::Login),
                    Targets::Profile(name),
                )
                .err()
            });
        match failure {
            Some(error) => {
                self.error = Some(error);
                false
            }
            None => true,
        }
    }

    /// Load+login all vault profiles: re-arms loaded logged-out members and
    /// recreates terminal workers. Returns how many were newly loaded.
    #[cfg(feature = "memory-profile")]
    pub(super) fn load_and_login_all(&mut self) -> usize {
        let last = self.last_focused.clone();
        self.core.set_focus_hint(last.as_deref());
        let mut added = 0;
        let failure = match self.submit_raw(
            OperatorCommand::Session(SessionCommand::Load),
            Targets::Everyone,
        ) {
            Ok(load) => {
                added = load.added();
                load.operation().and_then(|op| self.core.failure(op))
            }
            Err(SubmitError::NoTarget(_)) => None,
            Err(error) => Some(error.to_string()),
        };
        let failure = failure.or_else(|| self.submit_login_failure());
        if failure.is_some() {
            self.error = failure;
        }
        added
    }

    #[cfg(feature = "memory-profile")]
    fn submit_login_failure(&mut self) -> Option<String> {
        match self.submit_raw(
            OperatorCommand::Session(SessionCommand::Login),
            Targets::Everyone,
        ) {
            Ok(login) => login.operation().and_then(|op| self.core.failure(op)),
            Err(SubmitError::NoTarget(_)) => None,
            Err(error) => Some(error.to_string()),
        }
    }

    /// Log in the focused member (explicit handshake; recreates a terminal
    /// worker).
    pub(super) fn login(&mut self, app: &mut TuiApp) {
        let Some(name) = app.focused_name() else {
            return;
        };
        app.error = self
            .submit(
                OperatorCommand::Session(SessionCommand::Login),
                Targets::Profile(&name),
            )
            .err();
    }

    /// Log out the focused member; the slot stays loaded and latched.
    pub(super) fn logout(&mut self, app: &mut TuiApp) {
        if let Some(name) = app.focused_name() {
            self.scripts.stage_cancel_queued("logged out");
            if let Err(error) = self.submit_with(
                app,
                OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::CancelQueuedStart)),
                Targets::Profile(&name),
            ) {
                app.error = Some(error);
            }
            self.apply_script_notice(app);
            if let Err(error) = self.submit(
                OperatorCommand::Session(SessionCommand::Logout),
                Targets::Profile(&name),
            ) {
                app.error = Some(error);
            }
        }
    }

    /// Settings-popup `r`: Relog-now for a memory-mode switch. Confirms
    /// first when running script work would be interrupted or a queued Start
    /// would be cancelled; otherwise relogs directly.
    pub(super) fn memory_relog_request(&mut self, app: &mut TuiApp, name: &str) {
        let script_work = self.core.memory_relog_warning(name) || self.scripts.start_waiting(name);
        if script_work {
            app.confirm(ConfirmKind::MemoryRelog(name.to_string()));
        } else {
            self.memory_relog_now(app, name);
        }
    }

    /// Relog through the login FIFO to apply the entire queued memory mode.
    pub(super) fn memory_relog_now(&mut self, app: &mut TuiApp, name: &str) {
        self.scripts.stage_cancel_queued("logged out");
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::CancelQueuedStart)),
            Targets::Profile(name),
        ) {
            app.error = Some(error);
        }
        self.apply_script_notice(app);
        app.error = self
            .submit(
                OperatorCommand::Session(SessionCommand::RelogNow),
                Targets::Profile(name),
            )
            .err();
    }

    /// Remove `name` (frozen when the operator confirmed): clean logout,
    /// then its worker stops. The neighbour becomes selected when it was.
    pub(super) fn remove(&mut self, app: &mut TuiApp, name: &str) {
        self.scripts.stage_cancel_queued("removed");
        if let Err(error) = self.submit_with(
            app,
            OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::CancelQueuedStart)),
            Targets::Profile(name),
        ) {
            app.error = Some(error);
        }
        self.apply_script_notice(app);
        let startup_identity = self.core.profile_identity(name);
        let submitted = match self.submit(
            OperatorCommand::Session(SessionCommand::Remove),
            Targets::Profile(name),
        ) {
            Ok(submitted) => submitted,
            Err(error) => {
                app.error = Some(error);
                return;
            }
        };
        if let Some(removal) = submitted.removal() {
            self.startup_default_pending = false;
            let cancelled_startup_target =
                startup_identity.is_some_and(|identity| self.cancel_startup_target(identity));
            if !cancelled_startup_target
                && (removal.reselected().is_some() || removal.selection_cleared())
            {
                self.cancel_startup_focus();
            }
            if let Some(next) = removal.reselected() {
                app.focused = app.names.iter().position(|n| n == next);
            } else if removal.selection_cleared() {
                app.focused = None;
            }
        }
    }

    /// Select `name` (pure bookkeeping: never a spawn or login). Fleet,
    /// keyboard and saved-profile selection share this boundary; an operator
    /// choice supersedes startup focus without dropping its readiness-gated
    /// load and login.
    pub(super) fn focus(&mut self, name: &str) {
        self.cancel_startup_focus();
        if let Err(error) = self.submit(
            OperatorCommand::Session(SessionCommand::Select),
            Targets::Profile(name),
        ) {
            self.error = Some(error);
        }
    }

    /// Stage `event` for `name`'s slot and submit it; the failure, if any.
    fn send_wire(&mut self, name: &str, event: frontend_core::GameInputEvent) -> Option<String> {
        self.map_desk.begin_game_input_frame();
        if !self.map_desk.stage_game_input(event) {
            return Some("game input frame is full".into());
        }
        match self.submit(
            OperatorCommand::Map(MapCommand::GameInput),
            Targets::Profile(name),
        ) {
            Err(error) => Some(error),
            Ok(submitted) => self
                .core
                .command_failure(submitted.request())
                .map(|error| error.to_string()),
        }
    }

    pub(super) fn submit_wire(
        &mut self,
        app: &mut TuiApp,
        name: &str,
        event: frontend_core::GameInputEvent,
    ) {
        app.error = self.send_wire(name, event);
    }

    /// The operator orbited the viewport: write the camera to the focused
    /// client. A refusal shows on the message line; a success leaves
    /// whatever message is up.
    pub(super) fn orbit_camera(&mut self, app: &mut TuiApp, yaw: i32, pitch: i32) {
        let Some(name) = app.focused_name() else {
            return;
        };
        let event = frontend_core::GameInputEvent::camera(yaw, pitch);
        if let Some(error) = self.send_wire(&name, event) {
            app.error = Some(error);
        }
    }

    /// Chat modal advance: queue `continue_dialog` / `answer_choice` on
    /// the focused slot (the guardian's hold still lets chat through).
    pub(super) fn chat_send(&mut self, app: &mut TuiApp, action: ChatAction) {
        let Some(name) = app.focused_name() else {
            return;
        };
        match action {
            ChatAction::Continue => {
                self.submit_wire(
                    app,
                    &name,
                    frontend_core::GameInputEvent::continue_dialogue(),
                );
            }
            ChatAction::Answer(option) => {
                self.submit_wire(
                    app,
                    &name,
                    frontend_core::GameInputEvent::answer(option as i32),
                );
            }
            ChatAction::PaintButton(index) => self.chat_paint_button(app, &name, index),
            ChatAction::PaintChrome(index) => self.chat_paint_chrome(app, &name, index),
            ChatAction::None => {}
        }
    }

    /// A paint-button click: the core decides what the button does — a
    /// script click, or a host control bound to the profile and run the
    /// frame was read for (refused, not retargeted, if focus moved).
    fn chat_paint_button(&mut self, app: &mut TuiApp, name: &str, index: usize) {
        let Some(input) = app
            .chat_data
            .script_paint
            .as_ref()
            .and_then(|paint| paint.view().activate(index))
        else {
            return;
        };
        self.scripts.stage_paint_input(input);
        app.error = self
            .submit_with(
                app,
                OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ScriptPaintInput)),
                Targets::Profile(name),
            )
            .err();
    }

    fn chat_paint_chrome(&mut self, app: &mut TuiApp, name: &str, index: usize) {
        let Some((key, select_name, generation)) = chrome_row_selection(app, index) else {
            return;
        };
        self.scripts
            .stage_paint_input(frontend_core::scripts::PaintInput::select(
                key,
                select_name,
                generation,
            ));
        app.error = self
            .submit_with(
                app,
                OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ScriptPaintInput)),
                Targets::Profile(name),
            )
            .err();
    }

    /// Return a producer-marked terminal asset-init failure for a slot owned
    /// by this scenario. Retryable login errors intentionally remain pending.
    #[cfg(feature = "live-harness")]
    pub(super) fn terminal_startup_failure(&self) -> Option<String> {
        self.core.live_terminal_startup_failure()
    }

    /// The class of the profile this session plays: the bound profile's, else
    /// the legacy play connection's while playing (the panel's rule).
    pub(super) fn play_class(&self) -> frontend_core::launch::ProfileClass {
        self.launcher.class(self.core.has_play())
    }

    /// Whether a File scenario owns the role accounts' game effects: the
    /// core then sends no tutorial probe for them.
    pub(super) fn file_owned(&self) -> bool {
        #[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
        {
            self.file_run.is_some()
        }
        #[cfg(not(all(feature = "live-harness", feature = "scenario-luau")))]
        {
            false
        }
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
}

fn chrome_row_selection(app: &TuiApp, index: usize) -> Option<(String, String, u64)> {
    let view = PaintFrame::view(app.chat_data.script_paint.as_ref()?);
    crate::chat::paint_chrome_rows(view)
        .get(index)
        .map(|(key, select_name, _)| (key.to_owned(), select_name.to_owned(), view.generation()))
}
