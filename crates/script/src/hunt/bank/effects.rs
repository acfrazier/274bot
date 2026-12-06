use super::inventory::{count_id, name_count};
use super::scene::{observation, BankObservation, BankRow};
use super::state::{BankRuntime, OpKind, Pending, Phase};
use super::{
    APPROACH_RADIUS, BANK_RUNTIMES, CLOSE_MS, NEXT_TOKEN, OPEN_MS, WALK_LEG_MS, WITHDRAW_MS,
};
use crate::hunt::fight::Tile;
use serde_json::{json, Value};

pub(super) fn with_bank<T>(token: u64, f: impl FnOnce(&mut BankRuntime) -> T) -> Option<T> {
    BANK_RUNTIMES.with(|m| m.borrow_mut().get_mut(&token).map(f))
}

pub(super) fn alloc_token() -> u64 {
    NEXT_TOKEN.with(|n| {
        let mut n = n.borrow_mut();
        let t = *n;
        *n = t.wrapping_add(1).max(1);
        t
    })
}

pub(super) fn walk_wait_settled(token: u64) -> bool {
    crate::hunt::scene::walk_wait(&json!({ "op": "settled", "token": token }))
        .as_bool()
        .unwrap_or(false)
}

pub(super) fn gate(rt: &mut BankRuntime, obs: &BankObservation) -> Option<Value> {
    if obs.hold || obs.ours || !obs.ingame {
        return Some(rt.yield_value(false));
    }
    None
}

pub(super) fn emit_walk(rt: &mut BankRuntime, tile: Tile) -> Value {
    rt.walk_dest = Some(tile);
    rt.walk_token = None;
    rt.phase = Phase::AckWalk;
    rt.clock.arm(WALK_LEG_MS);
    rt.emit(json!({
        "kind": "walk-near",
        "x": tile.x,
        "z": tile.z,
        "level": tile.level,
        "radius": APPROACH_RADIUS,
        "allow_teleports": false,
        "allow_wilderness": false,
        "allow_bank_fetch": false,
    }))
}

pub(super) fn emit_open(rt: &mut BankRuntime, topup: bool) -> Value {
    rt.topup_open = topup;
    rt.open_acked = false;
    rt.phase = Phase::AckOpen;
    rt.clock.arm(OPEN_MS);
    rt.emit(json!({ "kind": "bank-open" }))
}

pub(super) fn emit_log(rt: &mut BankRuntime, message: String) -> Value {
    rt.phase = Phase::AckLog;
    rt.emit(json!({ "kind": "log", "message": message }))
}

pub(super) fn emit_close(rt: &mut BankRuntime, kind: OpKind) -> Value {
    let obs = observation();
    rt.pending = Some(Pending {
        kind,
        name: String::new(),
        id: 0,
        fail_trip: true,
        before_inv: 0,
        before_bank: 0,
        before_side: 0,
        before_hp: obs.hp_effective,
        seq: obs.bank_op_result_seq,
        x_seq: obs.withdraw_x_result_seq,
        generation: obs.bank_generation,
    });
    rt.click_acked = false;
    rt.phase = Phase::WaitOp;
    rt.clock.arm(CLOSE_MS);
    rt.emit(json!({ "kind": "close" }))
}

pub(super) fn quantity_label(have: i32, want: i32) -> Option<Quantity> {
    match crate::bank::ops::next_chunk(f64::from(want) - f64::from(have))? {
        crate::bank::ops::Chunk::X(count) => Some(Quantity::X {
            count: count.max(0.0) as i32,
        }),
        crate::bank::ops::Chunk::Op(action) => Some(Quantity::Fixed {
            action: action.to_string(),
        }),
    }
}

pub(super) enum Quantity {
    Fixed { action: String },
    X { count: i32 },
}

pub(super) fn x_action(row: &BankRow) -> Option<String> {
    use crate::bank::ops::BankRow as _;
    (1..=row.op_len())
        .filter_map(|op| row.op_label(op))
        .find(|label| crate::bank::ops::dash_space_eq(label, "Withdraw X"))
        .map(str::to_owned)
}

pub(super) fn emit_withdraw(
    rt: &mut BankRuntime,
    row: &BankRow,
    action: &str,
    fail_trip: bool,
    have: i32,
) -> Value {
    let obs = observation();
    rt.pending = Some(Pending {
        kind: OpKind::Withdraw,
        name: row.name.clone(),
        id: row.id,
        fail_trip,
        before_inv: have,
        before_bank: row.count,
        before_side: name_count(&obs.bank_side, &row.name),
        before_hp: obs.hp_effective,
        seq: obs.bank_op_result_seq,
        x_seq: obs.withdraw_x_result_seq,
        generation: obs.bank_generation,
    });
    rt.click_acked = false;
    rt.phase = Phase::WaitOp;
    rt.clock.arm(WITHDRAW_MS);
    rt.emit(json!({
        "kind": "withdraw",
        "name": row.name,
        "action": action,
    }))
}

pub(super) fn emit_withdraw_x(
    rt: &mut BankRuntime,
    row: &BankRow,
    count: i32,
    action: &str,
    fail_trip: bool,
    have: i32,
) -> Value {
    let obs = observation();
    rt.pending = Some(Pending {
        kind: OpKind::WithdrawX,
        name: row.name.clone(),
        id: row.id,
        fail_trip,
        before_inv: have,
        before_bank: row.count,
        before_side: name_count(&obs.bank_side, &row.name),
        before_hp: obs.hp_effective,
        seq: obs.bank_op_result_seq,
        x_seq: obs.withdraw_x_result_seq,
        generation: obs.bank_generation,
    });
    rt.click_acked = false;
    rt.phase = Phase::WaitOp;
    rt.clock.arm(WITHDRAW_MS);
    rt.emit(json!({
        "kind": "withdraw-x",
        "name": row.name,
        "count": count,
        "bank_item_id": row.id,
        "lands_as_id": row.id,
        "action": action,
        "bank_generation": obs.bank_generation,
    }))
}

pub(super) fn emit_named_withdraw(
    rt: &mut BankRuntime,
    row: &BankRow,
    have: i32,
    want: i32,
    fail_trip: bool,
) -> Value {
    match quantity_label(have, want) {
        Some(Quantity::X { count }) => {
            if let Some(action) = x_action(row) {
                emit_withdraw_x(rt, row, count.max(1), &action, fail_trip, have)
            } else {
                emit_withdraw(rt, row, "Withdraw-10", fail_trip, have)
            }
        }
        Some(Quantity::Fixed { action }) => emit_withdraw(rt, row, &action, fail_trip, have),
        None => emit_withdraw(rt, row, "Withdraw-1", fail_trip, have),
    }
}

/// Deposit-all the selected bank-side row. `id` is that row's item id: the
/// host takes only that id, so a noted stack and the edible food of the same
/// name stay apart (the noted form is its own obj type).
pub(super) fn emit_deposit(rt: &mut BankRuntime, name: &str, id: i32, kind: OpKind) -> Value {
    let obs = observation();
    rt.pending = Some(Pending {
        kind,
        name: name.to_string(),
        id,
        fail_trip: kind == OpKind::SlotFree,
        before_inv: 0,
        before_bank: 0,
        before_side: count_id(&obs.bank_side, id),
        before_hp: obs.hp_effective,
        seq: obs.bank_op_result_seq,
        x_seq: obs.withdraw_x_result_seq,
        generation: obs.bank_generation,
    });
    rt.click_acked = false;
    rt.phase = Phase::WaitOp;
    rt.clock.arm(WITHDRAW_MS);
    rt.emit(json!({ "kind": "deposit", "name": name, "id": id }))
}

pub(super) fn emit_wear(rt: &mut BankRuntime, name: &str) -> Value {
    let obs = observation();
    rt.pending = Some(Pending {
        kind: OpKind::Wear,
        name: name.to_string(),
        id: 0,
        fail_trip: false,
        before_inv: 0,
        before_bank: 0,
        before_side: 0,
        before_hp: obs.hp_effective,
        seq: obs.bank_op_result_seq,
        x_seq: obs.withdraw_x_result_seq,
        generation: obs.bank_generation,
    });
    rt.click_acked = false;
    rt.phase = Phase::WaitOp;
    rt.clock.arm(WITHDRAW_MS);
    rt.emit(json!({ "kind": "wear", "name": name }))
}
