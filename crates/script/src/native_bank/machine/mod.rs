//! The snapshot-driven bank machine: one state machine behind open, transfer
//! and close. Its phases live in the sibling modules; this file owns the
//! state, the phase dispatch and the observation every step starts from.

mod access;
mod deposit;
mod deposit_log;
mod deposit_settle;
mod plan;
mod session;
mod withdraw;

use super::deadline::BankDeadline;
use super::request::{BankAction, BankReceipt, BankRequest};
use crate::bank::npc;
use crate::bank::ops;
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError, NativeMachine};
use access::{AccessDialogue, ObjectDialogue};
use api::quest_progress::EvidenceStamp;
use api::snapshot::WorldTile;
use deposit::InFlightDeposit;
use plan::ProtectedCounts;
use std::task::Poll;

#[derive(Clone, Copy)]
enum Phase {
    Open,
    NpcAccess {
        core: npc::NpcAccess,
        dialogue: AccessDialogue,
        first_target: Option<(i32, WorldTile)>,
    },
    AwaitOpen {
        first_target: Option<(i32, WorldTile)>,
    },
    AwaitTable,
    AwaitNoteMode {
        request_id: u64,
        evidence: EvidenceStamp,
    },
    Act,
    AwaitTransfer {
        before: i32,
        before_slots: Option<u8>,
        item_id: i32,
        evidence: EvidenceStamp,
    },
    ReconcileDeposit {
        evidence: EvidenceStamp,
        reason: ops::DepositFailure,
    },
    AwaitClose {
        baseline: ops::CloseBaseline,
        run: api::selected::RunKey,
    },
}

/// Control-flow decision for one step of [`BankMachine::poll`].
enum PhaseStep {
    Continue,
    Pending,
    Ready(Result<BankReceipt, ActionError>),
}

pub struct BankMachine {
    request: BankRequest,
    phase: Phase,
    /// Deadline for the active open, dialogue, table, or close wait.
    deadline: Option<BankDeadline>,
    session: u64,
    deposits: u8,
    withdraw_index: u8,
    /// A `WithdrawTo` row this session could not withdraw (no stock, no
    /// withdraw action); the batch goes on and its receipt is incomplete.
    withdraw_short: bool,
    protected_before: ProtectedCounts,
    deposited: u32,
    capacity_freed: u8,
    item_mode_ensured: bool,
    open_stage: u8,
    deposit_log: Option<Box<deposit_log::DepositLogState>>,
    object_dialogue: ObjectDialogue,
    /// The until-empty side-view bound is armed.
    view_armed: bool,
    /// The session generation when this machine sent its own bank-open request
    /// (stand, booth, bank object or teller). It is set only after that
    /// request was emitted. It stays empty while no such request went out.
    opened_from: Option<u64>,
    /// Re-opens taken after a lost session (`MAX_BANK_REOPENS`).
    reopens: u8,
    /// A lost session's stand click is due; a stale open without its table
    /// does not hold it back.
    reopen_pending: bool,
    /// The deposit in flight when the session was lost, until reconciled.
    in_flight: Option<InFlightDeposit>,
    /// One isolated no-op may be recovered within the entire deposit request.
    /// The live no-op fixture refuses exactly one transfer. Content applies
    /// each accepted deposit inline (`bank_deposit.rs2:27`, `bank.rs2:102`),
    /// and measured normal transfers settle at the next observation
    /// (USER-0.2.3-GATHERER/report.md §3). One fresh rescan/reissue covers
    /// that isolated fault, not persistent denial.
    /// MAX_DEPOSITS plus MAX_BANK_REOPENS plus this one
    /// recovery caps deposit sends at 35 per request.
    deposit_recovered: bool,
    /// Optional keep rules skipped after a bank-full refusal.
    best_effort_skipped: u64,
    /// Stop after the current transfer reaches an observed boundary.
    interrupted: bool,
}

impl NativeMachine for BankMachine {
    type Args = BankRequest;
    type Output = BankReceipt;

    fn begin(request: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let protected_before = plan::protected_counts(&request.action, cx)?;
        let open_started_tick = cx.evidence().tick;
        Ok(Self {
            request,
            phase: Phase::Open,
            deadline: Some(BankDeadline::after(
                open_started_tick,
                ops::TRANSFER_OBSERVED_TICK_LIMIT,
            )),
            session: 0,
            deposits: 0,
            withdraw_index: 0,
            withdraw_short: false,
            protected_before,
            deposited: 0,
            capacity_freed: 0,
            item_mode_ensured: false,
            open_stage: 0,
            deposit_log: None,
            object_dialogue: ObjectDialogue::NotSent,
            view_armed: false,
            opened_from: None,
            reopens: 0,
            reopen_pending: false,
            in_flight: None,
            deposit_recovered: false,
            best_effort_skipped: 0,
            interrupted: false,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        loop {
            if self.interrupted && !self.transfer_in_flight() {
                return Poll::Ready(Err(ActionError::Cancelled));
            }
            let bank_open = self.observe_session(cx);
            match self.step(cx, bank_open) {
                PhaseStep::Continue => continue,
                PhaseStep::Pending => return Poll::Pending,
                PhaseStep::Ready(result) => return Poll::Ready(result),
            }
        }
    }

    fn cancel(&mut self) {}
    fn interrupt(&mut self) {
        BankMachine::interrupt(self);
    }
}

/// Sends one interaction request. `Err` is the step's outcome while the
/// request is not sent: pending for the budget, or the refusal it hit.
fn emit_or_wait(cx: &mut ActionContext<'_>, request: InteractReq) -> Result<(), PhaseStep> {
    match crate::native::defer_budget(cx.emit(request)) {
        Poll::Pending => Err(PhaseStep::Pending),
        Poll::Ready(Err(error)) => Err(PhaseStep::Ready(Err(error))),
        Poll::Ready(Ok(_)) => Ok(()),
    }
}

/// The bank session generation now, or `u64::MAX` before any session.
fn open_generation(cx: &ActionContext<'_>) -> u64 {
    cx.snapshot()
        .bank_session()
        .map_or(u64::MAX, |session| session.value.generation)
}

/// Occupied pack rows; the pack holds at most 28, so the count fits a byte.
fn pack_rows<R: ops::BankRow>(pack: &[R]) -> u8 {
    u8::try_from(pack.iter().filter(|row| row.count() > 0).count()).unwrap_or(u8::MAX)
}

impl BankMachine {
    /// Observes the session facts one step reads before its phase runs, and
    /// returns whether a bank session is open.
    fn observe_session(&mut self, cx: &mut ActionContext<'_>) -> bool {
        let snapshot = cx.snapshot();
        let bank_open = snapshot
            .bank_session()
            .is_some_and(|session| session.value.open);
        let opening = !matches!(&self.request.action, BankAction::Close)
            && matches!(
                self.phase,
                Phase::Open | Phase::NpcAccess { .. } | Phase::AwaitOpen { .. }
            );
        // A session that appears after this machine's own open request is
        // that request's session, with or without its table yet. A session
        // seen in any later phase may be a player's reopen: it is not noted.
        if bank_open && (opening || matches!(self.phase, Phase::AwaitTable)) {
            let generation = open_generation(cx);
            if self.opened_from.is_some_and(|from| from != generation) {
                cx.note_bank_opened_by_machine(generation);
            }
        }
        // A stale open whose table is down is a closed bank once a
        // transfer's reopen is due: the stand click goes out regardless
        // (the engine closes and re-opens on it, `OpLocHandler.ts:53`).
        if opening && bank_open && snapshot.bank().is_none() && !self.reopen_pending {
            self.deadline = Some(BankDeadline::after(
                cx.evidence().tick,
                ops::TRANSFER_OBSERVED_TICK_LIMIT,
            ));
            self.phase = Phase::AwaitTable;
        }
        bank_open
    }

    /// Runs the current phase once.
    fn step(&mut self, cx: &mut ActionContext<'_>, bank_open: bool) -> PhaseStep {
        match self.phase {
            Phase::Open => self.poll_open(cx),
            Phase::NpcAccess {
                core,
                dialogue,
                first_target,
            } => self.poll_npc_access(cx, core, dialogue, first_target),
            Phase::AwaitOpen { first_target } => self.poll_await_open(cx, first_target),
            Phase::AwaitTable => self.poll_await_table(cx, bank_open),
            Phase::AwaitNoteMode {
                request_id,
                evidence,
            } => self.poll_await_note_mode(cx, request_id, evidence),
            Phase::Act => self.poll_act(cx),
            Phase::ReconcileDeposit { evidence, reason } => {
                self.poll_reconcile_deposit(cx, evidence, reason)
            }
            Phase::AwaitTransfer {
                before,
                before_slots,
                item_id,
                evidence,
            } => self.poll_await_transfer(cx, before, before_slots, item_id, evidence),
            Phase::AwaitClose { baseline, run } => self.poll_await_close(cx, baseline, run),
        }
    }

    fn enter_act_phase(&mut self, cx: &ActionContext<'_>) {
        self.session = cx
            .snapshot()
            .bank_session()
            .map_or(0, |session| session.value.generation);
        self.deadline = None;
        self.phase = Phase::Act;
    }

    fn deadline_reached(&self, tick: u64) -> bool {
        self.deadline.is_some_and(|deadline| deadline.reached(tick))
    }

    fn same_session(&self, cx: &ActionContext<'_>) -> bool {
        cx.snapshot()
            .bank_session()
            .is_some_and(|session| session.value.open && session.value.generation == self.session)
    }

    fn receipt(&self, complete: bool) -> BankReceipt {
        BankReceipt {
            complete,
            deposited: self.deposited,
        }
    }

    pub(crate) fn interrupt(&mut self) {
        self.interrupted = true;
    }

    pub(crate) fn transfer_in_flight(&self) -> bool {
        matches!(
            self.phase,
            Phase::AwaitTransfer { .. } | Phase::ReconcileDeposit { .. }
        )
    }
}
