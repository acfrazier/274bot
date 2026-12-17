//! Debug catalog, debug command dispatch and tutorial skip.

use super::*;
use frontend_core::command::{AccountCommand, MapCommand, ProfileCommand};

impl Session {
    /// Attach the opt-in Debug catalog from the immutable server profile.
    /// Normal selected game data is deliberately not used as a fallback.
    pub fn debug_catalog(&self) -> Result<Arc<api::debug_commands::DebugCatalog>, ProfileError> {
        let profile = self.server_profile().ok_or_else(ProfileError::not_bound)?;
        profile.debug_catalog()
    }

    /// Decode and retain the catalog for an open Debug window. A failed attachment is kept as
    /// exact text, so a bad provenance check is not retried every frame.
    pub(crate) fn ensure_debug_catalog(&mut self) -> Result<(), String> {
        let profile_key = self.server_profile().map(BoundProfile::key);
        if self.debug_panel.catalog_profile() != profile_key {
            self.debug_panel.release_catalog();
            self.debug_panel.set_catalog_profile(profile_key);
        }
        if self.debug_panel.catalog().is_some() {
            return Ok(());
        }
        if let Some(error) = self.debug_panel.catalog_error() {
            return Err(error.to_string());
        }
        match self.debug_catalog() {
            Ok(catalog) => {
                self.debug_panel.attach_catalog(catalog);
                Ok(())
            }
            Err(error) => {
                let error = error.to_string();
                self.debug_panel.set_catalog_error(error.clone());
                Err(error)
            }
        }
    }

    /// Release the opt-in catalog when the Debug window closes or its bound
    /// server profile changes.
    pub(crate) fn release_debug_catalog(&mut self) {
        self.debug_panel.release_catalog();
    }

    /// Send one Debug command to the focused bot; marked sends use
    /// [`send_debug_command_marked_snapshot`].
    /// The host queue and client encoder keep final cheat admission; Send is drawn disabled with
    /// [`Self::debug_send_target`]'s reason.
    pub fn send_debug_command(&mut self, cmd: &str) -> Result<(), String> {
        let name = self
            .debug_send_target()
            .map(str::to_owned)
            .map_err(String::from)?;
        self.map_desk.stage_debug_command(cmd, None);
        let submitted = self
            .submit(
                OperatorCommand::Map(MapCommand::DebugCommand),
                Targets::Profile(&name),
            )
            .ok_or_else(|| self.debug_send_refusal())?;

        if let Some(error) = self.core.command_failure(submitted.request()) {
            return Err(error.to_string());
        }
        Ok(())
    }

    /// The banner error for a refused Debug submission, or the generic refusal.
    fn debug_send_refusal(&self) -> String {
        self.error
            .clone()
            .unwrap_or_else(|| "Debug command submission was refused".into())
    }

    /// Snapshot every visible profile row by its stable marked-selection identity, so a bulk send
    /// does not retarget after a rename, removal, or status poll.
    pub(crate) fn debug_target_snapshot(&self) -> Vec<(frontend_core::ProfileIdentity, String)> {
        self.core
            .profile_names()
            .into_iter()
            .map(|name| {
                let identity = self.core.profile_identity_or_synthetic(&name);
                (identity, name)
            })
            .collect()
    }

    /// Admit one formatted command against the marked snapshot, via the focused-send host path.
    /// Marks whose row disappeared are reported, not silently dropped.
    pub(crate) fn send_debug_command_marked_snapshot(
        &mut self,
        cmd: &str,
        snapshot: Vec<(frontend_core::ProfileIdentity, String)>,
    ) -> frontend_core::MarkedCommandReport {
        self.map_desk.stage_debug_command(cmd, Some(snapshot));
        let Some(mut submitted) = self.submit(
            OperatorCommand::Map(MapCommand::DebugCommand),
            Targets::Marked,
        ) else {
            return frontend_core::MarkedCommandReport::from_parts(0, Vec::new());
        };
        submitted
            .take_marked()
            .unwrap_or_else(|| frontend_core::MarkedCommandReport::from_parts(0, Vec::new()))
    }

    /// True when the resolved launch profile is Local.
    pub fn debug_ui(&self) -> bool {
        self.profile_class() == ProfileClass::Local
    }

    /// The focused bot a Debug command goes to, or why it has none (Local profile, no focus,
    /// no play session).
    /// Debug controls draw disabled with that reason; handlers use this same answer.
    pub(crate) fn debug_send_target(&self) -> Result<&str, &'static str> {
        if !self.debug_ui() {
            return Err("Debug commands require a Local profile");
        }
        let name = self.core.selected().ok_or("Pick a focused bot")?;
        if !self.core.has_play() {
            return Err("No active play session");
        }
        Ok(name)
    }

    /// WalkTo Teleport uses the host's Local+loopback rule on this session's
    /// play connection when present, otherwise the bound target and play host.
    pub fn map_teleport_authorized(&self) -> bool {
        if self.core.has_play() {
            self.core.walk_teleport_authorized()
        } else {
            frontend_core::launch::debug_teleport_authorized(
                self.profile_class(),
                self.launcher.play_config().host(),
            )
        }
    }

    /// Cached tutorial state of the focused profile: `None` unknown,
    /// `Some(true)` skipped, `Some(false)` still in the tutorial.
    pub fn focused_tutorial_skipped(&self) -> Option<bool> {
        self.core
            .selected()
            .and_then(|name| self.core.tutorial_state(name))
    }

    /// The focused bot that can skip the tutorial, or why none can: the
    /// core's answer for this session's profile class. The TutSkip button
    /// is drawn from it and [`Self::skip_tutorial`] submits through it.
    pub(crate) fn tutorial_skip(&self) -> Result<&str, frontend_core::TutorialSkipRefusal> {
        self.core.tutorial_skip(self.profile_class())
    }

    /// Submit `SkipTutorial` for the bot [`Self::tutorial_skip`] names. The button is disabled
    /// while it has a reason; a refusal here is a guard, logged at the command boundary and
    /// shown on the banner.
    pub fn skip_tutorial(&mut self) {
        let name = match self.tutorial_skip() {
            Ok(name) => name.to_owned(),
            Err(refusal) => {
                let bot = self.focused_name();
                self.core.refuse_unsubmitted(
                    OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SkipTutorial)),
                    bot.as_deref().as_slice(),
                    refusal.line(),
                );
                self.error = Some(refusal.line().to_owned());
                return;
            }
        };
        let (core, mut surface) = self.core_and_surface();
        let submitted = core.submit(
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SkipTutorial)),
            Targets::Profile(&name),
            &mut surface,
        );
        if let Err(error) = self.core.tutorial_skip_outcome(&submitted) {
            self.error = Some(error);
        }
    }
}
