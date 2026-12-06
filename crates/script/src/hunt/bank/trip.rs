use super::effects::{emit_deposit, emit_open, emit_walk, gate, walk_wait_settled};
use super::inventory::{
    eq_name, equip_has_name, food_forms, in_lair, is_food_name, near_bank, pack_full, slotted,
    slotted_has_name,
};
use super::ops::{close_stage, count_stage, heal, topup, wear};
use super::plan::{capture_plan, keep_names, kept, BankProj};
use super::replies::{reply_flag, reply_u64};
use super::scene::{observation, BankObservation};
use super::state::{BankRuntime, OpKind, Phase, Stage};
use super::supplies::{coins, escape_runes, flasks, food, gear, key_arm, style_supplies};
use super::SHIELD;
use serde_json::{json, Value};
pub(super) fn approach(rt: &mut BankRuntime, proj: &BankProj) -> Value {
    let Some(bank) = proj.bank else {
        return rt.yield_value(false);
    };
    let obs = observation();
    if !near_bank(&obs, bank) {
        return emit_walk(rt, bank);
    }
    emit_open(rt, false)
}

pub(super) fn decide(rt: &mut BankRuntime, proj: &BankProj) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, &obs) {
        return stop;
    }
    if in_lair(proj, &obs) && !rt.left {
        rt.phase = Phase::AckLeave;
        return rt.emit(json!({ "kind": "leave" }));
    }
    approach(rt, proj)
}

pub(super) fn ack_leave(rt: &mut BankRuntime, proj: &BankProj, reply: Option<&Value>) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, &obs) {
        return stop;
    }
    if !reply_flag(reply, "left") {
        return rt.yield_value(false);
    }
    rt.left = true;
    rt.phase = Phase::Decide;
    approach(rt, proj)
}

pub(super) fn ack_walk(rt: &mut BankRuntime, proj: &BankProj, reply: Option<&Value>) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, &obs) {
        return stop;
    }
    if let Some(token) = reply_u64(reply, "walkToken") {
        rt.walk_token = Some(token);
    }
    let Some(walk_token) = rt.walk_token else {
        return rt.aborted("missing walkToken");
    };
    let dest = rt.walk_dest.or(proj.bank);
    let arrived = dest.is_some_and(|tile| near_bank(&obs, tile));
    if arrived {
        return emit_open(rt, false);
    }
    if rt.clock.bound_reached() || walk_wait_settled(walk_token) {
        rt.log("walk to the bank failed. Will retry.".into());
        return rt.yield_value(false);
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

pub(super) fn ack_open(rt: &mut BankRuntime, proj: &BankProj, reply: Option<&Value>) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, &obs) {
        return stop;
    }
    if !rt.open_acked {
        match reply.and_then(|r| r.get("opened")).and_then(Value::as_bool) {
            Some(true) => rt.open_acked = true,
            _ => {
                rt.log("could not open the bank. Will retry.".into());
                return rt.yield_value(false);
            }
        }
    }
    if obs.bank_open && obs.bank_loaded {
        if rt.topup_open {
            rt.topup_open = false;
            rt.in_topup = true;
            rt.food_done = false;
            rt.food_rounds = 0;
            rt.food_announced = false;
            rt.item = None;
            rt.stage = Stage::Food;
            rt.phase = Phase::Work;
            return continue_work(rt, proj);
        }
        if rt.plan.is_none() {
            rt.plan = Some(capture_plan(proj, &obs));
            rt.stage = if proj.acquire {
                Stage::Deposit
            } else {
                Stage::Pick
            };
        }
        rt.phase = Phase::Work;
        return continue_work(rt, proj);
    }
    if rt.clock.bound_reached() {
        return rt.yield_value(false);
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

pub(super) fn continue_work(rt: &mut BankRuntime, proj: &BankProj) -> Value {
    for _ in 0..64 {
        if let Some(effect) = step_stage(rt, proj) {
            return effect;
        }
    }
    rt.yield_value(false)
}

pub(super) fn step_stage(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    let obs = observation();
    if let Some(stop) = gate(rt, &obs) {
        return Some(stop);
    }
    if is_stock_stage(rt.stage) {
        return stock_step(rt, proj);
    }
    supply_step(rt, proj)
}

/// The gathering stages, before the supply passes.
fn is_stock_stage(stage: Stage) -> bool {
    matches!(
        stage,
        Stage::Pick
            | Stage::Deposit
            | Stage::SlotFree
            | Stage::Food
            | Stage::Key
            | Stage::Gear
            | Stage::Coins
    )
}

/// The gathering stages, in order.
fn stock_step(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    match rt.stage {
        Stage::Pick => pick(rt, proj),
        Stage::Deposit => deposit(rt, proj),
        Stage::SlotFree => slot_free(rt, proj),
        Stage::Food => food(rt, proj),
        Stage::Key => key_arm(rt, proj),
        Stage::Gear => gear(rt, proj),
        Stage::Coins => coins(rt, proj),
        _ => None,
    }
}

/// The supply and finish stages.
fn supply_step(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    match rt.stage {
        Stage::Style => style_supplies(rt, proj),
        Stage::Escape => escape_runes(rt, proj),
        Stage::Flasks => flasks(rt, proj),
        Stage::Wear => wear(rt, proj),
        Stage::Heal => heal(rt, proj),
        Stage::Topup => topup(rt, proj),
        Stage::Close => close_stage(rt, proj),
        Stage::Count => count_stage(rt, proj),
        _ => None,
    }
}

pub(super) fn pick(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    rt.stage = Stage::Deposit;
    if !(proj.style.eq_ignore_ascii_case("melee") && proj.has_pick_weapon) {
        return None;
    }
    let obs = observation();
    let mut names = Vec::new();
    for row in obs
        .bank
        .iter()
        .chain(obs.bank_side.iter())
        .chain(obs.equipment.iter())
    {
        if !row.name.is_empty() && !names.iter().any(|name: &String| eq_name(name, &row.name)) {
            names.push(row.name.clone());
        }
    }
    rt.phase = Phase::AckPick;
    Some(rt.emit(json!({ "kind": "pick-weapon", "names": names })))
}

pub(super) fn deposit(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    if !rt.deposits_ready {
        let obs = observation();
        let plan = rt.plan.clone();
        let keep = plan
            .as_ref()
            .map(|plan| {
                let keep = keep_names(proj, &obs);
                let _ = plan;
                keep
            })
            .unwrap_or_default();
        let mut rows: Vec<(String, i32)> = Vec::new();
        for row in &obs.bank_side {
            if row.count <= 0 {
                continue;
            }
            if row.name.is_empty() {
                return Some(rt.yield_value(false));
            }
            // Noted rows deposit even when the name is kept (frozen
            // `depositLoot` matches notes by id before the keep list).
            if (row.noted || !kept(&keep, &row.name)) && !rows.iter().any(|(_, id)| *id == row.id) {
                rows.push((row.name.clone(), row.id));
            }
        }
        rt.deposit_rows = rows;
        rt.deposits_ready = true;
        rt.deposit_i = 0;
    }
    let Some((name, id)) = rt.deposit_rows.get(rt.deposit_i).cloned() else {
        rt.stage = Stage::SlotFree;
        return None;
    };
    Some(emit_deposit(rt, &name, id, OpKind::Deposit))
}

pub(super) fn slot_free(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    if rt.slot_free_done {
        rt.stage = after_slot_free(proj);
        return None;
    }
    rt.slot_free_done = true;
    let obs = observation();
    let plan = rt.plan.as_ref();
    let needs = plan.map(|plan| plan.needs_shield).unwrap_or(false);
    let shield_only_bank = shield_only_in_bank(&obs);
    if !(needs && shield_only_bank && pack_full(&obs)) {
        rt.stage = after_slot_free(proj);
        return None;
    }
    let forms = food_forms(&proj.food_name);
    let food = obs
        .bank_side
        .iter()
        .chain(slotted(&obs))
        .find(|row| is_food_name(&row.name, &forms) && !row.name.is_empty())
        .map(|row| (row.name.clone(), row.id));
    let Some((name, id)) = food else {
        return Some(rt.yield_value(false));
    };
    rt.slot_free_done = false;
    Some(emit_deposit(rt, &name, id, OpKind::SlotFree))
}

/// The Dragonfire shield sits in the bank alone: none worn, none on the
/// bank side, none slotted.
fn shield_only_in_bank(obs: &BankObservation) -> bool {
    obs.bank
        .iter()
        .any(|row| row.count > 0 && eq_name(&row.name, SHIELD))
        && !equip_has_name(obs, SHIELD)
        && !obs
            .bank_side
            .iter()
            .any(|row| row.count > 0 && eq_name(&row.name, SHIELD))
        && !slotted_has_name(obs, SHIELD)
}

/// The deposit makes room first; the acquire stop takes the key next.
fn after_slot_free(proj: &BankProj) -> Stage {
    if proj.acquire {
        Stage::Key
    } else {
        Stage::Food
    }
}
