//! Runner status, evidence and profile-name reads for the front ends.
#[cfg(any(test, feature = "test-support"))]
use std::time::Duration;

use super::{project_runner_status, RunnerHandle, RunnerStatus};

impl RunnerHandle {
    /// Current provider-neutral runner state.
    pub fn status(&self) -> Option<RunnerStatus> {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_ref()
            .map(runner_status)
    }
    /// Scenario identity used by the headed recording sidecar.
    pub fn scenario_name(&self) -> Option<&'static str> {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_ref()
            .map(scenario::ScenarioRunner::scenario_name)
    }

    /// Runner position and tick count for one recorded frame.
    pub fn record_step(&self) -> Option<(usize, usize, &'static str, u32)> {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_ref()
            .map(|runner| {
                let (step, total, name) = runner.record_step();
                (step, total, name, runner.total_ticks())
            })
    }

    /// Current scenario failure reason, if the runner failed.
    pub fn failure_message(&self) -> Option<String> {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_ref()
            .and_then(|runner| match runner.status() {
                scenario::RunnerStatus::Failed(message) => Some(message),
                _ => None,
            })
    }

    /// Current terminal evidence JSON, if the scenario has reached a result.
    pub fn evidence_json(&self) -> Option<String> {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_ref()
            .and_then(evidence_json_of)
    }

    /// Build the stable failure line, preserving the adapter evidence object.
    pub fn failure_record(&self, live_name: &str, message: &str) -> String {
        let state = self.0.lock().expect("live harness state lock poisoned");
        let evidence = state
            .runner
            .as_ref()
            .and_then(scenario::ScenarioRunner::evidence);
        let scenario = evidence
            .map(|evidence| evidence.scenario.clone())
            .unwrap_or_else(|| {
                live_name
                    .strip_prefix("script_")
                    .unwrap_or(live_name)
                    .to_string()
            });
        serde_json::json!({
            "scenario": scenario,
            "outcome": "FAIL",
            "message": message,
            "prerequisite": evidence,
        })
        .to_string()
    }

    /// Current terminal evidence scenario name.
    pub fn evidence_scenario(&self) -> Option<String> {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_ref()
            .and_then(evidence_scenario_of)
    }

    /// Install the scenario's headed capture sink.
    pub fn set_shot_sink(
        &self,
        sink: impl FnMut(&str, &api::snapshot::GameSnapshot) + Send + 'static,
    ) {
        if let Some(runner) = self
            .0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_mut()
        {
            runner.set_shot_sink(Box::new(sink));
        }
    }

    /// Scenario's terminal capture label.
    pub fn terminal_shot(&self) -> Option<&'static str> {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_ref()
            .and_then(scenario::ScenarioRunner::terminal_shot)
    }

    /// Scenario's optional script to wait for after its proof.
    pub fn wait_script_stop(&self) -> Option<&'static str> {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_ref()
            .and_then(scenario::ScenarioRunner::wait_script_stop)
    }

    /// Match a clean natural end to the exact execution retained by the table
    /// runner; lifecycle text alone cannot authorize the Stop proof.
    pub fn table_self_stop_observed(&self, slot: &str, needle: &str) -> bool {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_ref()
            .is_some_and(|runner| runner.table_self_stop_observed(slot, needle))
    }

    /// The name of the scenario's driven profile.
    pub fn profile_name(&self) -> Option<String> {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_ref()
            .map(|runner| runner.profile_name().to_string())
    }

    /// Names of profiles whose startup belongs to this scenario.
    pub fn owned_profile_names(&self) -> Vec<String> {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_ref()
            .map_or_else(Vec::new, scenario::ScenarioRunner::owned_profile_names)
    }

    /// Scenario companion's profile name by index.
    pub fn companion_profile_name(&self, index: usize) -> Option<String> {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_ref()
            .map(|runner| runner.companion_profile_name(index).to_string())
    }

    /// Find whether this scenario drives the named slot.
    pub fn drives(&self, name: &str) -> bool {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_ref()
            .is_some_and(|runner| runner.drives(name))
    }

    /// Find a scenario companion assigned to the named slot.
    pub fn companion_for(&self, name: &str) -> Option<usize> {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .runner
            .as_ref()
            .and_then(|runner| runner.companion_for(name))
    }

    /// The installed runner's deadline (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn deadline_for_test(&self) -> Option<Duration> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .runner
            .as_ref()
            .map(scenario::ScenarioRunner::deadline)
    }

    /// Hold the runner lock while the guard lives (lock-order tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn lock_for_test(&self) -> impl Drop + '_ {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Project one installed runner's status and evidence outcome.
fn runner_status(runner: &scenario::ScenarioRunner) -> RunnerStatus {
    project_runner_status(runner.status(), runner.evidence().map(|e| e.outcome))
}

/// The terminal evidence JSON of one installed runner.
fn evidence_json_of(runner: &scenario::ScenarioRunner) -> Option<String> {
    runner.evidence().map(|evidence| evidence.to_json())
}

/// The terminal evidence scenario name of one installed runner.
fn evidence_scenario_of(runner: &scenario::ScenarioRunner) -> Option<String> {
    runner.evidence().map(|evidence| evidence.scenario.clone())
}
