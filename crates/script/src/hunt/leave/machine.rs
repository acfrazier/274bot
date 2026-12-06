use super::projection::{
    arrived, escape_of, in_area, is_kbd, loc_by_id, observation, reply_u64, shortfall, signal,
    unexpected, ExitLoc, Gate, LeaveProj,
};
use super::{DOOR_MS, WALK_LEG_MS};
use crate::hunt::fight::Tile;
use crate::hunt::scene;
use crate::hunt::InstantTaskClock;
use api::game_data::SelectedGameData;
use serde_json::{json, Value};

const CAST_CAP: u32 = 3;
const LOC_WITHIN: i32 = 5;
const OUT_OF_LAIR: &str = "out of the dragon lair";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Start,
    Teleport,
    AckTeleport,
    Proof,
    AfterDelay,
    WalkFamily,
    AckWalk,
    EmitFallback,
    FindLoc,
    AckLoc,
    Aborted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProofKind {
    Cast,
    Exit,
    Gate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WalkPurpose {
    ExitStand,
    GateExact,
    GateFallback,
    GatelessOut,
    PostGateOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    Undecided,
    Exit,
    Gateless,
    Gate,
}

pub(super) struct LeaveRuntime {
    pub(super) clock: InstantTaskClock,
    token: u64,
    phase: Phase,
    cont: Phase,
    family: Family,
    proof: ProofKind,
    walk_purpose: WalkPurpose,
    casts: u32,
    saw_sustain: bool,
    walk_dest: Option<Tile>,
    /// The walk wait the current leg polls; its ack carries it once.
    walk_token: Option<u64>,
    walk_radius: i32,
    pending_loc: Option<(i32, String)>,
}

impl LeaveRuntime {
    pub(super) fn new(token: u64) -> Self {
        Self {
            clock: InstantTaskClock::new(),
            token,
            phase: Phase::Start,
            cont: Phase::Start,
            family: Family::Undecided,
            proof: ProofKind::Cast,
            walk_purpose: WalkPurpose::GatelessOut,
            casts: 0,
            saw_sustain: false,
            walk_dest: None,
            walk_token: None,
            walk_radius: 0,
            pending_loc: None,
        }
    }

    fn emit(&self, mut v: Value) -> Value {
        v["token"] = json!(self.token);
        v
    }

    fn yield_value(&mut self, value: bool) -> Value {
        self.phase = Phase::Start;
        self.family = Family::Undecided;
        self.casts = 0;
        self.saw_sustain = false;
        self.walk_dest = None;
        self.pending_loc = None;
        self.clock.deadline = None;
        self.emit(json!({ "kind": "yield", "value": value }))
    }

    fn aborted(&mut self, reason: &str) -> Value {
        self.phase = Phase::Aborted;
        self.clock.deadline = None;
        self.emit(json!({ "kind": "aborted", "reason": reason }))
    }

    fn log(&mut self, message: String, then: Phase) -> Value {
        self.phase = then;
        self.emit(json!({ "kind": "log", "message": message }))
    }

    /// [`Self::yield_value`] after the frozen line that ends the leave.
    fn finish(&mut self, value: bool, line: &str) -> Value {
        with_note(self.yield_value(value), "log", line)
    }
}

/// `effect` with one status or log line the host calls first.
fn with_note(mut effect: Value, kind: &str, message: &str) -> Value {
    effect["notes"] = json!([{ "kind": kind, "message": message }]);
    effect
}

fn walk_wait_settled(token: u64) -> bool {
    scene::walk_wait(&json!({ "op": "settled", "token": token }))
        .as_bool()
        .unwrap_or(false)
}

/// Arrival facts for one walk ack, computed once per tick.
struct WalkFacts {
    out: bool,
    here_arrived: bool,
    settled: bool,
}

fn start(rt: &mut LeaveRuntime, proj: &LeaveProj, data: Option<&SelectedGameData>) -> Value {
    let obs = observation();
    if signal(&obs) || !obs.ingame {
        return rt.yield_value(false);
    }
    if !in_area(proj, &obs) {
        return rt.yield_value(true);
    }
    if is_kbd(proj) {
        return rt.aborted("kbd-later");
    }
    if proj.leave_by_walk.is_none() {
        return rt.aborted("missing leaveByWalk");
    }
    if proj.leave_by_walk == Some(true) {
        return walk_family(rt, proj);
    }
    teleport_phase(rt, proj, data)
}

/// Frozen `teleportOut`: up to [`CAST_CAP`] casts while inside, stopping at
/// the first shortfall; `leaveLair` then walks out and says why.
fn teleport_phase(
    rt: &mut LeaveRuntime,
    proj: &LeaveProj,
    data: Option<&SelectedGameData>,
) -> Value {
    if !in_area(proj, &observation()) {
        return rt.yield_value(true);
    }
    let esc = escape_of(data, proj);
    let why = match shortfall(&esc) {
        Some(why) => why,
        None if rt.casts >= CAST_CAP => "the cast never landed".to_string(),
        None => {
            rt.casts = rt.casts.saturating_add(1);
            rt.phase = Phase::AckTeleport;
            let cast = rt.emit(json!({ "kind": "teleport", "name": proj.escape_id }));
            return with_note(cast, "status", &format!("teleporting to {}", esc.label));
        }
    };
    let way = if proj.gate.is_none() {
        "the way we came in"
    } else {
        "through the gate"
    };
    rt.log(
        format!(
            "the {} will not fire ({why}). Walking out {way} instead.",
            esc.label
        ),
        Phase::WalkFamily,
    )
}

fn begin_proof(
    rt: &mut LeaveRuntime,
    proj: &LeaveProj,
    data: Option<&SelectedGameData>,
    kind: ProofKind,
) -> Value {
    rt.proof = kind;
    rt.saw_sustain = false;
    rt.clock.arm(DOOR_MS);
    rt.phase = Phase::Proof;
    proof_step(rt, proj, data)
}

/// `await Game.teleport(id) && await waitFed(...)`: a cast that did not go
/// out skips the wait.
fn ack_teleport(
    rt: &mut LeaveRuntime,
    proj: &LeaveProj,
    data: Option<&SelectedGameData>,
    reply: Option<&Value>,
) -> Value {
    if reply
        .and_then(|r| r.get("teleported"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        return begin_proof(rt, proj, data, ProofKind::Cast);
    }
    retry_cast(rt)
}

/// `await Execution.delayTicks(3)` before the next shortfall read.
fn retry_cast(rt: &mut LeaveRuntime) -> Value {
    rt.cont = Phase::Teleport;
    rt.phase = Phase::AfterDelay;
    rt.emit(json!({ "kind": "delay-ticks", "n": 3 }))
}

fn proof_step(rt: &mut LeaveRuntime, proj: &LeaveProj, data: Option<&SelectedGameData>) -> Value {
    let obs = observation();
    if signal(&obs) || !obs.ingame {
        return rt.yield_value(false);
    }
    if !in_area(proj, &obs) {
        return proved_out(rt, proj, data);
    }
    if rt.clock.bound_reached() {
        return proof_failed(rt);
    }
    if !rt.saw_sustain {
        rt.saw_sustain = true;
        return rt.emit(json!({ "kind": "sustain" }));
    }
    rt.saw_sustain = false;
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

fn proved_out(rt: &mut LeaveRuntime, proj: &LeaveProj, data: Option<&SelectedGameData>) -> Value {
    match rt.proof {
        ProofKind::Cast => {
            let line = format!("teleported out to {}", escape_of(data, proj).label);
            rt.finish(true, &line)
        }
        ProofKind::Exit => rt.finish(true, OUT_OF_LAIR),
        ProofKind::Gate => {
            let Some(dest) = proj.walk_out else {
                return rt.finish(true, OUT_OF_LAIR);
            };
            let walk = emit_walk(rt, dest, 3, true, WalkPurpose::PostGateOut);
            with_note(walk, "log", OUT_OF_LAIR)
        }
    }
}

fn proof_failed(rt: &mut LeaveRuntime) -> Value {
    match rt.proof {
        ProofKind::Cast => retry_cast(rt),
        ProofKind::Exit => rt.finish(false, "the cave mouth did not let us out. Retrying."),
        ProofKind::Gate => rt.finish(false, "the gate did not let us out. Retrying."),
    }
}

/// Frozen `walkOutOfLair`: the cave mouth, the way in run backwards, or the
/// gate, each with its own status line.
fn walk_family(rt: &mut LeaveRuntime, proj: &LeaveProj) -> Value {
    if let Some(exit) = proj.exit.clone() {
        return exit_family(rt, exit);
    }
    if proj.gate.is_none() {
        return gateless_family(rt, proj);
    }
    let gate = proj.gate.clone().expect("gate");
    gate_family(rt, gate)
}

fn exit_family(rt: &mut LeaveRuntime, exit: ExitLoc) -> Value {
    rt.family = Family::Exit;
    let Some(stand) = exit.stand else {
        return rt.yield_value(false);
    };
    if exit.op.is_empty() {
        return rt.aborted("BLOCKED: missing loc");
    }
    rt.pending_loc = Some((exit.loc_id, exit.op));
    let walk = emit_walk(rt, stand, 2, true, WalkPurpose::ExitStand);
    with_note(walk, "status", "walking to the cave mouth")
}

fn gateless_family(rt: &mut LeaveRuntime, proj: &LeaveProj) -> Value {
    rt.family = Family::Gateless;
    let Some(dest) = proj.walk_out else {
        return rt.yield_value(false);
    };
    let walk = emit_walk(rt, dest, 3, true, WalkPurpose::GatelessOut);
    with_note(walk, "status", "walking out of the dungeon")
}

fn gate_family(rt: &mut LeaveRuntime, gate: Gate) -> Value {
    rt.family = Family::Gate;
    let Some(inside) = gate.inside else {
        return rt.yield_value(false);
    };
    if gate.op.is_empty() {
        return rt.aborted("BLOCKED: missing loc");
    }
    rt.pending_loc = Some((gate.loc_id, gate.op));
    let walk = emit_walk(rt, inside, 0, false, WalkPurpose::GateExact);
    with_note(walk, "status", "walking back to the dungeon gate")
}

fn emit_walk(
    rt: &mut LeaveRuntime,
    tile: Tile,
    radius: i32,
    near: bool,
    purpose: WalkPurpose,
) -> Value {
    rt.walk_dest = Some(tile);
    rt.walk_token = None;
    rt.walk_radius = radius;
    rt.walk_purpose = purpose;
    rt.clock.arm(WALK_LEG_MS);
    rt.phase = Phase::AckWalk;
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

fn ack_walk(rt: &mut LeaveRuntime, proj: &LeaveProj, reply: Option<&Value>) -> Value {
    if let Some(token) = reply_u64(reply, "walkToken") {
        rt.walk_token = Some(token);
    }
    let Some(walk_token) = rt.walk_token else {
        return rt.aborted("missing walkToken");
    };
    let obs = observation();
    if signal(&obs) || !obs.ingame {
        return rt.yield_value(false);
    }
    let dest = rt.walk_dest.unwrap_or(Tile {
        x: 0,
        z: 0,
        level: 0,
    });
    let radius = rt.walk_radius;
    let facts = WalkFacts {
        out: !in_area(proj, &obs),
        here_arrived: arrived(obs.here, dest, radius),
        settled: rt.clock.bound_reached() || walk_wait_settled(walk_token),
    };
    match rt.walk_purpose {
        WalkPurpose::GatelessOut | WalkPurpose::PostGateOut => ack_walk_out(rt, &facts),
        WalkPurpose::GateExact => ack_gate_exact(rt, &facts),
        // Frozen `walkNear` before the loc read: its result is not checked.
        WalkPurpose::GateFallback | WalkPurpose::ExitStand => {
            ack_stand_walk(rt, rt.walk_purpose, &facts)
        }
    }
}

fn ack_walk_out(rt: &mut LeaveRuntime, facts: &WalkFacts) -> Value {
    let walked = facts.here_arrived || facts.settled;
    if rt.walk_purpose == WalkPurpose::PostGateOut {
        if walked {
            return rt.yield_value(facts.out);
        }
    } else if facts.out {
        return rt.finish(true, OUT_OF_LAIR);
    } else if walked {
        return rt.finish(false, "the walk out did not leave the dungeon. Retrying.");
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

fn ack_gate_exact(rt: &mut LeaveRuntime, facts: &WalkFacts) -> Value {
    if facts.here_arrived {
        return after_stand(rt, 2);
    }
    if facts.settled {
        return rt.log(
            "the inside of the gate is occupied. Opening it from wherever the walk stopped.".into(),
            Phase::EmitFallback,
        );
    }
    rt.emit(json!({ "kind": "delay-ticks", "n": 1 }))
}

fn ack_stand_walk(rt: &mut LeaveRuntime, purpose: WalkPurpose, facts: &WalkFacts) -> Value {
    if !(facts.here_arrived || facts.settled) {
        return rt.emit(json!({ "kind": "delay-ticks", "n": 1 }));
    }
    let n = if purpose == WalkPurpose::ExitStand {
        1
    } else {
        2
    };
    after_stand(rt, n)
}

fn after_stand(rt: &mut LeaveRuntime, n: u32) -> Value {
    rt.cont = Phase::FindLoc;
    rt.phase = Phase::AfterDelay;
    rt.emit(json!({ "kind": "delay-ticks", "n": n }))
}

/// The frozen line when the cave mouth or the gate is not there to use.
fn loc_missing(rt: &mut LeaveRuntime) -> Value {
    let line = if rt.family == Family::Exit {
        "the cave mouth is not in the scene yet. Retrying."
    } else {
        "the gate is not in the scene yet. Retrying."
    };
    rt.finish(false, line)
}

fn find_loc(rt: &mut LeaveRuntime, _proj: &LeaveProj) -> Value {
    let Some((id, op)) = rt.pending_loc.clone() else {
        return rt.yield_value(false);
    };
    if op.is_empty() {
        return rt.aborted("BLOCKED: missing loc");
    }
    let obs = observation();
    let Some(loc) = loc_by_id(&obs, id, LOC_WITHIN) else {
        return loc_missing(rt);
    };
    rt.phase = Phase::AckLoc;
    rt.emit(json!({
        "kind": "loc",
        "x": loc.x,
        "z": loc.z,
        "level": loc.level,
        "action": op,
        "id": loc.id,
    }))
}

fn ack_loc(
    rt: &mut LeaveRuntime,
    proj: &LeaveProj,
    data: Option<&SelectedGameData>,
    reply: Option<&Value>,
) -> Value {
    let queued = reply
        .and_then(|r| r.get("queued"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !queued {
        return loc_missing(rt);
    }
    let kind = if rt.family == Family::Exit {
        ProofKind::Exit
    } else {
        ProofKind::Gate
    };
    begin_proof(rt, proj, data, kind)
}

pub(super) fn next_effect(
    rt: &mut LeaveRuntime,
    proj: &LeaveProj,
    data: Option<&SelectedGameData>,
    reply: Option<&Value>,
) -> Value {
    if let Some(v) = leave_guard(rt, reply) {
        return v;
    }
    phase_dispatch(rt, proj, data, reply)
}

/// The frozen guard chain ahead of the phase table: an aborted runtime stays
/// aborted, an unexpected reply aborts, and a frozen clock waits. `Some` is
/// the effect that ends this pass.
fn leave_guard(rt: &mut LeaveRuntime, reply: Option<&Value>) -> Option<Value> {
    if rt.phase == Phase::Aborted {
        return Some(rt.aborted("aborted"));
    }
    if unexpected(reply) {
        return Some(rt.aborted("unexpected reply"));
    }
    if rt.clock.frozen() {
        return Some(rt.emit(json!({ "kind": "wait" })));
    }
    None
}

fn phase_dispatch(
    rt: &mut LeaveRuntime,
    proj: &LeaveProj,
    data: Option<&SelectedGameData>,
    reply: Option<&Value>,
) -> Value {
    match rt.phase {
        Phase::Start => start(rt, proj, data),
        Phase::Teleport | Phase::AfterDelay => after_delay(rt, proj, data),
        Phase::AckTeleport => ack_teleport(rt, proj, data, reply),
        Phase::Proof => proof_step(rt, proj, data),
        Phase::WalkFamily => walk_family(rt, proj),
        Phase::AckWalk => ack_walk(rt, proj, reply),
        Phase::EmitFallback => {
            let tile = rt.walk_dest.unwrap_or(Tile {
                x: 0,
                z: 0,
                level: 0,
            });
            emit_walk(rt, tile, 2, true, WalkPurpose::GateFallback)
        }
        Phase::FindLoc => find_loc(rt, proj),
        Phase::AckLoc => ack_loc(rt, proj, data, reply),
        Phase::Aborted => rt.aborted("aborted"),
    }
}

fn after_delay(rt: &mut LeaveRuntime, proj: &LeaveProj, data: Option<&SelectedGameData>) -> Value {
    match rt.cont {
        Phase::Teleport => teleport_phase(rt, proj, data),
        Phase::FindLoc => find_loc(rt, proj),
        _ => rt.aborted("bad continuation"),
    }
}
