//! The Velrak leg of the Cell step machine: find Velrak, walk to him, talk,
//! drive the dialogue and take the handoff. These steps share the gate, the
//! attempt and leave helpers and the decide loop in [`super::machine`], and
//! the talk and walk-to emitters live here.

use super::machine::{begin_cell_leave, decide, emit_delay, fail_attempt, gate};
use super::runtime::{AfterDelay, CellRuntime, LeaveContext, Phase};
use super::scene::{holds, in_cell, nearest_velrak, observation, talk_action};
use super::{CellNpc, CellProj, DOOR_MS, VELRAK_NAME, VELRAK_PREFER};
use crate::hunt::fight::Tile;
use crate::hunt::scene;
use crate::hunt::wire::contains_ignore;
use serde_json::{json, Value};

const DIALOG_STEPS: u32 = 120;
/// Frozen `driveDialog` (`primitives.ts:191-219`): a continue waits one tick,
/// an answer two, before the next page is read.
const CONTINUE_TICKS: u32 = 1;
const ANSWER_TICKS: u32 = 2;
/// Frozen `DIALOG_GAP_MS` 1500 at 600 ms ticks: how long a closed dialogue
/// may stay closed before the drive ends.
const DIALOG_GAP_TICKS: u32 = 3;

fn emit_walk_to(rt: &mut CellRuntime, tile: Tile, reclick: bool) -> Value {
    if !reclick {
        rt.velrak_reclick = 0;
    }
    rt.phase = Phase::AckVelrakWalk;
    rt.clock.arm(super::VELRAK_WALK_MS);
    rt.emit(json!({
        "kind": "walk-to",
        "x": tile.x,
        "z": tile.z,
        "level": tile.level,
    }))
}

pub(super) fn begin_velrak(rt: &mut CellRuntime) -> Value {
    emit_delay(rt, 2, AfterDelay::VelrakFind)
}

/// A failed talk leg: frozen `talkInCell` logs why, then `fetchFromVelrak`
/// logs the missing key.
fn talk_failed(rt: &mut CellRuntime, proj: &CellProj, why: &str) -> Value {
    rt.log(why);
    rt.log("Velrak handed over no key. Retrying.");
    fail_attempt(rt, proj)
}

/// The frozen refusal line every failed Velrak leg logs.
fn velrak_refused() -> String {
    format!("{VELRAK_NAME} refused the talk. Retrying.")
}

pub(super) fn velrak_find(rt: &mut CellRuntime, proj: &CellProj) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if holds(&obs, super::DUSTY_KEY_ID) && in_cell(&obs) {
        return begin_cell_leave(rt, proj, LeaveContext::Attempt);
    }
    if !in_cell(&obs) {
        rt.phase = Phase::Decide;
        return decide(rt, proj);
    }
    velrak_talk_leg(rt, proj, &obs)
}

/// The talk leg: find Velrak, walk to him if far, then talk.
fn velrak_talk_leg(rt: &mut CellRuntime, proj: &CellProj, obs: &super::CellObservation) -> Value {
    let Some(npc) = nearest_velrak(obs) else {
        return talk_failed(
            rt,
            proj,
            &format!("no {VELRAK_NAME} in the cell. Retrying."),
        );
    };
    let Some((here, target)) = obs.here.zip(npc.network) else {
        return talk_failed(rt, proj, &velrak_refused());
    };
    if scene::network_distance(here, target) > 1 {
        return emit_walk_to(rt, target, false);
    }
    emit_talk(rt, proj, &npc)
}

pub(super) fn ack_velrak_walk(rt: &mut CellRuntime, proj: &CellProj) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    let Some(npc) = nearest_velrak(&obs) else {
        return talk_failed(rt, proj, &velrak_refused());
    };
    let Some((here, target)) = obs.here.zip(npc.network) else {
        return talk_failed(rt, proj, &velrak_refused());
    };
    if scene::network_distance(here, target) <= 1 {
        return emit_talk(rt, proj, &npc);
    }
    if rt.clock.bound_reached() {
        return velrak_walk_bound(rt, proj, &target);
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

/// The walk deadline passed: one re-click, then the refusal.
fn velrak_walk_bound(rt: &mut CellRuntime, proj: &CellProj, target: &Tile) -> Value {
    if rt.velrak_reclick == 0 {
        rt.velrak_reclick = 1;
        return emit_walk_to(rt, *target, true);
    }
    talk_failed(rt, proj, &velrak_refused())
}

fn emit_talk(rt: &mut CellRuntime, proj: &CellProj, npc: &CellNpc) -> Value {
    let Some(action) = talk_action(&npc.actions) else {
        return talk_failed(rt, proj, &velrak_refused());
    };
    rt.click_acked = false;
    rt.phase = Phase::AckTalk;
    rt.clock.arm(DOOR_MS);
    rt.emit(json!({
        "kind": "npc",
        "name": npc.name,
        "action": action,
        "index": npc.index,
    }))
}

pub(super) fn ack_talk(rt: &mut CellRuntime, proj: &CellProj, reply: Option<&Value>) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if !rt.click_acked {
        if !super::projection::reply_flag(reply, "queued") {
            return talk_failed(rt, proj, &velrak_refused());
        }
        rt.click_acked = true;
    }
    if super::scene::dialog_ready(&obs) {
        rt.dialog_steps = 0;
        rt.dialog_pause = 0;
        rt.dialog_gap = 0;
        rt.clock.deadline = None;
        rt.phase = Phase::Dialog;
        return dialog_step(rt, proj);
    }
    if rt.clock.bound_reached() {
        return talk_failed(
            rt,
            proj,
            &format!("{VELRAK_NAME} never opened a dialogue. Retrying."),
        );
    }
    rt.poll()
}

fn begin_handoff(rt: &mut CellRuntime, proj: &CellProj) -> Value {
    rt.phase = Phase::AckHandoff;
    rt.clock.arm(DOOR_MS);
    handoff_step(rt, proj)
}

/// Frozen `driveDialog(VELRAK_PREFER)`: one click per page, then the page's
/// wait before the next read. A click is not acknowledged, so without the
/// wait the row would click the same page again in the same tick.
pub(super) fn dialog_step(rt: &mut CellRuntime, proj: &CellProj) -> Value {
    let pause = std::mem::take(&mut rt.dialog_pause);
    if pause > 0 {
        return rt.emit(json!({ "kind": "delay-ticks", "n": pause }));
    }
    if rt.dialog_steps >= DIALOG_STEPS {
        return begin_handoff(rt, proj);
    }
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if obs.chat_continue {
        return dialog_continue(rt);
    }
    if !obs.chat_options.is_empty() {
        return dialog_answer(rt, &obs);
    }
    dialog_idle(rt, proj, &obs)
}

/// A page with no continue and no options: wait out the gap for the next
/// page, then stop.
fn dialog_idle(rt: &mut CellRuntime, proj: &CellProj, obs: &super::CellObservation) -> Value {
    if super::scene::dialog_closed(obs) {
        // Frozen: wait out `DIALOG_GAP_MS` for the next page, then stop.
        if rt.dialog_gap >= DIALOG_GAP_TICKS {
            return begin_handoff(rt, proj);
        }
        rt.dialog_gap += 1;
        return rt.emit(json!({ "kind": "delay-ticks", "n": 1 }));
    }
    rt.dialog_steps += 1;
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

/// One continue page: count it, then wait the continue tick.
fn dialog_continue(rt: &mut CellRuntime) -> Value {
    rt.dialog_steps += 1;
    rt.dialog_gap = 0;
    rt.dialog_pause = CONTINUE_TICKS;
    rt.emit(json!({ "kind": "continue" }))
}

/// One answer page: prefer the frozen fragment, else the first option.
fn dialog_answer(rt: &mut CellRuntime, obs: &super::CellObservation) -> Value {
    rt.dialog_steps += 1;
    rt.dialog_gap = 0;
    rt.dialog_pause = ANSWER_TICKS;
    let option = preferred_slot(&obs.chat_options);
    rt.emit(json!({ "kind": "answer", "option": option }))
}

fn preferred_slot(options: &[String]) -> i32 {
    for fragment in VELRAK_PREFER {
        if let Some(idx) = options
            .iter()
            .position(|opt| contains_ignore(opt, fragment))
        {
            return idx as i32 + 1;
        }
    }
    options.len() as i32
}

pub(super) fn handoff_step(rt: &mut CellRuntime, proj: &CellProj) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if holds(&obs, super::DUSTY_KEY_ID) {
        return begin_cell_leave(rt, proj, LeaveContext::Attempt);
    }
    if rt.clock.bound_reached() {
        rt.log("Velrak handed over no key. Retrying.");
        return fail_attempt(rt, proj);
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}
