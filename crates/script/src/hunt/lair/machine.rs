//! The Enter step machine: the gate-kind start, the stand and walk legs, the
//! talk, fee, gate and approach steps, and the phase dispatch.

use super::projection::{unexpected, EnterProj};
use super::runtime::{EnterRuntime, Kind, Phase};
use super::scene::{
    coin_count, fragment_index, held_key, in_area, is_kbd, loc_by_id, nearest_npc, need_coins,
    observation, paid_now, prepaid, signal,
};
use super::EnterObservation;
use super::{set_fee_paid, APPROACH_LEG_MS, DOOR_MS, PAY_MS, STAND_MS, TALK_ATTEMPTS};
use crate::hunt::effect::walk_wait_settled;
use crate::hunt::fight::Tile;
use crate::hunt::geometry::{distance_to, nearest_spot};
use crate::hunt::wire::{contains_ignore, reply_u64};
use serde_json::{json, Value};

/// The origin tile a missing stand or leg falls back to.
const ORIGIN: Tile = Tile {
    x: 0,
    z: 0,
    level: 0,
};

pub(super) fn with_enter<T>(token: u64, f: impl FnOnce(&mut EnterRuntime) -> T) -> Option<T> {
    super::ENTER_RUNTIMES.with(|m| m.borrow_mut().get_mut(&token).map(f))
}

/// The gate-kind start: inside yields true, kbd aborts, then the Talk, Fee,
/// Gateless and Door kinds each stamp their first status.
fn start(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    let obs = observation();
    if in_area(proj, &obs) {
        return rt.yield_value(true);
    }
    if is_kbd(proj) {
        return rt.aborted("kbd-later");
    }
    if proj.talk.is_some() {
        return start_talk(rt, proj);
    }
    if proj.fee.is_some() {
        return start_fee(rt, proj, &obs);
    }
    start_gate(rt, proj)
}

fn start_talk(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    rt.kind = Kind::Talk;
    rt.phase = Phase::EmitStand;
    let npc = proj
        .talk
        .as_ref()
        .map(|t| t.npc.as_str())
        .unwrap_or("guard");
    rt.emit(json!({ "kind": "status", "message": format!("walking to the {npc}") }))
}

fn start_fee(rt: &mut EnterRuntime, proj: &EnterProj, obs: &EnterObservation) -> Value {
    let Some(fee) = proj.fee.clone() else {
        return rt.yield_value(false);
    };
    rt.kind = Kind::Fee;
    if need_coins(rt, proj, obs) {
        let held = coin_count(obs);
        return rt.log(
            format!(
                "the way in costs {} coins and the pack holds {held}. Banking for more.",
                fee.coins
            ),
            Phase::YieldFalse,
        );
    }
    rt.phase = Phase::EmitStand;
    rt.emit(json!({ "kind": "status", "message": format!("walking to {}", fee.npc) }))
}

fn start_gate(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    if proj.gate.is_none() {
        rt.kind = Kind::Gateless;
        rt.phase = Phase::Approach;
        return rt.emit(json!({ "kind": "status", "message": "walking into the dungeon" }));
    }
    rt.kind = if proj.key_item.is_some() {
        Kind::Keyed
    } else {
        Kind::Door
    };
    rt.phase = Phase::EmitStand;
    rt.emit(json!({ "kind": "status", "message": "walking to the dungeon gate" }))
}

/// The stand leg: walk-near for the Talk and Fee stands, walk for the gate.
fn emit_stand(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    let (tile, radius, near) = match rt.kind {
        Kind::Talk => (proj.talk.as_ref().map(|t| t.stand), 2, true),
        Kind::Fee => (proj.fee.as_ref().map(|f| f.stand), 2, true),
        Kind::Keyed | Kind::Door => (proj.gate.as_ref().map(|g| g.outside), 0, false),
        _ => return rt.aborted("no stand"),
    };
    let Some(tile) = tile else {
        return rt.aborted("no stand");
    };
    rt.stand = Some(tile);
    rt.walk_token = None;
    rt.stand_radius = radius;
    rt.clock.arm(STAND_MS);
    rt.phase = Phase::AckStand;
    if near {
        rt.emit(json!({
            "kind": "walk-near",
            "x": tile.x,
            "z": tile.z,
            "level": tile.level,
            "radius": radius,
        }))
    } else {
        rt.emit(json!({
            "kind": "walk",
            "x": tile.x,
            "z": tile.z,
            "level": tile.level,
        }))
    }
}

fn arrived(here: Option<Tile>, dest: Tile, radius: i32) -> bool {
    here.is_some_and(|h| distance_to(dest, h) <= radius)
}

/// The stand ack: settle the walk token, yield on signal, advance once arrived.
fn ack_stand(rt: &mut EnterRuntime, proj: &EnterProj, reply: Option<&Value>) -> Value {
    if let Some(token) = reply_u64(reply, "walkToken") {
        rt.walk_token = Some(token);
    }
    let Some(walk_token) = rt.walk_token else {
        return rt.aborted("missing walkToken");
    };
    let obs = observation();
    if signal(&obs) {
        return rt.yield_value(false);
    }
    let dest = rt.stand.unwrap_or(ORIGIN);
    let radius = rt.stand_radius;
    if arrived(obs.here, dest, radius) {
        return after_stand(rt, proj);
    }
    if rt.clock.bound_reached() || walk_wait_settled(walk_token) {
        return rt.yield_value(false);
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

/// After the stand: the Talk arm talks, the Fee arm settles or pays, the door
/// arms wait out the delay before the gate.
fn after_stand(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    match rt.kind {
        Kind::Talk => talk_attempt(rt, proj),
        Kind::Fee => after_stand_fee(rt, proj),
        Kind::Keyed | Kind::Door => {
            rt.phase = Phase::AfterDelay;
            rt.emit(json!({ "kind": "delay-ticks", "n": 2 }))
        }
        _ => rt.aborted("no stand arm"),
    }
}

/// The Fee arm of the stand: a prepaid fee skips to the entrance, otherwise
/// walk to the doorman and pay.
fn after_stand_fee(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    if prepaid(rt, proj) {
        let npc = proj
            .fee
            .as_ref()
            .map(|f| f.npc.as_str())
            .unwrap_or("doorman");
        rt.phase = Phase::Settle;
        rt.quiet = 0;
        rt.settle_i = 0;
        return rt.emit(json!({
            "kind": "log",
            "message": format!("{npc} is already paid from the last attempt, going straight to the entrance"),
        }));
    }
    rt.phase = Phase::EmitPay;
    let npc = proj
        .fee
        .as_ref()
        .map(|f| f.npc.as_str())
        .unwrap_or("doorman");
    rt.emit(json!({ "kind": "status", "message": format!("paying {npc}") }))
}

/// One talk attempt: prove if inside, watch the tower after the last try,
/// otherwise talk to the nearest guard.
fn talk_attempt(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    let obs = observation();
    if in_area(proj, &obs) {
        return proved(rt, proj);
    }
    if rt.attempt >= TALK_ATTEMPTS {
        return watch_tower(rt, proj);
    }
    let Some(talk) = proj.talk.clone() else {
        return rt.yield_value(false);
    };
    rt.attempt += 1;
    if let Some(npc) = nearest_npc(&obs, &talk.npc, &talk.op) {
        rt.phase = Phase::AckTalk;
        return rt.emit(json!({
            "kind": "npc",
            "name": npc.name,
            "action": talk.op,
            "index": npc.index,
        }));
    }
    rt.log(
        format!("no {} in the scene to talk past. Retrying.", talk.npc),
        Phase::AckStand,
    )
}

fn watch_tower(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    let npc = proj
        .talk
        .as_ref()
        .map(|t| t.npc.as_str())
        .unwrap_or("guard");
    rt.log(
        format!("the {npc} did not let us past. It needs Watch Tower complete. Retrying."),
        Phase::YieldFalse,
    )
}

/// The dialogue step: answer the choose fragment, otherwise continue or wait.
fn dialog_step(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    let obs = observation();
    if signal(&obs) {
        return rt.yield_value(false);
    }
    let choose = proj
        .talk
        .as_ref()
        .map(|t| t.choose.clone())
        .unwrap_or_default();
    if !obs.chat_options.is_empty() {
        if let Some(idx) = fragment_index(&obs.chat_options, &choose) {
            rt.phase = Phase::Proof;
            rt.clock.arm(DOOR_MS);
            return rt.emit(json!({ "kind": "answer", "option": idx as i32 + 1 }));
        }
        return watch_tower(rt, proj);
    }
    if obs.chat_continue {
        return rt.emit(json!({ "kind": "continue" }));
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

/// The pay step: talk to the doorman and arm the pay clock.
fn emit_pay(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    let obs = observation();
    let Some(fee) = proj.fee.clone() else {
        return rt.yield_value(false);
    };
    let Some(npc) = nearest_npc(&obs, &fee.npc, &fee.op) else {
        return rt.log(
            format!("no {} in the scene to pay. Retrying.", fee.npc),
            Phase::YieldFalse,
        );
    };
    rt.chat_mark = obs.chat_lines.iter().map(|l| l.seq).max().unwrap_or(0);
    rt.coin_mark = coin_count(&obs);
    rt.clock.arm(PAY_MS);
    rt.phase = Phase::AckPay;
    rt.emit(json!({
        "kind": "npc",
        "name": npc.name,
        "action": fee.op,
        "index": npc.index,
    }))
}

/// The pay loop: settle once the fee shows paid, retry on a dead clock,
/// otherwise drive the payment dialogue.
fn pay_step(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    let obs = observation();
    if signal(&obs) {
        return rt.yield_value(false);
    }
    if paid_now(rt, proj, &obs) {
        set_fee_paid(Some(proj.key.clone()));
        rt.phase = Phase::Settle;
        rt.quiet = 0;
        rt.settle_i = 0;
        let fee = proj.fee.as_ref();
        let npc = fee.map(|f| f.npc.as_str()).unwrap_or("doorman");
        let prepaid_line = fee.map(|f| f.prepaid_line.as_str()).unwrap_or("");
        let coins = fee.map(|f| f.coins).unwrap_or(0);
        let message = if obs
            .chat_lines
            .iter()
            .any(|line| line.seq > rt.chat_mark && contains_ignore(&line.text, prepaid_line))
        {
            format!("{npc} says the fee is already paid")
        } else {
            format!("paid {npc} {coins} coins")
        };
        return rt.emit(json!({ "kind": "log", "message": message }));
    }
    if rt.clock.bound_reached() {
        let npc = proj
            .fee
            .as_ref()
            .map(|f| f.npc.as_str())
            .unwrap_or("doorman");
        return rt.log(
            format!("{npc} took no payment. Retrying."),
            Phase::YieldFalse,
        );
    }
    if obs.chat_continue {
        return rt.emit(json!({ "kind": "continue" }));
    }
    if obs.main_modal_id != -1 {
        return rt.emit(json!({ "kind": "close-modal" }));
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

/// The settle step: drain the chat and modal, then walk to the entrance once
/// the quiet budget runs out.
fn settle_step(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    let obs = observation();
    if signal(&obs) {
        return rt.yield_value(false);
    }
    rt.settle_i = rt.settle_i.saturating_add(1);
    if obs.chat_continue {
        rt.quiet = 0;
        return rt.emit(json!({ "kind": "continue" }));
    }
    if obs.main_modal_id != -1 {
        rt.quiet = 0;
        return rt.emit(json!({ "kind": "close-modal" }));
    }
    if obs.chat_open {
        rt.quiet = 0;
        return rt.emit(json!({ "kind": "delay-ticks", "n": 1 }));
    }
    rt.quiet = rt.quiet.saturating_add(1);
    if rt.quiet >= 3 || rt.settle_i >= 40 {
        return emit_entrance(rt, proj);
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

/// Walk to the dungeon entrance the fee gate named.
fn emit_entrance(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    let Some(fee) = proj.fee.clone() else {
        return rt.yield_value(false);
    };
    let obs = observation();
    let Some(door) = loc_by_id(&obs, fee.entrance_loc, 8) else {
        return rt.log(
            "the dungeon entrance is not in the scene yet. Retrying.".into(),
            Phase::YieldFalse,
        );
    };
    rt.phase = Phase::AckAct;
    rt.clock.arm(DOOR_MS);
    rt.emit(json!({
        "kind": "loc",
        "x": door.x,
        "z": door.z,
        "level": door.level,
        "action": fee.entrance_op,
        "id": door.id,
    }))
}

/// The gate delay: open the gate, or use the key on it when the kind needs one.
fn after_delay(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    let Some(gate) = proj.gate.clone() else {
        return rt.yield_value(false);
    };
    let obs = observation();
    let door = loc_by_id(&obs, gate.loc_id, 5);
    let key = proj
        .key_item
        .as_ref()
        .and_then(|(id, _)| held_key(&obs, *id));
    if door.is_none() || (proj.key_item.is_some() && key.is_none()) {
        return rt.log(
            "the gate is not in the scene yet, or the key is gone. Retrying.".into(),
            Phase::YieldFalse,
        );
    }
    let door = door.expect("door location checked before use");
    rt.phase = Phase::AckAct;
    rt.clock.arm(DOOR_MS);
    if let Some(key) = key {
        rt.emit(json!({
            "kind": "use-on",
            "name": key.name,
            "id": key.id,
            "slot": key.slot,
            "x": door.x,
            "z": door.z,
            "level": door.level,
        }))
    } else {
        rt.emit(json!({
            "kind": "loc",
            "x": door.x,
            "z": door.z,
            "level": door.level,
            "action": gate.op,
            "id": door.id,
        }))
    }
}

/// The proof step: inside proves, a dead clock fails, otherwise wait.
fn proof_step(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    let obs = observation();
    if signal(&obs) {
        return rt.yield_value(false);
    }
    if in_area(proj, &obs) {
        return proved(rt, proj);
    }
    if rt.clock.bound_reached() {
        return proof_failed(rt, proj);
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

/// The proof failure: a Talk kind with tries left retries the talk, otherwise
/// log the kind-specific retry.
fn proof_failed(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    if rt.kind == Kind::Talk && rt.attempt < TALK_ATTEMPTS {
        rt.phase = Phase::AckStand;
        return talk_attempt(rt, proj);
    }
    let message = match rt.kind {
        Kind::Fee => "the entrance did not let us through. Retrying.".to_string(),
        Kind::Talk => {
            let npc = proj
                .talk
                .as_ref()
                .map(|t| t.npc.as_str())
                .unwrap_or("guard");
            format!("the {npc} did not let us past. It needs Watch Tower complete. Retrying.")
        }
        _ => "the gate did not let us through. Retrying.".to_string(),
    };
    rt.log(message, Phase::YieldFalse)
}

/// The proof success: mark proved, drop a fee proof, then walk the approach.
fn proved(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    rt.proved = true;
    if rt.kind == Kind::Fee {
        set_fee_paid(None);
    }
    let message = match rt.kind {
        Kind::Talk => {
            let npc = proj
                .talk
                .as_ref()
                .map(|t| t.npc.as_str())
                .unwrap_or("guard");
            format!("the {npc} let us past")
        }
        Kind::Fee => "inside the dungeon".to_string(),
        _ => "inside the dragon lair".to_string(),
    };
    rt.phase = Phase::Approach;
    rt.approach_started = false;
    rt.emit(json!({ "kind": "log", "message": message }))
}

/// One approach leg: pick the next stop, walk to it, or finish the approach.
fn approach_pick(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    let obs = observation();
    if signal(&obs) && !rt.proved {
        return rt.yield_value(false);
    }
    if proj.approach.is_empty() || obs.here.is_none() {
        return after_approach(rt, proj);
    }
    if !rt.approach_started {
        rt.approach_started = true;
        rt.approach_cursor = nearest_spot(obs.here.unwrap_or(ORIGIN), &proj.approach);
    }
    while let Some(stop) = usize::try_from(rt.approach_cursor)
        .ok()
        .and_then(|i| proj.approach.get(i).copied())
    {
        if obs.here.is_some_and(|here| distance_to(stop, here) <= 1) {
            rt.approach_cursor += 1;
            continue;
        }
        rt.leg = Some(stop);
        rt.walk_token = None;
        rt.clock.arm(APPROACH_LEG_MS);
        rt.phase = Phase::AckApproach;
        return rt.emit(json!({
            "kind": "walk",
            "x": stop.x,
            "z": stop.z,
            "level": stop.level,
        }));
    }
    after_approach(rt, proj)
}

/// The approach ack: settle the leg, advance the cursor, or keep walking.
fn ack_approach(rt: &mut EnterRuntime, proj: &EnterProj, reply: Option<&Value>) -> Value {
    if let Some(token) = reply_u64(reply, "walkToken") {
        rt.walk_token = Some(token);
    }
    let Some(walk_token) = rt.walk_token else {
        return rt.aborted("missing walkToken");
    };
    let obs = observation();
    if signal(&obs) && !rt.proved {
        return rt.yield_value(false);
    }
    let leg = rt.leg.unwrap_or(ORIGIN);
    let done =
        arrived(obs.here, leg, 1) || walk_wait_settled(walk_token) || rt.clock.bound_reached();
    if done {
        rt.approach_cursor += 1;
        rt.phase = Phase::Approach;
        return approach_pick(rt, proj);
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

/// The approach end: a Gateless kind reports the lair, otherwise the proof or
/// the in-area read decides the yield.
fn after_approach(rt: &mut EnterRuntime, proj: &EnterProj) -> Value {
    let obs = observation();
    if rt.kind == Kind::Gateless {
        if in_area(proj, &obs) {
            return rt.log("inside the dragon lair".into(), Phase::Start);
        }
        return rt.log(
            "the walk in did not reach the dungeon. Retrying.".into(),
            Phase::YieldFalse,
        );
    }
    if rt.proved || in_area(proj, &obs) {
        return rt.yield_value(true);
    }
    rt.yield_value(false)
}

/// Whether a reply carries a queued flag the ack arms read.
fn queued(reply: Option<&Value>) -> bool {
    reply
        .and_then(|r| r.get("queued"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The step dispatch: an aborted run, an unexpected reply or a frozen clock
/// short-circuits, otherwise the phase table steps the machine.
pub(super) fn next_effect(rt: &mut EnterRuntime, proj: &EnterProj, reply: Option<&Value>) -> Value {
    if rt.phase == Phase::Aborted {
        return rt.aborted("aborted");
    }
    if unexpected(reply) {
        return rt.aborted("unexpected reply");
    }
    if rt.clock.frozen() {
        return rt.emit(json!({ "kind": "wait" }));
    }
    dispatch_phase(rt, proj, reply)
}

/// The phase table, first half: the entry, stand, talk and pay phases step
/// their handler; the rest falls through to [`dispatch_late`].
fn dispatch_phase(rt: &mut EnterRuntime, proj: &EnterProj, reply: Option<&Value>) -> Value {
    match rt.phase {
        Phase::Start => start(rt, proj),
        Phase::EmitStand => emit_stand(rt, proj),
        Phase::AckStand => ack_stand(rt, proj, reply),
        Phase::AckTalk => ack_talk(rt, proj, reply),
        Phase::Dialog => dialog_step(rt, proj),
        Phase::EmitPay => emit_pay(rt, proj),
        Phase::AckPay => ack_pay(rt, proj, reply),
        Phase::PayLoop => pay_step(rt, proj),
        _ => dispatch_late(rt, proj, reply),
    }
}

/// The phase table, second half: the settle, proof and approach phases step
/// their handler. The entry phases never reach here.
fn dispatch_late(rt: &mut EnterRuntime, proj: &EnterProj, reply: Option<&Value>) -> Value {
    match rt.phase {
        Phase::Settle => settle_step(rt, proj),
        Phase::AfterDelay => after_delay(rt, proj),
        Phase::AckAct => ack_act(rt, proj, reply),
        Phase::Proof => proof_step(rt, proj),
        Phase::Approach => approach_pick(rt, proj),
        Phase::AckApproach => ack_approach(rt, proj, reply),
        Phase::YieldFalse => rt.yield_value(false),
        Phase::Aborted => rt.aborted("aborted"),
        _ => unreachable!(),
    }
}

/// The talk ack: an unqueued reply retries the talk, otherwise drive the
/// dialogue.
fn ack_talk(rt: &mut EnterRuntime, proj: &EnterProj, reply: Option<&Value>) -> Value {
    if !queued(reply) {
        return talk_attempt(rt, proj);
    }
    rt.phase = Phase::Dialog;
    dialog_step(rt, proj)
}

/// The pay ack: an unqueued reply yields, otherwise drive the pay loop.
fn ack_pay(rt: &mut EnterRuntime, proj: &EnterProj, reply: Option<&Value>) -> Value {
    if !queued(reply) {
        return rt.yield_value(false);
    }
    rt.phase = Phase::PayLoop;
    pay_step(rt, proj)
}

/// The act ack: an unqueued reply yields, otherwise arm the proof clock and
/// prove.
fn ack_act(rt: &mut EnterRuntime, proj: &EnterProj, reply: Option<&Value>) -> Value {
    if !queued(reply) {
        return rt.yield_value(false);
    }
    rt.phase = Phase::Proof;
    if rt.clock.deadline.is_none() {
        rt.clock.arm(DOOR_MS);
    }
    proof_step(rt, proj)
}
