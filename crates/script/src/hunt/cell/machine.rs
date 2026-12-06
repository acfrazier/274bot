//! The Cell step machine: the gate, the effect emitters, the decide and
//! ack steps over the observation, and the step dispatch.

use super::projection::reply_flag;
use super::runtime::{AfterDelay, CellRuntime, LeaveContext, Phase, WalkPurpose};
use super::scene::{
    complete, holds, in_cell, in_lair, is_kbd, nearest_door, observation, usable_jail_key,
};
use super::velrak::{
    ack_talk, ack_velrak_walk, begin_velrak, dialog_step, handoff_step, velrak_find,
};
use super::{CellProj, DOOR_MS, JAIL_DOOR, JAIL_DOOR_INSIDE};
use crate::hunt::effect::walk_wait_settled;
use crate::hunt::fight::Tile;
use crate::hunt::geometry::live_dist;
use crate::hunt::wire::reply_u64;
use serde_json::{json, Value};

pub(super) fn with_cell<T>(token: u64, f: impl FnOnce(&mut CellRuntime) -> T) -> Option<T> {
    super::CELL_RUNTIMES.with(|m| m.borrow_mut().get_mut(&token).map(f))
}

pub(super) fn gate(
    rt: &mut CellRuntime,
    proj: &CellProj,
    obs: &super::CellObservation,
) -> Option<Value> {
    if is_kbd(proj, obs) {
        return Some(rt.aborted("kbd-later"));
    }
    if obs.hold || obs.ours || !obs.ingame {
        return Some(rt.yield_value(false));
    }
    // Frozen `leaveCell(h)` takes no site: only the door matters.
    if proj.leave_only {
        return None;
    }
    if !proj.key_item_present {
        return Some(rt.yield_value(true));
    }
    if complete(obs) {
        return Some(rt.yield_value(true));
    }
    None
}

pub(super) fn emit_delay(rt: &mut CellRuntime, n: u32, after: AfterDelay) -> Value {
    rt.after_delay = after;
    rt.phase = Phase::AfterDelay;
    rt.emit(json!({ "kind": "delay-ticks", "n": n }))
}

fn emit_walk(
    rt: &mut CellRuntime,
    tile: Tile,
    radius: i32,
    near: bool,
    purpose: WalkPurpose,
) -> Value {
    rt.walk_dest = Some(tile);
    rt.walk_purpose = purpose;
    rt.walk_token = None;
    rt.phase = Phase::AckWalk;
    rt.clock.arm(super::WALK_LEG_MS);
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

pub(super) fn fail_attempt(rt: &mut CellRuntime, proj: &CellProj) -> Value {
    if rt.failing || rt.attempts >= proj.max_attempts {
        // Frozen `fetchFromVelrak` ends every attempt back in the corridor.
        if rt.leave_context != LeaveContext::Spent && in_cell(&observation()) {
            rt.clock.deadline = None;
            rt.walk_token = None;
            rt.click_acked = false;
            return begin_cell_leave(rt, proj, LeaveContext::Spent);
        }
        return rt.yield_value(false);
    }
    rt.failing = true;
    rt.attempt_open = false;
    rt.phase = Phase::Decide;
    rt.clock.deadline = None;
    rt.walk_token = None;
    rt.click_acked = false;
    let out = decide(rt, proj);
    rt.failing = false;
    out
}

fn leave_failed(rt: &mut CellRuntime, proj: &CellProj) -> Value {
    match rt.leave_context {
        LeaveContext::Pump | LeaveContext::Only | LeaveContext::Spent => rt.yield_value(false),
        // The leave was this attempt's last leg: no second door try.
        LeaveContext::Attempt if rt.attempts >= proj.max_attempts => rt.yield_value(false),
        LeaveContext::Attempt => fail_attempt(rt, proj),
    }
}

fn leave_done(rt: &mut CellRuntime, proj: &CellProj) -> Value {
    let obs = observation();
    if rt.leave_context == LeaveContext::Only {
        return rt.yield_value(!in_cell(&obs));
    }
    if holds(&obs, super::DUSTY_KEY_ID) {
        return rt.yield_value(true);
    }
    match rt.leave_context {
        LeaveContext::Pump => {
            rt.phase = Phase::Decide;
            rt.clock.deadline = None;
            decide(rt, proj)
        }
        LeaveContext::Attempt => fail_attempt(rt, proj),
        LeaveContext::Only | LeaveContext::Spent => rt.yield_value(false),
    }
}

fn ensure_attempt(rt: &mut CellRuntime, proj: &CellProj) -> Option<Value> {
    if rt.attempt_open {
        return None;
    }
    if rt.attempts >= proj.max_attempts {
        return Some(rt.yield_value(false));
    }
    rt.attempts += 1;
    rt.attempt_open = true;
    None
}

pub(super) fn decide(rt: &mut CellRuntime, proj: &CellProj) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if proj.leave_only {
        return begin_cell_leave(rt, proj, LeaveContext::Only);
    }
    if in_lair(proj, &obs) && !in_cell(&obs) && !rt.lair_left {
        rt.phase = Phase::AckLeaveLair;
        return rt.emit(json!({ "kind": "leave" }));
    }
    decide_entry(rt, proj, &obs)
}

/// The first entry into the cell: a pump-start leave before any attempt.
fn decide_entry(rt: &mut CellRuntime, proj: &CellProj, obs: &super::CellObservation) -> Value {
    if !rt.entered_retry {
        rt.entered_retry = true;
        if in_cell(obs) {
            return begin_cell_leave(rt, proj, LeaveContext::Pump);
        }
    }
    if let Some(stop) = ensure_attempt(rt, proj) {
        return stop;
    }
    decide_after_attempt(rt, proj, obs)
}

/// The decision once an attempt is open: the cell contents pick the leg.
fn decide_after_attempt(
    rt: &mut CellRuntime,
    proj: &CellProj,
    obs: &super::CellObservation,
) -> Value {
    if in_cell(obs) && holds(obs, super::DUSTY_KEY_ID) {
        return begin_cell_leave(rt, proj, LeaveContext::Attempt);
    }
    if in_cell(obs) {
        return begin_velrak(rt);
    }
    if !holds(obs, super::JAIL_KEY_ID) {
        rt.phase = Phase::AckKey;
        return rt.emit(json!({ "kind": "key" }));
    }
    begin_door(rt, proj)
}

fn begin_door(rt: &mut CellRuntime, proj: &CellProj) -> Value {
    let obs = observation();
    if in_cell(&obs) {
        return if holds(&obs, super::DUSTY_KEY_ID) {
            begin_cell_leave(rt, proj, LeaveContext::Attempt)
        } else {
            begin_velrak(rt)
        };
    }
    let Some(here) = obs.here else {
        return rt.yield_value(false);
    };
    if live_dist(here, JAIL_DOOR) > 1 {
        return emit_walk(rt, JAIL_DOOR, 1, true, WalkPurpose::DoorNear);
    }
    if here != JAIL_DOOR {
        return emit_walk(rt, JAIL_DOOR, 0, false, WalkPurpose::DoorExact);
    }
    emit_delay(rt, 2, AfterDelay::Unlock)
}

pub(super) fn begin_cell_leave(rt: &mut CellRuntime, proj: &CellProj, ctx: LeaveContext) -> Value {
    rt.leave_context = ctx;
    let obs = observation();
    if !in_cell(&obs) {
        return leave_done(rt, proj);
    }
    let Some(here) = obs.here else {
        return leave_failed(rt, proj);
    };
    rt.status("walking back to the cell door");
    if here != JAIL_DOOR_INSIDE {
        return emit_walk(rt, JAIL_DOOR_INSIDE, 0, false, WalkPurpose::LeaveExact);
    }
    emit_delay(rt, 2, AfterDelay::LeaveOpen)
}

fn ack_leave_lair(rt: &mut CellRuntime, proj: &CellProj, reply: Option<&Value>) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if !reply_flag(reply, "left") {
        return rt.yield_value(false);
    }
    rt.lair_left = true;
    rt.phase = Phase::Decide;
    decide(rt, proj)
}

fn ack_key(rt: &mut CellRuntime, proj: &CellProj, reply: Option<&Value>) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if in_cell(&obs) && holds(&obs, super::DUSTY_KEY_ID) {
        return begin_cell_leave(rt, proj, LeaveContext::Attempt);
    }
    if in_cell(&obs) {
        return begin_velrak(rt);
    }
    if !reply_flag(reply, "held") || !holds(&obs, super::JAIL_KEY_ID) {
        return fail_attempt(rt, proj);
    }
    rt.phase = Phase::Decide;
    decide(rt, proj)
}

fn ack_walk(rt: &mut CellRuntime, proj: &CellProj, reply: Option<&Value>) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if let Some(token) = reply_u64(reply, "walkToken") {
        rt.walk_token = Some(token);
    }
    let Some(walk_token) = rt.walk_token else {
        return rt.aborted("missing walkToken");
    };
    let here = obs.here;
    let dest = rt.walk_dest.unwrap_or(JAIL_DOOR);
    let settled = rt.clock.bound_reached() || walk_wait_settled(walk_token);
    match rt.walk_purpose {
        WalkPurpose::DoorNear => ack_walk_door_near(rt, proj, here, dest, settled),
        WalkPurpose::DoorExact => ack_walk_door_exact(rt, proj, here, settled),
        WalkPurpose::LeaveExact => ack_walk_leave_exact(rt, proj, here, settled),
        WalkPurpose::LeaveNear => ack_walk_leave_near(rt, proj, settled),
    }
}

fn ack_walk_door_near(
    rt: &mut CellRuntime,
    proj: &CellProj,
    here: Option<Tile>,
    dest: Tile,
    settled: bool,
) -> Value {
    let arrived = here.is_some_and(|h| live_dist(h, dest) <= 1);
    if arrived {
        return begin_door(rt, proj);
    }
    if settled {
        return fail_attempt(rt, proj);
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

fn ack_walk_door_exact(
    rt: &mut CellRuntime,
    proj: &CellProj,
    here: Option<Tile>,
    settled: bool,
) -> Value {
    if here == Some(JAIL_DOOR) {
        return emit_delay(rt, 2, AfterDelay::Unlock);
    }
    if settled {
        rt.log("could not stand at the cell door. Retrying.");
        return fail_attempt(rt, proj);
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

fn ack_walk_leave_exact(
    rt: &mut CellRuntime,
    _proj: &CellProj,
    here: Option<Tile>,
    settled: bool,
) -> Value {
    if here == Some(JAIL_DOOR_INSIDE) {
        return emit_delay(rt, 2, AfterDelay::LeaveOpen);
    }
    if settled {
        rt.log(
            "the inside of the cell door is occupied. Opening it from wherever the walk stopped.",
        );
        return emit_walk(rt, JAIL_DOOR_INSIDE, 2, true, WalkPurpose::LeaveNear);
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

fn ack_walk_leave_near(rt: &mut CellRuntime, _proj: &CellProj, settled: bool) -> Value {
    if settled {
        return emit_delay(rt, 2, AfterDelay::LeaveOpen);
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

fn unlock(rt: &mut CellRuntime, proj: &CellProj) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if in_cell(&obs) {
        return if holds(&obs, super::DUSTY_KEY_ID) {
            begin_cell_leave(rt, proj, LeaveContext::Attempt)
        } else {
            begin_velrak(rt)
        };
    }
    if obs.here != Some(JAIL_DOOR) {
        return fail_attempt(rt, proj);
    }
    let (Some(door), Some(key)) = (nearest_door(&obs), usable_jail_key(&obs)) else {
        rt.log("no cell door in reach, or the jail key is gone. Retrying.");
        return fail_attempt(rt, proj);
    };
    rt.click_acked = false;
    rt.phase = Phase::AckUnlock;
    rt.clock.arm(DOOR_MS);
    rt.status("unlocking the cell");
    rt.emit(json!({
        "kind": "use-on",
        "name": key.name,
        "id": key.id,
        "slot": key.slot,
        "x": door.tile.x,
        "z": door.tile.z,
        "level": door.tile.level,
    }))
}

fn proved_inside(rt: &mut CellRuntime, proj: &CellProj) -> Value {
    rt.phase = Phase::Decide;
    rt.clock.deadline = None;
    rt.click_acked = false;
    let obs = observation();
    if holds(&obs, super::DUSTY_KEY_ID) {
        begin_cell_leave(rt, proj, LeaveContext::Attempt)
    } else {
        begin_velrak(rt)
    }
}

fn ack_unlock(rt: &mut CellRuntime, proj: &CellProj, reply: Option<&Value>) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if !rt.click_acked {
        if !reply_flag(reply, "queued") {
            return fail_attempt(rt, proj);
        }
        rt.click_acked = true;
    }
    if in_cell(&obs) {
        return proved_inside(rt, proj);
    }
    if rt.clock.bound_reached() {
        rt.log("the cell door did not let us in. Retrying.");
        return fail_attempt(rt, proj);
    }
    rt.poll()
}

fn leave_open(rt: &mut CellRuntime, proj: &CellProj) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if !in_cell(&obs) {
        return leave_done(rt, proj);
    }
    let Some(door) = nearest_door(&obs) else {
        rt.log("no cell door to open from the inside. Retrying.");
        return leave_failed(rt, proj);
    };
    rt.click_acked = false;
    rt.phase = Phase::AckOpen;
    rt.clock.arm(DOOR_MS);
    rt.emit(json!({
        "kind": "loc",
        "x": door.tile.x,
        "z": door.tile.z,
        "level": door.tile.level,
        "action": "Open",
        "id": door.id,
    }))
}

fn ack_open(rt: &mut CellRuntime, proj: &CellProj, reply: Option<&Value>) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if !rt.click_acked {
        if !reply_flag(reply, "queued") {
            rt.log("no cell door to open from the inside. Retrying.");
            return leave_failed(rt, proj);
        }
        rt.click_acked = true;
    }
    if obs.here.is_some() && !in_cell(&obs) {
        return leave_done(rt, proj);
    }
    if rt.clock.bound_reached() {
        rt.log("the cell door did not let us out. Retrying.");
        return leave_failed(rt, proj);
    }
    rt.poll()
}

pub(super) fn next_effect(rt: &mut CellRuntime, proj: &CellProj, reply: Option<&Value>) -> Value {
    if rt.phase == Phase::Aborted {
        return rt.aborted("aborted");
    }
    if rt.phase == Phase::Done {
        return rt.yield_value(rt.yielded.unwrap_or(false));
    }
    if rt.clock.frozen() {
        return rt.emit(json!({ "kind": "wait" }));
    }
    phase_step(rt, proj, reply)
}

fn phase_step(rt: &mut CellRuntime, proj: &CellProj, reply: Option<&Value>) -> Value {
    match rt.phase {
        Phase::Decide => decide(rt, proj),
        Phase::AckLeaveLair => ack_leave_lair(rt, proj, reply),
        Phase::AckKey => ack_key(rt, proj, reply),
        Phase::AckWalk => ack_walk(rt, proj, reply),
        Phase::AfterDelay => after_delay_step(rt, proj),
        Phase::AckUnlock => ack_unlock(rt, proj, reply),
        Phase::AckVelrakWalk => ack_velrak_walk(rt, proj),
        Phase::AckTalk => ack_talk(rt, proj, reply),
        other => late_phase_step(rt, proj, reply, other),
    }
}

fn late_phase_step(
    rt: &mut CellRuntime,
    proj: &CellProj,
    reply: Option<&Value>,
    phase: Phase,
) -> Value {
    match phase {
        Phase::Dialog => dialog_step(rt, proj),
        Phase::AckHandoff => handoff_step(rt, proj),
        Phase::AckOpen => ack_open(rt, proj, reply),
        other => terminal_phase(rt, other),
    }
}

fn after_delay_step(rt: &mut CellRuntime, proj: &CellProj) -> Value {
    match rt.after_delay {
        AfterDelay::Unlock => unlock(rt, proj),
        AfterDelay::VelrakFind => velrak_find(rt, proj),
        AfterDelay::LeaveOpen => leave_open(rt, proj),
    }
}

/// The phases a finished run rests in; the guards above already ended them.
fn terminal_phase(rt: &mut CellRuntime, phase: Phase) -> Value {
    match phase {
        Phase::Done => rt.yield_value(rt.yielded.unwrap_or(false)),
        Phase::Aborted => rt.aborted("aborted"),
        _ => rt.emit(json!({ "kind": "wait" })),
    }
}
