use super::frame::ObserveFrame;
use super::observe::bank_session_valid;
use api::interact::Driver;
use api::snapshot::GameSnapshot;
use script::SlotScript;

pub(super) fn settle_pending_bank_op(
    frame: &ObserveFrame<'_>,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
) -> bool {
    let Some(pending) = slot.pending_bank_op() else {
        return false;
    };
    if frame.hold || slot.state() == script::RunState::Paused {
        slot.freeze_pending_bank_op();
        return true;
    }
    slot.resume_pending_bank_op();
    if !bank_session_valid(snapshot, pending.bank_generation) {
        slot.complete_bank_op(false);
        return false;
    }
    if matches!(
        pending.kind,
        script::slot::PendingBankOpKind::WithdrawXAction
    ) {
        // Raw open-only `Withdraw X`: the accepted menu action is
        // the result the frozen caller awaits (it types the amount
        // + Enter itself), so no bank or inventory delta can exist
        // yet. Acknowledge on the same generation/bank-open gate
        // the counted ops settle through.
        slot.complete_bank_op(true);
        return false;
    }
    let current = bank_op_settled_count(snapshot, &pending);
    let inventory_increased = bank_op_inventory_increased(frame, &pending);
    if current < pending.before_count || inventory_increased {
        slot.complete_bank_op(true);
        false
    } else if pending.expired() {
        slot.complete_bank_op(false);
        false
    } else {
        true
    }
}

/// The item count a pending bank op settles against, read from the snapshot. A
/// deposit counts the bank side; a withdraw counts the bank. The open-only X kind
/// never reaches this delta: it acknowledged on the session gate.
fn bank_op_settled_count(
    snapshot: Option<&GameSnapshot>,
    pending: &script::slot::PendingBankOp,
) -> i32 {
    match snapshot {
        None => 0,
        Some(snap) => match pending.kind {
            script::slot::PendingBankOpKind::Deposit => snap
                .bank_side()
                .iter()
                .filter(|item| item.def.id == pending.item_id)
                .map(|item| item.count)
                .sum(),
            script::slot::PendingBankOpKind::Withdraw
            | script::slot::PendingBankOpKind::WithdrawXAction => snap
                .bank()
                .iter()
                .filter(|item| item.def.id == pending.item_id)
                .map(|item| item.count)
                .sum(),
        },
    }
}

/// Whether a withdraw's held count rose past the count it had before the op.
fn bank_op_inventory_increased(
    frame: &ObserveFrame<'_>,
    pending: &script::slot::PendingBankOp,
) -> bool {
    matches!(pending.kind, script::slot::PendingBankOpKind::Withdraw)
        && match frame.inv {
            None => false,
            Some(items) => {
                items
                    .iter()
                    .filter(|(id, _)| *id == pending.item_id)
                    .map(|(_, count)| *count)
                    .sum::<i32>()
                    > pending.before_inventory_count
            }
        }
}

pub(super) fn settle_pending_withdraw_x(
    frame: &ObserveFrame<'_>,
    driver: &mut dyn Driver,
    snapshot: Option<&GameSnapshot>,
    slot: &mut SlotScript,
    wrote: &mut bool,
) -> bool {
    let Some(pending) = slot.pending_withdraw_x() else {
        return false;
    };
    if frame.hold || slot.state() == script::RunState::Paused {
        slot.freeze_pending_withdraw_x();
        return true;
    }
    slot.resume_pending_withdraw_x();
    if !bank_session_valid(snapshot, pending.bank_generation) {
        slot.complete_withdraw_x(false);
        return false;
    }
    match pending.phase {
        script::slot::PendingWithdrawXPhase::Dialog => {
            if pending.expired() {
                slot.complete_withdraw_x(false);
                false
            } else if snapshot.is_some_and(GameSnapshot::count_dialog_open) {
                let sent = snapshot.is_some_and(|snap| {
                    matches!(
                        api::interact::Interactions::new(snap, driver).answer_count(pending.count),
                        api::interact::SendResult::Sent { .. }
                    )
                });
                if sent {
                    *wrote = true;
                    slot.set_pending_withdraw_x(Some(pending.waiting_settlement()));
                    true
                } else {
                    slot.complete_withdraw_x(false);
                    false
                }
            } else {
                true
            }
        }
        script::slot::PendingWithdrawXPhase::Settlement => {
            let (current, full) = withdraw_settlement_read(frame, snapshot, pending.item_id);
            if current >= pending.target || (current > pending.before && full) {
                slot.complete_withdraw_x(true);
                false
            } else if pending.expired() {
                slot.complete_withdraw_x(false);
                false
            } else {
                true
            }
        }
    }
}

/// The held count of the pending item and whether the inventory is full. The
/// frame's inventory rows are read when present; otherwise the snapshot is.
fn withdraw_settlement_read(
    frame: &ObserveFrame<'_>,
    snapshot: Option<&GameSnapshot>,
    item_id: i32,
) -> (i32, bool) {
    if let Some(rows) = frame.inv {
        return (
            rows.iter()
                .filter(|(id, _)| *id == item_id)
                .map(|(_, count)| *count)
                .sum::<i32>(),
            snapshot.is_some_and(|snap| {
                snap.inventory_size() > 0 && rows.len() >= snap.inventory_size() as usize
            }),
        );
    }
    match snapshot {
        None => (0, false),
        Some(snap) => (
            snap.inventory()
                .iter()
                .filter(|item| item.def.id == item_id)
                .map(|item| item.count)
                .sum::<i32>(),
            snap.inventory_size() > 0 && snap.inventory().len() >= snap.inventory_size() as usize,
        ),
    }
}
