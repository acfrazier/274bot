//! The bounded command history and its settlement protocol: opening commands,
//! recording posts and resolutions, applying slot events and mailbox
//! snapshots, and filing settled reports.

use std::collections::VecDeque;

use api::identity::{Cancellation, Event, RequestId, RequestNamespace, Scope, Settlement, SlotKey};
use api::lifecycle::{
    IntentGeneration, IntentSnapshot, MailboxError, ParkReason, PostReceipt, SessionEventOut,
};
use api::process_condition::{
    ConditionId, ProcessCapability, ProcessConditions, UnavailableTerminal,
};

use super::kinds::{OperatorCommand, Settles, Subject, SubjectKind};
use super::reports::{
    CommandError, CommandFailure, CommandReport, Completion, FailureKind, LoginAttempt,
    MemberReport, MemberState, Pending, SkipReason, Stage,
};

/// Settled reports kept for inspection. A report with a pending member is never evicted.
pub const SETTLED_REPORT_CAP: usize = 64;

/// Evicted member lists kept for reuse.
const SPARE_MEMBER_LISTS: usize = 4;

/// The bounded command history and its settlement protocol. Reports with a
/// pending member are kept in the order they opened; once a report's last
/// member settles it joins the settled history, which keeps the
/// [`SETTLED_REPORT_CAP`] most recently settled reports.
#[derive(Debug, Default)]
pub struct CommandBook {
    pending: Vec<CommandReport>,
    settled: VecDeque<CommandReport>,
    /// Member buffers of evicted reports, reused by [`Self::open`] so a
    /// steady stream of commands allocates no member lists.
    spare: Vec<Vec<MemberReport>>,
}

impl CommandBook {
    /// An empty book.
    pub fn new() -> Self {
        Self::default()
    }

    /// Open a command under `request`, minted by the composition's host
    /// `RequestIdMinter`, naming every member at once as `(subject, scope)`.
    /// A member whose command needs a capability a latched condition
    /// affects is refused here (unless the row is retirement-dependent): it
    /// settles at once as `Failed(CommandFailure::Refused)`, keeping the
    /// command identity and scope, and is never Pending. Every other member
    /// is Pending. A refused open changes nothing.
    pub fn open(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        targets: &[(Subject, Scope)],
        conditions: &ProcessConditions,
    ) -> Result<(), CommandError> {
        if request.namespace() != RequestNamespace::Host {
            return Err(CommandError::IsolateRequest(request));
        }
        if self.report(request).is_some() {
            return Err(CommandError::DuplicateRequest(request));
        }
        if targets.is_empty() {
            return Err(CommandError::NoMembers(request));
        }
        check_targets(request, command, targets)?;
        let blocked = if command.retirement_dependent() {
            None
        } else {
            first_block(command.capabilities(), conditions)
        };
        let state = match blocked {
            Some((condition, capability)) => {
                MemberState::Settled(Settlement::Failed(CommandFailure::Refused {
                    condition,
                    capability,
                }))
            }
            None => MemberState::Pending(Pending::Accepted),
        };
        let mut members = self.spare.pop().unwrap_or_default();
        members.extend(targets.iter().map(|&(subject, scope)| MemberReport {
            subject,
            scope,
            stage: Stage::Admitted,
            state: match &state {
                MemberState::Pending(pending) => MemberState::Pending(*pending),
                MemberState::Settled(terminal) => MemberState::Settled(terminal.clone()),
            },
            detail: None,
        }));
        self.pending.push(CommandReport {
            request,
            command,
            members,
        });
        self.file_settled();
        Ok(())
    }

    /// Whether any report still has a pending member.
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// The report for `request`.
    pub fn report(&self, request: RequestId) -> Option<&CommandReport> {
        self.reports().find(|r| r.request == request)
    }

    /// Every retained report: the settled history, oldest settled first,
    /// then the reports with a pending member, in the order they opened.
    pub fn reports(&self) -> impl Iterator<Item = &CommandReport> {
        self.settled.iter().chain(&self.pending)
    }

    /// Whether [`Self::posted`] would record a post of `request`'s intent
    /// row to `slot` for `subject`. An owner that posts the row itself asks
    /// first, so a refused member never reaches the slot's mailbox.
    pub fn may_post(
        &self,
        request: RequestId,
        subject: Subject,
        slot: SlotKey,
    ) -> Result<(), CommandError> {
        self.postable(request, subject, slot).map(|_| ())
    }

    /// Record that `subject`'s intent row for `request` was posted to `slot`,
    /// superseding the older pending commands this one replaces
    /// ([`OperatorCommand::supersedes`]). Only a pending, accepted member can
    /// be posted, once, to the slot it was admitted on; anything else is
    /// refused and changes nothing.
    pub fn posted(
        &mut self,
        request: RequestId,
        subject: Subject,
        slot: SlotKey,
        receipt: PostReceipt,
    ) -> Result<(), CommandError> {
        let command = self.postable(request, subject, slot)?;
        if let Some(member) = self.pending_member_mut(request, subject) {
            member.state = MemberState::Pending(Pending::Posted {
                slot,
                generation: receipt.generation(),
            });
        }
        for older in self.pending.iter_mut().filter(|r| r.request != request) {
            if !command.supersedes(older.command) {
                continue;
            }
            for member in older.members.iter_mut().filter(|m| m.subject == subject) {
                if matches!(member.state, MemberState::Pending(_)) {
                    member.state =
                        MemberState::Settled(Settlement::Cancelled(Cancellation::Superseded));
                    // Results name what took the member over.
                    member.detail = command.took_over_words().map(Box::from);
                }
            }
        }
        self.file_settled();
        Ok(())
    }

    /// The slot's mailbox refused the member's row; the mailbox changes nothing.
    /// A closed slot lifetime (`MailboxError::Closed`) invalidates the member's
    /// scope, except that a retirement-dependent member stays pending until the
    /// slot retires ([`Self::slot_retired`]). An exhausted generation fails the
    /// member with `IntentExhausted`. Nothing supersedes anything: the row was
    /// never posted.
    pub fn post_refused(
        &mut self,
        request: RequestId,
        subject: Subject,
        slot: SlotKey,
        error: MailboxError,
    ) -> Result<(), CommandError> {
        let command = self.postable(request, subject, slot)?;
        let terminal = match error {
            MailboxError::Closed if command.retirement_dependent() => return Ok(()),
            MailboxError::Closed => Settlement::Cancelled(Cancellation::ScopeInvalidated),
            MailboxError::Exhausted(_) => {
                Settlement::Failed(CommandFailure::Failed(FailureKind::IntentExhausted))
            }
        };
        if let Some(member) = self.pending_member_mut(request, subject) {
            member.state = MemberState::Settled(terminal);
        }
        self.file_settled();
        Ok(())
    }

    /// The slot owner resolved the handshake address of login `attempt`, which
    /// it read on `slot`. Pending login-wanting members posted to `slot` at or
    /// before the attempt's generation skip name resolution
    /// ([`Stage::AddressResolved`]) while that attempt stays current; later
    /// posts still need it. An attempt the mailbox already replaced changes
    /// nothing. Returns how many members moved.
    pub fn address_resolved(
        &mut self,
        slot: SlotKey,
        attempt: LoginAttempt,
        snapshot: &IntentSnapshot,
    ) -> usize {
        if !attempt.is_current(snapshot) {
            return 0;
        }
        let through = attempt.command().generation();
        let mut moved = 0;
        for report in self.pending.iter_mut().filter(|r| r.command.wants_login()) {
            for member in &mut report.members {
                if let MemberState::Pending(Pending::Posted {
                    slot: posted,
                    generation,
                }) = member.state
                {
                    if posted == slot && generation <= through && member.stage == Stage::Admitted {
                        member.stage = Stage::AddressResolved(attempt);
                        moved += 1;
                    }
                }
            }
        }
        moved
    }

    /// The preparation job finished and the durable writer holds the row
    /// ([`Stage::Prepared`]), so the member no longer needs the background
    /// service. Only a pending, unprepared member of a row with a preparation
    /// phase ([`OperatorCommand::prepares`]) accepts this; anything else is
    /// refused and changes nothing. The writer's own terminal still settles it.
    pub fn prepared(&mut self, request: RequestId, subject: Subject) -> Result<(), CommandError> {
        let report = self
            .report(request)
            .ok_or(CommandError::UnknownRequest(request))?;
        if !report.command.prepares() {
            return Err(CommandError::NoPreparation(request));
        }
        let member = self.locate_pending(request, subject)?;
        if member.stage == Stage::Prepared {
            return Err(CommandError::AlreadyPrepared { request, subject });
        }
        member.stage = Stage::Prepared;
        Ok(())
    }

    /// Apply one slot-scoped session event; returns how many members settled.
    ///
    /// - `IntentApplied { generation }` completes pending members posted to the
    ///   slot at `generation` or earlier; a later post is untouched.
    /// - `Unavailable { capability, condition }` fails the pending,
    ///   non-retirement members admitted on the slot whose current stage needs
    ///   `capability`. A `NameResolution` loss first revokes the resolved stage
    ///   ([`Stage::AddressResolved`]) of the slot's login-wanting members.
    ///   Retirement-dependent members stay pending.
    /// - Every other event settles nothing: a session end is not a command's end.
    pub fn observe(&mut self, event: &Event<SessionEventOut>) -> usize {
        let Some(slot) = event.scope().slot() else {
            return 0;
        };
        let settled = match *event.payload() {
            SessionEventOut::IntentApplied { generation } => self.applied(slot, generation),
            SessionEventOut::Unavailable {
                capability,
                condition,
            } => self.unavailable_on(slot, capability, condition),
            _ => 0,
        };
        self.file_settled();
        settled
    }

    /// Why a login the slot no longer wants was withdrawn, in the operator's
    /// words, from the snapshot's park reason alone. A logout row this book did
    /// not post reads as requested and names no command: Remove logs the bot
    /// out first, and the row may still be under way. `None` when no cause is
    /// named, and for a world error, which fails the member instead.
    pub(crate) const fn withdrawn_words(reason: Option<ParkReason>) -> Option<&'static str> {
        match reason {
            Some(ParkReason::RepeatGuard) => {
                Some("the automatic login guard stopped repeated logins")
            }
            Some(ParkReason::OperatorLogout) => Some("a logout was requested"),
            Some(ParkReason::PersistedLogout) => Some("the bot is set to stay logged out"),
            Some(ParkReason::NoIntent | ParkReason::WorldError | ParkReason::ServerRefusal)
            | None => None,
        }
    }

    /// The terminal a withdrawn login member settles with, from the snapshot's
    /// park reason alone: a world error or a server refusal fails the member,
    /// any other latch or withdrawal cancels it as superseded.
    fn withdrawn_terminal(reason: Option<ParkReason>) -> Settlement<Completion, CommandFailure> {
        match reason {
            Some(ParkReason::WorldError) => {
                Settlement::Failed(CommandFailure::Failed(FailureKind::WorldRejected))
            }
            Some(ParkReason::ServerRefusal) => {
                Settlement::Failed(CommandFailure::Failed(FailureKind::LoginFailed))
            }
            _ => Settlement::Cancelled(Cancellation::Superseded),
        }
    }

    /// The operator-facing detail of a withdrawn login: a server refusal's
    /// explanation when the hold names one, otherwise the park reason's words.
    fn withdrawn_detail(snapshot: &IntentSnapshot) -> Option<&'static str> {
        match snapshot.park_reason() {
            Some(ParkReason::ServerRefusal) => match snapshot.login_hold() {
                Some(api::lifecycle::LoginHold::ServerRefusal(refusal)) => {
                    Some(refusal.explanation())
                }
                _ => None,
            },
            other => Self::withdrawn_words(other),
        }
    }

    /// Apply the slot's mailbox snapshot, read after its events were observed.
    /// First, a pending login-wanting member posted to `slot` whose resolved
    /// attempt the mailbox no longer asks for returns to [`Stage::Admitted`] to
    /// resolve its replacement; it is neither completed nor cancelled. Then a
    /// pending login-wanting member posted to `slot` whose want a later
    /// generation withdrew settles: a world error as `Failed(WorldRejected)`,
    /// a latch or withdrawal as `Cancelled(Superseded)`, with the park reason
    /// as its detail ([`Self::withdrawn_words`]). Other slots are untouched.
    /// Returns how many settled.
    pub fn observe_intent(&mut self, slot: SlotKey, snapshot: &IntentSnapshot) -> usize {
        for report in self.pending.iter_mut().filter(|r| r.command.wants_login()) {
            for member in report.members.iter_mut().filter(|m| m.on_slot(slot)) {
                if let Stage::AddressResolved(attempt) = member.stage {
                    if !attempt.is_current(snapshot) {
                        member.stage = Stage::Admitted;
                    }
                }
            }
        }
        if snapshot.login_wanted() {
            return 0;
        }
        // A row this book posted settled the members it superseded when it
        // was posted; what is left was withdrawn by the slot's own latch or
        // failed by an error hold.
        let detail = Self::withdrawn_detail(snapshot);
        let mut settled = 0;
        for report in self.pending.iter_mut().filter(|r| r.command.wants_login()) {
            for member in &mut report.members {
                if let MemberState::Pending(Pending::Posted {
                    slot: posted,
                    generation,
                }) = member.state
                {
                    if posted == slot && generation < snapshot.generation() {
                        member.state =
                            MemberState::Settled(Self::withdrawn_terminal(snapshot.park_reason()));
                        member.detail = detail.map(Box::from);
                        settled += 1;
                    }
                }
            }
        }
        self.file_settled();
        settled
    }

    /// Settle one member with its owner's terminal (a dispatch result, a
    /// durable receipt, a run-state report, a job terminal). Exactly once:
    /// a second terminal is refused and changes nothing. A condition
    /// terminal is refused here ([`CommandError::ConditionTerminal`]).
    pub fn settle(
        &mut self,
        request: RequestId,
        subject: Subject,
        terminal: Settlement<Completion, CommandFailure>,
        detail: Option<&str>,
    ) -> Result<(), CommandError> {
        if let Settlement::Failed(failure) = &terminal {
            if failure.condition().is_some() {
                return Err(CommandError::ConditionTerminal { request, subject });
            }
        }
        let member = self.locate_pending(request, subject)?;
        member.state = MemberState::Settled(terminal);
        // Store one short line whoever settled; `settle_brief` logs the long form first.
        member.detail = detail.map(|text| Box::from(&*crate::notice_line(text)));
        self.file_settled();
        Ok(())
    }

    /// The slot's lifetime ended (removed or its worker reaped). A withdrawal
    /// whose goal now holds (Log out, Remove, Stop, Quit) completes; Pause and
    /// Resume have no script left to act on; anything else is
    /// `Cancelled(ScopeInvalidated)`. A settled member keeps its terminal.
    /// Returns how many settled.
    pub fn slot_retired(&mut self, slot: SlotKey) -> usize {
        let mut settled = 0;
        for report in &mut self.pending {
            let terminal = match report.command {
                command if command.retirement_dependent() => {
                    Settlement::Completed(Completion::Done)
                }
                OperatorCommand::PauseScript => {
                    Settlement::Completed(Completion::Skipped(SkipReason::NoRunningScript))
                }
                OperatorCommand::ResumeScript => {
                    Settlement::Completed(Completion::Skipped(SkipReason::NoScript))
                }
                _ => Settlement::Cancelled(Cancellation::ScopeInvalidated),
            };
            for member in &mut report.members {
                if matches!(member.state, MemberState::Pending(_)) && member.on_slot(slot) {
                    member.state = MemberState::Settled(terminal.clone());
                    settled += 1;
                }
            }
        }
        self.file_settled();
        settled
    }

    /// Settle every accepted pending member that the latched conditions make
    /// impossible, with one `Failed(Unavailable)` terminal that keeps the
    /// command identity and scope. Impossibility is per member: a condition
    /// fails a member only when its current stage needs an affected capability
    /// ([`OperatorCommand::needs`]). Retirement-dependent members stay pending.
    /// This settles result custody only; it acknowledges no retirement.
    pub fn fail_unavailable(&mut self, conditions: &ProcessConditions) -> usize {
        let mut settled = 0;
        for report in self
            .pending
            .iter_mut()
            .filter(|r| !r.command.retirement_dependent())
        {
            let request = report.request;
            for member in &mut report.members {
                if !matches!(member.state, MemberState::Pending(_)) {
                    continue;
                }
                if let Some((condition, _)) =
                    first_block(report.command.needs(member.stage), conditions)
                {
                    member.state =
                        MemberState::Settled(Settlement::Failed(CommandFailure::Unavailable(
                            UnavailableTerminal::new(condition, request, member.scope),
                        )));
                    settled += 1;
                }
            }
        }
        self.file_settled();
        settled
    }

    /// The latched condition blocking a capability that a pending member's
    /// current stage still needs: what its status shows while a
    /// retirement-dependent command waits.
    pub fn blocked_by(
        &self,
        request: RequestId,
        subject: Subject,
        conditions: &ProcessConditions,
    ) -> Option<ConditionId> {
        let report = self.report(request)?;
        let member = report.member(subject)?;
        member.pending()?;
        first_block(report.command.needs(member.stage), conditions).map(|(condition, _)| condition)
    }

    /// Complete the IntentApplied members posted to `slot` at `generation`
    /// or earlier.
    fn applied(&mut self, slot: SlotKey, generation: IntentGeneration) -> usize {
        let mut settled = 0;
        for report in self
            .pending
            .iter_mut()
            .filter(|r| r.command.settles() == Settles::IntentApplied)
        {
            for member in &mut report.members {
                if let MemberState::Pending(Pending::Posted {
                    slot: posted,
                    generation: at,
                }) = member.state
                {
                    if posted == slot && at <= generation {
                        member.state =
                            MemberState::Settled(Settlement::Completed(Completion::Done));
                        settled += 1;
                    }
                }
            }
        }
        settled
    }

    /// Fail the non-retirement members admitted on `slot` whose stage still
    /// needs `capability`; the owner's need for name resolution revokes
    /// the slot's resolved stages first.
    fn unavailable_on(
        &mut self,
        slot: SlotKey,
        capability: ProcessCapability,
        condition: ConditionId,
    ) -> usize {
        let mut settled = 0;
        for report in self
            .pending
            .iter_mut()
            .filter(|r| !r.command.retirement_dependent())
        {
            let request = report.request;
            for member in report
                .members
                .iter_mut()
                .filter(|m| m.on_slot(slot) && matches!(m.state, MemberState::Pending(_)))
            {
                if capability == ProcessCapability::NameResolution
                    && matches!(member.stage, Stage::AddressResolved(_))
                {
                    member.stage = Stage::Admitted;
                }
                if report.command.needs(member.stage).contains(&capability) {
                    member.state =
                        MemberState::Settled(Settlement::Failed(CommandFailure::Unavailable(
                            UnavailableTerminal::new(condition, request, member.scope),
                        )));
                    settled += 1;
                }
            }
        }
        settled
    }

    /// Check that `subject` of `request` may record its one post on `slot`,
    /// returning the command.
    fn postable(
        &self,
        request: RequestId,
        subject: Subject,
        slot: SlotKey,
    ) -> Result<OperatorCommand, CommandError> {
        let report = self
            .report(request)
            .ok_or(CommandError::UnknownRequest(request))?;
        let command = report.command;
        if command.intent().is_none() {
            return Err(CommandError::NoIntentRow(request));
        }
        let member = report
            .member(subject)
            .ok_or(CommandError::UnknownMember { request, subject })?;
        match member.state {
            MemberState::Settled(_) => Err(CommandError::AlreadySettled { request, subject }),
            MemberState::Pending(Pending::Posted { .. }) => {
                Err(CommandError::AlreadyPosted { request, subject })
            }
            MemberState::Pending(Pending::Accepted) if !member.on_slot(slot) => {
                Err(CommandError::WrongSlot {
                    request,
                    subject,
                    slot,
                })
            }
            MemberState::Pending(Pending::Accepted) => Ok(command),
        }
    }

    /// The pending member `subject` of `request`, or why there is none.
    fn locate_pending(
        &mut self,
        request: RequestId,
        subject: Subject,
    ) -> Result<&mut MemberReport, CommandError> {
        let report = match self.pending.iter_mut().find(|r| r.request == request) {
            Some(report) => report,
            None => self
                .settled
                .iter_mut()
                .find(|r| r.request == request)
                .ok_or(CommandError::UnknownRequest(request))?,
        };
        let member = report.member_mut(subject)?;
        match member.state {
            MemberState::Pending(_) => Ok(member),
            MemberState::Settled(_) => Err(CommandError::AlreadySettled { request, subject }),
        }
    }

    fn pending_member_mut(
        &mut self,
        request: RequestId,
        subject: Subject,
    ) -> Option<&mut MemberReport> {
        self.pending
            .iter_mut()
            .find(|r| r.request == request)?
            .members
            .iter_mut()
            .find(|m| m.subject == subject)
    }

    /// Move every report whose last member just settled into the settled
    /// history (in the order they opened) and evict the oldest settled
    /// reports beyond [`SETTLED_REPORT_CAP`]. Pending reports are never
    /// evicted.
    fn file_settled(&mut self) {
        let mut index = 0;
        while index < self.pending.len() {
            if self.pending[index].is_settled() {
                let report = self.pending.remove(index);
                self.settled.push_back(report);
            } else {
                index += 1;
            }
        }
        while self.settled.len() > SETTLED_REPORT_CAP {
            if let Some(evicted) = self.settled.pop_front() {
                let mut members = evicted.members;
                members.clear();
                if self.spare.len() < SPARE_MEMBER_LISTS {
                    self.spare.push(members);
                }
            }
        }
    }
}

/// Validate the target list before a command opens: every subject must match
/// the row, an application member must be offered in the process scope, and no
/// subject may be named twice.
fn check_targets(
    request: RequestId,
    command: OperatorCommand,
    targets: &[(Subject, Scope)],
) -> Result<(), CommandError> {
    for (index, &(subject, scope)) in targets.iter().enumerate() {
        let application_in_process =
            subject.kind() != SubjectKind::Application || scope == Scope::Process;
        if !command.accepts_subject(subject.kind()) || !application_in_process {
            return Err(CommandError::WrongSubject {
                request,
                subject,
                scope,
            });
        }
        if targets[..index].iter().any(|&(seen, _)| seen == subject) {
            return Err(CommandError::DuplicateMember { request, subject });
        }
    }
    Ok(())
}

/// The first latched condition affecting one of `needs`.
fn first_block(
    needs: &[ProcessCapability],
    conditions: &ProcessConditions,
) -> Option<(ConditionId, ProcessCapability)> {
    for &capability in needs {
        if let Some(condition) = conditions.blocks(capability) {
            return Some((condition.id(), capability));
        }
    }
    None
}
