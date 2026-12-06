//! A lost bank session: the bounded re-open a transfer takes from its stand,
//! and the credit a deposit the lost session applied is owed.

use super::access::{adopted_open_without_access, stand_access, ObjectDialogue};
use super::{pack_rows, BankMachine, Phase, PhaseStep};
use crate::bank::ops::{self, BankRow};
use crate::native::{ActionContext, ActionError};
use crate::native_bank::deadline::BankDeadline;
use crate::native_bank::request::BankAction;
use crate::native_bank::MAX_BANK_REOPENS;
use std::sync::Arc;

impl BankMachine {
    /// The open session is gone (closed, or replaced by a newer one) before
    /// this request settled. The engine closes the bank on any further
    /// client action packet or a strong-queued script (`Player.ts:760-814`,
    /// `:970-973`) and sends nothing a verb could resume on, so a transfer
    /// that knows its stand clicks it again and resumes from the live pack
    /// and table, bounded by [`MAX_BANK_REOPENS`]. Every verb reads its held
    /// counts again after the reopen: exact targets and product sweeps keep
    /// their meaning. A deposit click still in flight is kept as
    /// `InFlightDeposit` and credited from the new session's pack
    /// ([`Self::reconcile_in_flight`]) before any further click. An open
    /// request that sent its own access keeps its own semantics (its caller
    /// retries the stand); one that adopted a modal without sending an access
    /// clicks its stand once. That click sets `opened_from`, which bounds it.
    pub(super) fn session_lost(
        &mut self,
        cx: &mut ActionContext<'_>,
        reason: &'static str,
    ) -> PhaseStep {
        let transfer = matches!(
            self.request.action,
            BankAction::Withdraw { .. }
                | BankAction::WithdrawAny { .. }
                | BankAction::WithdrawTo { .. }
                | BankAction::Deposit { .. }
                | BankAction::DepositAll { .. }
                | BankAction::DepositProducts { .. }
                | BankAction::DepositCapacity { .. }
        );
        let stand = if transfer || adopted_open_without_access(self) {
            stand_access(self).cloned()
        } else {
            None
        };
        let Some(stand) = stand else {
            return PhaseStep::Ready(Err(ActionError::Failed(Arc::from(reason))));
        };
        if self.reopens >= MAX_BANK_REOPENS {
            api::host_log!(
                api::hostlog::Category::BankOp,
                api::hostlog::Level::Info,
                "bank-reopen run={:?} tick={} reason={reason} reopens={} limit={} result=exhausted",
                cx.evidence().run,
                cx.evidence().tick,
                self.reopens,
                MAX_BANK_REOPENS,
            );
            return PhaseStep::Ready(Err(ActionError::Failed(Arc::from(reason))));
        }
        self.reopens = self.reopens.saturating_add(1);
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Info,
            "bank-reopen run={:?} tick={} reason={reason} reopen={}/{} bank_generation={} stand={},{},{} kind={} deposited={}",
            cx.evidence().run,
            cx.evidence().tick,
            self.reopens,
            MAX_BANK_REOPENS,
            self.session,
            stand.stand_tile.x,
            stand.stand_tile.z,
            stand.stand_tile.level,
            stand.kind.as_str(),
            self.deposited,
        );
        // Per-session state only; the request, its protected counts, the
        // deposited tally and the in-flight deposit belong to the whole
        // transfer.
        self.session = 0;
        self.deposit_log = None;
        self.view_armed = false;
        self.item_mode_ensured = false;
        self.open_stage = 0;
        self.object_dialogue = ObjectDialogue::NotSent;
        self.opened_from = None;
        self.reopen_pending = true;
        self.withdraw_index = 0;
        self.withdraw_short = false;
        self.deadline = Some(BankDeadline::after(
            cx.evidence().tick,
            ops::TRANSFER_OBSERVED_TICK_LIMIT,
        ));
        self.phase = Phase::Open;
        PhaseStep::Continue
    }

    /// The session closed under an unsettled transfer: the wait is cancelled
    /// when the caller stopped it, else the session is re-opened.
    pub(super) fn transfer_lost(&mut self, cx: &mut ActionContext<'_>) -> PhaseStep {
        if self.interrupted {
            return PhaseStep::Ready(Err(ActionError::Cancelled));
        }
        self.session_lost(cx, "bank closed before the transfer settled")
    }

    /// Credit what the lost session applied to the deposit that was in
    /// flight, exactly once, from the first pack of the new session: the
    /// clicked id's count fall is the deposited amount (the deposit's
    /// `UPDATE_INV` is flushed in the tick that applied it, before any later
    /// open, `World.ts:1116-1123`), and for a capacity deposit the pack's
    /// row count fall is the freed delta already delivered. A count that
    /// did not fall was not applied and the sweep resumes with nothing
    /// credited.
    pub(super) fn reconcile_in_flight<R: BankRow>(&mut self, cx: &ActionContext<'_>, pack: &[R]) {
        let Some(in_flight) = self.in_flight.take() else {
            return;
        };
        let after = ops::count_id(pack, in_flight.item_id);
        let fell = in_flight.before.saturating_sub(after).max(0);
        let freed = in_flight.before_slots.map_or(0, |before_slots| {
            before_slots.saturating_sub(pack_rows(pack))
        });
        if fell > 0 {
            self.deposited = self.deposited.saturating_add(fell as u32);
            self.capacity_freed = self.capacity_freed.saturating_add(freed);
            self.deposits = self.deposits.saturating_add(1);
        }
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Info,
            "bank-reopen-reconcile run={:?} tick={} bank_generation={} id={} before={} after={} credited={} freed={} deposited={} capacity_freed={}",
            cx.evidence().run,
            cx.evidence().tick,
            self.session,
            in_flight.item_id,
            in_flight.before,
            after,
            fell,
            freed,
            self.deposited,
            self.capacity_freed,
        );
    }
}
