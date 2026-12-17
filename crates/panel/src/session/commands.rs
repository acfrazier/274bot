//! Operator command submission, login/logout, profile loading and removal.

use super::*;
use frontend_core::command::{
    AccountCommand, FleetCommand, ProfileCommand, RunCommand, ScriptsCommand, SessionCommand,
};

/// Guardian settings written as one upsert: whether random events fire,
/// the lamp skill and whether the lamp runs on auto.
pub struct RandomGuardianSettings<'a> {
    pub random_events: bool,
    pub lamp_skill: &'a str,
    pub lamp_auto: bool,
}

impl Session {
    /// A profile whose first save is still being written cannot be focused
    /// or started yet; say so instead of acting on staged credentials.
    pub(super) fn refuse_saving(&mut self, command: OperatorCommand, name: &str) -> bool {
        let saving = self.core.profile_saving(name);
        if saving {
            self.refuse_command(
                command,
                &[name],
                Some(ErrorNeed::ProfileSaved(name.to_owned())),
                &format!("{name}: profile is still saving"),
            );
        }
        saving
    }

    /// Split borrow: the core plus the panel adapter over the other fields,
    /// with every operator model the panel holds lent to the command.
    pub(super) fn core_and_surface(&mut self) -> (&mut OperatorSession<SlotIo>, PanelSurface<'_>) {
        let models = frontend_core::Models::none()
            .with_scripts(&mut self.scripts)
            .with_fleet(&mut self.fleet_model)
            .with_editor(&mut self.profile_editor)
            .with_loadouts(&mut self.loadouts)
            .with_quester(&mut self.quester_paths)
            .with_walk_globals(&mut self.walk_permissions)
            .with_draw(&mut self.draw);
        #[cfg(feature = "js")]
        let models = models.with_import(&mut self.profile_import);
        (
            &mut self.core,
            PanelSurface {
                focus: &self.focus,
                #[cfg(feature = "scenario-luau")]
                slot_frames: &self.slot_frames,
                audio: &self.audio,
                memory_override: self.memory_override,
                map_desk: &mut self.map_desk,
                models,
                frame_hook: None,
            },
        )
    }

    /// Issue one operator command through the core's command seam (the
    /// entry point the TUI and the headless driver use). A refused command
    /// shows on the banner.
    pub(crate) fn submit(
        &mut self,
        command: OperatorCommand,
        targets: Targets<'_>,
    ) -> Option<frontend_core::Submitted> {
        let (core, mut surface) = self.core_and_surface();
        match core.submit(command, targets, &mut surface) {
            Ok(submitted) => Some(submitted),
            Err(error) => {
                self.error = Some(error.to_string());
                None
            }
        }
    }

    /// [`Self::submit`], then show the command's failed operation on the
    /// banner (today's lifecycle reporting).
    pub(super) fn submit_reporting(
        &mut self,
        command: OperatorCommand,
        targets: Targets<'_>,
    ) -> Option<frontend_core::Submitted> {
        let submitted = self.submit(command, targets)?;
        if let Some(op) = submitted.operation() {
            self.report_failure(op);
        }
        Some(submitted)
    }

    /// Show a failed lifecycle operation on the banner.
    pub(super) fn report_failure(&mut self, op: frontend_core::OperationId) {
        if let Some(error) = self.core.failure(op) {
            self.error = Some(error);
        }
    }

    /// Reorder the saved Load order: stage `op`, then submit `ReorderProfiles`. The core decides
    /// whether the move is allowed; a refusal or failed write shows on the banner.
    pub(crate) fn reorder_profiles(
        &mut self,
        op: frontend_core::ReorderOp,
        surface: frontend_core::ReorderSurface,
    ) {
        self.core.stage_reorder(op, surface);
        let Some(submitted) = self.submit(
            OperatorCommand::Fleet(FleetCommand::ReorderProfiles),
            Targets::Application,
        ) else {
            return;
        };
        if let Some(reason) = self.core.command_failure(submitted.request()) {
            self.error = Some(reason.to_owned());
        } else if let Some(op) = submitted.operation() {
            self.report_failure(op);
        }
    }

    /// Credentials Log in: clear the logout latch, arm an explicit one-shot
    /// handshake, then select (spawn if needed).
    pub fn login(&mut self, name: &str) {
        self.submit_reporting(
            OperatorCommand::Session(SessionCommand::Login),
            Targets::Profile(name),
        );
        self.select(name);
    }

    /// Log out one member: latch it so auto-login is blocked until [`Session::login_all`], then
    /// arm a clean IF logout. The slot stays up and focused.
    pub fn logout(&mut self, name: &str) {
        self.scripts.stage_cancel_queued("logged out");
        self.submit(
            OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::CancelQueuedStart)),
            Targets::Profile(name),
        );
        self.apply_script_notice();
        self.submit(
            OperatorCommand::Session(SessionCommand::Logout),
            Targets::Profile(name),
        );
    }

    /// Persist the focused profile's auto-login checkbox to the vault
    /// (`ProfileSettings.auto_login`) and mirror it onto a running slot's
    /// `arm.auto_login`. Never spawns or stops a slot.
    pub fn set_auto_login(&mut self, name: &str, on: bool) -> bool {
        let result = self.submit_profile_write(
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SetAutoLogin(on))),
            name,
        );
        self.apply_result(result)
    }

    /// Submit a profile-write row for `name`; a dispatch refusal comes back
    /// as its owner's text (today's `Err` of the core write).
    pub(super) fn submit_profile_write(
        &mut self,
        command: OperatorCommand,
        name: &str,
    ) -> Result<(), String> {
        let (core, mut surface) = self.core_and_surface();
        let submitted = core
            .submit(command, Targets::Profile(name), &mut surface)
            .map_err(|error| error.to_string())?;
        match self.core.command_failure(submitted.request()) {
            Some(reason) => Err(reason.to_string()),
            None => Ok(()),
        }
    }

    fn apply_result(&mut self, result: Result<(), String>) -> bool {
        match result {
            Ok(()) => {
                self.clear_message();
                true
            }
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }

    /// Persist the focused profile's guardian settings (same upsert as auto-login) and mirror
    /// them onto a running slot's arm, so toggle-off never acts or holds without a respawn.
    /// Never spawns or stops a slot.
    pub fn set_random_settings(&mut self, name: &str, random: RandomGuardianSettings<'_>) -> bool {
        self.core
            .stage_guardian(GuardianEdit::fields(frontend_core::GuardianRandom {
                random_events: random.random_events,
                lamp_skill: random.lamp_skill.to_string(),
                lamp_auto: random.lamp_auto,
            }));
        let result = self.submit_profile_write(
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SetGuardian)),
            name,
        );
        self.apply_result(result)
    }

    pub fn set_random_event_policy(
        &mut self,
        name: &str,
        event: &str,
        policy: GuardianPolicy,
    ) -> bool {
        self.core
            .stage_guardian(GuardianEdit::policy(event, policy));
        let result = self.submit_profile_write(
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SetGuardian)),
            name,
        );
        self.apply_result(result)
    }

    /// Persist the Cure poison setting and mirror it onto a running slot's arm once the write
    /// is durable.
    /// Never spawns or stops a slot.
    pub fn set_survival(&mut self, name: &str, cure_poison: CurePoison) -> bool {
        self.core
            .stage_survival(SurvivalEdit::cure_poison(cure_poison));
        let result = self.submit_profile_write(
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::SetSurvival)),
            name,
        );
        self.apply_result(result)
    }

    /// Load a wall member: ensure its slot and select it. Auto-login
    /// follows the vault profile setting unless the member's logout latch
    /// blocks it (`SlotArm::new(should_auto_login)`); a latched member is
    /// spawned holding the title screen until [`Session::login_all`].
    /// Returns whether the name was newly added to the wall.
    pub fn load(&mut self, name: &str) -> bool {
        if self.refuse_saving(OperatorCommand::Session(SessionCommand::Load), name) {
            return false;
        }
        let added = self
            .submit_reporting(
                OperatorCommand::Session(SessionCommand::Load),
                Targets::Profile(name),
            )
            .is_some_and(|submitted| submitted.added() > 0);
        self.apply_focus(name);
        self.restore_script_heading(name);
        self.sync_wall_focus();
        added
    }

    /// Load every profile (vault plus running slots) that is not already a
    /// wall member — the chooser's "Load all". Returns how many were newly
    /// added. Login intent still follows each profile's auto-login setting.
    pub fn load_all(&mut self) -> usize {
        let had_focus = self.core.selected().is_some();
        let last = if !had_focus && self.persist_ui {
            self.load_ui_state().and_then(|state| state.last_focus)
        } else {
            None
        };
        self.core.set_focus_hint(last.as_deref());
        let added = {
            let (core, mut surface) = self.core_and_surface();
            core.submit(
                OperatorCommand::Session(SessionCommand::Load),
                Targets::Everyone,
                &mut surface,
            )
        };
        let added = match added {
            Ok(submitted) => {
                if let Some(op) = submitted.operation() {
                    self.report_failure(op);
                }
                submitted.added()
            }
            Err(frontend_core::SubmitError::NoTarget(_)) => 0,
            Err(error) => {
                self.error = Some(error.to_string());
                0
            }
        };
        if !had_focus {
            if let Some(name) = self.core.selected().map(str::to_owned) {
                self.select(&name);
            }
        }
        self.sync_wall_focus();
        if !had_focus && self.core.selected().is_some() {
            self.wake_all_slots();
        }
        added
    }

    /// Chooser row ✕: delete the vault profile only. A live wall member is
    /// **not** logged out or dropped; the row just disappears from the
    /// chooser (credentials Save re-creates it). Returns whether a row was
    /// removed; failures set [`Session::error`].
    pub fn vault_remove(&mut self, name: &str) -> bool {
        let Some(submitted) = self.submit(
            OperatorCommand::Profile(ProfileCommand::Account(AccountCommand::DeleteProfile)),
            Targets::Profile(name),
        ) else {
            return false;
        };
        let terminal = self
            .core
            .commands()
            .report(submitted.request())
            .and_then(|report| report.members().first())
            .and_then(|member| member.terminal());
        match terminal {
            Some(api::identity::Settlement::Completed(
                frontend_core::command::Completion::Skipped(
                    frontend_core::command::SkipReason::ProfileUnavailable,
                ),
            )) => false,
            Some(api::identity::Settlement::Failed(_)) => {
                self.error = self
                    .core
                    .command_failure(submitted.request())
                    .map(str::to_string);
                false
            }
            Some(api::identity::Settlement::Completed(
                frontend_core::command::Completion::Done,
            ))
            | None
                if submitted.operation().is_some() =>
            {
                self.cancel_startup_focus_for_removed_profile(name);
                self.clear_message();
                true
            }
            Some(api::identity::Settlement::Completed(
                frontend_core::command::Completion::Done,
            )) => {
                self.cancel_startup_focus_for_removed_profile(name);
                self.clear_message();
                true
            }
            _ => false,
        }
    }
}
