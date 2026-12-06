//! Reads one deposit observation and settles the transfer it awaits: the
//! counts, the revisions and the gates, the content refusal, and the credit.

use super::deposit::{best_effort_bank_full_bit, InFlightDeposit, PROTECTED_CHANGED};
use super::deposit_log::{DepositObservationKey, Dispatch};
use super::{pack_rows, BankMachine};
use crate::bank::ops::{self, BankRow};
use crate::native::{ActionContext, ActionError};
use crate::native_bank::request::BankAction;
use api::quest_progress::EvidenceStamp;
use std::sync::Arc;

/// What one deposit transfer wait observed this frame.
pub(super) enum TransferWait {
    /// The held count fell: the click settled.
    Settled,
    /// Nothing terminal yet.
    Pending,
    /// The session closed or was replaced before the count fell.
    SessionLost,
    /// A refused or no-op dispatch needs a new observation and a fresh scan.
    Retry(ops::DepositFailure),
}

/// What one deposit observation read from the frame.
pub(super) struct DepositReading {
    pub(super) stamp: EvidenceStamp,
    pub(super) key: DepositObservationKey,
    pub(super) same_session: bool,
    /// Whether the protected rows still hold (`None` before the pack posts).
    protected: Option<bool>,
    /// The clicked id's held count fell (a withdraw raised it).
    moved: bool,
    timed_out: bool,
    main_revision_advanced: bool,
    content_refusal: Option<ops::DepositFailure>,
    accepted: Option<bool>,
    pack_rows: Option<u8>,
}

/// How one deposit observation settles the transfer.
pub(super) enum Settle {
    SessionLost,
    Blocked,
    Settled,
    Refused(ops::DepositFailure),
    DispatchRefused,
    TimedOut,
    Pending,
}

impl DepositReading {
    /// The settlement this observation decides, in the order the transfer's
    /// contract ranks them.
    pub(super) fn settle(&self) -> Settle {
        (!self.same_session)
            .then_some(Settle::SessionLost)
            .or_else(|| (self.protected == Some(false)).then_some(Settle::Blocked))
            .or_else(|| (self.protected == Some(true) && self.moved).then_some(Settle::Settled))
            .or_else(|| self.content_refusal.map(Settle::Refused))
            .or_else(|| (self.accepted == Some(false)).then_some(Settle::DispatchRefused))
            .or_else(|| self.timed_out.then_some(Settle::TimedOut))
            .unwrap_or(Settle::Pending)
    }

    /// The log label of the settlement.
    pub(super) fn decision(&self, settle: &Settle) -> &'static str {
        match settle {
            Settle::SessionLost => "session-gone",
            Settle::Blocked => "protected-inventory-changed",
            Settle::Settled => "settled-count-fell",
            Settle::Refused(_) => "content-refused",
            Settle::DispatchRefused => "dispatch-refused",
            Settle::TimedOut => "timeout-no-count-fall",
            Settle::Pending if self.protected.is_none() || !self.main_revision_advanced => {
                "pending-stale-evidence"
            }
            Settle::Pending => "pending-count-unchanged",
        }
    }
}

/// Whether the protected rows still hold their counts: `Some(true)` for any
/// action that protects none, `None` before the pack posts.
pub(super) fn protected_state<R: BankRow>(
    machine: &BankMachine,
    pack: Option<&[R]>,
) -> Option<bool> {
    match machine.request.action {
        BankAction::DepositProducts { .. } | BankAction::DepositCapacity { .. } => machine
            .protected_before
            .unchanged(&machine.request.action, pack),
        _ => Some(true),
    }
}

/// The deposit refusal the chat posted since the dispatch, if one did.
fn chat_refusal(cx: &ActionContext<'_>, since: Option<i32>) -> Option<ops::DepositFailure> {
    let snapshot = cx.snapshot();
    let lines = snapshot.chat_lines(since?)?;
    let refusal = lines
        .value
        .iter()
        .filter(|line| line.type_ == 0 && line.username.is_none())
        .find_map(|line| ops::deposit_content_refusal(&line.text));
    refusal
}

/// Reads one deposit observation: the counts, revisions and gates the wait
/// decides on.
pub(super) fn read_deposit(
    machine: &BankMachine,
    cx: &ActionContext<'_>,
    before: i32,
    item_id: i32,
    dispatch: Dispatch,
    evidence: EvidenceStamp,
) -> DepositReading {
    let stamp = cx.evidence();
    let snapshot = cx.snapshot();
    let pack = snapshot.inventory().map(|rows| rows.value);
    let main_now = pack.map(|rows| ops::count_id(rows, item_id));
    let side_now = snapshot
        .bank_side()
        .map(|rows| ops::count_id(rows.value, item_id));
    let bank_now = snapshot
        .bank()
        .map(|rows| ops::count_id(rows.value, item_id));
    let main_revision = snapshot.inventory_packet_generation();
    let side_revision = snapshot.bank_side_packet_generation();
    let click_main_revision = machine
        .deposit_log
        .as_ref()
        .expect("deposit transfer carries its click trace")
        .trace
        .main_revision;
    let same_session = stamp.run == evidence.run
        && snapshot.bank_session().is_some_and(|session| {
            session.value.open && session.value.generation == machine.session
        });
    DepositReading {
        stamp,
        key: DepositObservationKey {
            main_now,
            side_now,
            bank_now,
            main_revision,
            side_revision,
        },
        same_session,
        protected: protected_state(machine, pack),
        moved: main_now.is_some_and(|now| now < before),
        timed_out: ops::observed_wait_expired(
            dispatch.evidence.tick,
            stamp.tick,
            ops::TRANSFER_OBSERVED_TICK_LIMIT,
        ),
        main_revision_advanced: matches!(
            (click_main_revision, main_revision),
            (Some(click), Some(now)) if now > click
        ),
        content_refusal: if dispatch.accepted == Some(true) {
            chat_refusal(cx, dispatch.chat_since)
        } else {
            None
        },
        accepted: dispatch.accepted,
        pack_rows: pack.map(pack_rows),
    }
}

fn log_result(
    machine: &BankMachine,
    reading: &DepositReading,
    result: &str,
    reason: &str,
    level: api::hostlog::Level,
) {
    if let Some(state) = machine.deposit_log.as_ref() {
        state.result(reading.stamp, reading.key, result, reason, level);
    }
}

/// Credits a settled deposit: its count fall, its freed rows, and the deposit tally.
fn credit_settled(machine: &mut BankMachine, reading: &DepositReading, flight: InFlightDeposit) {
    let after = reading.key.main_now.unwrap_or(flight.before);
    machine.deposited = machine
        .deposited
        .saturating_add(flight.before.saturating_sub(after).max(0) as u32);
    if let (Some(before_slots), Some(rows)) = (flight.before_slots, reading.pack_rows) {
        machine.capacity_freed = machine
            .capacity_freed
            .saturating_add(before_slots.saturating_sub(rows));
    }
    machine.deposits = machine.deposits.saturating_add(1);
    machine.deposit_log = None;
}

/// Logs the observation's settlement, then applies it to the transfer.
pub(super) fn settle_deposit(
    machine: &mut BankMachine,
    reading: &DepositReading,
    settle: Settle,
    flight: InFlightDeposit,
) -> Result<TransferWait, ActionError> {
    let debug = api::hostlog::Level::Debug;
    let info = api::hostlog::Level::Info;
    match settle {
        Settle::SessionLost => {
            log_result(machine, reading, "aborted", "session-gone", debug);
            Ok(TransferWait::SessionLost)
        }
        Settle::Blocked => {
            log_result(
                machine,
                reading,
                "blocked",
                "protected-inventory-changed",
                debug,
            );
            Err(ActionError::Blocked(Arc::from(PROTECTED_CHANGED)))
        }
        Settle::Settled => {
            log_result(machine, reading, "settled", "main-count-fell", debug);
            credit_settled(machine, reading, flight);
            Ok(TransferWait::Settled)
        }
        Settle::Refused(reason) => {
            log_result(machine, reading, "blocked", "content-refused", info);
            if reason == ops::DepositFailure::BankFull
                && best_effort_bank_full_bit(&machine.request.action, flight.item_id).is_some()
            {
                return Ok(TransferWait::Retry(ops::DepositFailure::BankFull));
            }
            Err(ActionError::BankDeposit(reason))
        }
        Settle::DispatchRefused => {
            log_result(machine, reading, "recover", "dispatch-refused", info);
            Ok(TransferWait::Retry(ops::DepositFailure::DispatchRefused))
        }
        Settle::TimedOut => {
            log_result(machine, reading, "timeout", "no-main-count-fall", info);
            Ok(TransferWait::Retry(if reading.accepted.is_none() {
                ops::DepositFailure::DispatchMissing
            } else {
                ops::DepositFailure::NoCountFall
            }))
        }
        Settle::Pending => Ok(TransferWait::Pending),
    }
}
