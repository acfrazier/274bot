//! Read-only runner state for the frontends: recording-sidecar position, tick counts, deadline state, armed route, evidence, and status.

use std::time::Duration;

use api::snapshot::WorldTile;
use nav_planner::router::Route;

use crate::evidence::Evidence;

use super::types::{Phase, RunnerStatus};
use super::ScenarioRunner;
use std::time::Instant;

impl ScenarioRunner {
    /// The scenario under test (for the headed recording sidecar).
    pub fn scenario_name(&self) -> &'static str {
        self.scenario.name
    }

    /// Recording sidecar position: `(step_index, total_steps, step_name)`.
    /// Pre-start reads `seeding`, the proof tail reads `proving`, terminal
    /// speed restoration reads `cleaning` when enabled, and a finished run
    /// reads `done`. Every video timestamp lines up with the step trace even
    /// outside run steps.
    pub fn record_step(&self) -> (usize, usize, &'static str) {
        let total = self.scenario.steps.len();
        match self.phase {
            Phase::Seeding => (0, total, "seeding"),
            Phase::Running => self.scenario.steps.get(self.step).map_or_else(
                || (self.step.min(total), total, "running"),
                |step| (self.step, total, step.name),
            ),
            Phase::Proving => (total, total, "proving"),
            Phase::Retiring => (total, total, "retiring"),
            Phase::Cleaning => (total, total, "cleaning"),
            Phase::Done => (total, total, "done"),
        }
    }

    /// Observed game ticks across the whole run (the evidence `ticks`
    /// field): one per `PLAYER_INFO`, counted while the run steps run.
    /// Client cycles (frontend polls) and dirty snapshots do not count.
    /// The recording sidecar lines each video timestamp up with this count.
    pub fn total_ticks(&self) -> u32 {
        self.total_game_ticks
    }

    /// Existing isolate self-stop reason the headed/TUI live path waits for
    /// after game-state proofs, when the scenario asked for a clean stop.
    pub fn wait_script_stop(&self) -> Option<&'static str> {
        self.scenario.settings.wait_script_stop
    }

    /// Immutable identity shared by every host Start/Stop authorization for this run.
    pub fn table_plan_id(&self) -> u64 {
        self.host_script.table_plan_id
    }

    pub(super) fn current_time(&self) -> Instant {
        Instant::now()
    }

    pub(super) fn whole_deadline_expired(&self) -> bool {
        self.current_time().saturating_duration_since(self.started) >= self.deadline
    }

    pub(super) fn whole_deadline_message(&self) -> String {
        format!(
            "{}: deadline {:?} exceeded",
            self.scenario.name, self.deadline
        )
    }

    /// The whole-run wall-clock deadline (from `scenario.settings` unless
    /// overridden by [`ScenarioRunner::set_deadline`]).
    pub fn deadline(&self) -> Duration {
        self.deadline
    }

    /// True when the whole-run deadline ended the run. A step, proof, or
    /// other failure leaves it false, even if a caller reads the status
    /// after the deadline. The `Failed` text alone does not tell the
    /// causes apart.
    pub fn deadline_exceeded(&self) -> bool {
        self.deadline_exceeded
    }

    /// The Follow/Walk route currently armed, if any. The headed panel
    /// paints this as the red baked path; WalkTo's arm is a different
    /// traveller and does not see live-scenario hops.
    pub fn armed_route(&self) -> Option<&Route> {
        self.route.as_ref()
    }

    /// The current walk (or transport-approach) aim, when a hop is out.
    pub fn current_aim(&self) -> Option<WorldTile> {
        self.traveller.current_aim()
    }

    /// The terminal evidence record, `None` until PASS/FAIL.
    pub fn evidence(&self) -> Option<&Evidence> {
        self.evidence.as_ref()
    }

    pub fn status(&self) -> RunnerStatus {
        match self.phase {
            Phase::Done => {
                if self.host_script.pass_authorized
                    && self.evidence.as_ref().is_some_and(Evidence::is_pass)
                {
                    RunnerStatus::Passed
                } else {
                    RunnerStatus::Failed(
                        self.evidence
                            .as_ref()
                            .and_then(|evidence| evidence.message.clone())
                            .unwrap_or_else(|| "missing or non-pass terminal evidence".into()),
                    )
                }
            }
            Phase::Seeding => RunnerStatus::Seeding,
            Phase::Running => RunnerStatus::Running {
                step: self.step,
                total: self.scenario.steps.len(),
            },
            Phase::Proving => RunnerStatus::Running {
                step: self.scenario.steps.len(),
                total: self.scenario.steps.len(),
            },
            Phase::Retiring | Phase::Cleaning => RunnerStatus::Retiring,
        }
    }
}
