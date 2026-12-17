//! Dispatch of one admitted command member to the core path that performs
//! it.

use super::*;
use crate::command::{RunCommand, ScriptsCommand};

impl<Io> OperatorSession<Io> {
    pub(super) fn dispatch<S: SlotSurface<Io = Io>>(
        &mut self,
        command: OperatorCommand,
        targets: Targets<'_>,
        now: Instant,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let request = submitted.request;
        let application_admitted = command.subject() == SubjectKind::Application
            && self
                .commands
                .book
                .report(request)
                .and_then(|report| report.member(Subject::Application))
                .is_some_and(|member| member.pending().is_some());
        match classify_command(command) {
            CommandRoute::Vault(row) => {
                self.vault_row(row, request, application_admitted, surface, submitted);
            }
            CommandRoute::Fleet(row) => {
                self.fleet_row(row, request, application_admitted, surface, submitted);
            }
            CommandRoute::Pref(row) => {
                self.pref_row(row, request, application_admitted, surface, submitted);
            }
            CommandRoute::Map(row) => {
                self.map_row(row, targets, request, surface, submitted);
            }
            CommandRoute::Script(row) => {
                self.script_row(row, targets, request, surface, submitted);
            }
            CommandRoute::Form(row) => {
                self.form_row(row, request, surface, submitted);
            }
            CommandRoute::Loadout(row) => {
                self.loadout_row(row, request, surface, submitted);
            }
            CommandRoute::ServerRoster(row) => {
                self.server_roster_row(row, request, application_admitted);
            }
            CommandRoute::Remove => {
                self.dispatch_remove(request, command, now, surface, submitted);
            }
            rest => {
                self.dispatch_members(rest, command, targets, surface, submitted);
            }
        }
    }

    /// The member-operation routes `dispatch` leaves to this seam: loading,
    /// the login queue, selection, script run control and the per-member
    /// settings that need the target set.
    fn dispatch_members<S: SlotSurface<Io = Io>>(
        &mut self,
        route: CommandRoute,
        command: OperatorCommand,
        targets: Targets<'_>,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let request = submitted.request;
        match route {
            CommandRoute::Load => {
                self.dispatch_load(request, targets, surface, submitted);
            }
            CommandRoute::Login => {
                self.dispatch_login(request, targets, surface, submitted);
            }
            CommandRoute::Logout => {
                self.dispatch_logout(request, targets, surface, submitted);
            }
            CommandRoute::RelogNow => {
                self.dispatch_relog(request, surface, submitted);
            }
            CommandRoute::SetAutoLogin(on) => {
                self.dispatch_auto_login(request, command, on, submitted);
            }
            CommandRoute::SetMemoryMode(mode) => {
                self.dispatch_memory_mode(request, command, mode, surface, submitted);
            }
            CommandRoute::Select => {
                self.dispatch_select(request, command, surface, submitted);
            }
            CommandRoute::PauseOrResume => {
                self.dispatch_pause_or_resume(request, command);
            }
            CommandRoute::StopScript => {
                self.dispatch_stop_script(request, command, targets, surface, submitted);
            }
            rest => {
                self.dispatch_profile(rest, command, surface, submitted);
            }
        }
    }

    /// The profile and settings routes: everything `dispatch` and
    /// `dispatch_members` do not own.
    fn dispatch_profile<S: SlotSurface<Io = Io>>(
        &mut self,
        route: CommandRoute,
        command: OperatorCommand,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let request = submitted.request;
        let application_admitted =
            command.subject() == SubjectKind::Application && self.app_admitted(request);
        match route {
            CommandRoute::DeleteProfile => {
                self.dispatch_delete_profile(request, command, surface, submitted);
            }
            CommandRoute::ProfileWrite => {
                self.dispatch_profile_write(
                    request,
                    command,
                    application_admitted,
                    surface,
                    submitted,
                );
            }
            CommandRoute::SetGuardian | CommandRoute::SetSurvival => {
                self.dispatch_guardian_survival(route, request, command, surface, submitted);
            }
            CommandRoute::SetRaster(raster) => {
                self.dispatch_raster(request, command, raster, submitted);
            }
            CommandRoute::SkipTutorial => {
                self.dispatch_skip_tutorial(request, command, submitted);
            }
            CommandRoute::SetWorld(world) => {
                self.dispatch_set_world(request, command, world, submitted);
            }
            CommandRoute::Quit => {
                self.dispatch_quit(request);
            }
            CommandRoute::SwitchWorld(world) => {
                self.dispatch_switch_world(request, command, world, submitted);
            }
            CommandRoute::SetRenderAll(all) => {
                let applied = self.render_admission(request, command, all);
                self.settle_app(request, command, applied, submitted);
            }
            _ => unreachable!("dispatch and dispatch_members settle every other CommandRoute"),
        }
    }

    /// The two staged-form settings routes: the guardian random fields and
    /// the survival cure, each applied through
    /// [`Self::dispatch_form_setting`].
    fn dispatch_guardian_survival<S: SlotSurface<Io = Io>>(
        &mut self,
        route: CommandRoute,
        request: RequestId,
        command: OperatorCommand,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        match route {
            CommandRoute::SetGuardian => {
                self.dispatch_guardian(request, command, surface, submitted);
            }
            CommandRoute::SetSurvival => {
                self.dispatch_survival(request, command, surface, submitted);
            }
            _ => unreachable!("only the staged guardian and survival routes reach here"),
        }
    }

    fn dispatch_load<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        targets: Targets<'_>,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let names = self.admitted_names(request);
        let op = self.operations.open(crate::operations::ActionKind::Load);
        for name in &names {
            if self.load_member(op, name, surface) {
                submitted.added += 1;
            }
        }
        self.release_names(names);
        if matches!(targets, Targets::Everyone) && self.selected.is_none() {
            let hint = self.focus_hint.clone();
            if let Some(name) = crate::session::pick_focus(self.members(), hint.as_deref()) {
                self.select(&name);
            }
        }
        submitted.operation = Some(op);
    }

    fn dispatch_remove<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        now: Instant,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let names = self.admitted_names(request);
        for name in &names {
            let removal = self.remove(name, now, surface);
            self.own_member(request, command, name, removal.op);
            submitted.removal = Some(removal);
        }
        self.release_names(names);
    }

    fn dispatch_login<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        targets: Targets<'_>,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        if matches!(targets, Targets::Marked) {
            self.login_marked(request, surface, submitted);
            return;
        }
        let names = self.admitted_names(request);
        if !names.is_empty() {
            submitted.operation = Some(self.login_members(&names, surface));
        }
        self.release_names(names);
    }

    fn dispatch_logout<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        targets: Targets<'_>,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        if matches!(targets, Targets::Marked) {
            self.logout_marked(request, surface, submitted);
            return;
        }
        let names = self.admitted_names(request);
        if !names.is_empty() {
            submitted.operation = Some(self.logout_members(&names));
        }
        self.release_names(names);
    }

    fn dispatch_relog<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let names = self.admitted_names(request);
        for name in &names {
            let op = self.request_memory_relog(name, surface);
            submitted.operation = Some(op);
        }
        self.release_names(names);
    }

    fn dispatch_auto_login(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        on: bool,
        submitted: &mut Submitted,
    ) {
        let names = self.admitted_names(request);
        for name in &names {
            let result = self.set_auto_login(name, on);
            submitted.operation = result.as_ref().ok().copied().or(submitted.operation);
            self.owner_result(request, command, name, result);
        }
        self.release_names(names);
    }

    fn dispatch_memory_mode<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        mode: api::lifecycle::MemoryMode,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let lowmem = mode == api::lifecycle::MemoryMode::Low;
        self.dispatch_form_setting(request, command, surface, submitted, None, |s, name| {
            s.set_memory_mode(name, lowmem)
        });
    }

    fn dispatch_select<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let open = std::mem::take(&mut self.commands.select_opens_slot);
        let names = self.admitted_names(request);
        for name in &names {
            if open {
                if let Err(reason) = self.open_slot(name, surface) {
                    let applied = Applied::Rejected(rejection(&reason), Some(reason));
                    self.settle_member(request, command, name, applied, submitted);
                    continue;
                }
            }
            self.select(name);
            self.settle_member(request, command, name, Applied::Done, submitted);
        }
        self.release_names(names);
    }

    fn dispatch_guardian<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let edit = self.commands.guardian.take();
        let staged = edit.as_ref().map(|edit| &edit.0);
        self.dispatch_form_setting(
            request,
            command,
            surface,
            submitted,
            Some("settings: "),
            |s, name| match staged {
                Some(GuardianEditKind::Fields(random)) => s.set_random_settings(name, random),
                Some(GuardianEditKind::Policy { event, policy }) => {
                    s.set_random_event_policy(name, event, *policy)
                }
                None => Err("random: nothing staged".to_string()),
            },
        );
    }

    fn dispatch_survival<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let edit = self.commands.survival.take();
        self.dispatch_form_setting(
            request,
            command,
            surface,
            submitted,
            Some("settings: "),
            |s, name| match edit.as_ref() {
                Some(edit) => s.set_survival_settings(name, edit.cure_poison),
                None => Err("survival: nothing staged".to_string()),
            },
        );
    }

    fn dispatch_raster(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        raster: crate::command::RasterMode,
        submitted: &mut Submitted,
    ) {
        let names = self.admitted_names(request);
        for name in &names {
            let result = self.set_profile_raster(name, raster);
            self.optional_write(request, command, name, result, submitted);
        }
        self.release_names(names);
    }

    fn dispatch_skip_tutorial(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        submitted: &mut Submitted,
    ) {
        let names = self.admitted_names(request);
        for name in &names {
            match self.skip_tutorial_member(name) {
                Ok(write) => self.optional_write(request, command, name, write, submitted),
                Err(reason) => self.settle_member(
                    request,
                    command,
                    name,
                    Applied::Rejected(Rejection::NotApplicable, Some(reason)),
                    submitted,
                ),
            }
        }
        self.release_names(names);
    }

    fn dispatch_set_world(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        world: api::lifecycle::WorldChoice,
        submitted: &mut Submitted,
    ) {
        let names = self.admitted_names(request);
        for name in &names {
            let applied = self.set_world_preference(name, world);
            self.settle_member(request, command, name, applied, submitted);
        }
        self.release_names(names);
    }

    fn dispatch_quit(&mut self, request: RequestId) {
        let names = self.admitted_names(request);
        self.quit(request, &names);
        self.release_names(names);
    }

    fn dispatch_switch_world(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        world: u16,
        submitted: &mut Submitted,
    ) {
        let names = self.admitted_names(request);
        for name in &names {
            let applied = self.begin_world_switch(request, name, world);
            self.settle_member(request, command, name, applied, submitted);
        }
        self.release_names(names);
    }

    fn render_admission(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        all: bool,
    ) -> Applied {
        if command.subject() != SubjectKind::Application || !self.app_admitted(request) {
            return Applied::NotAdmitted;
        }
        self.set_surface_capacity_render(if all {
            crate::capacity::RenderPolicyLabel::RenderAll
        } else {
            crate::capacity::RenderPolicyLabel::OnlySelected
        });
        Applied::Done
    }

    pub(super) fn dispatch_form_setting<S, F>(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        surface: &mut S,
        submitted: &mut Submitted,
        refuse_prefix: Option<&str>,
        mut apply: F,
    ) where
        S: SlotSurface<Io = Io>,
        F: FnMut(&mut Self, &str) -> Result<OperationId, String>,
    {
        let mut models = surface.models();
        let names = self.admitted_names(request);
        for name in &names {
            let result = apply(self, name);
            submitted.operation = result.as_ref().ok().copied().or(submitted.operation);
            if let Some(form_save) = models.form_save.as_deref_mut() {
                match &result {
                    Ok(op) => form_save.submitted(self, *op, Some(name), name),
                    Err(reason) => {
                        let detail = match refuse_prefix {
                            Some(prefix) => format!("{prefix}{reason}"),
                            None => reason.clone(),
                        };
                        form_save.refused(detail);
                    }
                }
            }
            self.owner_result(request, command, name, result);
        }
        self.release_names(names);
    }

    pub(super) fn dispatch_pause_or_resume(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
    ) {
        let names = self.admitted_names(request);
        for name in &names {
            let paused = self
                .play
                .as_ref()
                .is_some_and(|play| play.script_state(name) == script::RunState::Paused);
            let applies = (command
                == OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::ResumeScript)))
                == paused;
            if applies {
                let op = self.toggle_pause(name);
                self.own_member(request, command, name, op);
            } else {
                let reason = if command
                    == OperatorCommand::Scripts(ScriptsCommand::Run(RunCommand::PauseScript))
                {
                    SkipReason::NoRunningScript
                } else {
                    SkipReason::NoScript
                };
                self.settle_name(
                    request,
                    name,
                    Settlement::Completed(Completion::Skipped(reason)),
                    None,
                );
            }
        }
        self.release_names(names);
    }

    /// Every live run gets its Stop request before the first state read of a
    /// slot, which waits for that slot's dispatch in flight (ADR 0023 item 29).
    pub(super) fn dispatch_stop_script<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        targets: Targets<'_>,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let mut names = self.admitted_names(request);
        self.post_script_stops(&names);
        if !matches!(targets, Targets::Everyone) {
            self.cancel_waiting_starts(request, command, &mut names, surface, submitted);
        }
        match (targets, names.as_slice()) {
            (Targets::Profile(_) | Targets::Selected, [name]) => {
                submitted.operation = Some(self.stop_script(name));
            }
            (Targets::Everyone, _) => {
                let operation = {
                    let mut models = surface.models();
                    if let Some(scripts) = models.scripts.as_deref_mut() {
                        scripts.stop_all_with_receipt(self).1
                    } else {
                        Some(self.stop_scripts(&names).0)
                    }
                };
                if let Some(operation) = operation {
                    submitted.operation = Some(operation);
                } else {
                    for name in &names {
                        self.settle_member(
                            request,
                            command,
                            name,
                            Applied::Skipped(SkipReason::NotReady),
                            submitted,
                        );
                    }
                }
            }
            (_, []) => {}
            _ => submitted.operation = Some(self.stop_scripts(&names).0),
        }
        self.release_names(names);
    }
}
