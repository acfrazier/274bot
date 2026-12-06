//! Bulk reporting of scripted rows: how one member's outcome becomes a
//! bulk row, and the operator's words for a skip reason.

use super::*;

pub(super) fn broadcast_script_result(
    names: &[String],
    applied: Applied,
) -> Vec<(String, Applied)> {
    names
        .iter()
        .map(|name| (name.clone(), duplicate_applied(&applied)))
        .collect()
}

fn duplicate_applied(applied: &Applied) -> Applied {
    match applied {
        Applied::Done => Applied::Done,
        Applied::Skipped(reason) => Applied::Skipped(*reason),
        Applied::Rejected(reason, detail) => Applied::Rejected(*reason, detail.clone()),
        Applied::Failed(reason, detail) => Applied::Failed(*reason, detail.clone()),
        Applied::Operation(operation) => Applied::Operation(*operation),
        Applied::Later => Applied::Later,
        Applied::NotAdmitted => Applied::NotAdmitted,
    }
}

pub(super) fn bulk_outcome(applied: &Applied) -> crate::BulkOutcome {
    match applied {
        Applied::Done => crate::BulkOutcome::DONE,
        Applied::Skipped(reason) => crate::BulkOutcome::skipped(skip_label(*reason)),
        Applied::Rejected(_, detail) | Applied::Failed(_, detail) => {
            crate::BulkOutcome::failed(detail.as_deref().unwrap_or("command failed"))
        }
        Applied::Operation(_) | Applied::Later => crate::BulkOutcome::PENDING,
        Applied::NotAdmitted => crate::BulkOutcome::skipped("not admitted"),
    }
}

/// The operator's words for a skip reason: the command seam files them
/// under a bulk row, and the staging seam names them after a skip.
pub(in crate::session) fn skip_label(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::NoScript => "no script",
        SkipReason::NoRunningScript => "no running script",
        SkipReason::AlreadyActive => "already active",
        SkipReason::AlreadyStopping => "already stopping",
        SkipReason::AlreadyLoggedIn => "already logged in",
        SkipReason::AlreadyLoggingIn => "already logging in",
        SkipReason::NotLoggedIn => "not logged in",
        SkipReason::NotLoaded => "not loaded",
        SkipReason::NotReady => "not ready",
        profile => profile_skip_label(profile),
    }
}

/// The profile-scoped skip reasons.
fn profile_skip_label(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::ProfileUnavailable => "profile unavailable",
        SkipReason::ProfileSaving => "profile still saving",
        SkipReason::ScriptActive => "script active",
        SkipReason::WalkExcluded => "walk excluded",
        SkipReason::NothingSelected => "nothing selected",
        SkipReason::DecisionStaged => "decision staged",
        SkipReason::AlreadyOnWorld => "already on this world",
        // The run-scoped reasons above never reach here.
        SkipReason::NoScript
        | SkipReason::NoRunningScript
        | SkipReason::AlreadyActive
        | SkipReason::AlreadyStopping
        | SkipReason::AlreadyLoggedIn
        | SkipReason::AlreadyLoggingIn
        | SkipReason::NotLoggedIn
        | SkipReason::NotLoaded
        | SkipReason::NotReady => "not ready",
    }
}

pub(super) fn marked_assignment_label(row: ScriptRow) -> Option<(&'static str, &'static str)> {
    match row {
        ScriptRow::Assign => Some(("Assign marked", "assigned")),
        ScriptRow::AssignAndRestart => Some(("Assign & restart marked", "restarted")),
        _ => None,
    }
}
