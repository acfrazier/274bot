//! Runtime-selected `quest_watch_speed` scenario: log in, send
//! `::speed <ms>` (`QUEST_WATCH_SPEED_MS`), wait for the fresh
//! system-chat confirmation, log out. `::speed` is world-wide; the
//! harness CLI refuses to select this scenario anywhere but Engine Q.

use crate::{Proof, Scenario, ScenarioSettings, Seed, Step, StepKind, Wait};
use client_adapter::logout;
use std::time::Duration;

/// Runtime-selected `quest_watch_speed` scenario (`QUEST_WATCH_SPEED_MS`).
/// World-wide effect: Engine Q only, enforced by the harness CLI.
pub fn quest_watch_speed_scenario_from_env() -> Result<Scenario, String> {
    let raw = std::env::var("QUEST_WATCH_SPEED_MS")
        .map_err(|_| "QUEST_WATCH_SPEED_MS is required (world tick ms, Engine Q only)")?;
    let ms: u32 = raw
        .parse()
        .map_err(|error| format!("QUEST_WATCH_SPEED_MS {raw:?}: {error}"))?;
    build_speed_scenario(ms)
}

pub(crate) fn build_speed_scenario(ms: u32) -> Result<Scenario, String> {
    if !(50..=5000).contains(&ms) {
        return Err(format!("QUEST_WATCH_SPEED_MS {ms} is outside 50..=5000"));
    }
    let baseline = crate::named_predicates::WorldSpeedBaseline::unset();
    let send_baseline = baseline.clone();
    let speed_gate = crate::named_predicates::NamedPredicateGate::bind(
        "world_speed_changed",
        crate::named_predicates::NamedPredicateParams::WorldSpeedChanged(
            crate::named_predicates::WorldSpeedChangedParams {
                expected_ms: ms,
                baseline,
            },
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .map_err(|error| error.to_string())?;
    let mut steps = crate::script_live_seed_steps();
    steps.push(Step {
        name: "send the world tick speed once",
        kind: StepKind::Perform {
            send: Box::new(move |client, snapshot| {
                send_baseline.capture(snapshot);
                crate::quest_fast::send_tick_speed(client, ms).is_ok()
            }),
        },
        wait: Wait {
            arm: Proof::SideTabAvailable { index: 3 },
            budget_ticks: 100,
        },
    });
    steps.push(Step {
        name: "prove the fresh world speed confirmation",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_WORLD_SPEED_CHANGED,
            ready: Box::new(move |snapshot| {
                speed_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snapshot,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: Proof::SideTabAvailable { index: 3 },
            budget_ticks: 200,
        },
    });
    steps.push(Step {
        name: "log out after the speed change",
        kind: StepKind::Repeat {
            send: Box::new(|client, _| {
                let ifaces = std::sync::Arc::clone(client.ifaces());
                logout(client, ifaces.as_slice())
            }),
        },
        wait: Wait {
            arm: Proof::LoggedOut,
            budget_ticks: 600,
        },
    });
    Ok(Scenario {
        name: "quest_watch_speed",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: Proof::LoggedOut,
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: Duration::from_secs(600),
            start_script: None,
            terminal_shot: Some("quest_watch_speed"),
            nav: crate::gold_script_nav(),
            ..Default::default()
        },
    })
}
