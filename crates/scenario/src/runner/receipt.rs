//! Run-start validation and receipt-text helpers: refusal checks for
//! client-observation proofs, measured-window pairing, script-failure text,
//! receipt prefixes, and small snapshot queries.

use api::snapshot::{GameSnapshot, WorldTile};

use crate::{Proof, Scenario, StepKind, SustainWhen};

pub(super) fn terminal_state_name(state: script::ScriptTerminalState) -> &'static str {
    match state {
        script::ScriptTerminalState::Stopped => "stopped",
        script::ScriptTerminalState::Completed => "completed",
        script::ScriptTerminalState::Failed => "failed",
        script::ScriptTerminalState::Cancelled => "cancelled",
    }
}

fn actor_proof_selector(proof: Proof) -> Option<api::snapshot::ActorSelector> {
    match proof {
        Proof::ActorChatStyle { actor, .. }
        | Proof::OverheadText { actor, .. }
        | Proof::OverheadTextLifetime { actor, .. } => Some(actor),
        _ => None,
    }
}

fn client_observation(proof: Proof) -> Option<&'static str> {
    match proof {
        Proof::MenuHasEntry { .. } => Some("MenuHasEntry"),
        Proof::VarbitEquals { .. } => Some("VarbitEquals"),
        Proof::ActorChatStyle { .. } => Some("ActorChatStyle"),
        Proof::OverheadText { .. } => Some("OverheadText"),
        Proof::OverheadTextLifetime { .. } => Some("OverheadTextLifetime"),
        Proof::All(proofs) => proofs.iter().find_map(|proof| client_observation(*proof)),
        _ => None,
    }
}

fn nested_client_observation(proof: Proof) -> Option<&'static str> {
    match proof {
        Proof::All(proofs) => proofs.iter().find_map(|proof| client_observation(*proof)),
        _ => None,
    }
}

pub(super) fn measured_window_refusal(scenario: &Scenario) -> Option<String> {
    let mut active = None;
    for (index, step) in scenario.steps.iter().enumerate() {
        let reason = match step.kind {
            StepKind::BeginMeasuredWindow { name, expectation } => {
                if name.is_empty()
                    || matches!(
                        expectation,
                        crate::CombatExpectation::LabelledDeath { label: "" }
                    )
                {
                    Some("measured-window Begin requires a nonempty name and death label")
                } else if active.is_some() {
                    Some("measured-window Begin before the previous End")
                } else {
                    active = Some(name);
                    None
                }
            }
            StepKind::EndMeasuredWindow { name } => match active {
                None => Some("measured-window End without Begin"),
                Some(begin) if begin != name => Some("measured-window End does not match Begin"),
                Some(_) => {
                    active = None;
                    None
                }
            },
            _ => None,
        };
        if let Some(reason) = reason {
            return Some(format!("step {} ({}): {reason}", index + 1, step.name));
        }
    }
    active.map(|name| format!("measured-window {name}: Begin has no End"))
}

pub(super) fn client_observation_refusal(scenario: &Scenario) -> Option<String> {
    step_observation_refusal(scenario)
        .or_else(|| terminal_proof_refusal(scenario))
        .or_else(|| sustain_refusal(scenario))
        .or_else(|| fixture_prereq_refusal(scenario))
}

/// Per-step wait-arm checks: client observations that must stay top-level,
/// the observation steps their proofs require, and the stall-guard readiness.
fn step_observation_refusal(scenario: &Scenario) -> Option<String> {
    for (index, step) in scenario.steps.iter().enumerate() {
        let (observer, reason) = match step.kind {
            StepKind::ObserveStyleAcrossLootTrips { .. } | StepKind::NativeSeedDeposit { .. } => (
                client_observation(step.wait.arm),
                "requires client observation",
            ),
            _ => (
                nested_client_observation(step.wait.arm),
                "cannot be nested in Proof::All",
            ),
        };
        if let Some(observer) = observer {
            return Some(format!(
                "step {} ({}) wait arm: {observer} {reason}. Use a top-level observation proof",
                index + 1,
                step.name
            ));
        }
        let required_observer = match step.wait.arm {
            Proof::MenuHasEntry { .. } if !matches!(step.kind, StepKind::ObserveMenu) => {
                Some("MenuHasEntry requires an ObserveMenu step")
            }
            Proof::VarbitEquals { id, .. } if !matches!(step.kind, StepKind::ObserveVarbit { id: observer_id } if observer_id == id) => {
                Some("VarbitEquals requires an ObserveVarbit step with the same id")
            }
            Proof::ActorChatStyle { actor, .. }
            | Proof::OverheadText { actor, .. }
            | Proof::OverheadTextLifetime { actor, .. }
                if !matches!(step.kind, StepKind::ObserveActor { actor: observed } if observed == actor) =>
            {
                Some("actor proof requires an ObserveActor step with the same actor")
            }
            _ => None,
        };
        if let Some(requirement) = required_observer {
            return Some(format!(
                "step {} ({}) wait arm: {requirement}",
                index + 1,
                step.name
            ));
        }
        if let StepKind::ObserveStallCombat { guard_ready, .. } = step.kind {
            if let Some(observer) = client_observation(guard_ready) {
                return Some(format!(
                    "step {} ({}) guard_ready: {observer} requires client observation. Use a top-level observation proof",
                    index + 1,
                    step.name
                ));
            }
        }
    }
    None
}

/// The terminal proof's actor selector and nested-observation checks.
fn terminal_proof_refusal(scenario: &Scenario) -> Option<String> {
    if let Some(actor) = actor_proof_selector(scenario.proof) {
        if !matches!(scenario.steps.last().map(|step| &step.kind),
            Some(StepKind::ObserveActor { actor: observed }) if *observed == actor)
        {
            return Some(
                "terminal actor proof requires a final ObserveActor step with the same actor"
                    .into(),
            );
        }
    }
    if let Some(observer) = nested_client_observation(scenario.proof) {
        return Some(format!(
            "terminal proof: {observer} cannot be nested in Proof::All. Use a top-level observation proof"
        ));
    }
    None
}

/// Poll sustains that condition on a client observation.
fn sustain_refusal(scenario: &Scenario) -> Option<String> {
    for (index, sustain) in scenario.settings.sustains.iter().enumerate() {
        if let SustainWhen::Poll(proof) = sustain.when {
            if let Some(observer) = client_observation(proof) {
                return Some(format!(
                    "sustain {} poll condition: {observer} requires client observation. Use a top-level observation proof",
                    index + 1
                ));
            }
        }
    }
    None
}

/// Fixture prerequisites that condition on a client observation.
fn fixture_prereq_refusal(scenario: &Scenario) -> Option<String> {
    for (index, proof) in scenario
        .settings
        .fixture_prereqs
        .unwrap_or(&[])
        .iter()
        .enumerate()
    {
        if let Some(observer) = client_observation(*proof) {
            return Some(format!(
                "fixture prerequisite {}: {observer} requires client observation. Use a top-level observation proof",
                index + 1
            ));
        }
    }
    None
}

pub(super) fn script_failure_text(slot: &str, reason: &str) -> String {
    format!("the script on {slot} failed: {reason}")
}

/// The distinct receipt prefixes a scenario's [`Proof::ScriptReceipt`]
pub(super) fn receipt_prefixes(scenario: &Scenario) -> Vec<&'static str> {
    let mut prefixes = Vec::new();
    for proof in scenario
        .steps
        .iter()
        .map(|step| step.wait.arm)
        .chain([scenario.proof])
    {
        if let Proof::ScriptReceipt { prefix } = proof {
            if !prefixes.contains(&prefix) {
                prefixes.push(prefix);
            }
        }
    }
    prefixes
}

pub(super) fn snapshot_tile(snapshot: &GameSnapshot) -> Option<WorldTile> {
    snapshot
        .tile()
        .map(|(x, z, level)| WorldTile { x, z, level })
}

pub(super) fn inventory_total(snapshot: &GameSnapshot) -> i32 {
    snapshot
        .inv()
        .iter()
        .map(|(_, count)| (*count).max(0))
        .sum()
}

pub(super) fn on_maze_square(tile: WorldTile, spawns: &[WorldTile]) -> bool {
    spawns.first().is_some_and(|spawn| {
        tile.level == spawn.level && (tile.x >> 6, tile.z >> 6) == (spawn.x >> 6, spawn.z >> 6)
    })
}

pub(super) fn tile_distance(a: WorldTile, b: WorldTile) -> i32 {
    if a.level != b.level {
        return i32::MAX;
    }
    (a.x - b.x).abs().max((a.z - b.z).abs())
}
