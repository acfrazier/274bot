//! Live rows, stepping records and settled outcomes.

use api::identity::RequestId;
use script::hunt::InstantTaskClock;
use script::native;
use std::rc::Rc;

use super::cx::{Hook, Pending};
use super::family::{Handle, Machine, Outcome, Reply};
use super::seat_start::{CapturedLineage, StartContext};

#[derive(Clone, Copy)]
pub(super) struct SteppingRow {
    pub(super) family: &'static str,
    pub(super) handle: Handle,
    pub(super) walking: bool,
    pub(super) baseline: u64,
    pub(super) lineage: CapturedLineage,
    pub(super) seat_parent: Option<RequestId>,
    pub(super) native_kind: Option<native::request::NativeKind>,
    pub(super) authority_revoked: bool,
}

impl SteppingRow {
    pub(super) fn capture(self) -> CapturedLineage {
        if self.native_kind.is_some() {
            CapturedLineage {
                lineage: RequestId::isolate(self.handle).ok(),
                mirror_owner: None,
                dropped: self.authority_revoked,
            }
        } else {
            CapturedLineage {
                dropped: self.authority_revoked,
                ..self.lineage
            }
        }
    }

    pub(super) fn start_context(self) -> StartContext {
        StartContext {
            parent_row: Some(self.handle),
            seat_parent: if self.native_kind.is_some() {
                RequestId::isolate(self.handle).ok()
            } else {
                self.seat_parent
            },
            local_parent: if self.native_kind.is_none() {
                RequestId::isolate(self.handle).ok()
            } else {
                None
            },
            parent_revoked: self.authority_revoked,
            history_expired: false,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct LocalRevocation {
    pub(super) handle: Handle,
    pub(super) lineage: CapturedLineage,
    pub(super) context: StartContext,
}

pub(super) struct Row {
    pub(super) handle: Handle,
    pub(super) family: &'static str,
    /// [`Family::EXCLUSIVE_GROUP`] of an exclusive family.
    pub(super) exclusive: Option<&'static str>,
    /// [`Family::SYNC_HOOKS`].
    pub(super) sync_hooks: &'static [usize],
    pub(super) clock: InstantTaskClock,
    pub(super) hooks: Vec<Rc<Hook>>,
    /// Callbacks run this tick, across both passes.
    pub(super) calls: usize,
    /// Last `(tick, evidence sequence)` pass this row consumed.
    pub(super) last_snapshot: Option<(u64, u64)>,
    /// The settled callback the next step reads.
    pub(super) reply: Option<Reply>,
    /// The callback promise the row waits on.
    pub(super) pending: Option<Pending>,
    pub(super) machine: Box<dyn Machine>,
    /// The nearest seat entry this local row mirrors.
    pub(super) seat_parent: Option<RequestId>,
    /// The local row that started this row, including across seat cutover.
    pub(super) parent_row: Option<Handle>,
    /// A native seat owner remains distinct from an in-isolate mirror.
    pub(super) native_kind: Option<native::request::NativeKind>,
    /// The seat acknowledged this start as live.
    pub(super) admitted: bool,
    /// Local-parent cancellation has been carried; only the seat terminal
    /// may settle this native child's JS promise.
    pub(super) awaiting_seat_terminal: bool,
    /// A revoked owner retains its token so late pushes fail closed.
    pub(super) authority_revoked: bool,
    /// Current truthful phase reported for this request.
    pub(super) phase: native::NativePhase,
    /// ManualWalk publishes a Done terminal before this local row settles.
    pub(super) manual_walk_event_sent: bool,
    /// The outer walking intent baseline carried through nested rows.
    pub(super) intent_baseline: u64,
    /// This row belongs to an outer walking operation or owns one.
    pub(super) carries_walk_baseline: bool,
    /// This family's live row represents a walking operation.
    pub(super) walking_operation: bool,
    /// Rebaseline only an uncancelled operator-paused walk on resume.
    pub(super) rebaseline_on_resume: bool,
    /// A seat page changed this row's prompt or terminal; the next pass steps it and clears the
    /// flag, so it stays set across a refused dispatch and its retry.
    pub(super) seat_changed: bool,
}
impl Row {
    pub(super) fn capture(&self) -> CapturedLineage {
        if self.native_kind.is_some() {
            CapturedLineage {
                lineage: RequestId::isolate(self.handle).ok(),
                mirror_owner: None,
                dropped: self.authority_revoked,
            }
        } else {
            CapturedLineage {
                lineage: self.seat_parent,
                mirror_owner: RequestId::isolate(self.handle).ok(),
                dropped: self.authority_revoked,
            }
        }
    }

    pub(super) fn start_context(&self) -> StartContext {
        StartContext {
            parent_row: Some(self.handle),
            seat_parent: if self.native_kind.is_some() {
                RequestId::isolate(self.handle).ok()
            } else {
                self.seat_parent
            },
            local_parent: if self.native_kind.is_none() {
                RequestId::isolate(self.handle).ok()
            } else {
                None
            },
            parent_revoked: self.authority_revoked,
            history_expired: false,
        }
    }

    pub(super) fn revoked_record(&self) -> LocalRevocation {
        let mut context = self.start_context();
        context.parent_revoked = true;
        LocalRevocation {
            handle: self.handle,
            lineage: self.capture(),
            context,
        }
    }
    pub(super) fn stepping_record(&self) -> SteppingRow {
        SteppingRow {
            family: self.family,
            handle: self.handle,
            walking: self.walking_operation,
            baseline: self.intent_baseline,
            lineage: self.capture(),
            seat_parent: self.seat_parent,
            native_kind: self.native_kind,
            authority_revoked: self.authority_revoked,
        }
    }
}

/// One outcome that waits for its JavaScript `await`.
pub(super) struct Settled {
    pub(super) handle: Handle,
    pub(super) outcome: Outcome,
    /// Seat result sequence for this request's terminal once a page carried it (`settle_seat_result`),
    /// else 0; a dispatch releases only above its release floor.
    pub(super) seat_seq: u64,
}

impl Settled {
    /// An outcome no seat result has named yet (and that no seat result
    /// names at all when its row is local).
    pub(super) fn unstamped(handle: Handle, outcome: Outcome) -> Self {
        Self {
            handle,
            outcome,
            seat_seq: 0,
        }
    }
}
