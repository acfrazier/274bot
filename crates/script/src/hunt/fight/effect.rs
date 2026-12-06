//! The Fight effect pump: one effect per `next`, the mode dispatch table
//! behind it, and the `dispatch` op router. The protect click wraps the
//! mode effect behind its ack; the mode handlers stay named here so the
//! dispatch table reads as the state machine it is.

use super::field::{anchor, at_tile};
use super::mode::{FightRuntime, IdleThen, Mode, WaitCond};
use super::observation::observation;
use super::projection::Projection;
use super::protect::protect_click_for;
use super::{
    alloc_token, parse_projection, token_of, with_runtime, Tile, HOP_MS, RE_ENGAGE_MS, RUNTIMES,
};
use serde_json::{json, Value};
use std::time::Duration;

pub(super) fn next_effect(
    rt: &mut FightRuntime,
    proj: &Projection,
    reply: Option<&Value>,
) -> Value {
    if rt.clock.frozen() {
        return rt.emit(json!({ "kind": "wait" }));
    }
    // A protect is inserted only after the mode consumed its preceding reply.
    // Its own queued ack resumes the saved effect, never the mode handler.
    if let Some(effect) = rt.deferred_effect.take() {
        return effect;
    }
    let effect = next_mode_effect(rt, proj, reply);
    if matches!(effect["kind"].as_str(), Some("yield" | "aborted" | "wait")) {
        return effect;
    }
    match protect_click_for(&mut rt.tables, &mut rt.threats, &mut rt.pending_protect) {
        Ok(Some(component_id)) => {
            rt.deferred_effect = Some(effect);
            rt.emit(json!({ "kind": "if-button", "component_id": component_id }))
        }
        Ok(None) => effect,
        Err(error) => {
            let reason = format!("Hunt protection unavailable: {error:?}");
            rt.notes.push(json!({ "kind": "log", "message": reason }));
            let mut effect = rt.aborted(&reason);
            effect["kind"] = json!("failed");
            effect
        }
    }
}

/// The frozen guard chain ahead of the mode table: an aborted runtime stays
/// aborted, an `eatOk` outside Eating is unexpected, and a frozen clock
/// waits. `Some` is the effect that ends this pass.
fn mode_guard(rt: &mut FightRuntime, reply: Option<&Value>) -> Option<Value> {
    if rt.mode == Mode::Aborted {
        return Some(rt.aborted("aborted"));
    }
    if reply.is_some_and(|r| r.get("eatOk").is_some()) && rt.mode != Mode::Eating {
        return Some(rt.aborted("unexpected eatOk"));
    }
    if rt.clock.frozen() {
        return Some(rt.emit(json!({ "kind": "wait" })));
    }
    None
}

/// The modes whose handler is one call: Idle starts the run, Status opens
/// the first pass, Pass runs the head, Eating consumes the eat reply, and
/// Aborted stays aborted.
fn mode_simple(rt: &mut FightRuntime, proj: &Projection, reply: Option<&Value>) -> Option<Value> {
    match rt.mode {
        Mode::Idle => Some(rt.start_execute(proj)),
        Mode::Status => {
            rt.mode = Mode::Pass;
            Some(rt.pass_from_head(proj))
        }
        Mode::Eating => {
            let ok = reply.and_then(|r| r.get("eatOk")).and_then(Value::as_bool);
            match ok {
                Some(false) => Some(rt.yield_now()),
                Some(true) => {
                    rt.mode = Mode::Pass;
                    Some(rt.after_eat(proj))
                }
                None => Some(rt.aborted("missing eatOk")),
            }
        }
        Mode::Pass => Some(rt.pass_from_head(proj)),
        Mode::Aborted => Some(rt.aborted("aborted")),
        _ => None,
    }
}

/// The arm-special step: a re-engage cadence (pending live target already
/// engaged, inside the re-engage window) idles rather than re-clicks.
fn mode_engaging_arm(rt: &mut FightRuntime, proj: &Projection) -> Value {
    // After arm-special during re-engage cadence (pending live target
    // already engaged), idle rather than re-click.
    if rt.engaged.is_some()
        && rt
            .pending_npc
            .as_ref()
            .is_some_and(|n| Some(n.index) == rt.engaged)
        && rt.now().saturating_duration_since(rt.engaged_at) < Duration::from_millis(RE_ENGAGE_MS)
    {
        let obs = observation();
        return rt.begin_idle(IdleThen::Continue, proj, &obs);
    }
    rt.after_arm(proj)
}

/// The npc reply step: a refused attack queues the refuse skip, an accepted
/// one sets the target.
fn mode_engaging_npc(rt: &mut FightRuntime, proj: &Projection, reply: Option<&Value>) -> Value {
    let queued = reply
        .and_then(|r| r.get("queued"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    rt.after_npc(queued, proj)
}

fn mode_wait_fed(rt: &mut FightRuntime, proj: &Projection) -> Value {
    let obs = observation();
    if rt.wait_cond_met(proj, &obs) {
        rt.mode = Mode::Pass;
        return rt.after_engage_settle(proj);
    }
    if rt.wait_until.is_some_and(|d| rt.now() >= d) {
        rt.mode = Mode::Pass;
        return rt.after_engage_settle(proj);
    }
    if !rt.wait_after_sustain {
        rt.wait_after_sustain = true;
        return rt.emit(json!({ "kind": "sustain" }));
    }
    rt.wait_after_sustain = false;
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

/// The idle cadence: one sustain, then the bone bury or a tick delay, then
/// the buried ack closes the idle.
fn mode_idling(rt: &mut FightRuntime, proj: &Projection, reply: Option<&Value>) -> Value {
    let obs = observation();
    if !rt.idle_after_sustain {
        rt.idle_after_sustain = true;
        let bury = proj.bury_bones
            && !obs.animating
            && obs
                .inv_names
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&proj.bone_name));
        if bury {
            return rt.emit(json!({ "kind": "bury", "name": proj.bone_name }));
        }
        return rt.emit(json!({ "kind": "delay-ticks", "n": 1 }));
    }
    if reply.and_then(|r| r.get("buried")).and_then(Value::as_bool) == Some(true) {
        return rt.emit(json!({ "kind": "count-burial" }));
    }
    rt.finish_idle(proj)
}

/// The walk-back leg: one `walk-to` per attempt, the anchor check ends it,
/// and the hold/ours or exhausted-attempt cases yield.
fn mode_walking(rt: &mut FightRuntime, proj: &Projection) -> Value {
    let obs = observation();
    let spot = anchor(proj);
    if at_tile(&obs, spot) {
        rt.mode = Mode::Pass;
        return rt.field_logic(proj);
    }
    if obs.hold || obs.ours {
        return rt.yield_now();
    }
    if !rt.walk_after_walk {
        return mode_walk_hop(rt, spot);
    }
    if at_tile(&obs, spot) {
        rt.mode = Mode::Pass;
        return rt.field_logic(proj);
    }
    if rt.wait_until.is_some_and(|d| rt.now() >= d) {
        return mode_walk_wait_over(rt, proj);
    }
    walk_sustain_or_delay(rt)
}

fn mode_walk_hop(rt: &mut FightRuntime, spot: Tile) -> Value {
    if rt.walk_attempts_left == 0 {
        return rt.yield_now();
    }
    rt.walk_attempts_left = rt.walk_attempts_left.saturating_sub(1);
    rt.walk_after_walk = true;
    rt.walk_after_sustain = false;
    rt.wait_until = Some(rt.now() + Duration::from_millis(HOP_MS));
    rt.wait_cond = WaitCond::AtAnchor;
    rt.emit(json!({
        "kind": "walk-to",
        "x": spot.x,
        "z": spot.z,
        "level": spot.level,
    }))
}

fn mode_walk_wait_over(rt: &mut FightRuntime, proj: &Projection) -> Value {
    rt.walk_after_walk = false;
    if rt.walk_attempts_left == 0 {
        return rt.yield_now();
    }
    next_effect(rt, proj, None)
}

fn walk_sustain_or_delay(rt: &mut FightRuntime) -> Value {
    if !rt.walk_after_sustain {
        rt.walk_after_sustain = true;
        return rt.emit(json!({ "kind": "sustain" }));
    }
    rt.walk_after_sustain = false;
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

fn next_mode_effect(rt: &mut FightRuntime, proj: &Projection, reply: Option<&Value>) -> Value {
    if let Some(v) = mode_guard(rt, reply) {
        return v;
    }
    if let Some(v) = mode_simple(rt, proj, reply) {
        return v;
    }
    match rt.mode {
        Mode::EngagingArm => mode_engaging_arm(rt, proj),
        Mode::EngagingNpc => mode_engaging_npc(rt, proj, reply),
        Mode::EngagingSetTarget => rt.after_set_target(proj),
        Mode::WaitFed => mode_wait_fed(rt, proj),
        Mode::Idling => mode_idling(rt, proj, reply),
        Mode::Walking => mode_walking(rt, proj),
        _ => rt.aborted("aborted"),
    }
}

pub(super) fn begin() -> Value {
    let token = alloc_token();
    let now = std::time::Instant::now();
    RUNTIMES.with(|m| {
        m.borrow_mut().insert(token, FightRuntime::new(token, now));
    });
    json!({ "kind": "started", "token": token })
}

fn op_validate(input: &Value) -> Value {
    let token = token_of(input);
    let proj = parse_projection(input);
    let obs = observation();
    match with_runtime(
        token,
        |rt| json!({ "value": super::field::validate_inner(rt, &proj, &obs), "token": token }),
    ) {
        Some(v) => v,
        None => json!({ "kind": "aborted", "reason": "unknown token", "value": false }),
    }
}

fn op_next(input: &Value) -> Value {
    let token = token_of(input);
    let proj = parse_projection(input);
    let reply = input.get("reply");
    match with_runtime(token, |rt| next_effect(rt, &proj, reply)) {
        Some(v) => v,
        None => json!({ "kind": "aborted", "reason": "unknown token" }),
    }
}

fn op_reset(input: &Value) -> Value {
    let token = token_of(input);
    match with_runtime(token, |rt| {
        rt.reset_task();
        json!({ "kind": "ok", "token": token })
    }) {
        Some(v) => v,
        None => json!({ "kind": "aborted", "reason": "unknown token" }),
    }
}

fn op_interrupt_watch(input: &Value) -> Value {
    let token = token_of(input);
    match with_runtime(token, |rt| {
        rt.interrupt_watch();
        json!({ "kind": "ok", "token": token })
    }) {
        Some(v) => v,
        None => json!({ "kind": "aborted", "reason": "unknown token" }),
    }
}

fn op_blocks_loot(input: &Value) -> Value {
    let token = token_of(input);
    let proj = parse_projection(input);
    let obs = observation();
    match with_runtime(
        token,
        |rt| json!({ "value": super::field::blocks_loot_inner(rt, &proj, &obs), "token": token }),
    ) {
        Some(v) => v,
        None => json!({ "kind": "aborted", "reason": "unknown token", "value": false }),
    }
}

pub fn dispatch(input: &Value) -> Value {
    match input.get("op").and_then(Value::as_str).unwrap_or("") {
        "begin" => begin(),
        "validate" => op_validate(input),
        "next" => op_next(input),
        "reset" => op_reset(input),
        "interruptWatch" => op_interrupt_watch(input),
        "blocksLoot" => op_blocks_loot(input),
        _ => json!({ "kind": "notImpl", "reason": "unknown op" }),
    }
}
