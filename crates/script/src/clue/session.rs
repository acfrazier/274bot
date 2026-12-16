//! Owned, thread-safe clue-session API and typed native step protocol.
//!
//! Native cards (`Sherlock`) and host/script callers own a [`ClueSession`]
//! directly rather than mutating the compat thread-local runtime, and receive
//! typed [`NativeStep`] values instead of round-tripping JSON payloads.

use super::*;
use api::snapshot::{GameSnapshot, WorldTile};

/// Typed inputs for one native [`ClueSession::step_native`] transition.
pub struct NativeStepInput<'a> {
    pub token: u64,
    pub resume: bool,
    pub death_observed: bool,
    pub observed_tick: u64,
    pub combat: Option<&'a Outcome>,
}

/// Typed step emitted by [`ClueSession::step_native`].
#[derive(Debug)]
pub enum NativeStep {
    CallbackEnabled,
    Log(String),
    Status(String),
    GrindReady,
    Wait,
    Yield,
    SuppliesNeeded,
    Done,
    Dead,
    Abandon,
    GuardianLost,
    Aborted(String),
    WalkNear {
        target: WorldTile,
        radius: u16,
        loc_id: Option<i32>,
    },
    Combat(Delegation),
    Interact(InteractReq),
}

/// Owned clue-solving state machine for one account slot or script session.
pub struct ClueSession {
    rt: ClueRuntime,
}

impl Default for ClueSession {
    fn default() -> Self {
        Self::new()
    }
}

impl ClueSession {
    pub const fn new() -> Self {
        Self {
            rt: ClueRuntime::new(),
        }
    }

    pub fn pause(&mut self) {
        let held = self.rt.clock.held;
        self.rt.apply_freeze(Freeze { paused: true, held });
    }

    pub fn resume(&mut self) {
        let held = self.rt.clock.held;
        self.rt.apply_freeze(Freeze {
            paused: false,
            held,
        });
    }

    pub fn set_hold(&mut self, held: bool) {
        let paused = self.rt.clock.paused;
        self.rt.apply_freeze(Freeze { paused, held });
    }

    /// Connection-boundary reset: drops the live step and token while retaining
    /// Entrana strip history and abandon latch across relog.
    pub fn reset(&mut self) {
        self.rt.abort();
    }

    /// Operator stop / fresh session: clears strip history and abandon latch.
    pub fn stop(&mut self) {
        self.rt.stripped.clear();
        self.rt.abandoned = None;
        self.rt.abort();
    }

    /// Whether `token` names this session's active clue run.
    pub fn is_live(&self, token: u64) -> bool {
        self.rt.phase != Phase::Idle && self.rt.token == token
    }

    /// Attempt to start a clue session from the held inventory page.
    pub fn begin_native(
        &mut self,
        selected: Option<&SelectedGameData>,
        pages: &dyn Pages,
    ) -> Option<u64> {
        let input = json!({ "op": "begin", "generation": 0u64 });
        let answer = self.rt.begin(selected, &input, pages);
        (answer.get("kind").and_then(Value::as_str) == Some("token"))
            .then(|| answer.get("token").and_then(Value::as_u64))
            .flatten()
    }

    /// Advance this session by one typed step over the observed frame.
    pub fn step_native(
        &mut self,
        selected: Option<&SelectedGameData>,
        pages: &dyn Pages,
        input: NativeStepInput<'_>,
    ) -> NativeStep {
        let mut payload = json!({
            "op": "next",
            "token": input.token,
            "generation": 0u64,
            "combat_driver": true,
        });
        if input.resume {
            payload["resume"] = Value::Bool(true);
        }
        let raw = self.rt.next(
            selected,
            &payload,
            pages,
            DeathObservation::Native(input.death_observed),
            Some(input.observed_tick),
            input.combat,
        );
        decode_native_step(&raw)
    }
}

/// Identify the highest-priority held clue or casket in `snap` (caskets beat clues).
pub fn identify_held_clue<'a>(
    snap: &GameSnapshot,
    data: Option<&'a SelectedGameData>,
) -> Option<&'a TrailMembershipRow> {
    let held: Vec<(i32, i32)> = snap
        .inventory()
        .iter()
        .map(|item| (item.def.id, item.count))
        .collect();
    identify_step(&held, data.and_then(SelectedGameData::trails)).ok()
}

type StepFactory = fn() -> NativeStep;

const SIGNAL_STEPS: &[(&str, StepFactory)] = &[
    ("callback.enabled", || NativeStep::CallbackEnabled),
    ("grind-ready", || NativeStep::GrindReady),
    ("wait", || NativeStep::Wait),
    ("yield", || NativeStep::Yield),
    ("supplies-needed", || NativeStep::SuppliesNeeded),
    ("done", || NativeStep::Done),
    ("dead", || NativeStep::Dead),
    ("abandon", || NativeStep::Abandon),
    ("guardian-lost", || NativeStep::GuardianLost),
];

fn decode_native_step(step: &Value) -> NativeStep {
    let kind = step.get("kind").and_then(Value::as_str).unwrap_or("");
    if let Some((_, make)) = SIGNAL_STEPS.iter().find(|&&(tag, _)| tag == kind) {
        return make();
    }
    match kind {
        "callback.log" => NativeStep::Log(string_field(step, "message")),
        "callback.setStatus" => NativeStep::Status(string_field(step, "message")),
        "aborted" => NativeStep::Aborted(string_field(step, "reason")),
        "walk-near" => decode_walk_near(step),
        "combat" => Delegation::parse(step)
            .map(NativeStep::Combat)
            .unwrap_or_else(|| NativeStep::Aborted("clue-combat-verb".to_owned())),
        _ => verb_req(step).map_or(NativeStep::Wait, NativeStep::Interact),
    }
}

fn string_field(step: &Value, key: &str) -> String {
    step.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn decode_walk_near(step: &Value) -> NativeStep {
    let parsed = (|| -> Option<NativeStep> {
        let radius = u16::try_from(i32::try_from(step.get("radius")?.as_i64()?).ok()?).ok()?;
        let loc_id = match step.get("loc_id") {
            Some(value) => Some(i32::try_from(value.as_i64()?).ok()?),
            None => None,
        };
        let target = WorldTile {
            x: i32::try_from(step.get("x")?.as_i64()?).ok()?,
            z: i32::try_from(step.get("z")?.as_i64()?).ok()?,
            level: i32::try_from(step.get("level")?.as_i64()?).ok()?,
        };
        Some(NativeStep::WalkNear {
            target,
            radius,
            loc_id,
        })
    })();
    parsed.unwrap_or_else(|| NativeStep::Aborted("clue-walk-invalid".to_owned()))
}
