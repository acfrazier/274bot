//! Dispatch of one admitted command member to the core path that performs
//! it.

use super::*;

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
            CommandRoute::Load => {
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
                    if let Some(name) = crate::session::pick_focus(self.members(), hint.as_deref())
                    {
                        self.select(&name);
                    }
                }
                submitted.operation = Some(op);
            }
            CommandRoute::Remove => {
                let names = self.admitted_names(request);
                for name in &names {
                    let removal = self.remove(name, now, surface);
                    self.own_member(request, command, name, removal.op);
                    submitted.removal = Some(removal);
                }
                self.release_names(names);
            }
            CommandRoute::Login if matches!(targets, Targets::Marked) => {
                self.login_marked(request, surface, submitted);
            }
            CommandRoute::Login => {
                let names = self.admitted_names(request);
                if !names.is_empty() {
                    submitted.operation = Some(self.login_members(&names, surface));
                }
                self.release_names(names);
            }
            CommandRoute::Logout if matches!(targets, Targets::Marked) => {
                self.logout_marked(request, surface, submitted);
            }
            CommandRoute::Logout => {
                let names = self.admitted_names(request);
                if !names.is_empty() {
                    submitted.operation = Some(self.logout_members(&names));
                }
                self.release_names(names);
            }
            CommandRoute::RelogNow => {
                let names = self.admitted_names(request);
                for name in &names {
                    let op = self.request_memory_relog(name, surface);
                    submitted.operation = Some(op);
                }
                self.release_names(names);
            }
            CommandRoute::SetAutoLogin(on) => {
                let names = self.admitted_names(request);
                for name in &names {
                    let result = self.set_auto_login(name, on);
                    submitted.operation = result.as_ref().ok().copied().or(submitted.operation);
                    self.owner_result(request, command, name, result);
                }
                self.release_names(names);
            }
            CommandRoute::SetMemoryMode(mode) => {
                let lowmem = mode == api::lifecycle::MemoryMode::Low;
                self.dispatch_form_setting(
                    request,
                    command,
                    surface,
                    submitted,
                    None,
                    |s, name| s.set_memory_mode(name, lowmem),
                );
            }
            CommandRoute::Select => {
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
            CommandRoute::PauseOrResume => {
                self.dispatch_pause_or_resume(request, command);
            }
            CommandRoute::StopScript => {
                self.dispatch_stop_script(request, command, targets, surface, submitted);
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
            CommandRoute::DeleteProfile => {
                self.dispatch_delete_profile(request, command, surface, submitted);
            }
            CommandRoute::SetGuardian => {
                let edit = self.commands.guardian.take();
                self.dispatch_form_setting(
                    request,
                    command,
                    surface,
                    submitted,
                    Some("settings: "),
                    |s, name| match edit.as_ref().map(|edit| &edit.0) {
                        Some(GuardianEditKind::Fields {
                            random_events,
                            lamp_skill,
                            lamp_auto,
                        }) => s.set_random_settings(name, *random_events, lamp_skill, *lamp_auto),
                        Some(GuardianEditKind::Policy { event, policy }) => {
                            s.set_random_event_policy(name, event, *policy)
                        }
                        None => Err("random: nothing staged".to_string()),
                    },
                );
            }
            CommandRoute::SetSurvival => {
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
            CommandRoute::SetRaster(raster) => {
                let names = self.admitted_names(request);
                for name in &names {
                    let result = self.set_profile_raster(name, raster);
                    self.optional_write(request, command, name, result, submitted);
                }
                self.release_names(names);
            }
            CommandRoute::SkipTutorial => {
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
            CommandRoute::SetWorld(world) => {
                let names = self.admitted_names(request);
                for name in &names {
                    let applied = self.set_world_preference(name, world);
                    self.settle_member(request, command, name, applied, submitted);
                }
                self.release_names(names);
            }
            CommandRoute::Quit => {
                let names = self.admitted_names(request);
                self.quit(request, &names);
                self.release_names(names);
            }
            CommandRoute::SwitchWorld(world) => {
                let names = self.admitted_names(request);
                for name in &names {
                    let applied = self.begin_world_switch(request, name, world);
                    self.settle_member(request, command, name, applied, submitted);
                }
                self.release_names(names);
            }
            CommandRoute::SetRenderAll(all) => {
                let applied = if application_admitted {
                    self.set_capacity_render(if all {
                        crate::capacity::RenderPolicyLabel::RenderAll
                    } else {
                        crate::capacity::RenderPolicyLabel::OnlySelected
                    });
                    Applied::Done
                } else {
                    Applied::NotAdmitted
                };
                self.settle_app(request, command, applied, submitted);
            }
        }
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
            // Today's toggle: Resume when Paused, otherwise Pause (the run
            // owner settles a Pause with no running script as skipped).
            let paused = self
                .play
                .as_ref()
                .is_some_and(|play| play.script_state(name) == script::RunState::Paused);
            let applies = (command == OperatorCommand::ResumeScript) == paused;
            if applies {
                let op = self.toggle_pause(name);
                self.own_member(request, command, name, op);
            } else {
                let reason = if command == OperatorCommand::PauseScript {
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

    pub(super) fn dispatch_stop_script<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        targets: Targets<'_>,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let mut names = self.admitted_names(request);
        if !matches!(targets, Targets::Everyone) {
            self.cancel_waiting_starts(request, command, &mut names, surface, submitted);
        }
        match (targets, names.as_slice()) {
            // One member: today's single Stop, which settles when the run
            // owner reports the slot idle.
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
