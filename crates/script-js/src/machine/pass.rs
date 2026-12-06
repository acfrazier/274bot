//! One pass over the live rows and its row gates.

use super::cx::Js;
use super::drive::{drive, drive_snapshot, settle};
use super::family::{AbortReason, Handle, Outcome};
use super::host::{HOST, TERMINATED};
use super::lifecycle::release_op;
use super::row::Row;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pass<'a> {
    /// Every row; starts the tick's callback budget.
    Step,
    /// Rows waiting on a promise; the budget carries over.
    Resume,
    /// Opted-in rows, once per distinct changed snapshot; carries the budget.
    Snapshot { tick: u64, evidence_sequence: u64 },
    /// The rows whose posted prompt or delivered terminal no pass has read
    /// yet (`Row::seat_changed`); the budget carries over.
    Seat,
    /// Resume only the listed rows, which [`Pass::Seat`] stepped in this
    /// dispatch and which now wait on a callback promise.
    ResumeSeat(&'a [Handle]),
}

/// A bounded list of row handles kept on the stack, so a seat dispatch
/// builds no heap list.
pub(crate) struct HandleList<const N: usize> {
    pub(super) handles: [Handle; N],
    pub(super) len: usize,
}

/// The rows a [`Pass::Seat`] stepped: each holds a live seat entry, and the
/// seat holds at most `MAX_LIVE` of them.
pub(crate) type SteppedRows = HandleList<{ api::script_contract::MAX_LIVE }>;

/// The outcomes a seat dispatch releases: one per request that ended, and a
/// request is live (`MAX_LIVE`) or was just started (`MAX_PENDING_STARTS`).
pub(crate) type ReleasedRows =
    HandleList<{ api::script_contract::MAX_LIVE + api::script_contract::MAX_PENDING_STARTS }>;

impl<const N: usize> Default for HandleList<N> {
    fn default() -> Self {
        Self {
            handles: [0; N],
            len: 0,
        }
    }
}

impl<const N: usize> HandleList<N> {
    /// `false` when the list is full; the handle is not kept.
    pub(super) fn push(&mut self, handle: Handle) -> bool {
        let Some(slot) = self.handles.get_mut(self.len) else {
            return false;
        };
        *slot = handle;
        self.len += 1;
        true
    }

    pub(crate) fn as_slice(&self) -> &[Handle] {
        &self.handles[..self.len]
    }
}

/// Rows are taken out of the host while they step, so a callback may
/// start another machine; the host is borrowed only between JS calls.
/// [`Host::stepping`] keeps those rows visible to [`live`].
pub(super) fn pass(js: &mut impl Js, pass: Pass<'_>) -> SteppedRows {
    let mut stepped = SteppedRows::default();
    let entered_scene = crate::scene::observed::with(crate::scene::observed::Scene::entered_scene);
    let Some(mut rows) = take_rows() else {
        return stepped;
    };
    TERMINATED.with(|flag| flag.set(false));
    // Script code may have queued rows before this pass (a probe, the
    // recovery anchor, this tick's own JS); step ops land after them.
    let mut at = js.queue_len();
    rows.retain_mut(|row| {
        if !admits(row, pass) {
            return true;
        }
        if retire_row(row, at) {
            return false;
        }
        // PLAYER_INFO can expose the new level before that scene's loc
        // changes. Opted-in rows must keep that fence on every pass, including
        // promise resumes and receipt re-observes, without delaying revocation.
        if entered_scene && row.machine.snapshot_sensitive() {
            return true;
        }
        if matches!(pass, Pass::Seat) {
            let kept = stepped.push(row.handle);
            debug_assert!(kept, "every stepped row holds a seat entry");
        }
        match drive_turn(row, pass, js, &mut at) {
            Some(outcome) => {
                unstep_row(row);
                settle(row, outcome, at);
                false
            }
            None => true,
        }
    });
    restore_rows(rows, at);
    stepped
}

/// Take the host's live rows for this pass, or `None` while the host is paused or held.
fn take_rows() -> Option<Vec<Row>> {
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        if host.paused || host.held {
            return None;
        }
        let rows = std::mem::take(&mut host.rows);
        // Reuse the allocation of the previous pass: `clear` keeps the
        // capacity, so a pass allocates nothing once the row count is warm.
        host.stepping.clear();
        host.stepping.extend(rows.iter().map(Row::stepping_record));
        Some(rows)
    })
}

/// Put the stepped rows back ahead of any row started during the pass, then sweep the superseded.
fn restore_rows(rows: Vec<Row>, at: usize) {
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        host.stepping.clear();
        let started = std::mem::replace(&mut host.rows, rows);
        host.rows.extend(started);
        host.abort_superseded(at);
        host.publish_walking();
    });
}

/// Whether `pass` steps `row` this turn. A row that is not taken keeps its place; a snapshot
/// pass records the snapshot it reads, and a tick pass resets the row's callback budget.
fn admits(row: &mut Row, pass: Pass<'_>) -> bool {
    if row.awaiting_seat_terminal || (row.native_kind.is_some() && !row.admitted) {
        return false;
    }
    match pass {
        Pass::Step => {
            row.calls = 0;
            true
        }
        Pass::Resume => row.pending.is_some(),
        Pass::Seat => row.seat_changed && row.pending.is_none(),
        Pass::ResumeSeat(rows) => row.pending.is_some() && rows.contains(&row.handle),
        Pass::Snapshot {
            tick,
            evidence_sequence,
        } => {
            if !row.machine.snapshot_sensitive() || row.pending.is_some() {
                return false;
            }
            let snapshot = (tick, evidence_sequence);
            if row.last_snapshot == Some(snapshot) {
                return false;
            }
            row.last_snapshot = Some(snapshot);
            true
        }
    }
}

/// Retire a row that a newer row of its exclusive family superseded, or whose parent was revoked.
/// Its release op stays at `at`. `true` when the row ended.
fn retire_row(row: &mut Row, at: usize) -> bool {
    if row.native_kind.is_none() && HOST.with(|host| host.borrow().superseded(row)) {
        if let Some(op) = release_op(&*row.machine) {
            HOST.with(|host| host.borrow_mut().place(at, vec![op], row.capture()));
        }
        row.machine.abort(AbortReason::Superseded);
        unstep_row(row);
        settle(row, Outcome::Aborted(AbortReason::Superseded), at);
        return true;
    }
    if HOST.with(|host| host.borrow().is_revoked(row.handle)) {
        row.machine.abort(AbortReason::ParentAborted);
        unstep_row(row);
        settle(row, Outcome::Aborted(AbortReason::ParentAborted), at);
        return true;
    }
    false
}

fn unstep_row(row: &Row) {
    HOST.with(|host| host.borrow_mut().unstep(row.family, row.handle));
}

/// One row's turn in a pass: a snapshot pass drives the snapshot step, the others the tick step.
fn drive_turn(row: &mut Row, pass: Pass<'_>, js: &mut impl Js, at: &mut usize) -> Option<Outcome> {
    match pass {
        Pass::Snapshot { .. } => drive_snapshot(row, js, at),
        Pass::Step | Pass::Resume | Pass::Seat | Pass::ResumeSeat(_) => drive(row, js, at),
    }
}
