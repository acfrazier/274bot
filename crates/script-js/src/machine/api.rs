//! Entry points the isolate's JS and seat pumps call.

#[cfg(feature = "test-hooks")]
use serde_json::{json, Value};

use super::cx::Js;
use super::drive::drive;
use super::family::{AbortReason, Handle, Outcome, Take};
#[cfg(feature = "test-hooks")]
use super::host::TEST_STEPS;
use super::host::{Host, HOST, TERMINATED};
use super::pass::{pass, Pass, ReleasedRows, SteppedRows};
use super::row::Row;

/// Drive one live row once (the starting tick for [`Family::KICK_ON_START`]).
pub(crate) fn kick(handle: Handle, js: &mut impl Js) {
    TERMINATED.with(|flag| flag.set(false));
    let mut at = js.queue_len();
    let Some(mut row) = take_row(handle) else {
        return;
    };
    if row.native_kind.is_some() && !row.admitted {
        HOST.with(|host| host.borrow_mut().rows.push(row));
        return;
    }
    let stepping = row.stepping_record();
    HOST.with(|host| host.borrow_mut().stepping.push(stepping));
    let outcome = drive(&mut row, js, &mut at);
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        match outcome {
            // Termination unwinds runMachine before it can park this result.
            Some(Outcome::Aborted(AbortReason::Terminated)) => {}
            Some(outcome) => host.finish_row(&row, outcome, at),
            None => host.rows.push(row),
        }
        host.unstep(stepping.family, stepping.handle);
    });
}

/// Step every live row once. Called at the start of each eligible tick,
/// after the tick number is recorded.
pub(crate) fn step(js: &mut impl Js) {
    pass(js, Pass::Step);
}

/// Drive the rows waiting on a callback promise, if it settled. Called
/// once per eligible tick, after the pump and its microtasks.
pub(crate) fn resume(js: &mut impl Js) {
    pass(js, Pass::Resume);
}

/// Recheck opted-in rows against one changed snapshot without starting a
/// new tick's callback or per-family event budget.
pub(crate) fn snapshot_step(js: &mut impl Js, tick: u64, evidence_sequence: u64) {
    pass(
        js,
        Pass::Snapshot {
            tick,
            evidence_sequence,
        },
    );
}

/// Step the rows that the posted seat page changed and no pass has read:
/// each row whose bank prompt advanced or whose embedded child delivered a
/// terminal. No other row is stepped, and no budget is reset.
pub(crate) fn seat_step(js: &mut impl Js) -> SteppedRows {
    pass(js, Pass::Seat)
}

/// Resume only the rows that [`seat_step`] stepped and that now wait on a
/// callback promise. The budget carries over.
pub(crate) fn resume_seat(js: &mut impl Js, stepped: &SteppedRows) {
    pass(js, Pass::ResumeSeat(stepped.as_slice()));
}

/// The handles of the outcomes whose seat terminal is above `release_floor`:
/// the terminals the seat published after the last accepted seat answer
/// dispatch. An unstamped outcome and an older one stay for the next global
/// settle. The list holds as many as the seat has live or just-started
/// requests; one beyond that would stay for the next global settle too.
pub(crate) fn settled_above(release_floor: u64) -> ReleasedRows {
    let mut released = ReleasedRows::default();
    HOST.with(|host| {
        for entry in &host.borrow().settled {
            if entry.seat_seq > release_floor {
                let kept = released.push(entry.handle);
                debug_assert!(kept, "an ended request holds a live or a started slot");
            }
        }
    });
    released
}

/// Whether an outcome waits for its JS await.
pub(crate) fn any_settled() -> bool {
    HOST.with(|host| !host.borrow().settled.is_empty())
}

/// Test seam: the machine host as the seat page tests read it. Rows list
/// their handle, family, pass count, callback budget use, pending promise and
/// `seat_changed` flag; `settled` lists each entry's handle, outcome kind and
/// seat stamp.
#[cfg(feature = "test-hooks")]
pub(crate) fn test_host_report() -> Value {
    let steps = TEST_STEPS.with(|steps| steps.borrow().clone());
    HOST.with(|host| {
        let host = host.borrow();
        json!({ "rows": row_reports(&host, &steps), "settled": settled_reports(&host) })
    })
}

#[cfg(feature = "test-hooks")]
fn row_reports(host: &Host, steps: &std::collections::HashMap<Handle, u64>) -> Vec<Value> {
    host.rows
        .iter()
        .map(|row| {
            json!({
                "handle": row.handle,
                "family": row.family,
                "native": row.native_kind.is_some(),
                "calls": row.calls,
                "pending": row.pending.is_some(),
                "seat_changed": row.seat_changed,
                "steps": steps.get(&row.handle).copied().unwrap_or(0),
            })
        })
        .collect()
}

#[cfg(feature = "test-hooks")]
fn settled_reports(host: &Host) -> Vec<Value> {
    host.settled
        .iter()
        .map(|entry| {
            let (kind, reason) = match &entry.outcome {
                Outcome::Done(_) => ("done", ""),
                Outcome::Failed(_) => ("failed", ""),
                Outcome::Refused(_) => ("refused", ""),
                Outcome::Aborted(reason) => ("aborted", reason.as_str()),
            };
            json!({
                "handle": entry.handle,
                "kind": kind,
                "reason": reason,
                "seat_seq": entry.seat_seq,
            })
        })
        .collect()
}

/// The JS await helper's poll: an outcome is handed out exactly once.
pub(crate) fn take(handle: Handle) -> Take {
    HOST.with(|host| host.borrow_mut().take(handle))
}

/// The row the host takes out for one step, if it is live.
fn take_row(handle: Handle) -> Option<Row> {
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        let index = row_index(&host, handle)?;
        Some(host.rows.remove(index))
    })
}

pub(super) fn row_index(host: &Host, handle: Handle) -> Option<usize> {
    host.rows.iter().position(|row| row.handle == handle)
}
