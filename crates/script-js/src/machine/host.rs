//! Per-isolate host state, thread-locals and the host entry points.

use api::identity::{ExecutionId, RequestId};
use api::script_contract::CallbackCancelReason;
use script::interact::InteractReq;
use script::native;
use script::native::seat_rows::SeatMachineEvent;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use super::bank_child::{drop_pending_decisions, orphan_mirror};
use super::family::Handle;
use super::row::{LocalRevocation, Row, Settled, SteppingRow};
use super::seat_start::{
    BankMirror, CapturedLineage, PendingSeatCancel, PendingSeatDecision, PendingSeatStart,
    StartContext,
};
use super::walking::WalkingOwnership;

#[derive(Clone)]
pub(super) struct PlacedOp {
    pub(super) at: usize,
    pub(super) request: InteractReq,
    pub(super) lineage: CapturedLineage,
}

#[derive(Clone, Copy)]
pub(super) struct WalkReleaseReservation {
    pub(super) id: Handle,
    pub(super) queued: bool,
}

pub(super) const MAX_WALK_RELEASES: usize = api::script_contract::MAX_WALK_RELEASES;

#[derive(Clone, Copy)]
pub(super) struct MirrorRevokeCarry {
    pub(super) wire: native::seat_rows::SeatMirrorRevoke,
}

pub(super) struct Host {
    pub(super) next: Handle,
    pub(super) rows: Vec<Row>,
    /// Rows a pass is stepping while user callbacks may start children.
    pub(super) stepping: Vec<SteppingRow>,
    /// The newest running row of each exclusive group.
    pub(super) newest: Vec<(&'static str, Handle)>,
    pub(super) settled: Vec<Settled>,
    pub(super) ops: Vec<PlacedOp>,
    pub(super) pending_starts: Vec<PendingSeatStart>,
    pub(super) pending_decisions: Vec<PendingSeatDecision>,
    pub(super) pending_cancels: Vec<PendingSeatCancel>,
    pub(super) bank_mirrors: Vec<BankMirror>,
    pub(super) mirror_revokes: Vec<MirrorRevokeCarry>,
    pub(super) machine_events: Vec<SeatMachineEvent>,
    pub(super) consumed_terminal_seq: u64,
    pub(super) terminal_ack_pending: bool,
    pub(super) mirror_revokes_consumed: u64,
    pub(super) revoked_local: VecDeque<LocalRevocation>,
    pub(super) revoked_floor: Handle,
    pub(super) walk_releases: Vec<WalkReleaseReservation>,
    pub(super) next_mirror_revoke_seq: u64,
    pub(super) execution: Option<ExecutionId>,
    pub(super) paused: bool,
    pub(super) held: bool,
    pub(super) walking_publication: Option<std::sync::Arc<WalkingOwnership>>,
}

thread_local! {
    pub(super) static HOST: RefCell<Host> = const { RefCell::new(Host::new()) };
    /// A family `begin` is running: a nested start is refused.
    pub(super) static IN_BEGIN: Cell<bool> = const { Cell::new(false) };
    /// The push-time local/seat lineage for the next machine start.
    pub(super) static START_CONTEXT: Cell<Option<StartContext>> = const { Cell::new(None) };
    /// A reconnect holds the session's work (`ResetSession { keep_work }`):
    /// the host carries the held walk, so no row sends a release op.
    pub(super) static SESSION_HELD: Cell<bool> = const { Cell::new(false) };
    /// A callback was terminated in this pass or kick: drive no further.
    pub(super) static TERMINATED: Cell<bool> = const { Cell::new(false) };
    /// The active walking-operation lineage for synchronous nested starts.
    pub(super) static WALK_BASELINE: Cell<Option<u64>> = const { Cell::new(None) };
    /// Latest takeover sequence delivered through the ordered host queue.
    pub(super) static TAKEOVER_SEQ: Cell<u64> = const { Cell::new(0) };
    /// Child drops that occur while `HOST` is borrowed are reconciled before
    /// the next seat batch is inspected or encoded.
    pub(super) static DEFERRED_BANK_CANCELS: RefCell<Vec<RequestId>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn defer_bank_cancel(id: RequestId) {
    DEFERRED_BANK_CANCELS.with(|pending| {
        let mut pending = pending.borrow_mut();
        if !pending.contains(&id) {
            pending.push(id);
        }
    });
}

pub(super) fn flush_deferred_bank_cancels() {
    let pending = DEFERRED_BANK_CANCELS.with(|pending| std::mem::take(&mut *pending.borrow_mut()));
    if pending.is_empty() {
        return;
    }
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        for id in pending {
            drop_pending_decisions(&mut host, id);
            host.queue_cancel(id, CallbackCancelReason::ParentAborted);
            orphan_mirror(&mut host, id);
        }
    });
}

impl Host {
    pub(super) const fn new() -> Self {
        Self {
            next: 1,
            rows: Vec::new(),
            stepping: Vec::new(),
            newest: Vec::new(),
            settled: Vec::new(),
            ops: Vec::new(),
            pending_starts: Vec::new(),
            pending_decisions: Vec::new(),
            pending_cancels: Vec::new(),
            bank_mirrors: Vec::new(),
            mirror_revokes: Vec::new(),
            machine_events: Vec::new(),
            consumed_terminal_seq: 0,
            terminal_ack_pending: false,
            mirror_revokes_consumed: 0,
            revoked_local: VecDeque::new(),
            revoked_floor: 1,
            walk_releases: Vec::new(),
            next_mirror_revoke_seq: 1,
            execution: None,
            paused: false,
            held: false,
            walking_publication: None,
        }
    }
}

pub(crate) fn set_execution(execution: Option<ExecutionId>) {
    HOST.with(|host| host.borrow_mut().execution = execution);
}

/// The handle the next machine start receives; handles only grow within an isolate.
pub(crate) fn next_handle() -> Handle {
    HOST.with(|host| host.borrow().next)
}

#[cfg(feature = "test-hooks")]
thread_local! {
    /// Test seam: how many passes drove each row, by handle.
    pub(super) static TEST_STEPS: RefCell<std::collections::HashMap<Handle, u64>> =
        RefCell::new(std::collections::HashMap::new());
}
