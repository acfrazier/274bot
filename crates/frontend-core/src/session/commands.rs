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

use crate::command::{
    CatalogCommand, DisplayCommand, MapCommand, PreferencesCommand, ScriptsCommand, SessionCommand,
    VaultCommand,
};
use std::sync::Arc;
use std::time::Instant;

use api::identity::{Cancellation, RequestId, Scope, Settlement, SlotKey};
use api::lifecycle::{Intent, PostReceipt};
use host::SlotArm;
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

/// The one refusal every front end gives a command whose subject holds no
/// model; the shared body of the former per-module `no_model` copies.
pub(in crate::session) fn no_model(what: &str) -> Applied {
    Applied::Rejected(
        Rejection::NoModel,
        Some(format!("{what}: this front end holds none")),
    )
}

impl<Io> OperatorSession<Io> {
    /// Issue `command` for `targets`: the one entry point for an operator
    /// mutation. See the module documentation for how members settle.
    pub fn submit<S: SlotSurface<Io = Io>>(
        &mut self,
        command: OperatorCommand,
        targets: Targets<'_>,
        surface: &mut S,
    ) -> Result<Submitted, SubmitError> {
        self.host_poll_seen = None;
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
        self.host_poll_seen = None;
        let mut names = std::mem::take(&mut self.commands.names);
        self.commands.pool.clear(&mut names);
        self.commands.names = names;
        let submitted = self.submit_unlogged(command, targets, now, surface);
        if let Err(error) = &submitted {
            let bots = self.refused_bots(targets);
            self.record_refusal(command, &bots, &error.to_string());
            if command == OperatorCommand::Session(SessionCommand::Quit) {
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
        if command == OperatorCommand::Map(MapCommand::GameInput) {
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
        let (mut plan, targets) = self.take_submission_plan(command, targets, surface)?;
        let resolved = match plan.as_ref() {
            Some(plan) => self.resolve_targets(command, targets, Some(&plan.marks)),
            None => {
                let models = surface.models();
                self.resolve_targets(command, targets, models.marks())
            }
        };
        if let Err(error) = resolved {
            return self.restore_or_end_plan(plan, error, surface);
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
        let mut submitted = self.begin_submission(command, request, plan.take(), surface);
        self.dispatch(command, targets, now, surface, &mut submitted);
        self.finish_submission(command, request, surface);
        self.settle_after_dispatch(command, request, submitted.operation);
        Ok(submitted)
    }

    /// Take the waiting fleet plan when `targets` names it, validate the
    /// plan's Quester disclosures, and freeze the target set to the plan's
    /// marks. A planned command runs over the plan's frozen marks, never
    /// the lent ones.
    fn take_submission_plan<'a, S: SlotSurface<Io = Io>>(
        &mut self,
        command: OperatorCommand,
        targets: Targets<'a>,
        surface: &mut S,
    ) -> Result<(Option<crate::FleetPlan>, Targets<'a>), SubmitError> {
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
        Ok((plan, targets))
    }

    /// Put a refused submission's plan back for another try or a Cancel;
    /// when every frozen target is gone, end the plan with its report
    /// naming each one skipped.
    fn restore_or_end_plan<S: SlotSurface<Io = Io>>(
        &mut self,
        plan: Option<crate::FleetPlan>,
        error: SubmitError,
        surface: &mut S,
    ) -> Result<Submitted, SubmitError> {
        match plan {
            Some(plan) if matches!(error, SubmitError::NoTarget(_)) => {
                self.end_emptied_plan(plan, surface)
            }
            Some(plan) => {
                self.commands.fleet_plan = Some(plan);
                Err(error)
            }
            None => Err(error),
        }
    }

    /// Open the recording for `request` and stage the planned run's catalog
    /// root when a plan is executing.
    fn begin_submission<S: SlotSurface<Io = Io>>(
        &mut self,
        command: OperatorCommand,
        request: RequestId,
        plan: Option<crate::FleetPlan>,
        surface: &mut S,
    ) -> Submitted {
        self.commands.planned = plan;
        let submitted = Submitted {
            request,
            operation: None,
            removal: None,
            added: 0,
            bulk: None,
            marked: None,
        };
        self.commands.posts.clear();
        self.commands.recording = command.settles() == Settles::IntentApplied;
        if self.commands.planned.is_some() {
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
        submitted
    }

    /// Clear the planned-run script flag after dispatch and record the
    /// command's posts.
    fn finish_submission<S: SlotSurface<Io = Io>>(
        &mut self,
        command: OperatorCommand,
        request: RequestId,
        surface: &mut S,
    ) {
        if self.commands.planned.is_some() {
            if let Some(scripts) = surface.models().scripts.as_deref_mut() {
                scripts.set_planned_run(false);
            }
        }
        self.commands.recording = false;
        self.record_posts(request, command);
    }

    /// Settle the dispatch: own the owner-settled members, drain the
    /// watched slots, settle the owned arms, log the refusals and open the
    /// ran plan's fleet result (focusing a remembered member after a
    /// planned Log in with nothing selected, as Load all does).
    fn settle_after_dispatch(
        &mut self,
        command: OperatorCommand,
        request: RequestId,
        operation: Option<OperationId>,
    ) {
        if let Some(op) = operation {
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
        let ran_plan = self.commands.planned.take();
        if let Some(plan) = ran_plan {
            if plan.action() == crate::FleetAction::Login && self.selected.is_none() {
                let hint = self.focus_hint.clone();
                if let Some(name) = super::pick_focus(self.members(), hint.as_deref()) {
                    self.select(&name);
                }
            }
            self.open_fleet_result(Some(request), plan);
        }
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
        if command
            != OperatorCommand::Scripts(ScriptsCommand::Catalog(CatalogCommand::ScriptPaintInput))
        {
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
        if let Err(error) = self.check_admission(command, targets) {
            self.commands.names = names;
            return Err(error);
        }
        match (command.subject(), targets) {
            (SubjectKind::Profile, Targets::Profile(name)) => {
                self.commands.pool.push(&mut names, name);
            }
            (SubjectKind::Profile, Targets::Profiles(list)) => {
                self.pool_profiles(&mut names, list);
            }
            (SubjectKind::Profile, Targets::Selected) => {
                if let Some(name) = self.selected.as_deref() {
                    self.commands.pool.push(&mut names, name);
                }
            }
            (SubjectKind::Profile, Targets::Everyone) => self.everyone(command, &mut names),
            (SubjectKind::Profile, Targets::Marked | Targets::Plan) => {
                if let Some(marks) = marks {
                    self.pool_marked(&mut names, marks);
                }
            }
            _ => {}
        }
        let mut targets = std::mem::take(&mut self.commands.targets);
        targets.clear();
        self.build_targets(command, application_target, &names, &mut targets);
        let empty = targets.is_empty();
        self.commands.names = names;
        self.commands.targets = targets;
        if empty {
            return Err(SubmitError::NoTarget(command));
        }
        Ok(())
    }

    /// Whether `command`'s subject admits `targets`: an application row
    /// takes the Application target; a profile row takes profile targets,
    /// or the Application target when the command accepts an application
    /// subject.
    fn check_admission(
        &self,
        command: OperatorCommand,
        targets: Targets<'_>,
    ) -> Result<(), SubmitError> {
        match (command.subject(), targets) {
            (SubjectKind::Application, Targets::Application) => {}
            (SubjectKind::Profile, Targets::Application)
                if command.accepts_subject(SubjectKind::Application) => {}
            (SubjectKind::Application, _) | (SubjectKind::Profile, Targets::Application) => {
                return Err(SubmitError::WrongTargets(command));
            }
            _ => {}
        }
        Ok(())
    }

    /// Pool the named profiles of a `Profiles` target, skipping names the
    /// pool already holds.
    fn pool_profiles(&mut self, names: &mut Vec<String>, list: &[String]) {
        for name in list {
            if !names.contains(name) {
                self.commands.pool.push(names, name);
            }
        }
    }

    /// Pool the marked (or plan-frozen) names in the saved Load order: the
    /// order as Load all admits them, then any name the order lacks by
    /// name.
    fn pool_marked(&self, names: &mut Vec<String>, marks: &crate::MarkedSelection) {
        for (name, identity) in crate::selection::profile_rows(self) {
            if marks.contains(identity) && !names.contains(&name) {
                names.push(name);
            }
        }
        names.sort_by(|a, b| {
            (self.order_rank(a).unwrap_or(usize::MAX), a)
                .cmp(&(self.order_rank(b).unwrap_or(usize::MAX), b))
        });
    }

    /// The submission's `(Subject, Scope)` pairs: the application's shared
    /// state, or one entry per resolved member at its running slot's arm
    /// (else the process scope).
    fn build_targets(
        &self,
        command: OperatorCommand,
        application_target: bool,
        names: &[String],
        targets: &mut Vec<(Subject, Scope)>,
    ) {
        if command.subject() == SubjectKind::Application || application_target {
            targets.push((Subject::Application, Scope::Process));
        } else {
            for name in names {
                let subject = Subject::Profile(self.profile_identity_or_synthetic(name));
                let scope = self
                    .play
                    .as_ref()
                    .and_then(|play| play.arm(name))
                    .map_or(Scope::Process, |arm| Scope::Slot(arm.slot()));
                targets.push((subject, scope));
            }
        }
    }

    /// The members of a row's "all".
    fn everyone(&self, command: OperatorCommand, names: &mut Vec<String>) {
        if command == OperatorCommand::Session(SessionCommand::Load) {
            for name in self.profile_names() {
                if !self.fleet.members().contains(&name) && !names.contains(&name) {
                    names.push(name);
                }
            }
            return;
        }
        names.extend(self.fleet.members().iter().cloned());
        if matches!(
            command,
            OperatorCommand::Session(SessionCommand::Logout)
                | OperatorCommand::Session(SessionCommand::Quit)
        ) {
            if let Some(play) = self.play.as_ref() {
                for status in play.statuses() {
                    if !names.contains(&status.username) {
                        names.push(status.username);
                    }
                }
            }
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
        OperatorCommand::Session(SessionCommand::Load)
            | OperatorCommand::Session(SessionCommand::Login)
            | OperatorCommand::Session(SessionCommand::RelogNow)
            | OperatorCommand::Session(SessionCommand::Remove)
            | OperatorCommand::Preferences(PreferencesCommand::Display(DisplayCommand::SetDraw(
                ..
            )))
            | OperatorCommand::Vault(VaultCommand::UnlockVault)
            | OperatorCommand::Vault(VaultCommand::CreateVault)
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
