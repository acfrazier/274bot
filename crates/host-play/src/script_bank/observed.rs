//! Observed dispatch for bank interactions: deposit, withdraw and the
//! amount-dialog `Withdraw X` continuation.

use api::interact::Driver;
use api::snapshot::{GameSnapshot, ItemView};

use script::bank::ops;

fn item_name_matches(obj_names: Option<&api::obj_names::ObjNames>, id: i32, name: &str) -> bool {
    match obj_names {
        Some(names) => names
            .name(id)
            .is_some_and(|actual| actual.eq_ignore_ascii_case(name)),
        None => false,
    }
}

fn item_by_name<'a>(
    rows: &'a [ItemView],
    obj_names: Option<&api::obj_names::ObjNames>,
    name: &str,
    id: Option<i32>,
) -> Option<&'a ItemView> {
    for item in rows {
        let id_matches = match id {
            Some(wanted) => item.def.id == wanted,
            None => true,
        };
        if id_matches && item_name_matches(obj_names, item.def.id, name) {
            return Some(item);
        }
    }
    None
}

fn counted(rows: &[ItemView], id: i32) -> i32 {
    rows.iter()
        .filter(|row| row.def.id == id)
        .map(|row| row.count)
        .sum()
}

fn inventory_count(inventory: Option<&[(i32, i32)]>, id: i32) -> i32 {
    match inventory {
        Some(items) => items
            .iter()
            .filter(|(item_id, _)| *item_id == id)
            .map(|(_, count)| *count)
            .sum(),
        None => 0,
    }
}

fn send_item_op(
    snapshot: &GameSnapshot,
    driver: &mut dyn Driver,
    item: &ItemView,
    op: i32,
) -> bool {
    use api::interact::{ActionSpec, Interactions, OpTarget, SendResult};
    matches!(
        Interactions::new(snapshot, driver)
            .interact(OpTarget::Item(item), ActionSpec::Operation(op)),
        SendResult::Sent { .. }
    )
}

pub(crate) fn dispatch_observed_bank_op(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    obj_names: Option<&api::obj_names::ObjNames>,
    inventory: Option<&[(i32, i32)]>,
    req: &script::interact::InteractReq,
) -> Option<script::slot::PendingBankOp> {
    use script::interact::InteractReq;
    use script::slot::{PendingBankOp, PendingBankOpKind};

    if snapshot.bank_component_id() < 0 || !snapshot.bank_loaded() {
        return None;
    }
    let generation = snapshot.bank_session_generation();
    match req {
        InteractReq::Deposit { name, id } => {
            // A selected id names exactly one bank-side item type; a noted
            // stack and the unnoted food of the same name differ by id.
            let item = item_by_name(snapshot.bank_side(), obj_names, name, *id)?;
            let op = ops::all_op_in(&item.actions)?;
            let before_count = counted(snapshot.bank_side(), item.def.id);
            send_item_op(snapshot, driver, item, op).then(|| {
                PendingBankOp::new(
                    PendingBankOpKind::Deposit,
                    item.def.id,
                    before_count,
                    inventory_count(inventory, item.def.id),
                    generation,
                )
            })
        }
        InteractReq::Withdraw { name, action } => {
            let item = item_by_name(snapshot.bank(), obj_names, name, None)?;
            let op = ops::action_op_in(&item.actions, action)?;
            let kind = if open_only_withdraw_x(&item.actions, op) {
                PendingBankOpKind::WithdrawXAction
            } else {
                PendingBankOpKind::Withdraw
            };
            let before_count = counted(snapshot.bank(), item.def.id);
            send_item_op(snapshot, driver, item, op).then(|| {
                PendingBankOp::new(
                    kind,
                    item.def.id,
                    before_count,
                    inventory_count(inventory, item.def.id),
                    generation,
                )
            })
        }
        _ => None,
    }
}

/// Counted withdrawals share the host's fenced amount-dialog continuation,
/// regardless of whether a native or compatibility caller selected the op.
pub(crate) fn dispatch_observed_withdraw_x(
    driver: &mut dyn Driver,
    snapshot: &GameSnapshot,
    obj_names: Option<&api::obj_names::ObjNames>,
    inventory: Option<&[(i32, i32)]>,
    req: &script::interact::InteractReq,
) -> Option<script::slot::PendingWithdrawX> {
    let script::interact::InteractReq::WithdrawX {
        name,
        count,
        bank_item_id,
        lands_as_id,
        action,
        bank_generation,
    } = req
    else {
        return None;
    };
    if *count <= 0
        || snapshot.bank_component_id() < 0
        || !snapshot.bank_loaded()
        || snapshot.count_dialog_open()
        || snapshot.bank_session_generation() != *bank_generation
    {
        return None;
    }
    let item = item_by_name(snapshot.bank(), obj_names, name, Some(*bank_item_id))?;
    let op = ops::action_op_in(&item.actions, action)?;
    if !send_item_op(snapshot, driver, item, op) {
        return None;
    }
    let before = lands_count(inventory, snapshot, *lands_as_id);
    let pending = script::slot::PendingWithdrawX::waiting_dialog(
        *lands_as_id,
        *count,
        before,
        before.saturating_add((*count).min(item.count)),
        *bank_generation,
    );
    Some(if withdraw_count_settles(item, op, *count) {
        pending.waiting_settlement()
    } else {
        pending
    })
}

fn lands_count(inventory: Option<&[(i32, i32)]>, snapshot: &GameSnapshot, lands_as_id: i32) -> i32 {
    match inventory {
        Some(rows) => rows
            .iter()
            .filter(|(id, _)| *id == lands_as_id)
            .map(|(_, count)| *count)
            .sum::<i32>(),
        None => snapshot
            .inventory()
            .iter()
            .filter(|held| held.def.id == lands_as_id)
            .map(|held| held.count)
            .sum::<i32>(),
    }
}

fn withdraw_count_settles(item: &ItemView, op: i32, count: i32) -> bool {
    matches!(count, 1 | 5 | 10) && ops::withdraw_count_op_in(&item.actions, count) == Some(op)
}

/// Whether the resolved bank op is the open-only `Withdraw X` label: it
/// opens the amount dialog and cannot move inventory on its own, so the
/// accepted send *is* the result (frozen `Bank.withdraw` returns
/// `Input.invButton` → `actions.menuAction`). Every other withdraw label
/// settles on the observed delta. Label decisions themselves are the
/// kernel's ([`ops::action_op_in`], [`ops::all_op_in`],
/// [`ops::fill_click_in`]).
fn open_only_withdraw_x(actions: &[Option<String>], op: i32) -> bool {
    let index = match usize::try_from(op) {
        Ok(index) if index >= 1 => index - 1,
        _ => return false,
    };
    actions
        .get(index)
        .and_then(|label| label.as_deref())
        .is_some_and(|label| ops::normalized_action_eq(label, "Withdraw X"))
}
