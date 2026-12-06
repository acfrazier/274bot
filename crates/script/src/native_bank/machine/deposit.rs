//! The deposit verbs: each click, its dispatch, and the settlement the wait
//! reads from the next observation.

use super::deposit_log::{DepositLogState, DepositVerdict};
use super::deposit_settle::{protected_state, read_deposit, settle_deposit, Settle, TransferWait};
use super::{pack_rows, BankMachine, Phase, PhaseStep};
use crate::bank::ops::{self, DepositClick, DepositKind, DepositScan, DepositSpec};
use crate::native::{ActionContext, ActionError, BankDepositTrace};
use crate::native_bank::deadline::BankDeadline;
use crate::native_bank::request::BankAction;
use api::quest_progress::EvidenceStamp;
use api::snapshot::ItemView;
use std::sync::Arc;
use std::task::Poll;

/// Observed ticks a deposit waits for the bank side view after the open
/// session's table is up (the view the deposit click is read from, and the
/// pack it must agree with).
///
/// Bound from the engine and content, not from a clock: the `openbank` label
/// raises the side root and starts the backpack's transmission in the same
/// script run as the main modal (`bank.rs2:18-23`: `inv_transmit(inv,
/// bank_side:inv)`, `inv_transmit(bank, bank_main:inv)`,
/// `if_openmain_side(bank_main, bank_side)`). The engine writes every
/// first-seen or changed inventory listener in one pass at the end of the
/// server cycle (`NetworkPlayer.ts:332-377`, called from
/// `World.ts:1109-1116`), so the side backpack, the main table and each
/// deposit's change to both reach the client in one flush; the deposit script
/// applies a click inline (`bank_deposit.rs2:27`, `bank.rs2:102`). The side
/// view is therefore observed in the same observed tick as the table. The
/// bound allows the next observed tick for a flush that the host read in two
/// parts; a view still missing one full server cycle later was not sent, so
/// the request fails instead of waiting. Real-engine measurement of this
/// bound: `EVENT-RUNTIME-WAKE/r1/report.md` "Side view".
const SIDE_VIEW_TICKS: u64 = 1;

pub(super) const PROTECTED_CHANGED: &str = "protected inventory changed during bank deposit";

/// A deposit click whose session was lost before its settlement was
/// observed: the clicked id's held count and (capacity) the pack's row
/// count before the click. Reconciled once against the next session's pack
/// before any further click, so what the lost session already applied is
/// credited and never repeated.
#[derive(Clone, Copy)]
pub(super) struct InFlightDeposit {
    pub(super) before: i32,
    pub(super) before_slots: Option<u8>,
    pub(super) item_id: i32,
}

/// The protected rows of a plain transfer. A changed row cancels the wait
/// when the caller stopped it, else fails it.
fn transfer_protected(machine: &BankMachine, pack: Option<&[ItemView]>) -> Result<(), PhaseStep> {
    match protected_state(machine, pack) {
        Some(true) => Ok(()),
        Some(false) if machine.interrupted => Err(PhaseStep::Ready(Err(ActionError::Cancelled))),
        Some(false) => Err(PhaseStep::Ready(Err(ActionError::Blocked(Arc::from(
            PROTECTED_CHANGED,
        ))))),
        None => Err(PhaseStep::Pending),
    }
}

fn is_withdraw(action: &BankAction) -> bool {
    matches!(
        action,
        BankAction::Withdraw { .. }
            | BankAction::WithdrawAny { .. }
            | BankAction::WithdrawTo { .. }
    )
}

/// The slot target of a capacity deposit; `None` for every other deposit.
fn capacity_target(action: &BankAction) -> Option<u8> {
    match action {
        BankAction::DepositCapacity { slots, .. } => Some(*slots),
        _ => None,
    }
}

/// The kernel deposit spec of a deposit action, borrowed from its request:
/// a one-row deposit must move that id, deposit-all sweeps everything not
/// kept, and products must leave the pack.
fn deposit_spec(action: &BankAction, best_effort_skipped: u64) -> Option<DepositSpec<'_>> {
    match action {
        BankAction::Deposit { item } => Some(DepositSpec {
            kind: DepositKind::Required,
            keep: &[],
            keep_ids: &[],
            only: Some(std::slice::from_ref(&item.id)),
            best_effort_skipped: 0,
        }),
        BankAction::DepositAll { keep } => Some(DepositSpec {
            kind: DepositKind::UntilEmpty,
            keep: &[],
            keep_ids: keep,
            only: None,
            best_effort_skipped: 0,
        }),
        BankAction::DepositProducts { products, keep } => Some(DepositSpec {
            kind: DepositKind::Required,
            keep,
            keep_ids: &[],
            only: Some(products),
            best_effort_skipped,
        }),
        _ => None,
    }
}

pub(super) fn best_effort_bank_full_bit(action: &BankAction, item_id: i32) -> Option<u64> {
    match action {
        BankAction::DepositProducts { keep, .. } => ops::best_effort_keep_bit(keep, item_id),
        _ => None,
    }
}

/// The kernel's next scan for the machine's deposit: a capacity sweep, or
/// the per-id deposit spec, read against the side view and the pack.
fn next_scan(
    machine: &BankMachine,
    cx: &ActionContext<'_>,
    side: Option<&[ItemView]>,
    pack: Option<&[ItemView]>,
) -> DepositScan {
    let view_wait_expired = machine.view_armed && machine.deadline_reached(cx.evidence().tick);
    let same_session = machine.same_session(cx);
    if let BankAction::DepositCapacity {
        keep, extra_keep, ..
    } = &machine.request.action
    {
        return ops::deposit_capacity_next(keep, *extra_keep, side, pack, same_session);
    }
    let spec = deposit_spec(&machine.request.action, machine.best_effort_skipped)
        .expect("deposit actions have a deposit spec");
    ops::deposit_next(
        &spec,
        side,
        pack,
        ops::DepositObservation {
            view_wait_expired,
            same_session,
        },
    )
}

/// Waits for the side view a deposit clicks from. A sweep arms its bound
/// once; any other deposit bounds the wait from its first scan.
fn await_side_view(
    machine: &mut BankMachine,
    cx: &ActionContext<'_>,
    pack: Option<&[ItemView]>,
) -> PhaseStep {
    if pack.is_some() && matches!(machine.request.action, BankAction::DepositAll { .. }) {
        if !machine.view_armed {
            machine.view_armed = true;
            machine.deadline = Some(BankDeadline::after(cx.evidence().tick, SIDE_VIEW_TICKS));
        }
        return PhaseStep::Pending;
    }
    if machine.deadline.is_none() {
        machine.deadline = Some(BankDeadline::after(cx.evidence().tick, SIDE_VIEW_TICKS));
    }
    if machine.deadline_reached(cx.evidence().tick) {
        return PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
            "bank deposit view did not post",
        ))));
    }
    PhaseStep::Pending
}

/// Sends a deposit click with its trace, or returns the step it waits on.
fn emit_deposit_request(
    cx: &mut ActionContext<'_>,
    click: DepositClick,
    session: u64,
    trace: &Arc<BankDepositTrace>,
) -> Result<u64, PhaseStep> {
    match crate::native::defer_budget(cx.emit_bank_deposit(ops::deposit_req(click, session), trace))
    {
        Poll::Pending => Err(PhaseStep::Pending),
        Poll::Ready(Err(error)) => Err(PhaseStep::Ready(Err(error))),
        Poll::Ready(Ok(request)) => Ok(request),
    }
}

/// Acts on the kernel's scan: wait for the side view, finish, fail, or send
/// the next click.
fn act_on_scan(
    machine: &mut BankMachine,
    cx: &mut ActionContext<'_>,
    scan: DepositScan,
    side: Option<&[ItemView]>,
    pack: Option<&[ItemView]>,
) -> PhaseStep {
    match scan {
        DepositScan::WaitView => await_side_view(machine, cx, pack),
        DepositScan::ViewExpired => PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
            "bank deposit view did not post",
        )))),
        DepositScan::Done => {
            let complete = capacity_target(&machine.request.action)
                .is_none_or(|slots| machine.capacity_freed >= slots);
            PhaseStep::Ready(Ok(machine.receipt(complete)))
        }
        DepositScan::SessionGone => machine.session_lost(cx, "bank closed during deposit"),
        DepositScan::MissingRequired => PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
            "inventory products remain without a safe matching bank-side deposit operation",
        )))),
        DepositScan::Click(click) => machine.emit_deposit_click(cx, click, side, pack),
    }
}

/// The trace of one deposit click, read from the frame it is sent in.
fn deposit_trace(
    machine: &BankMachine,
    cx: &ActionContext<'_>,
    click: DepositClick,
    side: Option<&[ItemView]>,
    before: i32,
    option: &str,
) -> Arc<BankDepositTrace> {
    let snapshot = cx.snapshot();
    Arc::new(BankDepositTrace {
        generation: machine.session,
        transfer: machine.deposits + 1,
        click_tick: cx.evidence().tick,
        sequence: cx.evidence().sequence,
        id: click.id,
        slot: click.slot,
        component: click.component,
        option: Arc::from(option),
        operation: click.operation,
        main_before: before,
        side_before: side.map(|side| ops::count_id(side, click.id)),
        bank_before: snapshot
            .bank()
            .map(|rows| ops::count_id(rows.value, click.id)),
        main_revision: snapshot.inventory_packet_generation(),
        side_revision: snapshot.bank_side_packet_generation(),
    })
}

/// The host-log line of a deposit click as it is sent.
fn log_click(cx: &ActionContext<'_>, request: u64, trace: &BankDepositTrace) {
    api::host_log!(
        api::hostlog::Category::BankOp,
        api::hostlog::Level::Debug,
        "bank-deposit-click run={:?} bank_generation={} transfer={} request={} click_tick={} sequence={} id={} slot={} component={} option={} operation={} main_before={} side_before={:?} bank_before={:?} main_revision={:?} side_revision={:?}",
        cx.evidence().run,
        trace.generation,
        trace.transfer,
        request,
        trace.click_tick,
        trace.sequence,
        trace.id,
        trace.slot,
        trace.component,
        trace.option,
        trace.operation,
        trace.main_before,
        trace.side_before,
        trace.bank_before,
        trace.main_revision,
        trace.side_revision,
    );
}

/// Whether an applied deposit is still ahead of the observed inventory: the
/// destination grew or the side shrank, and the pack has not fallen yet.
fn transfer_ahead(machine: &BankMachine, cx: &ActionContext<'_>) -> bool {
    let (Some(flight), Some(state)) = (machine.in_flight, machine.deposit_log.as_ref()) else {
        return false;
    };
    let snapshot = cx.snapshot();
    let id = flight.item_id;
    let bank_ahead = match (state.trace.bank_before, snapshot.bank()) {
        (Some(before), Some(rows)) => ops::count_id(rows.value, id) > before,
        _ => false,
    };
    let side_ahead = match (state.trace.side_before, snapshot.bank_side()) {
        (Some(before), Some(rows)) => ops::count_id(rows.value, id) < before,
        _ => false,
    };
    (bank_ahead || side_ahead)
        && snapshot
            .inventory()
            .is_some_and(|rows| ops::count_id(rows.value, id) >= flight.before)
}

/// Credits a plain transfer's observed count movement: a deposit's fall adds
/// to the tally, and any transfer's freed rows add to the capacity count.
fn credit_plain(
    machine: &mut BankMachine,
    flight: InFlightDeposit,
    current: Option<i32>,
    pack: Option<&[ItemView]>,
    withdrawing: bool,
) {
    if !withdrawing {
        let after = current.unwrap_or(flight.before);
        machine.deposited = machine
            .deposited
            .saturating_add(flight.before.saturating_sub(after).max(0) as u32);
    }
    if let (Some(before_slots), Some(pack)) = (flight.before_slots, pack) {
        let freed = before_slots.saturating_sub(pack_rows(pack));
        machine.capacity_freed = machine.capacity_freed.saturating_add(freed);
    }
}

impl BankMachine {
    pub(super) fn poll_act_deposit(&mut self, cx: &mut ActionContext<'_>) -> PhaseStep {
        let snapshot = cx.snapshot();
        let pack = snapshot.inventory().map(|rows| rows.value);
        match protected_state(self, pack) {
            Some(true) => {}
            Some(false) => {
                return PhaseStep::Ready(Err(ActionError::Blocked(Arc::from(PROTECTED_CHANGED))));
            }
            None => return PhaseStep::Pending,
        }
        // A deposit the lost session applied is credited from the new session's
        // pack before this session chooses a click: the owed capacity delta and
        // the deposited tally continue, never restart.
        if self.in_flight.is_some() {
            let Some(pack) = pack else {
                return PhaseStep::Pending;
            };
            self.reconcile_in_flight(cx, pack);
        }
        let side = snapshot.bank_side().map(|rows| rows.value);
        if capacity_target(&self.request.action).is_some_and(|slots| self.capacity_freed >= slots) {
            return PhaseStep::Ready(Ok(self.receipt(true)));
        }
        let scan = next_scan(self, cx, side, pack);
        act_on_scan(self, cx, scan, side, pack)
    }

    fn emit_deposit_click(
        &mut self,
        cx: &mut ActionContext<'_>,
        click: DepositClick,
        side: Option<&[ItemView]>,
        pack: Option<&[ItemView]>,
    ) -> PhaseStep {
        if self.deposits >= ops::MAX_DEPOSITS {
            return PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                "bank deposit exceeded 32 item rows",
            ))));
        }
        let before = match pack.map(|rows| ops::count_id(rows, click.id)) {
            Some(before) if before > 0 => before,
            _ => {
                self.phase = Phase::Act;
                return PhaseStep::Pending;
            }
        };
        let snapshot = cx.snapshot();
        // Content rejects any positive addition to a saturated stack
        // (`bank.rs2:88-92`). Other capacity refusals use its post-send
        // message.
        if snapshot
            .bank()
            .is_some_and(|rows| ops::count_id(rows.value, click.id) == i32::MAX)
        {
            return PhaseStep::Ready(Err(ActionError::BankDeposit(
                ops::DepositFailure::FullStack,
            )));
        }
        let before_slots = matches!(self.request.action, BankAction::DepositCapacity { .. })
            .then(|| pack.map_or(0, pack_rows));
        let option = side
            .and_then(|side| ops::deposit_option(side, click))
            .expect("a selected deposit has its posted operation label");
        let trace = deposit_trace(self, cx, click, side, before, option);
        let request = match emit_deposit_request(cx, click, self.session, &trace) {
            Ok(request) => request,
            Err(step) => return step,
        };
        log_click(cx, request, &trace);
        self.deposit_log = Some(Box::new(DepositLogState::new(request, trace)));
        self.view_armed = false;
        self.deadline = None;
        self.phase = Phase::AwaitTransfer {
            before,
            before_slots,
            item_id: click.id,
            evidence: cx.evidence(),
        };
        PhaseStep::Pending
    }

    pub(super) fn poll_reconcile_deposit(
        &mut self,
        cx: &mut ActionContext<'_>,
        evidence: EvidenceStamp,
        reason: ops::DepositFailure,
    ) -> PhaseStep {
        if !self.same_session(cx) {
            return self.transfer_lost(cx);
        }
        // An increased bank or decreased side count without the corresponding
        // held-count fall is an applied transfer whose inventory packet is
        // still delayed. This also covers notes, whose bank destination has a
        // different id. Retain the existing transfer wait bound; never replay
        // it.
        let snapshot = cx.snapshot();
        // Reconcile the old transfer once in Act, before rescanning.
        if cx.evidence().run == evidence.run
            && cx.evidence().sequence > evidence.sequence
            && snapshot.inventory().is_some()
            && snapshot.bank().is_some()
            && !transfer_ahead(self, cx)
        {
            self.deposit_log = None;
            self.phase = Phase::Act;
            return PhaseStep::Continue;
        }
        if ops::observed_wait_expired(
            evidence.tick,
            cx.evidence().tick,
            ops::TRANSFER_OBSERVED_TICK_LIMIT,
        ) {
            return PhaseStep::Ready(Err(if self.interrupted {
                ActionError::Cancelled
            } else {
                ActionError::BankDeposit(reason)
            }));
        }
        PhaseStep::Pending
    }

    pub(super) fn poll_await_transfer(
        &mut self,
        cx: &mut ActionContext<'_>,
        before: i32,
        before_slots: Option<u8>,
        item_id: i32,
        evidence: EvidenceStamp,
    ) -> PhaseStep {
        if cx.evidence().run != evidence.run || cx.evidence().sequence <= evidence.sequence {
            return PhaseStep::Pending;
        }
        let flight = InFlightDeposit {
            before,
            before_slots,
            item_id,
        };
        if self.deposit_log.is_some() {
            return self.poll_await_logged_deposit(cx, flight, evidence);
        }
        let snapshot = cx.snapshot();
        let pack = snapshot.inventory().map(|rows| rows.value);
        let withdrawing = is_withdraw(&self.request.action);
        let same_session = cx.evidence().run == evidence.run
            && snapshot.bank_session().is_some_and(|session| {
                session.value.open && session.value.generation == self.session
            });
        if !same_session {
            // Withdrawals are held targets: the new session reads the held
            // count again and owes only the remainder.
            if !withdrawing {
                self.in_flight = Some(flight);
            }
            return self.transfer_lost(cx);
        }
        if let Err(step) = transfer_protected(self, pack) {
            return step;
        }
        // The clicked id's held count: a withdraw raises it, a deposit lowers
        // it.
        let current = pack.map(|rows| ops::count_id(rows, item_id));
        let moved = if withdrawing {
            current.is_some_and(|now| now > before)
        } else {
            current.is_some_and(|now| now < before)
        };
        if moved {
            credit_plain(self, flight, current, pack, withdrawing);
            self.phase = Phase::Act;
            return PhaseStep::Continue;
        }
        if ops::observed_wait_expired(
            evidence.tick,
            cx.evidence().tick,
            ops::TRANSFER_OBSERVED_TICK_LIMIT,
        ) {
            PhaseStep::Ready(Err(if self.interrupted {
                ActionError::Cancelled
            } else {
                ActionError::Failed(Arc::from("bank transfer did not settle"))
            }))
        } else {
            PhaseStep::Pending
        }
    }

    fn poll_await_logged_deposit(
        &mut self,
        cx: &mut ActionContext<'_>,
        flight: InFlightDeposit,
        evidence: EvidenceStamp,
    ) -> PhaseStep {
        match self.await_deposit_transfer(cx, flight, evidence) {
            Ok(TransferWait::Settled) => {
                self.phase = Phase::Act;
                PhaseStep::Continue
            }
            Ok(TransferWait::Pending) => PhaseStep::Pending,
            Ok(TransferWait::Retry(reason)) => {
                if reason == ops::DepositFailure::BankFull {
                    if let Some(bit) =
                        best_effort_bank_full_bit(&self.request.action, flight.item_id)
                    {
                        self.best_effort_skipped |= bit;
                        self.deposit_log = None;
                        self.phase = Phase::Act;
                        api::host_log!(
                            api::hostlog::Category::BankOp,
                            api::hostlog::Level::Info,
                            "bank-deposit-skip run={:?} tick={} id={} reason=bank-full optional=1",
                            cx.evidence().run,
                            cx.evidence().tick,
                            flight.item_id,
                        );
                        return PhaseStep::Continue;
                    }
                }
                if self.deposit_recovered {
                    return PhaseStep::Ready(Err(ActionError::BankDeposit(reason)));
                }
                self.deposit_recovered = true;
                self.in_flight = Some(flight);
                api::host_log!(
                    api::hostlog::Category::BankOp,
                    api::hostlog::Level::Info,
                    "bank-deposit-recover run={:?} tick={} id={} reason={reason} recovery=1/1",
                    cx.evidence().run,
                    cx.evidence().tick,
                    flight.item_id,
                );
                if let Some(state) = self.deposit_log.as_ref() {
                    cx.cancel_request(state.request);
                }
                self.phase = Phase::ReconcileDeposit {
                    evidence: cx.evidence(),
                    reason,
                };
                PhaseStep::Pending
            }
            Ok(TransferWait::SessionLost) => {
                self.in_flight = Some(flight);
                self.transfer_lost(cx)
            }
            Err(error) => PhaseStep::Ready(Err(error)),
        }
    }

    fn await_deposit_transfer(
        &mut self,
        cx: &mut ActionContext<'_>,
        flight: InFlightDeposit,
        evidence: EvidenceStamp,
    ) -> Result<TransferWait, ActionError> {
        let Some(dispatch) = self
            .deposit_log
            .as_mut()
            .map(|state| state.observe_dispatch(cx, evidence))
        else {
            return Ok(TransferWait::Pending);
        };
        let reading = read_deposit(self, cx, flight.before, flight.item_id, dispatch, evidence);
        let settle = reading.settle();
        let verdict = DepositVerdict {
            same_session: reading.same_session,
            terminal: !matches!(settle, Settle::Pending),
            decision: reading.decision(&settle),
        };
        if let Some(state) = self.deposit_log.as_mut() {
            state.observe(reading.stamp, reading.key, &verdict);
        }
        settle_deposit(self, &reading, settle, flight)
    }
}
