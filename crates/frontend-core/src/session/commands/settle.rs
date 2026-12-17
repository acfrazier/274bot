//! Settlement of command members: the application member, brief rows,
//! marked Log in/out, Quit, and the world preference.

use super::*;
use crate::command::SessionCommand;

impl<Io> OperatorSession<Io> {
    /// Settle the application member of `request` as `applied` says.
    pub(in crate::session) fn settle_app(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        applied: Applied,
        submitted: &mut Submitted,
    ) {
        let terminal = match applied {
            Applied::NotAdmitted => return,
            Applied::Operation(op) => {
                submitted.operation = Some(op);
                self.commands.app_owned.push((request, command, op));
                return;
            }
            Applied::Later => return,
            Applied::Done => (Settlement::Completed(Completion::Done), None),
            Applied::Skipped(reason) => (Settlement::Completed(Completion::Skipped(reason)), None),
            Applied::Rejected(rejection, detail) => (
                Settlement::Failed(CommandFailure::Rejected(rejection)),
                detail,
            ),
            Applied::Failed(kind, detail) => {
                (Settlement::Failed(CommandFailure::Failed(kind)), detail)
            }
        };
        self.settle_brief(
            request,
            Subject::Application,
            terminal.0,
            terminal.1.as_deref(),
        );
    }

    /// Settle a member with the one short line the command book keeps and
    /// the front ends show. A detail longer than one line (or with a line
    /// break) is cut to its first line with the log pointer, and its whole
    /// text is written to the log once, for the bot it belongs to
    /// ([`crate::Brief::from_text`]). A detail that already is one short line
    /// (a walk refusal's published brief) passes through unchanged and logs
    /// nothing.
    pub(in crate::session) fn settle_brief(
        &mut self,
        request: RequestId,
        subject: Subject,
        terminal: Settlement<Completion, CommandFailure>,
        detail: Option<&str>,
    ) {
        let line = detail.map(|text| {
            let brief = crate::Brief::from_text(text);
            let slot = match subject {
                Subject::Profile(identity) if brief.has_detail() => {
                    Some(self.name_for_identity(identity))
                }
                _ => None,
            };
            brief.publish(&crate::LogTarget::command(slot.as_deref()))
        });
        let _ = self
            .commands
            .book
            .settle(request, subject, terminal, line.as_deref());
    }

    /// Stop's half for a member whose Start still waits for its permit or
    /// its preparation: the coordinator cancels that Start (it never runs
    /// later, and its own command settles cancelled), and the member
    /// settles done here. A member with a live script stays in `names`
    /// for the host stop.
    pub(super) fn cancel_waiting_starts<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        names: &mut Vec<String>,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let mut models = surface.models();
        let Some(scripts) = models.scripts.as_deref_mut() else {
            return;
        };
        let mut cancelled_any = false;
        let mut index = 0;
        while index < names.len() {
            let name = &names[index];
            let idle = self.play.as_ref().is_none_or(|play| {
                matches!(
                    play.script_state(name),
                    script::RunState::Idle | script::RunState::Error
                )
            });
            if scripts.cancel_queued_as(name, "cancelled") {
                cancelled_any = true;
                if idle {
                    let name = names.remove(index);
                    self.settle_member(request, command, &name, Applied::Done, submitted);
                    continue;
                }
            }
            index += 1;
        }
        if cancelled_any {
            scripts.publish_start_places(self);
        }
    }

    /// Settle `name`'s member of `request` as `applied` says.
    pub(in crate::session) fn settle_member(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        name: &str,
        applied: Applied,
        submitted: &mut Submitted,
    ) {
        let (terminal, detail) = match applied {
            Applied::NotAdmitted | Applied::Later => return,
            Applied::Operation(op) => {
                submitted.operation = Some(op);
                self.own_member(request, command, name, op);
                return;
            }
            Applied::Done => (Settlement::Completed(Completion::Done), None),
            Applied::Skipped(reason) => (Settlement::Completed(Completion::Skipped(reason)), None),
            Applied::Rejected(rejection, detail) => (
                Settlement::Failed(CommandFailure::Rejected(rejection)),
                detail,
            ),
            Applied::Failed(kind, detail) => {
                (Settlement::Failed(CommandFailure::Failed(kind)), detail)
            }
        };
        self.settle_name(request, name, terminal, detail.as_deref());
    }

    /// Settle a member the owner's result reports later (a model that
    /// holds the request id: a catalog import, a map demand, a reload).
    pub(crate) fn settle_later(
        &mut self,
        request: RequestId,
        subject: Subject,
        terminal: Settlement<Completion, CommandFailure>,
        detail: Option<&str>,
    ) {
        self.settle_brief(request, subject, terminal, detail);
    }

    /// The marks whose profile is gone, as the bulk report's skipped rows.
    pub(super) fn gone_marks(&self, marks: Option<&crate::MarkedSelection>) -> Vec<crate::BulkRow> {
        let Some(marks) = marks else {
            return Vec::new();
        };
        let rows = crate::selection::profile_rows(self);
        marks
            .iter()
            .filter(|identity| !row_holds(&rows, identity))
            .map(|identity| {
                crate::BulkRow::new(
                    format!("profile#{}", identity.raw()),
                    crate::BulkOutcome::skipped("profile unavailable"),
                )
            })
            .collect()
    }

    /// Log in the marked profiles (the Fleet window's *Log in marked*):
    /// one already logged in or logging in is skipped with its reason; one
    /// not loaded yet is loaded first. The per-row report goes to
    /// [`Submitted::bulk`].
    pub(super) fn login_marked<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let planned = self.planned_marks();
        let mut rows = match planned.as_ref() {
            Some(marks) => self.gone_marks(Some(marks)),
            None => self.gone_marks(surface.models().marks()),
        };
        let mut eligible = Vec::new();
        for name in self.admitted_names(request) {
            self.settle_login_row(request, name, surface, &mut rows, submitted, &mut eligible);
        }
        if !eligible.is_empty() {
            submitted.operation = Some(self.login_members(&eligible, surface));
            rows.extend(done_rows(eligible));
        }
        submitted.set_bulk(crate::bulk::BulkReport::new(
            "Log in marked",
            "logging in",
            rows,
            None,
        ));
    }

    fn settle_login_row<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        name: String,
        surface: &mut S,
        rows: &mut Vec<crate::BulkRow>,
        submitted: &mut Submitted,
        eligible: &mut Vec<String>,
    ) {
        use crate::views::Phase;
        let phase = self.fleet_view().row(&name).map(|row| row.phase());
        let member = self.members().contains(&name);
        let skip = match phase.filter(|_| member) {
            Some(Phase::Ready) => Some((SkipReason::AlreadyLoggedIn, "already logged in")),
            Some(
                Phase::Preparing
                | Phase::Waiting
                | Phase::Queued
                | Phase::Connecting
                | Phase::Loading,
            ) => Some((SkipReason::AlreadyLoggingIn, "already logging in")),
            _ => None,
        };
        match skip {
            Some((reason, text)) => {
                rows.push(crate::BulkRow::new(
                    &name,
                    crate::BulkOutcome::skipped(text),
                ));
                self.settle_member(
                    request,
                    OperatorCommand::Session(SessionCommand::Login),
                    &name,
                    Applied::Skipped(reason),
                    submitted,
                );
            }
            None => {
                if !member {
                    let op = self.operations.open(crate::operations::ActionKind::Load);
                    self.load_member(op, &name, surface);
                }
                eligible.push(name);
            }
        }
    }

    /// Log out the marked profiles that are logged in or logging in (the
    /// Fleet window's *Log out marked*); a queued Start of each is dropped
    /// with the logout. The per-row report goes to [`Submitted::bulk`].
    pub(super) fn logout_marked<S: SlotSurface<Io = Io>>(
        &mut self,
        request: RequestId,
        surface: &mut S,
        submitted: &mut Submitted,
    ) {
        let planned = self.planned_marks();
        let mut rows = match planned.as_ref() {
            Some(marks) => self.gone_marks(Some(marks)),
            None => self.gone_marks(surface.models().marks()),
        };
        let mut eligible = Vec::new();
        for name in self.admitted_names(request) {
            self.settle_logout_row(request, name, &mut rows, submitted, &mut eligible);
        }
        if !eligible.is_empty() {
            self.cancel_queued_logouts(surface, &eligible);
            submitted.operation = Some(self.logout_members(&eligible));
            rows.extend(done_rows(eligible));
        }
        submitted.set_bulk(crate::bulk::BulkReport::new(
            "Log out marked",
            "logging out",
            rows,
            None,
        ));
    }

    fn settle_logout_row(
        &mut self,
        request: RequestId,
        name: String,
        rows: &mut Vec<crate::BulkRow>,
        submitted: &mut Submitted,
        eligible: &mut Vec<String>,
    ) {
        use crate::bot_projection::LogoutEligibility;
        let member = self.members().contains(&name);
        let logout = self
            .fleet_view()
            .row(&name)
            .filter(|_| member)
            .map(|row| row.logout_eligibility())
            .unwrap_or(LogoutEligibility::NotLoggedIn);
        if logout.eligible() {
            eligible.push(name);
        } else {
            rows.push(crate::BulkRow::new(
                &name,
                crate::BulkOutcome::skipped(LogoutEligibility::REFUSAL),
            ));
            let skipped = Applied::Skipped(SkipReason::NotLoggedIn);
            self.settle_member(
                request,
                OperatorCommand::Session(SessionCommand::Logout),
                &name,
                skipped,
                submitted,
            );
        }
    }

    fn cancel_queued_logouts<S: SlotSurface<Io = Io>>(
        &mut self,
        surface: &mut S,
        eligible: &[String],
    ) {
        if let Some(scripts) = surface.models().scripts.as_deref_mut() {
            for name in eligible {
                scripts.cancel_queued_as(name, "logged out");
            }
            scripts.publish_start_places(self);
        }
    }

    /// Quit: shut every member's slot down and close the play session.
    /// Each member completes when its slot retires (`slot_retired`); a
    /// member with no slot left already has nothing to retire.
    pub(super) fn quit(&mut self, request: RequestId, names: &[String]) {
        let mut slots = Vec::with_capacity(names.len());
        for name in names {
            match self.play.as_ref().and_then(|play| play.arm(name)) {
                Some(arm) => {
                    self.post(name, &arm, Intent::ProcessShutdown);
                    slots.push(arm.slot());
                }
                None => {
                    self.settle_name(request, name, Settlement::Completed(Completion::Done), None)
                }
            }
        }
        self.close_play();
        for slot in slots {
            self.commands.book.slot_retired(slot);
        }
    }

    /// Persist `name`'s world preference for its next handshake (the
    /// profile form's world field), mirrored onto a running slot's arm.
    pub(in crate::session) fn set_world_preference(
        &mut self,
        name: &str,
        world: api::lifecycle::WorldChoice,
    ) -> Applied {
        let Some(vault) = self.vault.as_ref() else {
            return Applied::Rejected(Rejection::NoHost, Some("world: vault locked".into()));
        };
        let Some(mut profile) = vault.get(name).cloned() else {
            return Applied::Rejected(
                Rejection::UnknownProfile,
                Some(format!("world: no profile {name}")),
            );
        };
        let world = match world {
            api::lifecycle::WorldChoice::Automatic => None,
            api::lifecycle::WorldChoice::World(number) => Some(number),
        };
        if profile.settings.world == world {
            return Applied::Done;
        }
        profile.settings.world = world;
        match self.save_profile(profile, crate::session::ArmMirror::remember(None), "world") {
            Ok(op) => Applied::Operation(op),
            Err(reason) => Applied::Rejected(rejection(&reason), Some(reason)),
        }
    }

    /// Settle a profile-form write: its operation's outcome, or its refusal.
    pub(super) fn settle_form_write(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        result: Result<OperationId, String>,
        submitted: &mut Submitted,
    ) {
        if command.subject() == SubjectKind::Application {
            match result {
                Ok(op) => {
                    submitted.operation = Some(op);
                    self.commands.app_owned.push((request, command, op));
                }
                Err(reason) => {
                    let terminal = Settlement::Failed(CommandFailure::Rejected(rejection(&reason)));
                    self.settle_brief(request, Subject::Application, terminal, Some(&reason));
                }
            }
            return;
        }
        submitted.operation = result.as_ref().ok().copied().or(submitted.operation);
        let names = std::mem::take(&mut self.commands.names);
        if let Some(name) = names.first() {
            self.owner_result(request, command, name, result);
        }
        self.commands.names = names;
    }

    /// A write that may have nothing to do (an unknown profile, an
    /// unchanged value): `Ok(None)` completes the member at once.
    pub(super) fn optional_write(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        name: &str,
        result: Result<Option<OperationId>, String>,
        submitted: &mut Submitted,
    ) {
        match result {
            Ok(Some(op)) => {
                submitted.operation = Some(op);
                self.own_member(request, command, name, op);
            }
            Ok(None) => {
                self.settle_name(request, name, Settlement::Completed(Completion::Done), None)
            }
            Err(reason) => self.owner_result(request, command, name, Err(reason)),
        }
    }
}

fn row_holds(
    rows: &[(String, crate::selection::ProfileIdentity)],
    identity: &crate::selection::ProfileIdentity,
) -> bool {
    rows.iter().any(|(_, id)| id == identity)
}

fn done_rows(names: impl IntoIterator<Item = String>) -> Vec<crate::BulkRow> {
    names
        .into_iter()
        .map(|name| crate::BulkRow::new(name, crate::BulkOutcome::DONE))
        .collect()
}
