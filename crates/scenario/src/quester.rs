//! Path-backed Quester qualification fixtures, never product gameplay.
//!
//! New Paths use [`quester_stage`] here. The older numeric
//! [`crate::quester_stage`] remains the low-level seed used by the shipped
//! S2 and combat/WalkGuard cells; their bespoke stat tuples are unchanged.

mod anchors;
mod env;
mod fixture;
mod fixture_build;
mod path_source;
mod profiles;
mod seed_mode;
mod seeds;

pub use anchors::quester_path_start_anchor;
pub use env::{quester_path_deadline, quester_path_scenario_from_env};
pub use fixture::{QuesterFixture, QuesterPathFixture, QuesterSeed};
pub use fixture_build::{
    build_quester_path_fixture, miniquest_stage, quester_role_stage, quester_stage,
    quester_stage_with_seeds,
};
pub use path_source::{load_quester_path_document, reload_quester_path_source};
pub use profiles::{
    fixture_profile, fixture_row, standard_kit, FixtureLoadout, QuestFixtureProfile, StandardKit,
    TestProfile, FIXTURE_PROFILES,
};
pub use seed_mode::{
    bank_seed_commands, bank_seed_steps, execution_rng_bank_seeds, QuesterSeedMode,
};
pub use seeds::{
    parse_quester_path_seeds, MiniquestStage, QuesterPathLoadout, QuesterPathSeeds, QuesterStage,
};

use crate::{Proof, Scenario, Step, StepKind, Wait};

/// Runtime controls for the live `quester_path` cell. `::speed` changes the
/// world-wide tick rate, so use it only with isolated Engine Q.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuesterFastSettings {
    pub tick_ms: Option<u32>,
    pub sustain_run: bool,
}

impl QuesterFastSettings {
    pub fn from_env() -> Result<Self, String> {
        Self::parse(
            read_env_string("QUESTER_TICK_MS")?.as_deref(),
            read_env_string("QUESTER_SUSTAIN_RUN")?.as_deref(),
        )
    }

    pub fn parse(tick_ms: Option<&str>, sustain_run: Option<&str>) -> Result<Self, String> {
        let tick_ms = tick_ms.map(parse_tick_ms).transpose()?;
        let sustain_run = match sustain_run.map(str::trim) {
            None => tick_ms.is_some(),
            Some("0") => false,
            Some("1") => true,
            Some(value) => {
                return Err(format!("QUESTER_SUSTAIN_RUN must be 0 or 1, got {value:?}"))
            }
        };
        Ok(Self {
            tick_ms,
            sustain_run,
        })
    }
}

/// One environment variable as UTF-8 text, if it is set.
fn read_env_string(name: &str) -> Result<Option<String>, String> {
    let Some(value) = std::env::var_os(name) else {
        return Ok(None);
    };
    value
        .into_string()
        .map_err(|_| format!("{name} must be UTF-8"))
        .map(Some)
}

/// `QUESTER_TICK_MS` as a tick rate of at least 300ms.
fn parse_tick_ms(raw: &str) -> Result<u32, String> {
    let value = raw
        .trim()
        .parse::<u32>()
        .map_err(|error| format!("invalid QUESTER_TICK_MS {raw:?}: {error}"))?;
    if value < 300 {
        return Err("QUESTER_TICK_MS must be at least 300".into());
    }
    Ok(value)
}

/// Apply the opt-in live harness levers to one `quester_path` scenario.
/// The shared runner confirms the speed change and restores 600ms on teardown.
pub fn apply_quester_fast_settings(scenario: &mut Scenario, settings: QuesterFastSettings) {
    if let Some(ms) = settings.tick_ms {
        scenario.settings.nav.engine_speed_ms = Some(ms);
        scenario.settings.teardown_world_speed_ms = Some(600);
        scenario.steps.insert(
            0,
            Step {
                name: "confirm quest world tick speed",
                kind: StepKind::Perform {
                    send: Box::new(|_, _| true),
                },
                wait: Wait {
                    arm: Proof::WorldSpeedChanged { ms },
                    budget_ticks: 80,
                },
            },
        );
    }
    if settings.sustain_run {
        scenario
            .settings
            .sustains
            .extend(crate::nav_energy_sustains());
    }
}
