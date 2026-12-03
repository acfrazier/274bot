//! The operator command seam (T3.3; F0 item 5, `command.rs`):
//! [`OperatorSession::submit`] is the one entry point for an operator
//! mutation. The panel, the TUI and [`crate::HeadlessDriver`] all call it,
//! so a headed click and a headless command take the same path.
//!
//! `submit` mints the command identity from the process work service (the
//! composition's one host `RequestIdMinter`), opens the command's report
//! with every member in the [`CommandBook`] under the latched process
//! conditions, dispatches each admitted member to the existing core path,
//! and settles the member as its row says ([`OperatorCommand::settles`]):
//!
//! - `AtDispatch`: at once, from the dispatch result.
//! - `IntentApplied`: the member's slot mailbox receipt is recorded
//!   ([`CommandBook::posted`]) and the slot's `IntentApplied` event settles
//!   it ([`CommandBook::observe`]).
//! - `Owner`: from the owner's report. For the rows that report through the
//!   operation book today (load, remove, script runs, profile writes) that
//!   is the member's operation outcome, read by [`OperatorSession::poll`].
//!
//! Operation reports ([`crate::OperationReport`]) stay what the surfaces
//! show; the command report is the typed, request-correlated record over
//! them.

use std::sync::Arc;
use std::time::Instant;

use api::identity::{Cancellation, RequestId, Scope, Settlement, SlotKey};
use api::lifecycle::{Intent, PostReceipt};
use host_play::SlotArm;
use script::work_admission::{WorkService, WorkStartError};

use super::{OperatorSession, Removal, SAVING};
use crate::command::{
    CommandBook, CommandError, CommandFailure, Completion, FailureKind, OperatorCommand, Rejection,
    Settles, SkipReason, Subject, SubjectKind,
};
use crate::operations::{OperationId, Outcome};
use crate::surface::SlotSurface;

mod desk;
mod dispatch;
mod ownership;
mod profile_dispatch;
mod route;
mod server_roster;
mod settle;
mod staging;
mod types;

pub(super) use desk::CommandDesk;
pub(super) use route::terminal_of;
use route::{classify_command, rejection, CommandRoute};
use server_roster::ServerRosterRow;
pub(crate) use types::StagedProfileWrite;
pub(super) use types::{Applied, NamePool};
pub use types::{GuardianEdit, SubmitError, Submitted, SurvivalEdit, Targets};
use types::{GuardianEditKind, OwnedMember, Post};

impl<Io> OperatorSession<Io> {
    /// Issue `command` for `targets`: the one entry point for an operator
    /// mutation. See the module documentation for how members settle.
    pub fn submit<S: SlotSurface<Io = Io>>(
        &mut self,
        command: OperatorCommand,
        targets: Targets<'_>,
        surface: &mut S,
    ) -> Result<Submitted, SubmitError> {
        self.submit_at(command, targets, Instant::now(), surface)
    }

    /// [`Self::submit`] at `now`: the start of a Remove's clean-logout
    /// window ([`super::SLOT_REMOVE_TIMEOUT`]). This is the command
    /// boundary: a command refused before it becomes an operation logs one
    /// `info` line here, for every front end alike.
    pub fn submit_at<S: SlotSurface<Io = Io>>(
        &mut self,
        command: OperatorCommand,
        targets: Targets<'_>,
        now: Instant,
        surface: &mut S,
    ) -> Result<Submitted, SubmitError> {
        // Target names are scratch for one resolution; none left over from
        // an earlier command may name this refusal's bots.
        let mut names = std::mem::take(&mut self.commands.names);
        self.commands.pool.clear(&mut names);
        self.commands.names = names;
        let submitted = self.submit_unlogged(command, targets, now, surface);
        if let Err(error) = &submitted {
            let bots = self.refused_bots(targets);
            self.record_refusal(command, &bots, &error.to_string());
            if command == OperatorCommand::Quit {
                // A refused Quit has no report to dispatch, but must still
                // retire Play (including workers without a status row).
                self.close_play();
            }
        }
        submitted
    }

    /// How many commands this session has refused before they became
    /// operations. A front end's error line uses it to tell a repeated
    /// refusal (same text, new refusal) from the message already shown.
    pub fn refusals(&self) -> u64 {
        self.commands.refusals
    }

    /// One info line for the members of `request` that were refused, naming
    /// the command, the bots and the reason. A refusal settles a member as
    /// [`CommandFailure::Rejected`] before any operation exists for it. One
    /// line per command, however many bots it refused.
    fn log_refusals(&mut self, request: RequestId, command: OperatorCommand) {
        let Some(report) = self.commands.book.report(request) else {
            return;
        };
        let mut refused: Vec<(String, String)> = Vec::new();
        for member in report.members() {
            let Some(Settlement::Failed(CommandFailure::Rejected(rejection))) = member.terminal()
            else {
                continue;
            };
            let name = match member.subject() {
                Subject::Profile(identity) => self.name_for_identity(identity),
                Subject::Application => "application".to_owned(),
            };
            let reason = match member.detail() {
                Some(detail) => format!("{rejection:?}: {detail}"),
                None => format!("{rejection:?}"),
            };
            refused.push((name, reason));
        }
        let bots = refused
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let reason = match refused.as_slice() {
            [] => return,
            [(_, reason)] => reason.clone(),
            many => many
                .iter()
                .map(|(name, reason)| format!("{name}: {reason}"))
                .collect::<Vec<_>>()
                .join("; "),
        };
        self.record_refusal(command, &bots, &reason);
    }

    /// The bots a refused submission named, for its log line: the names the
    /// caller gave, or the ones the targets resolved to before the refusal.
    fn refused_bots(&self, targets: Targets<'_>) -> String {
        const NO_BOTS: &str = "no bots";
        let joined = |names: &[String]| {
            if names.is_empty() {
                NO_BOTS.to_owned()
            } else {
                names.join(", ")
            }
        };
        match targets {
            Targets::Application => "application".to_owned(),
            Targets::Profile(name) => name.to_owned(),
            Targets::Profiles(names) => joined(names),
            Targets::Selected => self.selected.clone().unwrap_or_else(|| NO_BOTS.to_owned()),
            Targets::Everyone | Targets::Marked | Targets::Plan => joined(&self.commands.names),
        }
    }

    /// Log and count one refused command: the one place a refusal is
    /// written, for a refused submission, for refused members and for a front
    /// end's refusal before it can submit ([`Self::refuse_unsubmitted`]). Never
    /// for `GameInput`, which is staged every frame.
    fn record_refusal(&mut self, command: OperatorCommand, bots: &str, reason: &str) {
        if command == OperatorCommand::GameInput {
            return;
        }
        self.commands.refusals += 1;
        api::host_log!(
            api::hostlog::Category::Lifecycle,
            api::hostlog::Level::Info,
            "command refused: {command:?} on {bots}: {reason}"
        );
    }

    /// A front end refused `command` before it could submit it (a missing
    /// focus, a bot with no card). The refusal logs and counts as every other
    /// refusal does, with the bots it named (`&[]` for none) and the reason
    /// the operator sees.
    pub fn refuse_unsubmitted(&mut self, command: OperatorCommand, bots: &[&str], reason: &str) {
        let bots = if bots.is_empty() {
            "no bots".to_owned()
        } else {
            bots.join(", ")
        };
        self.record_refusal(command, &bots, reason);
    }

    fn submit_unlogged<S: SlotSurface<Io = Io>>(
        &mut self,
        command: OperatorCommand,
        targets: Targets<'_>,
        now: Instant,
        surface: &mut S,
    ) -> Result<Submitted, SubmitError> {
        let command = self.route_paint_control(command, targets, surface);
        // A planned command runs over the plan's frozen marks, never the
        // lent ones.
        let mut plan = if matches!(targets, Targets::Plan) {
            Some(self.take_plan_for(command)?)
        } else {
            None
        };
        if let Some(plan) = plan.as_mut() {
            self.validate_quester_start_zones(plan, surface);
        }
        let targets = if plan.is_some() {
            Targets::Marked
        } else {
            targets
        };
        let resolved = match plan.as_ref() {
            Some(plan) => self.resolve_targets(command, targets, Some(&plan.marks)),
            None => {
                let models = surface.models();
                self.resolve_targets(command, targets, models.marks())
            }
        };
        if let Err(error) = resolved {
            return match plan {
                // Every frozen target is gone: the plan ends here, its
                // result naming each one skipped.
                Some(plan) if matches!(error, SubmitError::NoTarget(_)) => {
                    self.end_emptied_plan(plan, surface)
                }
                // Nothing ran: the plan stays for another try or a Cancel.
                Some(plan) => {
                    self.commands.fleet_plan = Some(plan);
                    Err(error)
                }
                None => Err(error),
            };
        }
        let request = match self.open_command(command) {
            Ok(request) => request,
            Err(error) => {
                if let Some(plan) = plan {
                    self.commands.fleet_plan = Some(plan);
                }
                return Err(error);
            }
        };
        self.commands.planned = plan;
        let mut submitted = Submitted {
            request,
            operation: None,
            removal: None,
            added: 0,
            bulk: None,
            marked: None,
        };
        self.commands.posts.clear();
        self.commands.recording = command.settles() == Settles::IntentApplied;
        let planned = self.commands.planned.is_some();
        if planned {
            let root = self
                .commands
                .planned
                .as_ref()
                .and_then(|plan| plan.catalog_root.clone());
            if let Some(scripts) = surface.models().scripts.as_deref_mut() {
                scripts.set_planned_run(true);
                if root.is_some() {
                    scripts.stage_start_catalog_root(root);
                }
            }
        }
        self.dispatch(command, targets, now, surface, &mut submitted);
        if planned {
            if let Some(scripts) = surface.models().scripts.as_deref_mut() {
                scripts.set_planned_run(false);
            }
        }
        self.commands.recording = false;
        self.record_posts(request, command);
        let ran_plan = self.commands.planned.take();
        if let Some(op) = submitted.operation {
            if command.settles() == Settles::Owner {
                self.own_members(request, command, op);
            }
        }
        debug_assert!(
            command.settles() != Settles::AtDispatch
                || self
                    .commands
                    .book
                    .report(request)
                    .is_none_or(|report| report.members().iter().all(|m| m.pending().is_none())),
            "{command:?} settles at dispatch, and its dispatch left a member pending"
        );
        self.drain_watched();
        self.settle_owned();
        self.log_refusals(request, command);
        if let Some(plan) = ran_plan {
            // A planned Log in can load the first members: with nothing
            // selected, focus the remembered (else first) one, as Load all
            // does. An existing selection is never taken.
            if plan.action() == crate::FleetAction::Login && self.selected.is_none() {
                let hint = self.focus_hint.clone();
                if let Some(name) = super::pick_focus(self.members(), hint.as_deref()) {
                    self.select(&name);
                }
            }
            self.open_fleet_result(Some(request), plan);
        }
        Ok(submitted)
    }

    /// A staged host paint control never dispatches as `ScriptPaintInput`.
    /// When its binding still holds for the one target
    /// ([`OperatorSession::paint_control_refusal`]), the submission becomes
    /// the control's own Pause, Resume or Stop row, with that row's
    /// settlement. A refused binding stays a `ScriptPaintInput`, which
    /// reports why and controls nothing.
    fn route_paint_control<S: SlotSurface<Io = Io>>(
        &self,
        command: OperatorCommand,
        targets: Targets<'_>,
        surface: &mut S,
    ) -> OperatorCommand {
        if command != OperatorCommand::ScriptPaintInput {
            return command;
        }
        let mut models = surface.models();
        let Some(scripts) = models.scripts.as_deref_mut() else {
            return command;
        };
        let Some(activation) = scripts.staged_paint_control() else {
            return command;
        };
        let name = match targets {
            Targets::Profile(name) => Some(name),
            Targets::Selected => self.selected(),
            _ => None,
        };
        let Some(name) = name else {
            return command;
        };
        match self.paint_control_refusal(name, &activation) {
            None => {
                scripts.take_staged_paint_input();
                activation.control.command()
            }
            Some(reason) => {
                scripts.refuse_staged_paint_control(reason);
                command
            }
        }
    }

    /// [`Self::submit`] for a row that never attaches or releases a slot
    /// device (Log out, Stop, Pause/Resume, Select, profile writes, the
    /// application rows), from code that holds no surface. A row that
    /// spawns or removes a slot is refused with
    /// [`SubmitError::NeedsSurface`].
    pub fn submit_detached(
        &mut self,
        command: OperatorCommand,
        targets: Targets<'_>,
    ) -> Result<Submitted, SubmitError> {
        if needs_surface(command) {
            return Err(SubmitError::NeedsSurface(command));
        }
        self.submit_at(
            command,
            targets,
            Instant::now(),
            &mut Detached(std::marker::PhantomData),
        )
    }

    /// Fill `commands.names` and `commands.targets` for `command`.
    fn resolve_targets(
        &mut self,
        command: OperatorCommand,
        targets: Targets<'_>,
        marks: Option<&crate::MarkedSelection>,
    ) -> Result<(), SubmitError> {
        let mut names = std::mem::take(&mut self.commands.names);
        self.commands.pool.clear(&mut names);
        let application_target = matches!(targets, Targets::Application);
        match (command.subject(), targets) {
            (SubjectKind::Application, Targets::Application) => {}
            (SubjectKind::Profile, Targets::Application)
                if command.accepts_subject(SubjectKind::Application) => {}
            (SubjectKind::Application, _) | (SubjectKind::Profile, Targets::Application) => {
                self.commands.names = names;
                return Err(SubmitError::WrongTargets(command));
            }
            (SubjectKind::Profile, Targets::Profile(name)) => {
                self.commands.pool.push(&mut names, name);
            }
            (SubjectKind::Profile, Targets::Profiles(list)) => {
                for name in list {
                    if !names.contains(name) {
                        self.commands.pool.push(&mut names, name);
                    }
                }
            }
            (SubjectKind::Profile, Targets::Selected) => {
                if let Some(name) = self.selected.as_deref() {
                    self.commands.pool.push(&mut names, name);
                }
            }
            (SubjectKind::Profile, Targets::Everyone) => self.everyone(command, &mut names),
            (SubjectKind::Profile, Targets::Marked | Targets::Plan) => {
                if let Some(marks) = marks {
                    for (name, identity) in crate::selection::profile_rows(self) {
                        if marks.contains(identity) && !names.contains(&name) {
                            names.push(name);
                        }
                    }
                    // The saved Load order, as Load all admits them; a
                    // name the order lacks follows by name.
                    names.sort_by(|a, b| {
                        let rank = |name: &str| self.order_rank(name).unwrap_or(usize::MAX);
                        rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
                    });
                }
            }
        }
        let mut targets = std::mem::take(&mut self.commands.targets);
        targets.clear();
        if command.subject() == SubjectKind::Application || application_target {
            targets.push((Subject::Application, Scope::Process));
        } else {
            for name in &names {
                let subject = Subject::Profile(self.profile_identity_or_synthetic(name));
                let scope = self
                    .play
                    .as_ref()
                    .and_then(|play| play.arm(name))
                    .map_or(Scope::Process, |arm| Scope::Slot(arm.slot()));
                targets.push((subject, scope));
            }
        }
        let empty = targets.is_empty();
        self.commands.names = names;
        self.commands.targets = targets;
        if empty {
            return Err(SubmitError::NoTarget(command));
        }
        Ok(())
    }

    /// The members of a row's "all".
    fn everyone(&self, command: OperatorCommand, names: &mut Vec<String>) {
        match command {
            OperatorCommand::Load => {
                for name in self.profile_names() {
                    if !self.fleet.members().contains(&name) && !names.contains(&name) {
                        names.push(name);
                    }
                }
            }
            OperatorCommand::Logout | OperatorCommand::Quit => {
                names.extend(self.fleet.members().iter().cloned());
                if let Some(play) = self.play.as_ref() {
                    for status in play.statuses() {
                        if !names.contains(&status.username) {
                            names.push(status.username);
                        }
                    }
                }
            }
            _ => names.extend(self.fleet.members().iter().cloned()),
        }
    }

    /// Mint the identity and open the report with the resolved members.
    fn open_command(&mut self, command: OperatorCommand) -> Result<RequestId, SubmitError> {
        let shared = WorkService::shared()?;
        let mut service = shared.lock();
        let request = service
            .mint_identity(Scope::Process, None)
            .map_err(|_| SubmitError::IdentityExhausted)?
            .job();
        let conditions = service.conditions();
        self.commands
            .book
            .open(request, command, &self.commands.targets, &conditions)?;
        Ok(request)
    }

    /// A plan none of whose frozen targets remains: nothing runs, a copy
    /// gives back its prepared scope and start hold, and the result is
    /// terminal at once with every target a named skip. The request is
    /// minted for the caller but opens no command record (a record needs
    /// a member).
    fn end_emptied_plan<S: SlotSurface<Io = Io>>(
        &mut self,
        plan: crate::FleetPlan,
        surface: &mut S,
    ) -> Result<Submitted, SubmitError> {
        let request = WorkService::shared()?
            .lock()
            .mint_identity(Scope::Process, None)
            .map_err(|_| SubmitError::IdentityExhausted)?
            .job();
        if plan.action() == crate::FleetAction::CopySettings {
            if let Some(scripts) = surface.models().scripts.as_deref_mut() {
                scripts.cancel_settings_sync();
            }
        }
        self.open_fleet_result(None, plan);
        Ok(Submitted {
            request,
            operation: None,
            removal: None,
            added: 0,
            bulk: None,
            marked: None,
        })
    }

    /// Whether the book admitted the application member of `request` as
    /// Pending (a latched condition did not refuse it at admission).
    pub(super) fn app_admitted(&self, request: RequestId) -> bool {
        self.commands
            .book
            .report(request)
            .and_then(|report| report.member(Subject::Application))
            .is_some_and(|member| member.pending().is_some())
    }

    /// Whether the book admitted `name`'s member as Pending (a member a
    /// latched condition refused is already settled and is not dispatched).
    fn admitted(&self, request: RequestId, name: &str) -> bool {
        let subject = Subject::Profile(self.profile_identity_or_synthetic(name));
        self.commands
            .book
            .report(request)
            .and_then(|report| report.member(subject))
            .is_some_and(|member| member.pending().is_some())
    }

    /// The admitted members of the command being dispatched, in a pooled
    /// list: hand it back with [`Self::release_names`] when the arm is done.
    pub(super) fn admitted_names(&mut self, request: RequestId) -> Vec<String> {
        let mut admitted = self.commands.pool.take_list();
        let names = std::mem::take(&mut self.commands.names);
        for name in &names {
            if self.admitted(request, name) {
                self.commands.pool.push(&mut admitted, name);
            }
        }
        self.commands.names = names;
        admitted
    }

    /// Return a list from [`Self::admitted_names`] to the pool.
    pub(super) fn release_names(&mut self, names: Vec<String>) {
        self.commands.pool.recycle(names);
    }

    /// The poll-time half: slot events, owner outcomes and process
    /// conditions. Costs nothing while no command is pending.
    pub(super) fn settle_commands(&mut self) {
        self.drain_watched();
        self.settle_owned();
        self.advance_world_switches();
        self.commands.settle_log_saves();
        self.settle_pref_writes();
        self.settle_server_roster();
        if !self.commands.book.has_pending() {
            return;
        }
        if let Ok(shared) = WorkService::shared() {
            let service = shared.lock();
            let conditions = service.conditions();
            self.commands.book.fail_unavailable(&conditions);
        }
    }
}

/// Rows whose dispatch attaches, resets or releases a slot device.
const fn needs_surface(command: OperatorCommand) -> bool {
    matches!(
        command,
        OperatorCommand::Load
            | OperatorCommand::Login
            | OperatorCommand::RelogNow
            | OperatorCommand::Remove
            | OperatorCommand::SetDraw(..)
            | OperatorCommand::UnlockVault
            | OperatorCommand::CreateVault
    )
}

/// The surface of [`OperatorSession::submit_detached`]: the rows it admits
/// never reach it.
struct Detached<Io>(std::marker::PhantomData<Io>);

impl<Io> SlotSurface for Detached<Io> {
    type Io = Io;

    fn attach(
        &mut self,
        _name: &str,
        _profile: &mut crate::surface::SpawnProfile<'_>,
        _retained: Option<Io>,
    ) -> crate::surface::SlotAttach<Io> {
        unreachable!("submit_detached refuses every row that attaches a slot")
    }

    fn lifetime_reset(&mut self, _name: &str, _walk_was_armed: bool) {
        unreachable!("submit_detached refuses every row that resets a slot lifetime")
    }

    fn released(&mut self, _name: &str) {
        unreachable!("submit_detached refuses every row that releases a slot")
    }

    /// Detached code lends no models: a row that needs one is refused
    /// with [`Rejection::NoModel`].
    fn models(&mut self) -> crate::models::Models<'_> {
        crate::models::Models::none()
    }

    fn draw_changed(&mut self, _switch: crate::command::DrawSwitch, _on: bool) {
        unreachable!("submit_detached refuses SetDraw")
    }
}
