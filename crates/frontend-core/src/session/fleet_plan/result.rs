//! The one result view a fleet action leaves behind: what it opened, the
//! counts its command's members settle at, and the line that reports them.

use std::fmt::Write as _;

use crate::command::{Completion, MemberReport};
use api::identity::{RequestId, Settlement};

use super::prompt::{cancellation_words, write_names, write_result_part};
use crate::bulk::{BulkOutcome, BulkRow};
use crate::fleet_plan::{
    append_quester_start_disclosures, FleetAction, FleetPlan, FleetResult, ResultCounts,
};
use crate::selection::ProfileIdentity;
use crate::OperatorSession;

impl<Io> OperatorSession<Io> {
    /// After a planned command opened as `request`: keep its result view
    /// (the plan's skips and the profiles gone since the plan included).
    /// `None`: no target remained, so the result is terminal at once.
    pub(in crate::session) fn open_fleet_result(
        &mut self,
        request: Option<RequestId>,
        plan: FleetPlan,
    ) {
        let mut extra = plan.skipped;
        for (identity, name) in &plan.targets {
            let present = self
                .profiles()
                .any(|profile| ProfileIdentity::uid(profile.uid()) == *identity)
                || self.members().iter().any(|member| {
                    member == name && self.profile_identity_or_synthetic(member) == *identity
                });
            if !present {
                extra.push(BulkRow::new(
                    name.as_str(),
                    BulkOutcome::skipped("profile no longer exists"),
                ));
            }
        }
        self.commands.fleet_result = Some(FleetResult {
            request,
            action: plan.action,
            extra,
            quester_start_zones: plan.quester_start_zones,
            text: String::new(),
            settled: false,
            logged: false,
            counts: ResultCounts {
                pending: usize::MAX,
                ..ResultCounts::default()
            },
        });
        self.refresh_fleet_result();
    }

    /// Bring the result view up to date with its command's members: the
    /// text is rebuilt only when a count moved; one Log line when every
    /// member has settled.
    pub(in crate::session) fn refresh_fleet_result(&mut self) {
        let Some(result) = self.commands.fleet_result.as_ref() else {
            return;
        };
        if result.settled {
            return;
        }
        let report = match result.request {
            Some(request) => match self.commands.book().report(request) {
                Some(report) => Some(report),
                None => return,
            },
            None => None,
        };
        let members = report.map_or(&[][..], |report| report.members());
        let counts = result_counts(result, members);
        if counts == result.counts {
            return;
        }
        // Rebuild the text: failures, then cancellations, then skips, then
        // done.
        let action = result.action;
        let groups = self.result_groups(result, members);
        let mut text = result_text(action, &groups, counts.pending);
        append_quester_start_disclosures(&mut text, &result.quester_start_zones);
        let settled = counts.pending == 0;
        let Some(result) = self.commands.fleet_result.as_mut() else {
            return;
        };
        result.counts = counts;
        result.text = text;
        result.settled = settled;
        if settled && !result.logged {
            result.logged = true;
            api::host_log!(
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Info,
                "fleet: {}",
                result.text
            );
        }
    }

    /// The result line's named groups, rebuilt from the command's members.
    fn result_groups(&self, result: &FleetResult, members: &[MemberReport]) -> ResultGroups {
        let mut groups = ResultGroups::default();
        for row in &result.extra {
            let reason = row.outcome().reason().unwrap_or("").to_owned();
            if row.outcome().is_failed() {
                groups.failed.push((row.profile().to_owned(), reason));
            } else {
                groups.skipped.push((row.profile().to_owned(), reason));
            }
        }
        for member in members {
            let crate::command::Subject::Profile(identity) = member.subject() else {
                continue;
            };
            let name = self.name_for_identity(identity);
            match member.terminal() {
                None => {}
                Some(Settlement::Completed(Completion::Done)) => groups.done.push(name),
                Some(Settlement::Completed(other)) => {
                    let why = member
                        .detail()
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("{other:?}"));
                    groups.skipped.push((name, why));
                }
                Some(Settlement::Cancelled(cause)) => {
                    let why = member
                        .detail()
                        .unwrap_or_else(|| cancellation_words(*cause))
                        .to_owned();
                    groups.cancelled.push((name, why));
                }
                Some(other) => {
                    let why = member
                        .detail()
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("{other:?}"));
                    groups.failed.push((name, why));
                }
            }
        }
        groups
    }

    /// The shown member `identity` names, if one is shown.
    fn shown_member_named(&self, identity: ProfileIdentity) -> Option<String> {
        self.members()
            .iter()
            .find(|name| self.profile_identity_or_synthetic(name) == identity)
            .cloned()
    }

    /// The profile name `identity` names now, else its raw number.
    pub(in crate::session) fn name_for_identity(&self, identity: ProfileIdentity) -> String {
        self.profiles()
            .find(|profile| ProfileIdentity::uid(profile.uid()) == identity)
            .map(|profile| profile.username().to_owned())
            .or_else(|| self.shown_member_named(identity))
            .unwrap_or_else(|| format!("profile#{}", identity.raw()))
    }
}

/// The result line's named groups: failures, cancellations, skips and done.
#[derive(Default)]
struct ResultGroups {
    /// The members whose command failed.
    failed: Vec<(String, String)>,
    /// The members whose command was cancelled.
    cancelled: Vec<(String, String)>,
    /// The members whose command was skipped.
    skipped: Vec<(String, String)>,
    /// The members whose command was done.
    done: Vec<String>,
}

/// What the result view counts: the plan's own skips and its command's
/// members, settled or still running.
fn result_counts(result: &FleetResult, members: &[MemberReport]) -> ResultCounts {
    let mut counts = ResultCounts::default();
    for row in &result.extra {
        match row.outcome() {
            outcome if outcome.is_failed() => counts.failed += 1,
            outcome if outcome.is_skipped() => counts.skipped += 1,
            _ => counts.done += 1,
        }
    }
    for member in members {
        match member.terminal() {
            None => counts.pending += 1,
            Some(Settlement::Completed(Completion::Done)) => counts.done += 1,
            Some(Settlement::Completed(_)) => counts.skipped += 1,
            Some(Settlement::Cancelled(_)) => counts.cancelled += 1,
            Some(Settlement::Failed(_)) => counts.failed += 1,
        }
    }
    counts
}

/// The result line: what ran, then the pending count when any member is
/// still running.
fn result_text(action: FleetAction, groups: &ResultGroups, pending: usize) -> String {
    let mut text = String::new();
    let _ = write!(text, "{}: ", action.verb());
    let mut first = true;
    write_result_part(&mut text, &mut first, "failed", &groups.failed);
    write_result_part(&mut text, &mut first, "cancelled", &groups.cancelled);
    write_result_part(&mut text, &mut first, "skipped", &groups.skipped);
    if !groups.done.is_empty() {
        if !first {
            text.push_str("; ");
        }
        first = false;
        let _ = write!(text, "done {}: ", groups.done.len());
        write_names(&mut text, groups.done.iter().map(String::as_str));
    }
    if pending > 0 {
        if !first {
            text.push_str("; ");
        }
        let _ = write!(text, "pending {pending}");
    }
    text
}
