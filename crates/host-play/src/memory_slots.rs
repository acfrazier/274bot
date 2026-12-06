//! Per-slot readiness latch and outcome records for the memory harness.
//!
//! A fleet run fails closed when its slots do not all qualify. The aggregate
//! `ready/seeded/proved` counts say how many slots stopped, not which ones or
//! why, so the failure record and the observation-boundary records carry one
//! outcome per slot: whether it ever reached `ingame && scene_state == 2`,
//! and its last observed session, scenario and script state.

use crate::memory::Workload;
use crate::SlotStatus;
use scenario::RunnerStatus;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Instant;

/// Which slots have ever been `ingame && scene_state == 2`, and when. A slot
/// that flaps stays latched: "reached" is history, "now" is the status row.
pub(crate) struct ReadyLatch {
    index: HashMap<String, usize>,
    first: Vec<Option<Instant>>,
    ever: usize,
}

impl ReadyLatch {
    pub(crate) fn new(names: &[String]) -> Self {
        Self {
            index: names
                .iter()
                .enumerate()
                .map(|(i, name)| (name.clone(), i))
                .collect(),
            first: vec![None; names.len()],
            ever: 0,
        }
    }

    /// Latch each owned slot that is ready in `statuses`. Rows for slots this
    /// run does not own are ignored.
    pub(crate) fn observe(&mut self, statuses: &[SlotStatus], now: Instant) {
        for status in statuses {
            if !(status.ingame && status.scene_state == 2) {
                continue;
            }
            let Some(&slot) = self.index.get(status.username.as_str()) else {
                continue;
            };
            if self.first[slot].is_none() {
                self.first[slot] = Some(now);
                self.ever += 1;
            }
        }
    }

    /// Slots that have reached `ingame && scene_state == 2` at least once.
    pub(crate) fn ever(&self) -> usize {
        self.ever
    }

    pub(crate) fn first_ready(&self, name: &str) -> Option<Instant> {
        self.index.get(name).and_then(|&slot| self.first[slot])
    }
}

/// The seed runner state a slot record needs.
pub(crate) struct SeedView<'a> {
    pub status: RunnerStatus,
    /// The catalog script was started for this slot.
    pub started: bool,
    pub step_names: &'a [&'static str],
    /// The step the runner was last seen executing. A failed runner reports
    /// only its message, so this is what says where it stopped.
    pub last_step: Option<usize>,
}

impl SeedView<'_> {
    /// The runner proves the scenario's final predicate once every step has
    /// passed; that stage has no step name.
    fn step_name(&self, step: usize) -> &'static str {
        self.step_names.get(step).copied().unwrap_or("final proof")
    }

    fn to_json(&self) -> Value {
        match &self.status {
            RunnerStatus::Seeding => json!({"status": "seeding", "script_started": self.started}),
            RunnerStatus::Retiring => json!({"status": "retiring", "script_started": self.started}),
            RunnerStatus::Running { step, total } => json!({
                "status": "running",
                "step": step,
                "total": total,
                "step_name": self.step_name(*step),
                "script_started": self.started,
            }),
            RunnerStatus::Passed => json!({"status": "passed", "script_started": self.started}),
            RunnerStatus::Failed(message) => json!({
                "status": "failed",
                "message": message,
                "last_step": self.last_step,
                "last_step_name": self.last_step.map(|step| self.step_name(step)),
                "script_started": self.started,
            }),
        }
    }
}

/// The script slot state a record needs.
pub(crate) struct ScriptView {
    pub state: String,
    pub error: Option<String>,
    pub runtime: Value,
}

/// The last observed session state of a slot's status row.
fn client_json(status: &SlotStatus, now: Instant) -> Value {
    json!({
        "ingame": status.ingame,
        "scene_state": status.scene_state,
        "x": status.tile_x,
        "z": status.tile_z,
        "level": status.tile_level,
        "connected": status.connected,
        "startup_phase": format!("{:?}", status.startup_phase),
        "startup_phase_age_s": now
            .saturating_duration_since(status.startup_phase_started)
            .as_secs_f64(),
        "startup_progress": status.startup_progress_percent.map(|percent| json!({
            "percent": percent,
            "message": status.startup_progress_message,
        })),
        "error": status.error,
        "worker_terminal": status.worker_terminal.map(|terminal| format!("{terminal:?}")),
        "queue": (status.queue_position >= 0)
            .then(|| json!({"position": status.queue_position, "total": status.queue_total})),
        "login_latched": status.login_latched,
        "login_latch_reason": status.login_latch_reason.map(|reason| reason.to_string()),
        "welcome_hold": status.welcome_hold,
        "welcome_failure": status.welcome_failure,
    })
}

/// Whether a slot currently satisfies the run's own qualification definition:
/// ready alone for an unseeded idle fleet, seed complete with no running
/// script for a seeded idle one, and ready, proof passed and script running for
/// an active or lifecycle one. Readiness plus a non-failed seed is not enough.
/// The slot facts that qualification reads beyond the seed view.
pub(crate) struct SlotFacts {
    pub(crate) ready_now: bool,
    pub(crate) has_card: bool,
    pub(crate) script_running: bool,
}

pub(crate) fn slot_qualified(
    workload: Workload,
    facts: SlotFacts,
    seed: Option<(&RunnerStatus, bool)>,
) -> bool {
    let SlotFacts {
        ready_now,
        has_card,
        script_running,
    } = facts;
    let seeded =
        seed.is_some_and(|(status, on_start)| matches!(status, RunnerStatus::Passed) || on_start);
    let proved = seed.is_some_and(|(status, _)| matches!(status, RunnerStatus::Passed));
    ready_now
        && if workload == Workload::SeededIdle {
            seeded && !script_running
        } else if !has_card {
            true
        } else {
            seeded && proved && script_running
        }
}

/// One slot's outcome. The `state`, `error`, `runtime` and `client.{ingame,
/// scene_state,x,z,level}` keys are the observation-boundary record's
/// original contract; the rest says whether the slot ever qualified, whether
/// it satisfies the qualification definition now (`qualified_now`: the
/// authority for a stopped-at summary, since `reached_ingame_scene2` is
/// history and `state` alone says nothing about the proof) and where it stopped.
/// The inputs to one slot's outcome record.
pub(crate) struct SlotOutcomeInput<'a> {
    pub(crate) name: &'a str,
    pub(crate) first_ready_s: Option<f64>,
    pub(crate) status: Option<&'a SlotStatus>,
    pub(crate) now: Instant,
    pub(crate) seed: Option<SeedView<'a>>,
    pub(crate) script: ScriptView,
    pub(crate) qualified_now: bool,
}

pub(crate) fn slot_outcome(input: SlotOutcomeInput<'_>) -> Value {
    let SlotOutcomeInput {
        name,
        first_ready_s,
        status,
        now,
        seed,
        script,
        qualified_now,
    } = input;
    json!({
        "name": name,
        "reached_ingame_scene2": first_ready_s.is_some(),
        "first_ingame_scene2_s": first_ready_s,
        "ingame_scene2_now": status.is_some_and(|s| s.ingame && s.scene_state == 2),
        "qualified_now": qualified_now,
        "state": script.state,
        "error": script.error,
        "runtime": script.runtime,
        "client": status.map(|s| client_json(s, now)),
        "seed": seed.as_ref().map(SeedView::to_json),
    })
}
