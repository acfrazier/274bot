//! Terminal scenario evidence and an opt-out, bounded dispatch ledger.
//!
//! WHY preserves the existing step name. A legacy closure's boolean result
//! proves only acceptance by that closure, not a packet send or server outcome.
//! Observed predicates remain separate from dispatch results.

use std::time::Instant;

use api::obj_names::ObjNames;
use api::snapshot::GameSnapshot;
use serde::Serialize;

/// One host-observed Start admission for a scenario table row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableExecutionTrace {
    pub plan_id: u64,
    pub slot: String,
    pub execution: script::SlotExecutionRef,
    pub start_step_ordinal: u64,
    pub retirement: Option<TableRetirement>,
}

/// The expected Stop ticket and its joined slot-end observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRetirement {
    pub ticket: script::RetirementTicket,
    pub end: Option<script::SlotExecutionObservation>,
    pub lifecycle: Option<script::ScriptLifecycleReceipt>,
}

/// Slot-level facts sampled after the host pumps the active table plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableSlotObservation {
    pub execution: script::SlotExecutionObservation,
    pub lifecycle: Option<script::ScriptLifecycleReceipt>,
}

/// Serialized execution identity and terminal facts retained for each table Start.
#[derive(Debug, Clone, Serialize)]
pub struct TableExecutionEvidence {
    pub slot: String,
    pub plan_id: u64,
    pub start_step_ordinal: u64,
    pub slot_incarnation: u64,
    pub runtime_generation: u64,
    pub start_serial: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retirement: Option<TableRetirementEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub natural_end: Option<TableNaturalStopEvidence>,
}

/// Exact Stop authorization and observed completion for one execution.
#[derive(Debug, Clone, Serialize)]
pub struct TableRetirementEvidence {
    pub plan_id: u64,
    pub step_ordinal: u64,
    pub stop_ordinal: u64,
    pub after_generation: u64,
    pub joined: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_generation: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle_state: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle_tick: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle_reason: Option<String>,
}

/// Natural completion observed for a named execution.
#[derive(Debug, Clone, Serialize)]
pub struct TableNaturalStopEvidence {
    pub runtime_generation: u64,
    pub state: &'static str,
    pub tick: u64,
    pub reason: String,
}

/// The proof frame retained when the scenario first becomes pass-eligible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TableProofWitness {
    pub predicate: String,
    pub step_ordinal: u64,
    pub game_tick: u32,
    pub elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_value: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tile: Option<[i32; 3]>,
    pub scene_state: i32,
}

/// One terminal-state evidence row for a scenario run.
#[derive(Debug, Clone, Serialize)]
pub struct Evidence {
    pub scenario: String,
    /// `"PASS"`, `"FAIL"`, `"UNAVAILABLE"`, or `"INVALID"`. Only an explicit
    /// PASS is successful; unavailable capabilities and interference exit non-zero.
    pub outcome: &'static str,
    /// The proof / arm predicate that passed or failed.
    pub predicate: String,
    /// Observed game ticks the run took (one per `PLAYER_INFO`; seed
    /// waits are not counted). Client cycles and dirty snapshots do
    /// not count.
    pub ticks: u32,
    pub elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The player's world tile at the terminal state `[x, z, level]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tile: Option<[i32; 3]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inv: Vec<InvRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stat: Option<StatRow>,
    /// Chat ring at the terminal state, newest first. Empty on a quiet
    /// PASS (`skip_serializing_if`); a FAIL dumps the lines so an ignored
    /// random event is readable without a screen.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub chat: Vec<ChatRow>,
    /// The File card's painted receipt row a `script_receipt` watch latched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
    /// Sherlock guardian protected-window oracle, when the scenario recorded one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protect_window: Option<ProtectWindowEvidence>,
    /// Random-event Guardian episode receipt, when the scenario observed one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub random_event: Option<serde_json::Value>,
    /// Pre-Start ground-loot isolation guard, when the scenario used one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ground_guard: Option<GroundGuardEvidence>,
    /// Native seed-deposit attempts and their final bank proof, in observation order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub seed_deposits: Vec<SeedDepositEvidence>,
    /// Opt-in measured-window and combat/transit records.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interference: Option<Box<crate::interference::InterferenceEvidence>>,
    /// Native key ownership, duration, release, and camera observations.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<crate::keys::KeyEvidence>,
    /// Bounded selected-actor style and overhead records, only when armed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actors: Option<Box<crate::actor::ActorEvidence>>,
    /// Per-role Start lineage, including expected Stop joins and clean natural ends.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub table_executions: Vec<TableExecutionEvidence>,
    /// Proof predicate, observation frame, and observed value at the first pass candidate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_proof_witness: Option<TableProofWitness>,
    /// `scene_state` at the terminal state.
    pub scene: i32,
}

/// Frame-by-frame protect acknowledgement, in-flight hits, kill, and prayer-off.
#[derive(Debug, Clone, Serialize)]
pub struct ProtectWindowEvidence {
    pub ack_tick: Option<u32>,
    pub in_flight_hits: u32,
    pub in_flight_max: i32,
    pub kill_tick: Option<u32>,
    /// `"posted_corpse"` or `"combat_killed"` when [`Self::kill_tick`] is set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kill_evidence: Option<&'static str>,
    pub prayer_off_tick: Option<u32>,
}

/// Content-timed fixture isolation, counted only by observed game ticks
/// (one per `PLAYER_INFO`). Client cycles and dirty snapshots do not count.
#[derive(Debug, Clone, Serialize)]
pub struct GroundGuardEvidence {
    pub start_tick: u32,
    pub ticks_waited: u32,
    pub budget_game_ticks: u32,
    pub items_seen: Vec<GroundGuardItem>,
}

/// Maximum observed stack count for one exact ground-item identity and tile.
#[derive(Debug, Clone, Serialize)]
pub struct GroundGuardItem {
    pub id: i32,
    pub count: i32,
    pub tile: [i32; 3],
}

/// One C5 native seed-deposit observation. Packet generations distinguish a
/// posted empty pack from a main bank table that still predates the send.
#[derive(Debug, Clone, Serialize)]
pub struct SeedDepositEvidence {
    pub step: usize,
    pub tick: u32,
    pub inv_id: i32,
    pub result: &'static str,
    pub proof: bool,
    pub pack: i32,
    pub side: i32,
    pub bank: i32,
    pub main_generation: Option<u64>,
    pub pack_generation: Option<u64>,
    pub side_generation: Option<u64>,
}

/// One inventory slot's row; `name` resolves through the runner's obj
/// table when it has one.
#[derive(Debug, Clone, Serialize)]
pub struct InvRow {
    pub id: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub count: i32,
}

/// The decoded stat-family values (run energy today).
#[derive(Debug, Clone, Serialize)]
pub struct StatRow {
    pub runenergy: i32,
}

/// One chat-ring line (newest first in [`Evidence::chat`]).
#[derive(Debug, Clone, Serialize)]
pub struct ChatRow {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
}

/// The predicate a run ended on, its message, and the game ticks it took.
pub struct TerminalVerdict {
    pub predicate: String,
    pub message: Option<String>,
    pub ticks: u32,
}

/// What the run observed at its end: the final snapshot, object names, and
/// the run's start time.
pub struct TerminalObservation<'a> {
    pub snap: &'a GameSnapshot,
    pub names: Option<&'a ObjNames>,
    pub started: Instant,
}

/// Resolve an object id to its owned name through the runner's obj table.
fn obj_name(names: Option<&ObjNames>, id: i32) -> Option<String> {
    names.and_then(|n| n.name(id)).map(str::to_string)
}

impl Evidence {
    /// Only the literal successful verdict can produce a successful exit.
    pub fn is_pass(&self) -> bool {
        self.outcome == "PASS"
    }

    pub fn exit_code(&self) -> i32 {
        i32::from(!self.is_pass())
    }

    /// The compact JSON record both runners print on PASS/FAIL.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|e| {
            format!(
                "{{\"scenario\":{},\"outcome\":{},\"serialize_error\":{}}}",
                self.scenario, self.outcome, e
            )
        })
    }

    /// Build the terminal-state record from the snapshot + predicate.
    pub fn terminal(
        scenario: &str,
        outcome: &'static str,
        verdict: TerminalVerdict,
        observed: TerminalObservation<'_>,
    ) -> Self {
        let TerminalVerdict {
            predicate,
            message,
            ticks,
        } = verdict;
        let TerminalObservation {
            snap,
            names,
            started,
        } = observed;
        let inv = snap
            .inv()
            .iter()
            .filter(|(_, count)| *count > 0)
            .map(|(id, count)| InvRow {
                id: *id,
                name: obj_name(names, *id),
                count: *count,
            })
            .collect();
        Evidence {
            scenario: scenario.to_string(),
            outcome,
            predicate,
            message,
            ticks,
            elapsed_ms: started.elapsed().as_millis() as u64,
            tile: snap.tile().map(|(x, z, level)| [x, z, level]),
            inv,
            stat: Some(StatRow {
                runenergy: snap.runenergy(),
            }),
            chat: snap
                .chat_lines()
                .iter()
                .map(|l| ChatRow {
                    text: l.text.clone(),
                    username: l.username.clone(),
                })
                .collect(),
            table_executions: Vec::new(),
            table_proof_witness: None,
            receipt: None,
            protect_window: None,
            random_event: None,
            ground_guard: None,
            seed_deposits: Vec::new(),
            interference: None,
            keys: Vec::new(),
            actors: None,
            scene: snap.scene_state(),
        }
    }
}
