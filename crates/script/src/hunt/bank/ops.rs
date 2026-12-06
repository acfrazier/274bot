use super::effects::{emit_close, emit_log, emit_open, emit_wear, gate};
use super::inventory::{
    can_wear, count_id, eq_name, equip_has_name, food_count, food_forms, inv_empty, is_food_name,
    needs_shield, slotted, slotted_count_id, slotted_has_id, slotted_has_name,
};
use super::plan::{BankProj, Junk, KeyArm, Plan};
use super::replies::{bad_reply, reply_flag};
use super::scene::{observation, BankObservation, BankRow};
use super::state::{BankRuntime, OpKind, Pending, Phase, Stage};
use super::trip::{ack_leave, ack_open, ack_walk, continue_work, decide};
use super::{HEAL_BITES, HEAL_MISSES, SHIELD};
use serde_json::{json, Value};

pub(super) fn wear(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    if rt.in_topup {
        rt.stage = Stage::Heal;
        return None;
    }
    if !rt.wear_ready {
        rt.wear_names = wear_list(proj);
        rt.wear_i = 0;
        rt.wear_ready = true;
    }
    let obs = observation();
    while rt.wear_i < rt.wear_names.len() {
        let name = rt.wear_names[rt.wear_i].clone();
        if equip_has_name(&obs, &name) {
            rt.wear_i += 1;
            continue;
        }
        if let Some(row) = slotted(&obs).find(|row| eq_name(&row.name, &name)) {
            return Some(wear_pack_item(rt, &name, row));
        }
        if obs.bank_open && inv_empty(&obs) {
            return Some(emit_close(rt, OpKind::CloseWear));
        }
        rt.wear_i += 1;
    }
    rt.stage = if proj.acquire {
        Stage::Count
    } else {
        Stage::Heal
    };
    None
}

/// The wear pass list: shield when needed, weapon, range ammo, then the
/// card's wear names on a trip.
fn wear_list(proj: &BankProj) -> Vec<String> {
    let mut names = Vec::new();
    if needs_shield(proj) {
        names.push(SHIELD.to_string());
    }
    if !proj.weapon.is_empty() {
        names.push(proj.weapon.clone());
    }
    if proj.style.eq_ignore_ascii_case("range") && !proj.ammo.is_empty() {
        names.push(proj.ammo.clone());
    }
    if !proj.acquire {
        names.extend(proj.wear.iter().filter(|name| !name.is_empty()).cloned());
    }
    names
}

/// Wear a pack row that carries the Wear/Wield op, or log the refusal and
/// carry on without it.
fn wear_pack_item(rt: &mut BankRuntime, name: &str, row: &BankRow) -> Value {
    if can_wear(row) {
        rt.wear_owed.push(name.to_string());
        return emit_wear(rt, name);
    }
    if eq_name(name, SHIELD) {
        rt.shield_wear_refused = true;
    } else {
        rt.wear_refused.push(name.to_string());
    }
    rt.wear_i += 1;
    emit_log(
        rt,
        format!("WARNING: '{name}' has no Wear or Wield. Carrying on."),
    )
}

/// Frozen `healUp`'s closing line, once a heal has started.
fn heal_finished(rt: &mut BankRuntime, obs: &BankObservation) {
    if let Some(from) = rt.heal_from.take() {
        rt.log(format!(
            "healed {from}% to {}% before heading back",
            hp_percent(obs)
        ));
    }
}

fn hp_fraction(obs: &BankObservation) -> f64 {
    if obs.hp_base > 0 {
        obs.hp_effective as f64 / obs.hp_base as f64
    } else {
        1.0
    }
}

fn hp_percent(obs: &BankObservation) -> i32 {
    (hp_fraction(obs) * 100.0).round() as i32
}

pub(super) fn heal(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    if rt.heal_done {
        rt.stage = Stage::Topup;
        return None;
    }
    let obs = observation();
    let forms = food_forms(&proj.food_name);
    let fraction = hp_fraction(&obs);
    let food_here = obs
        .bank_side
        .iter()
        .any(|row| row.count > 0 && !row.noted && is_food_name(&row.name, &forms))
        || slotted(&obs).any(|row| !row.noted && is_food_name(&row.name, &forms));
    if fraction >= proj.heal_to || !food_here && rt.heal_attempts == 0 {
        rt.heal_done = true;
        rt.stage = Stage::Topup;
        heal_finished(rt, &obs);
        return None;
    }
    if rt.heal_from.is_none() && rt.heal_attempts == 0 {
        rt.heal_from = Some(hp_percent(&obs));
        rt.status("eating up before the trip back".into());
    }
    if obs.bank_open {
        return Some(emit_close(rt, OpKind::CloseHeal));
    }
    if rt.heal_attempts >= HEAL_BITES || rt.heal_misses >= HEAL_MISSES {
        rt.heal_done = true;
        rt.stage = Stage::Topup;
        heal_finished(rt, &obs);
        return None;
    }
    let Some(row) = slotted(&obs)
        .find(|row| !row.noted && is_food_name(&row.name, &forms))
        .cloned()
    else {
        rt.heal_done = true;
        rt.stage = Stage::Topup;
        heal_finished(rt, &obs);
        return None;
    };
    Some(begin_eat(rt, &obs, &row))
}

/// One bite: remember the row, arm the heal wait, ask for the Eat.
fn begin_eat(rt: &mut BankRuntime, obs: &BankObservation, row: &BankRow) -> Value {
    rt.eat_name.clone_from(&row.name);
    rt.eat_id = row.id;
    rt.heal_attempts += 1;
    rt.heal_ticks = 0;
    rt.click_acked = false;
    rt.pending = Some(Pending {
        kind: OpKind::CloseHeal,
        name: row.name.clone(),
        id: row.id,
        fail_trip: false,
        before_inv: row.count,
        before_bank: 0,
        before_side: 0,
        before_hp: obs.hp_effective,
        seq: 0,
        x_seq: 0,
        generation: obs.bank_generation,
    });
    rt.phase = Phase::WaitHeal;
    rt.clock.deadline = None;
    rt.emit(json!({ "kind": "held", "name": row.name, "action": "Eat" }))
}

pub(super) fn topup(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    if rt.topup_done {
        rt.stage = Stage::Close;
        return None;
    }
    Some(start_topup(rt, proj))
}

/// After the final close: a trip counts itself; the acquire stop wears
/// its gear (frozen `Bank.close()` then `equipGear`).
fn after_close(proj: &BankProj) -> Stage {
    if proj.acquire {
        Stage::Wear
    } else {
        Stage::Count
    }
}

pub(super) fn close_stage(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    let obs = observation();
    if obs.bank_open {
        return Some(emit_close(rt, OpKind::CloseFinal));
    }
    rt.stage = after_close(proj);
    None
}

pub(super) fn count_stage(rt: &mut BankRuntime, proj: &BankProj) -> Option<Value> {
    let obs = observation();
    if obs.bank_open {
        return Some(emit_close(rt, OpKind::CloseFinal));
    }
    if !ready_with(rt, proj, &obs) {
        return Some(rt.yield_value(false));
    }
    // The acquire stop is not a trip: frozen `acquireKey` neither counts
    // it nor heads back.
    if proj.acquire {
        return Some(rt.yield_value(true));
    }
    if !rt.counted {
        rt.counted = true;
        rt.phase = Phase::AckCount;
        return Some(rt.emit(json!({ "kind": "count-bank-trip" })));
    }
    rt.phase = Phase::AckRestock;
    Some(rt.emit(json!({
        "kind": "status",
        "message": restock_heading(proj),
    })))
}

/// The restock line: where the trip heads back to.
fn restock_heading(proj: &BankProj) -> String {
    if proj.target.is_empty() {
        "restocked, heading back to the monsters".to_string()
    } else {
        format!(
            "restocked, heading back to the {}s",
            proj.target.to_lowercase()
        )
    }
}

fn ready_with(rt: &BankRuntime, proj: &BankProj, obs: &BankObservation) -> bool {
    if obs.bank_open {
        return false;
    }
    let Some(plan) = &rt.plan else {
        return false;
    };
    if key_not_ready(plan, obs)
        || shield_not_worn(rt, plan, obs)
        || food_not_restocked(proj, plan, obs)
        || junk_still_held(plan, obs)
    {
        return false;
    }
    !gear_still_owed(rt, obs)
}

/// The plan's key arm is not satisfied: a held-or-bank key that never
/// landed in the pack.
fn key_not_ready(plan: &Plan, obs: &BankObservation) -> bool {
    match plan.key {
        KeyArm::Held | KeyArm::Bank => !slotted_has_id(obs, plan.key_id),
        _ => false,
    }
}

/// The shield was seen but is neither worn nor slotted, or the wear pass
/// refused it while a spare sits in the pack.
fn shield_not_worn(rt: &BankRuntime, plan: &Plan, obs: &BankObservation) -> bool {
    (plan.needs_shield
        && plan.shield_seen
        && !equip_has_name(obs, SHIELD)
        && !slotted_has_name(obs, SHIELD))
        || (rt.shield_wear_refused && slotted_has_name(obs, SHIELD))
}

/// The owed food was never restocked.
fn food_not_restocked(proj: &BankProj, plan: &Plan, obs: &BankObservation) -> bool {
    plan.food_owed && food_count(obs, &food_forms(&proj.food_name)) == 0
}

/// A deposit leftover is still held (noted-only names watch the noted
/// form alone).
fn junk_still_held(plan: &Plan, obs: &BankObservation) -> bool {
    plan.junk.iter().any(|junk| junk_held(junk, obs))
}

/// One deposit leftover and whether its held form is still in the pack.
fn junk_held(junk: &Junk, obs: &BankObservation) -> bool {
    slotted(obs).any(|row| eq_name(&row.name, &junk.name) && (!junk.noted_only || row.noted))
}

/// An owed gear piece is still not worn (a refused piece does not count).
fn gear_still_owed(rt: &BankRuntime, obs: &BankObservation) -> bool {
    rt.wear_owed.iter().any(|name| owed_gear(rt, obs, name))
}

/// One owed piece: not refused, and not worn.
fn owed_gear(rt: &BankRuntime, obs: &BankObservation, name: &str) -> bool {
    !rt.wear_refused.iter().any(|refused| eq_name(refused, name)) && !equip_has_name(obs, name)
}

fn op_proved(rt: &BankRuntime, obs: &BankObservation) -> bool {
    let Some(pending) = &rt.pending else {
        return false;
    };
    match pending.kind {
        OpKind::CloseWear | OpKind::CloseHeal | OpKind::CloseFinal => !obs.bank_open,
        OpKind::Wear => equip_has_name(obs, &pending.name),
        // Only the selected id leaving the pack proves this deposit: another
        // row of the same name, or any freed slot, is not this row.
        OpKind::Deposit | OpKind::SlotFree => {
            obs.bank_generation == pending.generation
                && obs.bank_op_result
                && obs.bank_op_result_seq > pending.seq
                && count_id(&obs.bank_side, pending.id) < pending.before_side
        }
        OpKind::Withdraw => {
            let landed = slotted_count_id(obs, pending.id) > pending.before_inv
                || count_id(&obs.bank, pending.id) < pending.before_bank
                || obs
                    .bank_side
                    .iter()
                    .any(|row| row.id == pending.id && row.count > 0)
                || slotted_has_id(obs, pending.id);
            obs.bank_generation == pending.generation
                && obs.bank_op_result
                && obs.bank_op_result_seq > pending.seq
                && landed
        }
        OpKind::WithdrawX => {
            let landed = slotted_count_id(obs, pending.id) > pending.before_inv
                || count_id(&obs.bank, pending.id) < pending.before_bank;
            obs.bank_generation == pending.generation
                && obs.withdraw_x_result
                && obs.withdraw_x_result_seq > pending.x_seq
                && landed
        }
    }
}

fn stale_generation(rt: &BankRuntime, obs: &BankObservation) -> bool {
    let Some(pending) = &rt.pending else {
        return false;
    };
    matches!(
        pending.kind,
        OpKind::Deposit | OpKind::SlotFree | OpKind::Withdraw | OpKind::WithdrawX
    ) && obs.bank_open
        && obs.bank_generation != pending.generation
}

fn finish_op(rt: &mut BankRuntime, proj: &BankProj) -> Value {
    let kind = rt.pending.as_ref().map(|pending| pending.kind);
    let name = rt
        .pending
        .as_ref()
        .map(|pending| pending.name.clone())
        .unwrap_or_default();
    match kind {
        Some(OpKind::Deposit) => rt.deposit_i += 1,
        Some(OpKind::SlotFree) => rt.slot_free_done = true,
        Some(OpKind::Withdraw) | Some(OpKind::WithdrawX) => finish_withdraw(rt, proj, &name),
        Some(OpKind::Wear) => {
            rt.wear_i += 1;
            rt.log(format!("wearing {name}"));
        }
        Some(OpKind::CloseWear) => {}
        Some(OpKind::CloseHeal) => {}
        Some(OpKind::CloseFinal) => rt.stage = after_close(proj),
        None => {}
    }
    rt.pending = None;
    rt.phase = Phase::Work;
    continue_work(rt, proj)
}

/// The withdraw arms of a finished op: the food round count and the gear
/// line (frozen `needOne`).
fn finish_withdraw(rt: &mut BankRuntime, proj: &BankProj, name: &str) {
    if rt.stage == Stage::Food {
        let forms = food_forms(&proj.food_name);
        let have = food_count(&observation(), &forms);
        let before = rt
            .pending
            .as_ref()
            .map(|pending| pending.before_inv)
            .unwrap_or(0);
        if have <= before {
            rt.food_done = true;
        } else {
            rt.food_rounds += 1;
        }
    }
    // Frozen `needOne`.
    if rt.stage == Stage::Gear {
        rt.log(format!("withdrew {name}"));
    }
}

fn timeout_op(rt: &mut BankRuntime, proj: &BankProj) -> Value {
    let kind = rt.pending.as_ref().map(|pending| pending.kind);
    let fail = rt.pending.as_ref().is_some_and(|pending| pending.fail_trip);
    let name = rt
        .pending
        .as_ref()
        .map(|pending| pending.name.clone())
        .unwrap_or_default();
    if fail
        || matches!(
            kind,
            Some(OpKind::CloseFinal)
                | Some(OpKind::CloseHeal)
                | Some(OpKind::CloseWear)
                | Some(OpKind::SlotFree)
        )
    {
        return rt.yield_value(false);
    }
    match kind {
        Some(OpKind::Wear) => timeout_wear(rt, &name),
        Some(OpKind::Deposit) => rt.deposit_i += 1,
        Some(OpKind::Withdraw) | Some(OpKind::WithdrawX) => timeout_withdraw(rt, &name),
        _ => {}
    }
    rt.pending = None;
    rt.phase = Phase::Work;
    continue_work(rt, proj)
}

/// The timed-out wear: the refusal is recorded and the pass moves on.
fn timeout_wear(rt: &mut BankRuntime, name: &str) {
    if eq_name(name, SHIELD) {
        rt.shield_wear_refused = true;
    } else if !name.is_empty() {
        rt.wear_refused.push(name.to_string());
    }
    rt.wear_i += 1;
}

/// The timed-out withdraw: the food stage ends, the gear stage warns.
fn timeout_withdraw(rt: &mut BankRuntime, name: &str) {
    if rt.stage == Stage::Food {
        rt.food_done = true;
    }
    if rt.stage == Stage::Gear {
        rt.log(format!(
            "WARNING: no '{name}' in the bank. Carrying on with the gear already worn."
        ));
    }
}

fn ack_op(rt: &mut BankRuntime, proj: &BankProj, reply: Option<&Value>) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, &obs) {
        return stop;
    }
    if !click_queued(rt, reply) {
        return rt.yield_value(false);
    }
    let kind = rt.pending.as_ref().map(|pending| pending.kind);
    if matches!(
        kind,
        Some(OpKind::CloseWear) | Some(OpKind::CloseHeal) | Some(OpKind::CloseFinal)
    ) {
        return ack_close(rt, proj, &obs);
    }
    resolve_op(rt, proj, &obs)
}

/// Resolve a posted op while waiting: a stale generation yields, a proved
/// op finishes, a reached bound times out, otherwise wait one more tick.
fn resolve_op(rt: &mut BankRuntime, proj: &BankProj, obs: &BankObservation) -> Value {
    if stale_generation(rt, obs) {
        return rt.yield_value(false);
    }
    if op_proved(rt, obs) {
        return finish_op(rt, proj);
    }
    if rt.clock.bound_reached() {
        return timeout_op(rt, proj);
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

/// The posted click is queued, or the first click is acknowledged here.
fn click_queued(rt: &mut BankRuntime, reply: Option<&Value>) -> bool {
    if rt.click_acked {
        return true;
    }
    if !reply_flag(reply, "queued") {
        return false;
    }
    rt.click_acked = true;
    true
}

/// The close arms of an ack: done when the bank shut, yield on the bound,
/// otherwise keep waiting.
fn ack_close(rt: &mut BankRuntime, proj: &BankProj, obs: &BankObservation) -> Value {
    if !obs.bank_open {
        return finish_op(rt, proj);
    }
    if rt.clock.bound_reached() {
        return rt.yield_value(false);
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

fn heal_proved(rt: &BankRuntime, obs: &BankObservation) -> bool {
    let Some(pending) = &rt.pending else {
        return false;
    };
    slotted_count_id(obs, pending.id) < pending.before_inv || obs.hp_effective > pending.before_hp
}

fn ack_heal(rt: &mut BankRuntime, proj: &BankProj, reply: Option<&Value>) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, &obs) {
        return stop;
    }
    if obs.bank_open {
        return emit_close(rt, OpKind::CloseHeal);
    }
    if !rt.click_acked {
        if !reply_flag(reply, "queued") {
            rt.heal_misses += 1;
        }
        rt.click_acked = true;
    }
    if heal_proved(rt, &obs) {
        return heal_landed(rt, proj, &obs);
    }
    heal_missed(rt, proj, &obs)
}

/// The bite landed: more food and bites left means keep eating, otherwise
/// the heal is done and the trip heads for the top-up.
fn heal_landed(rt: &mut BankRuntime, proj: &BankProj, obs: &BankObservation) -> Value {
    rt.bite_landed = true;
    rt.heal_misses = 0;
    rt.pending = None;
    let forms = food_forms(&proj.food_name);
    let fraction = hp_fraction(obs);
    let more = fraction < proj.heal_to
        && slotted(obs).any(|row| !row.noted && is_food_name(&row.name, &forms))
        && rt.heal_attempts < HEAL_BITES
        && rt.heal_misses < HEAL_MISSES;
    rt.phase = Phase::Work;
    if more {
        return continue_work(rt, proj);
    }
    rt.heal_done = true;
    rt.stage = Stage::Topup;
    heal_finished(rt, obs);
    start_topup(rt, proj)
}

/// The bite missed: every second tick counts one miss; enough misses end
/// the heal and head for the top-up.
fn heal_missed(rt: &mut BankRuntime, proj: &BankProj, obs: &BankObservation) -> Value {
    rt.heal_ticks += 1;
    if rt.heal_ticks >= 2 {
        rt.heal_misses += 1;
        rt.heal_ticks = 0;
        rt.click_acked = false;
        if rt.heal_misses >= HEAL_MISSES || rt.heal_attempts >= HEAL_BITES {
            rt.heal_done = true;
            rt.phase = Phase::Work;
            rt.stage = Stage::Topup;
            heal_finished(rt, obs);
            return start_topup(rt, proj);
        }
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

fn start_topup(rt: &mut BankRuntime, proj: &BankProj) -> Value {
    if rt.bite_landed && proj.withdraw_food && !rt.topup_done {
        rt.topup_done = true;
        rt.in_topup = true;
        return emit_open(rt, true);
    }
    rt.topup_done = true;
    rt.stage = Stage::Close;
    rt.phase = Phase::Work;
    continue_work(rt, proj)
}

pub(super) fn next_effect(rt: &mut BankRuntime, proj: &BankProj, reply: Option<&Value>) -> Value {
    if let Some(halt) = halted(rt, reply) {
        return halt;
    }
    match rt.phase {
        Phase::Decide => decide(rt, proj),
        Phase::AckLeave => ack_leave(rt, proj, reply),
        Phase::AckWalk => ack_walk(rt, proj, reply),
        Phase::AckOpen => ack_open(rt, proj, reply),
        Phase::Work => continue_work(rt, proj),
        Phase::WaitOp => ack_op(rt, proj, reply),
        Phase::WaitHeal => ack_heal(rt, proj, reply),
        _ => resume_phase(rt, proj),
    }
}

/// The ack pauses that resume on the next step, plus the finished and
/// aborted runs.
fn resume_phase(rt: &mut BankRuntime, proj: &BankProj) -> Value {
    match rt.phase {
        Phase::AckLog | Phase::AckPick | Phase::AckCount => {
            rt.phase = Phase::Work;
            continue_work(rt, proj)
        }
        Phase::AckPark => rt.yield_value(false),
        Phase::AckRestock => rt.yield_value(true),
        Phase::Done => rt.yield_value(rt.yielded.unwrap_or(false)),
        Phase::Aborted => rt.aborted("aborted"),
        _ => rt.yield_value(false),
    }
}

/// The replies and phases that halt the trip before any step: an
/// unexpected reply, an aborted run, a finished run, or a frozen clock.
fn halted(rt: &mut BankRuntime, reply: Option<&Value>) -> Option<Value> {
    if bad_reply(reply) {
        return Some(rt.aborted("unexpected reply"));
    }
    if rt.phase == Phase::Aborted {
        return Some(rt.aborted("aborted"));
    }
    if rt.phase == Phase::Done {
        return Some(rt.yield_value(rt.yielded.unwrap_or(false)));
    }
    if rt.clock.frozen() {
        return Some(rt.emit(json!({ "kind": "wait" })));
    }
    None
}
