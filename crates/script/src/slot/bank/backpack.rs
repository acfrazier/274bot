//! Backpack pacing and the backpack, purge and count comparisons of a bank row.

use super::*;
use crate::bank::ops::{self, TRANSFER_OBSERVED_TICK_LIMIT};
use crate::bank::request::BankPackRow;
use crate::native::{ActionContext, ActionError};
use api::quest_progress::EvidenceStamp;
use api::snapshot::{ItemView, SnapshotView};
use serde_json::{json, Value};

pub(super) fn poll_pace_job(
    job_slot: &mut Job,
    accepted: Option<EvidenceStamp>,
    cx: &ActionContext<'_>,
) -> PollStep {
    let now = cx.evidence();
    let Some(accepted) = accepted else {
        *job_slot = Job::Pace {
            accepted: Some(now),
        };
        return PollStep::Pending;
    };
    if now.run.slot != accepted.run.slot || now.run.run != accepted.run.run {
        // Another run never inherits this pause.
        return PollStep::Ready(Err(ActionError::Cancelled));
    }
    if now.run.session != accepted.run.session {
        // A kept reconnect holds the request: the pause restarts on the new
        // session's own observed ticks.
        *job_slot = Job::Pace {
            accepted: Some(now),
        };
        return PollStep::Pending;
    }
    if now.tick > accepted.tick {
        return PollStep::Ready(Ok(Value::Null));
    }
    *job_slot = Job::Pace {
        accepted: Some(accepted),
    };
    PollStep::Pending
}

pub(super) fn poll_backpack_job(
    job_slot: &mut Job,
    mut wait: BackpackWait,
    cx: &ActionContext<'_>,
) -> PollStep {
    let snapshot = cx.snapshot();
    let tick = cx.evidence().tick;
    let open = snapshot
        .bank_session()
        .is_some_and(|session| session.value.open);
    let started = *wait.started_tick.get_or_insert(tick);
    let expired = tick.saturating_sub(started) >= TRANSFER_OBSERVED_TICK_LIMIT;
    let gate = BackpackGate {
        open,
        expired,
        side_ready: open && snapshot.bank_side_ready(),
    };
    if !wait.matching {
        return poll_before_match(job_slot, wait, tick, gate);
    }
    let matched = gate.side_ready && side_matches(&snapshot, wait.expected.as_deref());
    if matched {
        return PollStep::Ready(Ok(json!(true)));
    }
    backpack_wait_step(
        job_slot,
        wait,
        gate,
        "bank: side backpack did not match the pre-open backpack",
    )
}

/// The bank session and side modal state a backpack wait reads each poll.
#[derive(Clone, Copy)]
struct BackpackGate {
    open: bool,
    expired: bool,
    side_ready: bool,
}

/// The first wait: the side modal is ready and needs no expectation, or it
/// starts the expectation's own observed-tick budget.
fn poll_before_match(
    job_slot: &mut Job,
    mut wait: BackpackWait,
    tick: u64,
    gate: BackpackGate,
) -> PollStep {
    if gate.side_ready {
        if wait.expected.is_none() {
            return PollStep::Ready(Ok(json!(true)));
        }
        // The expectation gets its own observed-tick budget.
        wait.matching = true;
        wait.started_tick = Some(tick);
        *job_slot = Job::Backpack(wait);
        return PollStep::Continue;
    }
    backpack_wait_step(
        job_slot,
        wait,
        gate,
        "bank: side backpack modal did not become ready",
    )
}

/// Keeps the wait while the session is open and its budget lasts; otherwise
/// logs the failure and settles it as false.
fn backpack_wait_step(
    job_slot: &mut Job,
    wait: BackpackWait,
    gate: BackpackGate,
    failure: &str,
) -> PollStep {
    if !gate.open || gate.expired {
        *job_slot = log_then(wait.log, failure.into(), Job::Settled(json!(false)));
        return PollStep::Continue;
    }
    *job_slot = Job::Backpack(wait);
    PollStep::Pending
}

/// True when the side backpack is posted and matches the expected rows.
fn side_matches(snapshot: &SnapshotView<'_>, expected: Option<&[BankPackRow]>) -> bool {
    let Some(expected) = expected else {
        return false;
    };
    let Some(side) = snapshot.bank_side() else {
        return false;
    };
    same_backpack(side.value, expected)
}

/// Posted pack stacks `depositAllExcept(keep)` would bank: a named row whose
/// name is not a keep name, case-insensitively (`bankRules.ts:107-110`).
/// Posted pack stacks `depositAllExcept(keep)` would bank: a named row whose
/// name is not a keep name, case-insensitively (`bankRules.ts:107-110`).
pub(super) fn purge_junk(snapshot: SnapshotView<'_>, keep: &[String]) -> usize {
    snapshot
        .inventory()
        .map_or(0, |pack| count_junk(pack.value, keep))
}

/// The count of rows held (count > 0) whose name is not a keep name.
fn count_junk(rows: &[ItemView], keep: &[String]) -> usize {
    rows.iter()
        .filter(|row| row.count > 0 && is_junk_name(row, keep))
        .count()
}

/// True when a row has a posted name that no keep name matches.
fn is_junk_name(row: &ItemView, keep: &[String]) -> bool {
    row.def
        .name
        .as_deref()
        .is_some_and(|name| !name.is_empty() && !is_kept(name, keep))
}

/// True when some keep name matches `name`, case-insensitively.
fn is_kept(name: &str, keep: &[String]) -> bool {
    keep.iter().any(|kept| ops::same_name(kept, name))
}

/// Held count of every row named `name`, case-insensitively.
/// Held count of every row named `name`, case-insensitively.
pub(super) fn count_named(rows: &[ItemView], name: &str) -> i32 {
    rows.iter()
        .filter(|row| is_named(row, name))
        .fold(0i32, |sum, row| sum.saturating_add(row.count))
}

/// True when a row's posted name is `name`, case-insensitively.
fn is_named(row: &ItemView, name: &str) -> bool {
    row.def
        .name
        .as_deref()
        .is_some_and(|actual| ops::same_name(actual, name))
}

/// Upstream `sameBackpack` (`Bank.ts:25-37`): equal length, and every posted
/// side row has an expected row with the same slot, id and count.
/// Upstream `sameBackpack` (`Bank.ts:25-37`): equal length, and every posted
/// side row has an expected row with the same slot, id and count.
pub(super) fn same_backpack(side: &[ItemView], expected: &[BankPackRow]) -> bool {
    side.len() == expected.len() && side.iter().all(|row| has_expected_row(expected, row))
}

/// True when some expected row has the posted row's slot, id and count.
fn has_expected_row(expected: &[BankPackRow], row: &ItemView) -> bool {
    expected
        .iter()
        .any(|want| want.slot == row.slot && want.id == row.def.id && want.count == row.count)
}
