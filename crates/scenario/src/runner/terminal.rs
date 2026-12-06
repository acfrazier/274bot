//! Terminal outcomes: pass/fail/invalid/unavailable recording, the world-speed cleanup, table retirement wait, and the receipt assembly.

use std::time::{Duration, Instant};

use crate::evidence::{Evidence, TerminalObservation, TerminalVerdict};
use crate::random_episode::RandomEventEpisode;
use crate::StepKind;

use super::protects::ProtectWindowObservation;
use super::receipt::script_failure_text;
use super::types::{Phase, TerminalCleanup, TerminalOutcome};
use super::ScenarioRunner;
use client::client::Client;

impl ScenarioRunner {
    /// The predicate the terminal evidence names: the failing step's arm,
    /// else the proof.
    fn current_predicate_name(&self) -> String {
        if self.step < self.scenario.steps.len() {
            match &self.scenario.steps[self.step].kind {
                StepKind::Await { evidence, .. } => (*evidence).to_string(),
                _ => self.scenario.steps[self.step].wait.arm.name(),
            }
        } else {
            self.scenario.proof.name()
        }
    }

    /// Fire the armed terminal shot at the terminal state (PASS and FAIL).
    /// The headed panel's sink bridges this to the whole-window readback;
    /// the headless twin's default sink is a no-op.
    fn fire_terminal_shot(&mut self) {
        let Some(label) = self.terminal_shot else {
            return;
        };
        if let Some(sink) = self.shot_sink.as_mut() {
            sink(label, &self.snapshot);
        }
    }

    pub(super) fn finish_pass(&mut self) {
        self.capture_table_proof_witness();
        if self.whole_deadline_expired() {
            self.deadline_exceeded = true;
            let message = self.whole_deadline_message();
            self.finish_fail(&message);
            return;
        }
        self.cancel_keys();
        if let Some(observer) = self.combat_observer.as_ref() {
            if let Some(reason) = observer.invalid_reason() {
                self.finish_invalid(reason);
                return;
            }
        }
        if let Some(speed_ms) = self.scenario.settings.teardown_world_speed_ms {
            self.begin_terminal_cleanup(speed_ms, TerminalOutcome::Pass);
            return;
        }
        // Retire through one later observation: a pending planned Stop
        // joins and `record_pass` takes its last look on a fresh snapshot.
        self.phase = Phase::Retiring;
    }

    pub(super) fn finish_fail(&mut self, msg: &str) {
        if matches!(self.phase, Phase::Cleaning) {
            return;
        }
        self.cancel_keys();
        if let Some(observer) = self.combat_observer.as_mut() {
            observer.terminal();
        }
        if let Some(speed_ms) = self.scenario.settings.teardown_world_speed_ms {
            self.begin_terminal_cleanup(speed_ms, TerminalOutcome::Fail(msg.to_owned()));
            return;
        }
        self.record_fail(msg);
    }

    pub(super) fn finish_invalid(&mut self, reason: &str) {
        if matches!(self.phase, Phase::Cleaning) {
            return;
        }
        self.cancel_keys();
        if let Some(observer) = self.combat_observer.as_mut() {
            observer.terminal();
        }
        if let Some(speed_ms) = self.scenario.settings.teardown_world_speed_ms {
            self.begin_terminal_cleanup(speed_ms, TerminalOutcome::Invalid(reason.to_owned()));
        } else {
            self.record_terminal("INVALID", reason);
        }
    }

    /// The cell needs an engine test patch this engine lacks: end the run
    /// as UNAVAILABLE (reported as a failed status) naming the patch.
    pub(super) fn finish_unavailable(&mut self, msg: &str) {
        if matches!(self.phase, Phase::Cleaning) {
            return;
        }
        self.cancel_keys();
        if let Some(observer) = self.combat_observer.as_mut() {
            observer.terminal();
        }
        if let Some(speed_ms) = self.scenario.settings.teardown_world_speed_ms {
            self.begin_terminal_cleanup(speed_ms, TerminalOutcome::Unavailable(msg.to_owned()));
            return;
        }
        self.record_terminal("UNAVAILABLE", msg);
    }

    pub(super) fn begin_terminal_cleanup(&mut self, speed_ms: u32, outcome: TerminalOutcome) {
        // Terminal cleanup is shared by pass, failure and unavailable
        // outcomes. The opt-out skips only the teardown command: a pass
        // still retires through one later observation, as without cleanup.
        if !self.restore_world_speed {
            match outcome {
                TerminalOutcome::Pass => self.phase = Phase::Retiring,
                outcome => self.complete_terminal(outcome),
            }
            return;
        }
        self.phase = Phase::Cleaning;
        self.terminal_cleanup = Some(TerminalCleanup {
            speed_ms,
            baseline: None,
            started: Instant::now(),
            outcome,
        });
    }

    pub(super) fn tick_terminal_cleanup(&mut self, client: &mut Client) {
        const RESET_TIMEOUT: Duration = Duration::from_secs(12);
        let Some((speed_ms, baseline, started)) = self
            .terminal_cleanup
            .as_ref()
            .map(|cleanup| (cleanup.speed_ms, cleanup.baseline, cleanup.started))
        else {
            self.record_fail("world speed cleanup lost its terminal state");
            return;
        };
        let Some(baseline) = baseline else {
            let mark = crate::quest_fast::chat_baseline(&self.snapshot);
            if let Some(cleanup) = self.terminal_cleanup.as_mut() {
                cleanup.baseline = Some(mark);
            }
            self.log_step("world-speed-cleanup", None);
            if let Err(error) = crate::quest_fast::send_tick_speed(client, speed_ms) {
                self.fail_terminal_cleanup(&error);
                return;
            }
            return;
        };
        if crate::quest_fast::tick_speed_confirmed(&self.snapshot, baseline, speed_ms) {
            let Some(cleanup) = self.terminal_cleanup.take() else {
                self.record_fail("world speed cleanup lost its terminal state");
                return;
            };
            self.complete_terminal(cleanup.outcome);
        } else if started.elapsed() >= RESET_TIMEOUT {
            self.fail_terminal_cleanup("speed confirmation timed out");
        }
    }

    pub(super) fn fail_terminal_cleanup(&mut self, reason: &str) {
        let outcome = self.terminal_cleanup.take().map(|cleanup| cleanup.outcome);
        let invalid = matches!(&outcome, Some(TerminalOutcome::Invalid(_)));
        let message = match outcome {
            Some(TerminalOutcome::Pass) => {
                format!("could not restore world speed to 600ms: {reason}")
            }
            Some(
                TerminalOutcome::Fail(original)
                | TerminalOutcome::Unavailable(original)
                | TerminalOutcome::Invalid(original),
            ) => {
                format!("{original}; additionally could not restore world speed to 600ms: {reason}")
            }
            None => format!("could not restore world speed to 600ms: {reason}"),
        };
        self.record_terminal(if invalid { "INVALID" } else { "FAIL" }, &message);
    }

    pub(super) fn complete_terminal(&mut self, outcome: TerminalOutcome) {
        match outcome {
            TerminalOutcome::Pass => self.record_pass(),
            TerminalOutcome::Fail(message) => self.record_fail(&message),
            TerminalOutcome::Unavailable(message) => self.record_terminal("UNAVAILABLE", &message),
            TerminalOutcome::Invalid(message) => self.record_terminal("INVALID", &message),
        }
    }

    pub(super) fn log_tick_speed_endpoint(&self, speed_ms: u32) {
        match self.tick_speed_endpoint.as_ref() {
            Some((host, port)) => {
                eprintln!("world-wide ::speed {speed_ms}ms target endpoint={host}:{port}");
            }
            None => {
                eprintln!("world-wide ::speed {speed_ms}ms target endpoint=unknown");
            }
        }
    }

    /// The read-only terminal summary of the most recent Await step
    /// among the first `reached` steps, if that step carried one.
    /// On a pass every step was reached. On a failure the steps up
    /// to and including the failing step were reached. The summary
    /// rides the receipt either way, so a failure names its unmet
    /// witness terms and a pass still records the summary's
    /// observation values. An empty summary records nothing.
    pub(super) fn reached_terminal_summary(&self, reached: usize) -> Option<String> {
        self.scenario.steps[..reached.min(self.scenario.steps.len())]
            .iter()
            .rev()
            .find_map(|step| match &step.kind {
                StepKind::Await {
                    summary: Some(summary),
                    ..
                } => Some(summary()),
                _ => None,
            })
            .filter(|summary| !summary.is_empty())
    }

    pub(super) fn record_pass(&mut self) {
        self.capture_table_proof_witness();
        if self.whole_deadline_expired() {
            self.deadline_exceeded = true;
            let message = self.whole_deadline_message();
            self.record_terminal("FAIL", &message);
            return;
        }
        self.cancel_keys();
        let window_open = self
            .combat_observer
            .as_mut()
            .is_some_and(|observer| observer.terminal());
        if let Some(observer) = self.combat_observer.as_ref() {
            if let Some(reason) = observer.invalid_reason() {
                self.record_terminal("INVALID", reason);
                return;
            }
        }
        // The last look before the PASS is published. Every PASS goes through
        // here, also one that waited for the world-speed cleanup.
        if let Some((slot, reason)) = self.host_script.pass_gate.as_ref().and_then(|gate| gate()) {
            self.record_fail(&script_failure_text(&slot, &reason));
            return;
        }
        if window_open {
            self.record_fail("measured-window-not-ended: terminal proof reached before End");
            return;
        }
        self.phase = Phase::Done;
        self.fire_terminal_shot();
        let evidence = self.pass_evidence();
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Info,
            "SCENARIO_RECEIPT {}",
            evidence.to_json(),
        );
        self.evidence = Some(evidence);
        self.host_script.pass_authorized = true;
    }

    /// The PASS receipt: the terminal verdict over the full step count, plus
    /// every retained observation the run collected.
    fn pass_evidence(&mut self) -> Evidence {
        let mut evidence = Evidence::terminal(
            self.scenario.name,
            "PASS",
            TerminalVerdict {
                predicate: self.scenario.proof.name(),
                message: self.reached_terminal_summary(self.scenario.steps.len()),
                ticks: self.total_game_ticks,
            },
            TerminalObservation {
                snap: &self.snapshot,
                names: self.obj_names.as_deref(),
                started: self.started,
            },
        );
        evidence.receipt = self.host_script.script_receipts.first().cloned();
        evidence.protect_window = self
            .protect_window
            .as_ref()
            .map(ProtectWindowObservation::evidence);
        evidence.random_event = self.random_event.as_ref().map(RandomEventEpisode::receipt);
        evidence.ground_guard = self.ground_guard.take();
        evidence.seed_deposits = std::mem::take(&mut self.seed_deposits);
        evidence.keys = self
            .key_run
            .as_mut()
            .map_or_else(Vec::new, |run| std::mem::take(&mut run.records));
        evidence.interference = self
            .combat_observer
            .take()
            .map(|observer| Box::new((*observer).into_evidence()));
        evidence.actors = self
            .actor_observer
            .take()
            .map(|observer| Box::new((*observer).into_evidence()));
        evidence.table_executions = self.table_execution_evidence();
        evidence
            .table_proof_witness
            .clone_from(&self.host_script.table_proof_witness);
        evidence
    }

    pub(super) fn record_fail(&mut self, msg: &str) {
        self.record_terminal("FAIL", msg);
    }

    pub(super) fn record_terminal(&mut self, outcome: &'static str, msg: &str) {
        self.host_script.pass_authorized = false;
        self.cancel_keys();
        if let Some(observer) = self.combat_observer.as_mut() {
            observer.terminal();
        }
        let interference = self
            .combat_observer
            .as_ref()
            .and_then(|observer| observer.invalid_reason());
        // Cleanup errors may add a diagnostic but can never erase interference.
        let outcome = if interference.is_some() || self.terminal_cleanup_invalid() {
            "INVALID"
        } else {
            outcome
        };
        self.phase = Phase::Done;
        self.fire_terminal_shot();
        // The most recent reached Await may carry a read-only
        // terminal summary of what it still waits for. Append it so
        // the receipt names the unmet terms on budget, deadline and
        // later-step failures alike.
        let msg = match self.reached_terminal_summary(self.step + 1) {
            Some(summary) => format!("{msg} [{summary}]"),
            None => msg.to_string(),
        };
        let msg = self.invalid_diagnostic(msg, outcome, interference);
        let evidence = self.terminal_evidence(outcome, msg);
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Info,
            "SCENARIO_RECEIPT {}",
            evidence.to_json(),
        );
        self.evidence = Some(evidence);
    }

    /// True when the recorded terminal cleanup outcome is Invalid.
    fn terminal_cleanup_invalid(&self) -> bool {
        matches!(
            self.terminal_cleanup
                .as_ref()
                .map(|cleanup| &cleanup.outcome),
            Some(TerminalOutcome::Invalid(_))
        )
    }

    /// An INVALID receipt names the interference reason and the gate failure,
    /// each only once.
    fn invalid_diagnostic(
        &self,
        mut msg: String,
        outcome: &'static str,
        interference: Option<&str>,
    ) -> String {
        if outcome == "INVALID" {
            if let Some(reason) = interference {
                if !msg.contains(reason) {
                    msg = format!("{reason}; {msg}");
                }
            }
            if let Some((slot, reason)) =
                self.host_script.pass_gate.as_ref().and_then(|gate| gate())
            {
                let failure = script_failure_text(&slot, &reason);
                if !msg.contains(&failure) {
                    msg.push_str("; ");
                    msg.push_str(&failure);
                }
            }
        }
        msg
    }

    /// The terminal receipt: the verdict plus every retained observation, in
    /// the order the receipt fields are assigned.
    fn terminal_evidence(&mut self, outcome: &'static str, msg: String) -> Evidence {
        let mut evidence = Evidence::terminal(
            self.scenario.name,
            outcome,
            TerminalVerdict {
                predicate: self.current_predicate_name(),
                message: Some(msg),
                ticks: self.total_game_ticks,
            },
            TerminalObservation {
                snap: &self.snapshot,
                names: self.obj_names.as_deref(),
                started: self.started,
            },
        );
        evidence.receipt = self.host_script.script_receipts.first().cloned();
        evidence.table_executions = self.table_execution_evidence();
        evidence
            .table_proof_witness
            .clone_from(&self.host_script.table_proof_witness);
        evidence.protect_window = self
            .protect_window
            .as_ref()
            .map(ProtectWindowObservation::evidence);
        evidence.random_event = self.random_event.as_ref().map(RandomEventEpisode::receipt);
        evidence.ground_guard = self.ground_guard.take();
        evidence.seed_deposits = std::mem::take(&mut self.seed_deposits);
        evidence.keys = self
            .key_run
            .as_mut()
            .map_or_else(Vec::new, |run| std::mem::take(&mut run.records));
        evidence.interference = self
            .combat_observer
            .take()
            .map(|observer| Box::new((*observer).into_evidence()));
        evidence.actors = self
            .actor_observer
            .take()
            .map(|observer| Box::new((*observer).into_evidence()));
        evidence
    }
}
