//! Surface-neutral adapter half of the slot's native seat protocol.
//!
//! A run owns this client. It owns request identity, bounded outgoing rows and
//! exactly one awaited completion, but neither a VM nor a game machine. The
//! slot remains the only authority that admits a batch to the gameplay seat.

use crate::api_combat::CombatEnd;
use crate::api_gather::GatherEnd;
use crate::api_progress::ProgressPage;
use crate::interact::InteractReq;
use crate::native::request::NativeKind;
use crate::native::seat::SeatResult;
use crate::native::seat_rows::{
    DecodedSeatBatch, HeldWaitFacts, QueuedSeatBatch, SeatCancelDecoded, SeatInteractDecoded,
    SeatStartArgs, SeatStartInput, MAX_SEAT_CANCELS, MAX_SEAT_GAMEPLAY_ROWS, MAX_SEAT_STARTS,
};
use crate::native::snapshot_source::SnapshotInput;
use crate::native::walk_wait::{HostOutcome, WalkKey, WalkSlot};
use crate::native::WalkCancelReason;
use api::identity::{ExecutionId, RequestId};
use api::script_contract::{AbortReason, CallbackCancelReason};
use api::snapshot::WorldTile;
use std::collections::VecDeque;
use std::num::NonZeroU64;

#[path = "client/delivery.rs"]
mod delivery;
#[path = "client/observation.rs"]
mod observation;

/// An error returned before the client queues any part of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ClientError {
    #[error("a request is already awaited")]
    AlreadyWaiting,
    #[error("the seat's pending-start capacity is exhausted")]
    StartsFull,
    #[error("the seat's pending-cancel capacity is exhausted")]
    CancelsFull,
    #[error("the seat's gameplay-row capacity is exhausted")]
    RowsFull,
    #[error("the isolate request namespace is exhausted")]
    IdExhausted,
    #[error("only walk and walk-near requests can start a walk wait")]
    NotWalk,
    #[error("this request is not a script interaction row")]
    NotInteraction,
}

/// One awaited operation; only one tick coroutine exists in a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Awaited {
    Seat { id: RequestId, kind: NativeKind },
    Walk { id: RequestId },
    NextTick,
}

/// The exact walk outcome carried by a lent delivery, not a boolean inferred
/// from a bare seat terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkCompletion {
    pub id: RequestId,
    pub generation: u64,
    pub sequence: u64,
    pub failed: bool,
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub radius: i32,
    pub blocked: bool,
    pub no_path: bool,
    pub allow_teleports: bool,
    pub cancel_reason: WalkCancelReason,
}

/// A completion copied while its borrowed snapshot page is still alive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatCompletion {
    Terminal {
        result: SeatResult,
        /// The bounded structured-clone value published for this terminal.
        value: Option<Vec<u8>>,
    },
    Gather(GatherEnd),
    Combat(CombatEnd),
    Progress(ProgressPage),
    Walk(WalkCompletion),
    NextTick,
    Aborted {
        awaited: Awaited,
        reason: AbortReason,
    },
}

#[derive(Debug, Clone)]
struct StoredCompletion {
    value: SeatCompletion,
    terminal_seq: u64,
}

/// Bounded adapter state for one running non-JS surface.
pub struct SeatClient {
    execution: ExecutionId,
    consumed_terminal_seq: u64,
    /// The slot fences drained batches with this work epoch, not the seat run key.
    work_generation: u64,
    acknowledged_terminal_seq: u64,
    sent_terminal_seq: u64,
    observed_walk_outcome_seq: u64,
    observed_inspect_generation: u64,
    observed_inspect_seq: u64,
    pending_inspect_ack: Option<(u64, u64)>,
    next_id: u64,
    awaiting: Option<Awaited>,
    stored: Option<StoredCompletion>,
    awaited_start: Option<SeatStartInput>,
    reconnect_held: bool,
    rearm_walk_on_tick: bool,
    walk: WalkSlot,
    walk_generation: u64,
    walk_intent_baseline: u64,
    manual_takeover_seq: u64,
    walk_request: Option<InteractReq>,
    starts: Vec<SeatStartInput>,
    cancels: Vec<SeatCancelDecoded>,
    reqs: Vec<SeatInteractDecoded>,
    lifecycle: Vec<InteractReq>,
    restored: VecDeque<QueuedSeatBatch>,
}

impl SeatClient {
    pub fn new(execution: ExecutionId) -> Self {
        Self {
            work_generation: execution.generation().get(),
            execution,
            next_id: RequestId::ISOLATE_FIRST,
            consumed_terminal_seq: 0,
            acknowledged_terminal_seq: 0,
            sent_terminal_seq: 0,
            observed_walk_outcome_seq: 0,
            observed_inspect_generation: 0,
            observed_inspect_seq: 0,
            pending_inspect_ack: None,
            awaiting: None,
            stored: None,
            awaited_start: None,
            reconnect_held: false,
            rearm_walk_on_tick: false,
            walk: WalkSlot::new(),
            walk_generation: 0,
            walk_intent_baseline: 0,
            manual_takeover_seq: 0,
            walk_request: None,
            starts: Vec::new(),
            cancels: Vec::new(),
            reqs: Vec::new(),
            lifecycle: Vec::new(),
            restored: VecDeque::new(),
        }
    }

    pub fn execution(&self) -> ExecutionId {
        self.execution
    }

    pub fn align_execution(&mut self, execution: ExecutionId) {
        if self.execution == execution {
            return;
        }
        self.execution = execution;
        for start in &mut self.starts {
            start.run = execution.run().run;
            start.session = execution.run().session;
        }
        if let Some(start) = &mut self.awaited_start {
            start.run = execution.run().run;
            start.session = execution.run().session;
        }
        for batch in &mut self.restored {
            batch.generation = self.work_generation;
            for start in &mut batch.batch.starts {
                start.run = execution.run().run;
                start.session = execution.run().session;
            }
        }
    }

    /// A session reset discards unacknowledged gameplay rows and aborts only
    /// an unresolved wait. An already-copied completion belongs to the script,
    /// even while Pause or a host hold delays its coroutine.
    pub fn reset(&mut self, execution: Option<ExecutionId>) -> u64 {
        self.clear_session_work(execution);
        if self.stored.is_none() {
            if let Some(awaited) = self.awaiting {
                self.stored = Some(StoredCompletion {
                    value: SeatCompletion::Aborted {
                        awaited,
                        reason: AbortReason::Reset,
                    },
                    terminal_seq: 0,
                });
            }
        }
        self.work_generation
    }

    /// An unexpected disconnect holds the pending wait and its intent, but
    /// never carries the old session's outbound gameplay rows into the new one.
    /// The first new tick re-arms an awaited start under its current run key.
    pub fn reconnect(&mut self, execution: Option<ExecutionId>) -> u64 {
        let retained_start = self
            .stored
            .is_none()
            .then(|| self.awaited_start.take())
            .flatten();
        let pending_walk = match (self.awaiting, self.stored.is_none()) {
            (Some(Awaited::Walk { id }), true) => Some(id),
            _ => None,
        };
        let unsent_walk = pending_walk.is_some_and(|id| self.walk_request_unsent(id));
        let retained_walk =
            pending_walk.map(|_| std::mem::replace(&mut self.walk, WalkSlot::new()));
        let retained_walk_request = self.walk_request.take();
        self.clear_session_work(execution);
        self.awaited_start = retained_start;
        if let Some(start) = &mut self.awaited_start {
            let run = self.execution.run();
            start.run = run.run;
            start.session = run.session;
        }
        if let Some(walk) = retained_walk {
            self.walk = walk;
            self.walk_request = retained_walk_request;
            self.rearm_walk_on_tick = unsent_walk;
        }
        self.reconnect_held = true;
        self.work_generation
    }

    /// Whether the pending walk's request is still unsent, queued or restored.
    fn walk_request_unsent(&self, id: RequestId) -> bool {
        self.reqs
            .iter()
            .chain(
                self.restored
                    .iter()
                    .flat_map(|batch| batch.batch.reqs.iter()),
            )
            .any(|row| {
                matches!(&row.request,
                InteractReq::Walk { request_id, .. } | InteractReq::WalkNear { request_id, .. }
                if *request_id == id.get())
            })
    }

    fn clear_session_work(&mut self, execution: Option<ExecutionId>) {
        // Design 4.4 item 1: a reset mints a fresh work generation as JS
        // does, independent of the ExecutionId's stable initial generation.
        // The slot uses this value to refuse drained batches from the old work.
        self.work_generation = self.work_generation.wrapping_add(1).max(1);
        self.starts.clear();
        self.cancels.clear();
        self.awaited_start = None;
        self.reqs.clear();
        self.lifecycle.clear();
        self.restored.clear();
        self.consumed_terminal_seq = 0;
        self.acknowledged_terminal_seq = 0;
        self.sent_terminal_seq = 0;
        // A copied completion stays with the script, but its old session's
        // terminal sequence must never acknowledge a result in the new seat.
        if let Some(stored) = &mut self.stored {
            stored.terminal_seq = 0;
        }
        self.observed_walk_outcome_seq = 0;
        self.observed_inspect_generation = 0;
        self.observed_inspect_seq = 0;
        self.pending_inspect_ack = None;
        self.walk.reset();
        self.walk_generation = 0;
        self.walk_request = None;
        self.rearm_walk_on_tick = false;
        self.reconnect_held = false;
        if let Some(execution) = execution {
            self.execution = execution;
        }
    }

    pub fn awaiting(&self) -> Option<Awaited> {
        self.awaiting
    }

    fn mint(&mut self) -> Result<RequestId, ClientError> {
        let id = RequestId::isolate(self.next_id).map_err(|_| ClientError::IdExhausted)?;
        self.next_id = self.next_id.checked_add(1).unwrap_or(RequestId::HOST_FIRST);
        Ok(id)
    }

    /// Queue one typed start with the current run/session stamp and begin its
    /// wait. No machine and no script callback runs here.
    pub fn start_awaited(
        &mut self,
        kind: NativeKind,
        args: SeatStartArgs,
        parent: Option<RequestId>,
    ) -> Result<RequestId, ClientError> {
        if self.awaiting.is_some() {
            return Err(ClientError::AlreadyWaiting);
        }
        if self.pending_starts() >= MAX_SEAT_STARTS {
            return Err(ClientError::StartsFull);
        }
        if self.pending_rows() >= MAX_SEAT_GAMEPLAY_ROWS {
            return Err(ClientError::RowsFull);
        }
        let id = self.mint()?;
        let run = self.execution.run();
        let start = SeatStartInput {
            id,
            parent,
            run: run.run,
            session: run.session,
            kind,
            args,
        };
        self.awaited_start = Some(start.clone());
        self.starts.push(start);
        self.awaiting = Some(Awaited::Seat { id, kind });
        self.lifecycle.push(InteractReq::WaitEnqueued);
        Ok(id)
    }

    /// Queue a walk with its current session's route generation and the
    /// game input at the request's start. The request and its wait share one
    /// minted token; the slot remains the only authority that admits it.
    pub fn queue_walk(
        &mut self,
        request: InteractReq,
        expected_generation: u64,
        input: &SnapshotInput<'_>,
    ) -> Result<RequestId, ClientError> {
        self.queue_walk_with_baseline(request, expected_generation, input.user_move_intent_seq)
    }

    /// Test-only entry that preserves the dispatch's real movement-intent
    /// baseline without manufacturing a snapshot outside the borrowed frame.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn queue_walk_with_baseline_for_test(
        &mut self,
        request: InteractReq,
        expected_generation: u64,
        user_move_intent_seq: u64,
    ) -> Result<RequestId, ClientError> {
        self.queue_walk_with_baseline(request, expected_generation, user_move_intent_seq)
    }

    fn queue_walk_with_baseline(
        &mut self,
        mut request: InteractReq,
        expected_generation: u64,
        user_move_intent_seq: u64,
    ) -> Result<RequestId, ClientError> {
        if self.awaiting.is_some() {
            return Err(ClientError::AlreadyWaiting);
        }
        if self.pending_rows() > MAX_SEAT_GAMEPLAY_ROWS.saturating_sub(2) {
            return Err(ClientError::RowsFull);
        }
        let key = match &request {
            InteractReq::Walk {
                x,
                z,
                level,
                allow_teleports,
                ..
            } => WalkKey {
                tile: WorldTile {
                    x: *x,
                    z: *z,
                    level: *level,
                },
                radius: 0,
                allow_teleports: Some(*allow_teleports),
            },
            InteractReq::WalkNear {
                x,
                z,
                level,
                radius,
                allow_teleports,
                ..
            } => WalkKey {
                tile: WorldTile {
                    x: *x,
                    z: *z,
                    level: *level,
                },
                radius: *radius,
                allow_teleports: Some(*allow_teleports),
            },
            _ => return Err(ClientError::NotWalk),
        };
        let id = self.mint()?;
        match &mut request {
            InteractReq::Walk { request_id, .. } | InteractReq::WalkNear { request_id, .. } => {
                *request_id = id.get()
            }
            _ => unreachable!("request was checked as Walk or WalkNear"),
        }
        self.walk.begin(
            NonZeroU64::new(id.get()).expect("RequestId is nonzero"),
            key,
            HostOutcome {
                seq: self.observed_walk_outcome_seq,
                ..HostOutcome::empty()
            },
        );
        self.walk_generation = expected_generation;
        self.walk_intent_baseline = user_move_intent_seq;
        self.walk_request = Some(request.clone());
        self.awaiting = Some(Awaited::Walk { id });
        self.reqs.push(SeatInteractDecoded {
            lineage: None,
            mirror_owner: None,
            request,
        });
        self.lifecycle.push(InteractReq::WaitEnqueued);
        Ok(id)
    }

    /// Queue one native interaction row. The slot remains the only authority
    /// that resolves and admits its target.
    pub fn queue_interaction(&mut self, request: InteractReq) -> Result<(), ClientError> {
        if self.awaiting.is_some() {
            return Err(ClientError::AlreadyWaiting);
        }
        if !matches!(
            &request,
            InteractReq::Npc { .. }
                | InteractReq::Loc { .. }
                | InteractReq::Obj { .. }
                | InteractReq::Player { .. }
                | InteractReq::Held { .. }
                | InteractReq::HeldOp { .. }
                | InteractReq::UseOn { .. }
                | InteractReq::Wear { .. }
                | InteractReq::Unequip { .. }
                | InteractReq::ContinueDialog { .. }
                | InteractReq::Answer { .. }
                | InteractReq::IfButton { .. }
                | InteractReq::OpenBooth { .. }
                | InteractReq::OpenStand { .. }
                | InteractReq::Close
                | InteractReq::SetNoteMode { .. }
                | InteractReq::Deposit { .. }
                | InteractReq::Withdraw { .. }
                | InteractReq::WithdrawX { .. }
                | InteractReq::PuzzleMove { .. }
                | InteractReq::WalkNearestBank
                | InteractReq::InspectRoute { .. }
        ) {
            return Err(ClientError::NotInteraction);
        }
        if self.pending_rows() >= MAX_SEAT_GAMEPLAY_ROWS {
            return Err(ClientError::RowsFull);
        }
        self.reqs.push(SeatInteractDecoded {
            lineage: None,
            mirror_owner: None,
            request,
        });
        Ok(())
    }

    /// Abort only the walk whose token this client owns. A later walk cannot
    /// be cut by a stale cancellation.
    pub fn abort_walk(&mut self, id: RequestId) -> Result<(), ClientError> {
        if !self.walk.owns(id.get()) {
            return Err(ClientError::NotWalk);
        }
        if self.pending_rows() >= MAX_SEAT_GAMEPLAY_ROWS {
            return Err(ClientError::RowsFull);
        }
        self.reqs.push(SeatInteractDecoded {
            lineage: None,
            mirror_owner: None,
            request: InteractReq::AbortWalk {
                request_id: id.get(),
            },
        });
        Ok(())
    }

    pub fn rearm_host_discarded_walk(&mut self, token: u64) -> bool {
        if !self.walk.owns(token) || self.pending_rows() >= MAX_SEAT_GAMEPLAY_ROWS {
            return false;
        }
        if self.reconnect_held {
            self.rearm_walk_on_tick = self.walk_request.is_some();
            return self.rearm_walk_on_tick;
        }
        let Some(request) = self.walk_request.clone() else {
            return false;
        };
        self.reqs.push(SeatInteractDecoded {
            lineage: None,
            mirror_owner: None,
            request,
        });
        true
    }

    pub fn live_walking_operation(&self) -> bool {
        self.awaiting
            .is_some_and(|wait| matches!(wait, Awaited::Walk { id } if self.walk.pending(id.get())))
    }

    pub fn note_manual_walk_takeover(&mut self, sequence: u64) {
        self.manual_takeover_seq = self.manual_takeover_seq.max(sequence);
    }

    pub fn await_next_tick(&mut self) -> Result<(), ClientError> {
        if self.awaiting.is_some() {
            return Err(ClientError::AlreadyWaiting);
        }
        if self.pending_rows() >= MAX_SEAT_GAMEPLAY_ROWS {
            return Err(ClientError::RowsFull);
        }
        self.awaiting = Some(Awaited::NextTick);
        self.lifecycle.push(InteractReq::WaitEnqueued);
        Ok(())
    }

    /// The control stays bounded even when a host holds the seat. A pending
    /// start cancelled before admission travels with that start in one batch.
    pub fn cancel(
        &mut self,
        of: RequestId,
        reason: CallbackCancelReason,
    ) -> Result<(), ClientError> {
        if let Some(existing) = self.cancels.iter_mut().find(|cancel| cancel.of == of) {
            if reason == CallbackCancelReason::ParentAborted {
                existing.reason = reason;
            }
            return Ok(());
        }
        if self.cancels.len() >= MAX_SEAT_CANCELS {
            return Err(ClientError::CancelsFull);
        }
        self.cancels.push(SeatCancelDecoded { of, reason });
        Ok(())
    }

    pub fn completion_ready(&self) -> bool {
        self.stored.is_some()
    }

    /// A completion is consumed only when the coroutine actually resumes.
    pub fn take_completion(&mut self) -> Option<SeatCompletion> {
        if self.pending_rows() >= MAX_SEAT_GAMEPLAY_ROWS {
            return None;
        }
        let stored = self.stored.take()?;
        self.awaiting.take()?;
        self.awaited_start = None;
        self.rearm_walk_on_tick = false;
        if matches!(
            stored.value,
            SeatCompletion::Walk(_) | SeatCompletion::Aborted { .. }
        ) {
            self.walk.reset();
            self.walk_request = None;
        }
        self.consumed_terminal_seq = self.consumed_terminal_seq.max(stored.terminal_seq);
        self.lifecycle.push(InteractReq::WaitSettled);
        Some(stored.value)
    }

    pub fn loop_settled(&mut self) -> Result<(), ClientError> {
        if self.pending_rows() >= MAX_SEAT_GAMEPLAY_ROWS {
            return Err(ClientError::RowsFull);
        }
        self.lifecycle.push(InteractReq::LoopSettled);
        Ok(())
    }

    /// Lifecycle rows travel with seat batches, so guardian holds fold them
    /// under the same bound as JS. No second delivery path is permitted.
    pub fn drain_lifecycle(&mut self) -> Vec<InteractReq> {
        Vec::new()
    }

    pub fn pending_starts(&self) -> usize {
        self.starts.len()
    }
    /// Count the batches a drain would return without consuming or repartitioning them.
    pub fn queued_batch_count(&self) -> usize {
        self.restored.len() + usize::from(self.has_new_batch())
    }

    /// Count restored guardian-fold batches without draining them.
    pub fn held_fold_len(&self) -> usize {
        self.restored.iter().filter(|batch| batch.held_fold).count()
    }

    fn has_new_batch(&self) -> bool {
        !self.starts.is_empty()
            || !self.cancels.is_empty()
            || !self.lifecycle.is_empty()
            || !self.reqs.is_empty()
            || self.consumed_terminal_seq > self.acknowledged_terminal_seq
            || self.pending_inspect_ack.is_some()
    }

    fn pending_rows(&self) -> usize {
        self.lifecycle
            .len()
            .saturating_add(self.reqs.len())
            .saturating_add(usize::from(self.pending_inspect_ack.is_some()))
            .saturating_add(
                self.restored
                    .iter()
                    .map(QueuedSeatBatch::rows)
                    .fold(0, usize::saturating_add),
            )
    }

    pub fn drain_seat_batches(&mut self) -> Vec<QueuedSeatBatch> {
        let mut batches: Vec<_> = self.restored.drain(..).collect();
        if self.has_new_batch() {
            let mut reqs = Vec::with_capacity(
                usize::from(self.pending_inspect_ack.is_some())
                    + self.reqs.len()
                    + self.lifecycle.len(),
            );
            if let Some((seq, generation)) = self.pending_inspect_ack.take() {
                reqs.push(SeatInteractDecoded {
                    lineage: None,
                    mirror_owner: None,
                    request: InteractReq::InspectAck { seq, generation },
                });
            }
            reqs.append(&mut self.reqs);
            reqs.extend(self.lifecycle.drain(..).map(|request| SeatInteractDecoded {
                lineage: None,
                mirror_owner: None,
                request,
            }));
            batches.push(QueuedSeatBatch {
                generation: self.work_generation,
                observed_walk_outcome_seq: self.observed_walk_outcome_seq,
                batch: DecodedSeatBatch {
                    consumed_terminal_seq: self.consumed_terminal_seq,
                    starts: self.starts.clone(),
                    decisions: Vec::new(),
                    cancels: self.cancels.clone(),
                    mirror_revokes: Vec::new(),
                    reqs,
                },
                machine_events: Vec::new(),
                held_waits: HeldWaitFacts::default(),
                held_fold: false,
            });
            self.sent_terminal_seq = self.consumed_terminal_seq;
        }
        batches
    }

    /// Keep only one-shot gameplay rows when the slot restores a batch:
    /// pending controls and the terminal watermark remain with this client
    /// and are sent again until a seat page acknowledges them.
    pub fn restore_seat_batches(&mut self, batches: Vec<QueuedSeatBatch>) {
        for mut batch in batches.into_iter().rev() {
            batch.batch.starts.clear();
            batch.batch.cancels.clear();
            batch.batch.consumed_terminal_seq = 0;
            if !batch.batch.reqs.is_empty() || batch.held_waits.rows() != 0 {
                self.restored.push_front(batch);
            }
        }
    }
}
