//! Status pumping, error expiry and focused-slot status queries.

use super::*;

impl Session {
    /// Clear the banner message once it has stood for
    /// [`frontend_core::ERROR_MESSAGE_TIMEOUT`] with nothing resolving or
    /// replacing it (the same rule as the terminal app's message line).
    pub(crate) fn expire_error(&mut self, now: Instant) {
        self.error_expiry
            .observe(&mut self.error, self.core.refusals(), now);
    }

    /// Refuse `command` before submit (no focused bot, or no card); logged at the command
    /// boundary and shown on the banner until [`Self::clear_resolved_error`] sees `need` met.
    pub(crate) fn refuse_command(
        &mut self,
        command: OperatorCommand,
        bots: &[&str],
        need: Option<ErrorNeed>,
        reason: &str,
    ) {
        self.core.refuse_unsubmitted(command, bots, reason);
        self.error = Some(reason.to_owned());
        if let Some(need) = need {
            self.error_expiry.waits_for(need, reason);
        }
    }

    /// Clear the banner once the need it waits for holds (focus change, card, finished save).
    pub(crate) fn clear_resolved_error(&mut self) {
        let Some(need) = self.error_expiry.waiting_need() else {
            return;
        };
        let met = match need {
            ErrorNeed::FocusedBot => self.focused_name().is_some(),
            ErrorNeed::FocusedBotCard => self
                .focused_name()
                .is_some_and(|name| self.scripts.heading(&self.core, &name).is_some()),
            ErrorNeed::ProfileSaved(name) => !self.core.profile_saving(name),
        };
        self.error_expiry.resolve(&mut self.error, |_| met);
    }

    /// Poll slot statuses and log transitions. Call once per UI frame.
    pub fn pump_status(&mut self) {
        self.expire_error(Instant::now());
        self.clear_resolved_error();
        self.core.advance_removals(Instant::now());
        // The fleet model follows the core's rows and the vault at each sync, drawn or not.
        self.fleet_model.refresh(&self.core);
        if self.background_ack_open && self.background_bot_count() == 0 {
            self.background_ack_open = false;
        }
        // Per-frame mirrors: sidecar-50 cadence, focused-render ownership, speaker teardown.
        self.sync_sidecar_cadence();
        self.sync_render_focus();
        self.sync_nav_publish();
        self.sync_audio_owner();
        if !self.core.has_play() {
            self.settle_without_play();
            return;
        }
        // Start/Stop return before the isolate is up or reaped; the core resolves them for every
        // slot, then the panel commits the Starts that settled.
        self.core.poll_host();
        self.core.poll_map_demand(&mut self.map_desk);
        self.settle_writes_and_scripts();
        self.pump_play_status();
    }

    /// Release the speaker of a slot the core no longer knows.
    fn sync_audio_owner(&mut self) {
        if let Some(owner) = self.audio.owner() {
            if !self.core.slots().contains_key(&owner) {
                self.audio.release(&owner);
            }
        }
    }

    /// A locked-down session still settles its profile writes and
    /// script catalog / Luau activation state.
    fn settle_without_play(&mut self) {
        self.core.poll_host();
        self.surface_write_failures();
        self.settle_profile_save();
        self.poll_scripts();
    }

    /// Settle failed writes and the profile save, poll scripts and refresh
    /// the displayed statuses.
    fn settle_writes_and_scripts(&mut self) {
        self.surface_write_failures();
        self.settle_profile_save();
        self.poll_scripts();
        self.statuses.refresh(&self.core);
    }

    /// Pump the tutorial and the script-lifecycle lines for the playing
    /// session, then settle the walk destination.
    fn pump_play_status(&mut self) {
        let class = self.profile_class();
        if let Err(error) = self
            .core
            .pump_tutorial(class, self.file_owned, &mut self.map_desk)
        {
            self.error = Some(error);
        }
        // Script lifecycle lines also feed the JS external proof.
        #[cfg(feature = "js")]
        self.core
            .live_runner()
            .note_external_loader_logs(self.core.script_lines());
        self.settle_walk_dest();
    }

    /// Clear [`Session::walk_dest`] once the focused walk ends.
    fn settle_walk_dest(&mut self) {
        if !self.core.take_walk_clear() {
            return;
        }
        let still_walking = self
            .core
            .selected()
            .is_some_and(|name| self.core.walk_route_armed(name));
        if !still_walking {
            self.map_desk.clear_walk_dest();
        }
    }

    /// Surface failed durable profile writes without touching the client.
    fn surface_write_failures(&mut self) {
        let mut failed = false;
        for failure in self.core.take_write_failures() {
            failed = true;
            self.error = Some(failure.to_string());
        }
        if failed {
            if let Some(lowmem) = self.focused_lowmem_after_write() {
                self.ui.lowmem = lowmem;
            }
        }
    }

    /// The focused bot's profile low-memory mode, for the General config
    /// display mirror after a write failure.
    fn focused_lowmem_after_write(&self) -> Option<bool> {
        let name = self.focused_name()?;
        let profile = self.core.profile(&name)?;
        Some(profile.lowmem())
    }

    /// The raw status rows for adapter-boundary tests.
    #[cfg(test)]
    pub fn statuses(&self) -> &[SlotStatus] {
        self.statuses.live_rows()
    }

    /// Vault usernames plus any running slot outside the vault.
    pub fn profile_names(&self) -> Vec<String> {
        self.core.profile_names()
    }

    pub fn focused_name(&self) -> Option<String> {
        self.core.selected().map(str::to_owned)
    }

    /// Queue a host-owned rail cheat on the focused slot through the
    /// `DebugCommand` row; these controls are not Debug-tab reply probes. The
    /// rail draws every cheat button disabled while
    /// [`Self::debug_send_target`] has no bot to give (no focus, no play
    /// session), so a click always gets one and the early return is not
    /// reachable by a click.
    pub fn cheat_focused(&mut self, cmd: &str) {
        let Ok(name) = self.debug_send_target().map(str::to_owned) else {
            return;
        };
        self.map_desk.stage_internal_debug_command(cmd);
        self.submit(OperatorCommand::DebugCommand, Targets::Profile(&name));
    }
}
