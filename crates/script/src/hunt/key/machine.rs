//! The AcquireKey step machine: the runtime, the phase table, the gate and
//! the effect emitters, and the decide/ack steps over the scene observation.

use super::scene::{KeyGround, KeyNpc, KeyObservation, KeyProj};
use super::{
    CELL, CORRIDOR, DOOR_MS, DROP_RADIUS, JAILER_RADIUS, JAILER_RESPAWN_MS, JAIL_KEY_ID, KBD_LOCS,
    KILL_MS, PICKUP_RADIUS, TAKE_CAP, WALK_LEG_MS,
};
use crate::hunt::fight::{in_area_body, Tile};
use crate::hunt::scene;
use crate::hunt::InstantTaskClock;
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Decide,
    AckLeave,
    AckWalk,
    AckTake,
    AckAttack,
    Respawn,
    Done,
    Aborted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WalkPurpose {
    Drop,
    Corridor,
}

pub(super) struct KeyRuntime {
    pub(super) clock: InstantTaskClock,
    token: u64,
    phase: Phase,
    walk_purpose: WalkPurpose,
    walk_dest: Option<Tile>,
    /// The walk wait the current walk leg polls; its ack carries it once.
    walk_token: Option<u64>,
    jailer_index: Option<i32>,
    take_attempts: u32,
    corridor_done: bool,
    saw_sustain: bool,
    /// Frozen status and log lines, delivered ahead of the next effect.
    notes: Vec<Value>,
    yielded: Option<bool>,
}

impl KeyRuntime {
    pub(super) fn new(token: u64) -> Self {
        Self {
            clock: InstantTaskClock::new(),
            token,
            phase: Phase::Decide,
            walk_purpose: WalkPurpose::Corridor,
            walk_dest: None,
            walk_token: None,
            jailer_index: None,
            take_attempts: 0,
            corridor_done: false,
            saw_sustain: false,
            notes: Vec::new(),
            yielded: None,
        }
    }

    fn emit(&mut self, mut v: Value) -> Value {
        v["token"] = json!(self.token);
        if !self.notes.is_empty() {
            v["notes"] = Value::Array(std::mem::take(&mut self.notes));
        }
        v
    }

    fn note(&mut self, kind: &str, message: &str) {
        self.notes.push(json!({ "kind": kind, "message": message }));
    }

    fn yield_value(&mut self, value: bool) -> Value {
        self.phase = Phase::Done;
        self.yielded = Some(value);
        self.clock.deadline = None;
        self.emit(json!({ "kind": "yield", "value": value }))
    }

    fn aborted(&mut self, reason: &str) -> Value {
        self.phase = Phase::Aborted;
        self.clock.deadline = None;
        self.emit(json!({ "kind": "aborted", "reason": reason }))
    }
}

pub(super) fn observation() -> KeyObservation {
    scene::with_scene(KeyObservation::from_scene)
}

fn live_dist(here: Tile, tile: Tile) -> i32 {
    if here.level != tile.level {
        return 1_000_000;
    }
    (here.x - tile.x).abs().max((here.z - tile.z).abs())
}

fn in_lair(proj: &KeyProj, obs: &KeyObservation) -> bool {
    let Some(here) = obs.here else {
        return false;
    };
    proj.area.contains(here, 1)
}

fn in_cell(obs: &KeyObservation) -> bool {
    let Some(here) = obs.here else {
        return false;
    };
    in_area_body(here, 1, &[CELL])
}

fn within_corridor(obs: &KeyObservation) -> bool {
    obs.here
        .is_some_and(|here| live_dist(here, CORRIDOR) <= PICKUP_RADIUS)
}

fn signal(obs: &KeyObservation) -> bool {
    obs.hold || obs.ours
}

fn has_key(obs: &KeyObservation) -> bool {
    obs.inv
        .iter()
        .any(|row| row.id == JAIL_KEY_ID && row.count > 0)
}

fn is_kbd(proj: &KeyProj, obs: &KeyObservation) -> bool {
    proj.key == "kbd-lair"
        || proj.route_present
        || proj.loc_ids.iter().any(|id| KBD_LOCS.contains(id))
        || obs.locs.iter().any(|id| KBD_LOCS.contains(id))
}

fn nearest_drop(obs: &KeyObservation) -> Option<KeyGround> {
    let here = obs.here?;
    obs.ground
        .iter()
        .filter(|row| row.id == JAIL_KEY_ID && live_dist(here, row.tile) <= DROP_RADIUS)
        .min_by_key(|row| live_dist(here, row.tile))
        .cloned()
}

fn nearest_jailer(obs: &KeyObservation) -> Option<KeyNpc> {
    let here = obs.here?;
    obs.npcs
        .iter()
        .filter(|npc| jailer_attacking(npc))
        .filter_map(|npc| jailer_network(npc, here))
        .filter(|(_, distance)| *distance <= JAILER_RADIUS)
        .min_by_key(|(_, distance)| *distance)
        .map(|(npc, _)| npc.clone())
}

/// A jailer that can attack.
fn jailer_attacking(npc: &KeyNpc) -> bool {
    npc.name == "Jailer" && npc.actions.iter().any(|action| action == "Attack")
}

/// The jailer's network tile and its distance from `here`.
fn jailer_network(npc: &KeyNpc, here: Tile) -> Option<(&KeyNpc, i32)> {
    npc.network
        .map(|network| (npc, scene::network_distance(here, network)))
}

fn jailer_live(obs: &KeyObservation, index: i32) -> bool {
    obs.npcs
        .iter()
        .any(|npc| npc.index == index && npc.name == "Jailer")
}

fn walk_wait_settled(token: u64) -> bool {
    scene::walk_wait(&json!({ "op": "settled", "token": token }))
        .as_bool()
        .unwrap_or(false)
}

pub(super) fn gate(rt: &mut KeyRuntime, proj: &KeyProj, obs: &KeyObservation) -> Option<Value> {
    if is_kbd(proj, obs) {
        return Some(rt.aborted("kbd-later"));
    }
    if in_cell(obs) {
        return Some(rt.aborted("cell-later"));
    }
    if signal(obs) || !obs.ingame {
        return Some(rt.yield_value(false));
    }
    if !proj.key_item_present {
        return Some(rt.yield_value(true));
    }
    if has_key(obs) {
        return Some(rt.yield_value(true));
    }
    None
}

fn poll(rt: &mut KeyRuntime) -> Value {
    if !rt.saw_sustain {
        rt.saw_sustain = true;
        return rt.emit(json!({ "kind": "sustain" }));
    }
    rt.saw_sustain = false;
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

fn emit_walk(rt: &mut KeyRuntime, tile: Tile, purpose: WalkPurpose) -> Value {
    rt.walk_dest = Some(tile);
    rt.walk_purpose = purpose;
    rt.walk_token = None;
    rt.phase = Phase::AckWalk;
    rt.clock.arm(WALK_LEG_MS);
    rt.emit(json!({
        "kind": "walk-near",
        "x": tile.x,
        "z": tile.z,
        "level": tile.level,
        "radius": PICKUP_RADIUS,
    }))
}

fn emit_obj(rt: &mut KeyRuntime, drop: &KeyGround) -> Value {
    rt.take_attempts = rt.take_attempts.saturating_add(1);
    rt.phase = Phase::AckTake;
    rt.saw_sustain = false;
    rt.clock.arm(DOOR_MS);
    rt.emit(json!({
        "kind": "obj",
        "x": drop.tile.x,
        "z": drop.tile.z,
        "level": drop.tile.level,
        "id": drop.id,
        "name": drop.name,
        "action": "Take",
    }))
}

fn begin_take(rt: &mut KeyRuntime, obs: &KeyObservation, drop: &KeyGround) -> Value {
    if drop.name.is_empty() {
        return rt.yield_value(false);
    }
    let Some(here) = obs.here else {
        return rt.yield_value(false);
    };
    if live_dist(here, drop.tile) > PICKUP_RADIUS {
        return emit_walk(rt, drop.tile, WalkPurpose::Drop);
    }
    if rt.take_attempts >= TAKE_CAP {
        return take_lost(rt);
    }
    emit_obj(rt, drop)
}

/// Frozen `takeJailKey`'s give-up line.
fn take_lost(rt: &mut KeyRuntime) -> Value {
    rt.note(
        "log",
        "the jail key was gone before it was picked up. Killing the Jailer again.",
    );
    rt.yield_value(false)
}

fn begin_attack(rt: &mut KeyRuntime, npc: &KeyNpc) -> Value {
    rt.jailer_index = Some(npc.index);
    rt.phase = Phase::AckAttack;
    rt.saw_sustain = false;
    rt.clock.arm(KILL_MS);
    rt.note("status", "fighting the Jailer for his key");
    rt.emit(json!({
        "kind": "npc",
        "name": "Jailer",
        "action": "Attack",
        "index": npc.index,
    }))
}

fn begin_respawn(rt: &mut KeyRuntime) -> Value {
    rt.phase = Phase::Respawn;
    rt.saw_sustain = false;
    rt.clock.arm(JAILER_RESPAWN_MS);
    rt.note("status", "waiting for the Jailer to respawn");
    rt.note(
        "log",
        "no Jailer in the prison corridor. Waiting out his respawn where we stand.",
    );
    poll(rt)
}

fn decide(rt: &mut KeyRuntime, proj: &KeyProj) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if in_lair(proj, &obs) {
        rt.phase = Phase::AckLeave;
        return rt.emit(json!({ "kind": "leave" }));
    }
    if let Some(drop) = nearest_drop(&obs) {
        return begin_take(rt, &obs, &drop);
    }
    if let Some(jailer) = nearest_jailer(&obs) {
        return begin_attack(rt, &jailer);
    }
    if !rt.corridor_done {
        if within_corridor(&obs) {
            rt.corridor_done = true;
        } else {
            return emit_walk(rt, CORRIDOR, WalkPurpose::Corridor);
        }
    }
    begin_respawn(rt)
}

fn ack_leave(rt: &mut KeyRuntime, proj: &KeyProj, reply: Option<&Value>) -> Value {
    let obs = observation();
    if is_kbd(proj, &obs) {
        return rt.aborted("kbd-later");
    }
    if in_cell(&obs) {
        return rt.aborted("cell-later");
    }
    if !super::scene::reply_left(reply) {
        return rt.yield_value(false);
    }
    rt.phase = Phase::Decide;
    decide(rt, proj)
}

fn ack_walk(rt: &mut KeyRuntime, proj: &KeyProj, reply: Option<&Value>) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if let Some(token) = super::scene::reply_u64(reply, "walkToken") {
        rt.walk_token = Some(token);
    }
    let Some(walk_token) = rt.walk_token else {
        return rt.aborted("missing walkToken");
    };
    let dest = rt.walk_dest.unwrap_or(CORRIDOR);
    let arrived = obs
        .here
        .is_some_and(|here| live_dist(here, dest) <= PICKUP_RADIUS);
    let settled = rt.clock.bound_reached() || walk_wait_settled(walk_token);
    if arrived {
        if rt.walk_purpose == WalkPurpose::Corridor {
            rt.corridor_done = true;
        }
        rt.phase = Phase::Decide;
        return decide(rt, proj);
    }
    if settled {
        return rt.yield_value(false);
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

fn ack_take(rt: &mut KeyRuntime, proj: &KeyProj) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if rt.clock.bound_reached() {
        if rt.take_attempts >= TAKE_CAP {
            return take_lost(rt);
        }
        rt.phase = Phase::Decide;
        return decide(rt, proj);
    }
    poll(rt)
}

fn ack_attack(rt: &mut KeyRuntime, proj: &KeyProj) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    let index = rt.jailer_index.unwrap_or(-1);
    if !jailer_live(&obs, index) {
        rt.jailer_index = None;
        rt.phase = Phase::Decide;
        return decide(rt, proj);
    }
    if rt.clock.bound_reached() {
        rt.note(
            "log",
            &format!("the Jailer outlived {}s of combat.", KILL_MS / 1000),
        );
        return rt.yield_value(false);
    }
    poll(rt)
}

fn respawn_step(rt: &mut KeyRuntime, proj: &KeyProj) -> Value {
    let obs = observation();
    if let Some(stop) = gate(rt, proj, &obs) {
        return stop;
    }
    if in_lair(proj, &obs) {
        rt.phase = Phase::AckLeave;
        return rt.emit(json!({ "kind": "leave" }));
    }
    if nearest_drop(&obs).is_some() || nearest_jailer(&obs).is_some() {
        rt.phase = Phase::Decide;
        return decide(rt, proj);
    }
    if rt.clock.bound_reached() {
        return rt.yield_value(false);
    }
    poll(rt)
}

pub(super) fn next_effect(rt: &mut KeyRuntime, proj: &KeyProj, reply: Option<&Value>) -> Value {
    if let Some(halt) = halted(rt, reply) {
        return halt;
    }
    match rt.phase {
        Phase::Decide => decide(rt, proj),
        Phase::AckLeave => ack_leave(rt, proj, reply),
        Phase::AckWalk => ack_walk(rt, proj, reply),
        Phase::AckTake => ack_take(rt, proj),
        Phase::AckAttack => ack_attack(rt, proj),
        Phase::Respawn => respawn_step(rt, proj),
        Phase::Done => rt.yield_value(rt.yielded.unwrap_or(false)),
        Phase::Aborted => rt.aborted("aborted"),
    }
}

/// The phases and replies that halt the trip before any step: an aborted
/// or finished run, an unexpected reply, or a frozen clock.
fn halted(rt: &mut KeyRuntime, reply: Option<&Value>) -> Option<Value> {
    if rt.phase == Phase::Aborted {
        return Some(rt.aborted("aborted"));
    }
    if rt.phase == Phase::Done {
        return Some(rt.yield_value(rt.yielded.unwrap_or(false)));
    }
    if super::scene::unexpected(reply) {
        return Some(rt.aborted("unexpected reply"));
    }
    if rt.clock.frozen() {
        return Some(rt.emit(json!({ "kind": "wait" })));
    }
    None
}
