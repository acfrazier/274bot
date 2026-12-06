//! Members settled by their owner's report: operation outcomes, posted
//! intents and the watched slot events.

use super::*;

impl<Io> OperatorSession<Io> {
    /// Track every admitted member of `request` under `op`.
    pub(super) fn own_members(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        op: OperationId,
    ) {
        let names = std::mem::take(&mut self.commands.names);
        for name in &names {
            self.own_member(request, command, name, op);
        }
        self.commands.names = names;
    }

    pub(super) fn own_member(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        name: &str,
        op: OperationId,
    ) {
        let identity = self.profile_identity_or_synthetic(name);
        self.own_member_as(request, command, name, identity, op);
    }

    /// [`Self::own_member`] for a member whose identity was read before
    /// its dispatch changed the vault (a deleted profile no longer
    /// resolves its name to its identity).
    pub(super) fn own_member_as(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        name: &str,
        identity: crate::selection::ProfileIdentity,
        op: OperationId,
    ) {
        let subject = Subject::Profile(identity);
        let pending = self
            .commands
            .book
            .report(request)
            .and_then(|report| report.member(subject))
            .is_some_and(|member| member.pending().is_some());
        let tracked = self
            .commands
            .owned
            .iter()
            .any(|owned| owned.request == request && owned.subject == subject);
        if pending && !tracked {
            self.commands.owned.push(OwnedMember {
                request,
                command,
                subject,
                name: name.to_string(),
                op,
            });
        }
    }

    /// An owner path that returns its operation or a dispatch refusal.
    pub(super) fn owner_result(
        &mut self,
        request: RequestId,
        command: OperatorCommand,
        name: &str,
        result: Result<OperationId, String>,
    ) {
        match result {
            Ok(op) => self.own_member(request, command, name, op),
            Err(reason) => {
                let terminal = Settlement::Failed(CommandFailure::Rejected(rejection(&reason)));
                self.settle_name(request, name, terminal, Some(&reason));
            }
        }
    }

    pub(super) fn settle_name(
        &mut self,
        request: RequestId,
        name: &str,
        terminal: Settlement<Completion, CommandFailure>,
        detail: Option<&str>,
    ) {
        let subject = Subject::Profile(self.profile_identity_or_synthetic(name));
        // A member already settled by a condition or a slot event keeps
        // its one terminal.
        self.settle_brief(request, subject, terminal, detail);
    }

    /// Record the dispatch's mailbox receipts. A member admitted on its
    /// slot is posted and settles on that slot's `IntentApplied`; a member
    /// whose slot did not exist at admission (the dispatch spawned it)
    /// settles at once, because the post applies synchronously. A member
    /// with no post was not dispatched to a slot: it settles from its
    /// operation outcome instead.
    pub(super) fn record_posts(&mut self, request: RequestId, command: OperatorCommand) {
        if command.settles() != Settles::IntentApplied {
            return;
        }
        let posts = std::mem::take(&mut self.commands.posts);
        for post in &posts {
            let subject = Subject::Profile(self.profile_identity_or_synthetic(&post.name));
            let Some(receipt) = post.receipt else {
                continue;
            };
            let admitted_on_slot = self
                .commands
                .book
                .report(request)
                .and_then(|report| report.member(subject))
                .is_some_and(|member| member.scope() == Scope::Slot(post.slot));
            if admitted_on_slot {
                if self
                    .commands
                    .book
                    .posted(request, subject, post.slot, receipt)
                    .is_ok()
                {
                    if let Some(arm) = self.play.as_ref().and_then(|play| play.arm(&post.name)) {
                        self.commands.watch_arm(arm);
                    }
                }
            } else {
                let _ = self.commands.book.settle(
                    request,
                    subject,
                    Settlement::Completed(Completion::Done),
                    None,
                );
            }
        }
        self.commands.posts = posts;
        // Members with no post settle from their operation outcome.
        let names = std::mem::take(&mut self.commands.names);
        let op = self.operations_last_for(command);
        for name in &names {
            let posted = self.commands.posts.iter().any(|post| &post.name == name);
            if !posted {
                if let Some(op) = op {
                    self.own_member(request, command, name, op);
                }
            }
        }
        self.commands.names = names;
    }

    /// The operation the last dispatch of a mailbox row opened.
    pub(super) fn operations_last_for(&self, command: OperatorCommand) -> Option<OperationId> {
        let action = command.action_kind()?;
        self.operations
            .last()
            .filter(|report| report.action() == action)
            .map(|report| report.id())
    }

    /// Record a mailbox post made by a dispatch (see [`Self::submit`]).
    pub(in crate::session) fn post(&mut self, name: &str, arm: &SlotArm, row: Intent) {
        let receipt = arm.post_intent(row);
        if self.commands.recording {
            self.commands.posts.push(Post {
                name: name.to_string(),
                slot: arm.slot(),
                receipt,
            });
        }
    }

    /// Feed the watched arms' lifecycle events to the book and drop arms
    /// with nothing left to settle. A watched arm that is no longer its
    /// slot's current arm retired its slot. The list is filtered in place
    /// and the slot rows are read in place: a poll with nothing new
    /// allocates nothing, however many relogs wait.
    pub(super) fn drain_watched(&mut self) {
        if self.commands.watched.is_empty() {
            return;
        }
        let mut watched = std::mem::take(&mut self.commands.watched);
        watched.retain(|arm| {
            loop {
                let (event, _) = arm.take_lifecycle_event();
                let Some(event) = event else {
                    break;
                };
                self.commands.book.observe(&event);
            }
            let slot = arm.slot();
            if !play_holds_arm(self.play.as_ref(), arm) {
                self.commands.book.slot_retired(slot);
            }
            reports_hold_slot(self.commands.book.reports(), slot)
        });
        debug_assert!(self.commands.watched.is_empty());
        self.commands.watched = watched;
    }

    /// Settle owner-reported members from their operation outcomes.
    pub(super) fn settle_owned(&mut self) {
        self.settle_app_owned();
        if self.commands.owned.is_empty() {
            return;
        }
        let mut index = 0;
        while index < self.commands.owned.len() {
            let owned = &self.commands.owned[index];
            let still_pending = self
                .commands
                .book
                .report(owned.request)
                .and_then(|report| report.member(owned.subject))
                .is_some_and(|member| member.pending().is_some());
            let settled = match self.operations.get(owned.op) {
                // The operation book keeps a report with a pending member;
                // one gone before this read settled and was evicted.
                None => Some((
                    Settlement::Cancelled(Cancellation::ScopeInvalidated),
                    Some("operation report evicted".to_string()),
                )),
                Some(report) => owned_terminal(owned.command, report, &owned.name),
            };
            match (still_pending, settled) {
                (false, _) => {
                    self.commands.owned.swap_remove(index);
                }
                (true, Some((terminal, detail))) => {
                    let owned = self.commands.owned.swap_remove(index);
                    self.settle_brief(owned.request, owned.subject, terminal, detail.as_deref());
                }
                (true, None) => index += 1,
            }
        }
    }

    /// Settle application members from their operation's (single) outcome.
    pub(super) fn settle_app_owned(&mut self) {
        let mut index = 0;
        while index < self.commands.app_owned.len() {
            let (request, command, op) = self.commands.app_owned[index];
            let settled = match self.operations.get(op) {
                None => Some((
                    Settlement::Cancelled(Cancellation::ScopeInvalidated),
                    Some("operation report evicted".to_string()),
                )),
                Some(report) => app_terminal(command, report),
            };
            match settled {
                Some((terminal, detail)) => {
                    self.commands.app_owned.swap_remove(index);
                    self.settle_brief(request, Subject::Application, terminal, detail.as_deref());
                }
                None => index += 1,
            }
        }
    }
}

fn play_holds_arm(play: Option<&host_play::Play>, arm: &Arc<SlotArm>) -> bool {
    play.is_some_and(|held| held.holds_arm(arm))
}

fn member_waits_post(member: &crate::command::MemberReport, slot: SlotKey) -> bool {
    member.scope() == Scope::Slot(slot)
        && matches!(
            member.pending(),
            Some(crate::command::Pending::Posted { .. })
        )
}

fn reports_hold_slot<'a>(
    reports: impl Iterator<Item = &'a crate::command::CommandReport>,
    slot: SlotKey,
) -> bool {
    for report in reports {
        for member in report.members() {
            if member_waits_post(member, slot) {
                return true;
            }
        }
    }
    false
}

fn owned_terminal(
    command: OperatorCommand,
    report: &crate::operations::OperationReport,
    name: &str,
) -> Option<(Settlement<Completion, CommandFailure>, Option<String>)> {
    let outcome = report.outcome(name)?;
    let terminal = terminal_of(command, outcome)?;
    Some((terminal, outcome.reason().map(str::to_string)))
}

fn app_terminal(
    command: OperatorCommand,
    report: &crate::operations::OperationReport,
) -> Option<(Settlement<Completion, CommandFailure>, Option<String>)> {
    let member = report.members().first()?;
    let terminal = terminal_of(command, member.outcome())?;
    Some((terminal, member.outcome().reason().map(str::to_string)))
}
