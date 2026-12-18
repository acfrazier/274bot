use super::scene::{observation, BankObservation, BankRow};
use super::state::{BankRuntime, OpKind, Pending, Phase};
use super::{APPROACH_RADIUS, BANK_RUNTIMES, CLOSE_MS, OPEN_MS, WALK_LEG_MS, WITHDRAW_MS};
pub(super) use crate::hunt::effect::walk_wait_settled;
use crate::hunt::fight::Tile;
pub(super) use crate::hunt::token::alloc_token;
use script::bank::hunt::{next_withdraw_action, positive_count_id, WithdrawAction};
use serde_json::{json, Value};

pub(super) fn with_bank<T>(token: u64, f: impl FnOnce(&mut BankRuntime) -> T) -> Option<T> {
    BANK_RUNTIMES.with(|m| m.borrow_mut().get_mut(&token).map(f))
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

fn pending(obs: &BankObservation, kind: OpKind, name: &str, id: i32, fail_trip: bool) -> Pending {
    Pending {
        kind,
        name: name.to_owned(),
        id,
        fail_trip,
        before_inv: 0,
        before_bank: 0,
        before_side: 0,
        before_hp: obs.hp_effective,
        sequence: obs.bank_op_result_seq,
        x_sequence: obs.withdraw_x_result_seq,
        generation: obs.bank_generation,
    }
}

fn post(rt: &mut BankRuntime, op: Pending, timeout: u64, effect: Value) -> Value {
    rt.pending = Some(op);
    rt.click_acked = false;
    rt.phase = Phase::WaitOp;
    rt.clock.arm(timeout);
    rt.emit(effect)
}

pub(super) fn emit_close(rt: &mut BankRuntime, kind: OpKind) -> Value {
    let op = pending(&observation(), kind, "", 0, true);
    post(rt, op, CLOSE_MS, json!({ "kind": "close" }))
}

pub(super) fn emit_withdraw(
    rt: &mut BankRuntime,
    row: &BankRow,
    action: &str,
    fail_trip: bool,
    have: i32,
) -> Value {
    withdraw(rt, row, action, None, fail_trip, have)
}

fn withdraw(
    rt: &mut BankRuntime,
    row: &BankRow,
    action: &str,
    count: Option<i32>,
    fail_trip: bool,
    have: i32,
) -> Value {
    let obs = observation();
    let (kind, effect) = match count {
        Some(count) => (
            OpKind::WithdrawX,
            json!({
                "kind": "withdraw-x", "name": row.name, "count": count,
                "bank_item_id": row.id, "lands_as_id": row.id, "action": action,
                "bank_generation": obs.bank_generation,
            }),
        ),
        None => (
            OpKind::Withdraw,
            json!({ "kind": "withdraw", "name": row.name, "action": action }),
        ),
    };
    let mut op = pending(&obs, kind, &row.name, row.id, fail_trip);
    op.before_inv = have;
    op.before_bank = row.count;
    post(rt, op, WITHDRAW_MS, effect)
}

pub(super) fn emit_named_withdraw(
    rt: &mut BankRuntime,
    row: &BankRow,
    have: i32,
    want: i32,
    fail_trip: bool,
) -> Value {
    match next_withdraw_action(row, have, want) {
        WithdrawAction::X { count, action } => {
            withdraw(rt, row, action, Some(count), fail_trip, have)
        }
        WithdrawAction::Fixed(action) => emit_withdraw(rt, row, action, fail_trip, have),
    }
}

pub(super) fn emit_deposit(rt: &mut BankRuntime, name: &str, id: i32, kind: OpKind) -> Value {
    let obs = observation();
    let mut op = pending(&obs, kind, name, id, kind == OpKind::SlotFree);
    op.before_side = positive_count_id(&obs.bank_side, id);
    post(
        rt,
        op,
        WITHDRAW_MS,
        json!({ "kind": "deposit", "name": name, "id": id }),
    )
}

pub(super) fn emit_wear(rt: &mut BankRuntime, name: &str) -> Value {
    let op = pending(&observation(), OpKind::Wear, name, 0, false);
    post(rt, op, WITHDRAW_MS, json!({ "kind": "wear", "name": name }))
}
