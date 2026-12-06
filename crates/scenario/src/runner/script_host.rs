//! Host-script lifecycle observations: Start/Stop tracking, script receipt paint latching, and the pass-gate installation.

use super::host_script::PassGate;
use super::receipt::script_failure_text;
use super::types::Phase;
use super::ScenarioRunner;

impl ScenarioRunner {
    pub(super) fn log_step(&self, kind: &'static str, detail: Option<&str>) {
        let (name, why_source) = self
            .scenario
            .steps
            .get(self.step)
            .map_or(("terminal cleanup", "runner-phase"), |step| {
                (step.name, "step-name")
            });
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Info,
            "STEP {}: {} WHY={} why_source={} kind={} intervention={:?}",
            self.step + 1,
            name,
            name,
            why_source,
            kind,
            detail,
        );
    }

    /// Observe Stop's actual script-slot result before the next
    /// client-cycle observation.
    pub fn observe_script_idle(&mut self, idle: bool) {
        if self.on_stop_script() {
            self.host_script.script_idle = idle;
        }
    }

    /// Whether the live pump should hand this runner the driven slot's
    /// published paint: the card has started and a
    /// [`Proof::ScriptReceipt`] watch has not latched its row yet. False
    /// for every scenario without a receipt watch, so ordinary runs never
    /// read paint.
    pub fn wants_script_paint(&self) -> bool {
        self.host_script.script_started
            && !matches!(self.phase, Phase::Done)
            && self.host_script.receipt_prefixes.len() > self.host_script.script_receipts.len()
    }

    /// Latch that the compiled Start reached Running. The live pump calls
    /// this when `poll_start` settles Ready; [`Proof::ScriptRunning`] then
    /// holds.
    pub fn observe_script_running(&mut self) {
        self.host_script.script_running = true;
    }

    /// Fail the current step with `reason` (compiled Start Rejected/Failed).
    /// No-op after the run has already finished.
    pub fn fail_start(&mut self, reason: &str) {
        if matches!(self.phase, Phase::Done) {
            return;
        }
        if matches!(self.phase, Phase::Running) && self.step < self.scenario.steps.len() {
            self.finish_fail(&format!(
                "step {} ({}): {reason}",
                self.step + 1,
                self.current_step().name
            ));
        } else {
            self.finish_fail(reason);
        }
    }

    /// Whether a failure of a script this run started can still end it: the
    /// StartScript step has begun, and the run has no verdict and is not in
    /// terminal cleanup. The live pump reads the slot receipts only while
    /// this holds.
    pub fn wants_script_failure(&self) -> bool {
        self.host_script.script_started && matches!(self.phase, Phase::Running | Phase::Proving)
    }

    /// Fail the run because the script on `slot` ended Failed; `reason` is
    /// the script's own failure text. A script that stopped itself leaves the
    /// current watch waiting for a result that cannot come, so without this
    /// the run waits out its whole deadline. No-op unless
    /// [`Self::wants_script_failure`]. The live pump calls it before the
    /// runner ticks, so a failed script cannot end the run in PASS.
    pub fn fail_script(&mut self, slot: &str, reason: &str) {
        if !self.wants_script_failure() {
            return;
        }
        let failure = script_failure_text(slot, reason);
        if matches!(self.phase, Phase::Running) && self.step < self.scenario.steps.len() {
            self.finish_fail(&format!(
                "step {} ({}): {failure}",
                self.step + 1,
                self.current_step().name
            ));
        } else {
            self.finish_fail(&failure);
        }
    }

    /// Latch the first published paint row that starts with each receipt
    /// prefix the scenario watches. The live pump calls this with the
    /// driven slot's current paint frame before the next client-cycle
    /// observation. Paint published before StartScript is ignored.
    pub fn observe_script_paint<'a>(&mut self, lines: impl IntoIterator<Item = &'a str>) {
        if !self.host_script.script_started || matches!(self.phase, Phase::Done) {
            return;
        }
        for line in lines {
            let Some(prefix) = self
                .host_script
                .receipt_prefixes
                .iter()
                .find(|prefix| line.starts_with(**prefix))
            else {
                continue;
            };
            if !self
                .host_script
                .script_receipts
                .iter()
                .any(|row| row.starts_with(prefix))
            {
                self.host_script.script_receipts.push(line.to_string());
            }
        }
    }

    /// Install the gate that the runner asks just before it publishes a PASS,
    /// or clear it with `None`. A script that failed before that look turns
    /// the PASS into a FAIL, also when it failed after the last
    /// [`Self::fail_script`] call. A failure after the look happened after
    /// the proof, and the runner does not see it.
    pub fn set_pass_gate(&mut self, gate: Option<PassGate>) {
        self.host_script.pass_gate = gate;
    }

    /// Whether a pass gate is installed.
    pub fn has_pass_gate(&self) -> bool {
        self.host_script.pass_gate.is_some()
    }
}
