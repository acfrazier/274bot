//! The runner's last-error record: what it parks with and how a failed step is
//! classified.

use super::*;
use crate::native::{ActionError, ScriptFailure};

impl Quester {
    pub(super) fn blocked_failure(&self) -> ScriptFailure {
        ScriptFailure {
            code: Arc::from(match self.last_error_kind {
                QuesterFailureKind::ManualMovement => "manual-movement",
                QuesterFailureKind::MaxDeaths => "max-deaths",
                QuesterFailureKind::NeedsEvidence => "needs-evidence",
                QuesterFailureKind::HazardUnsurvivable => "hazard-unsurvivable",
                QuesterFailureKind::Other => "parked",
            }),
            message: self
                .last_error
                .clone()
                .unwrap_or_else(|| Arc::from(self.park_reason)),
        }
    }

    pub(super) fn clear_last_error(&mut self) {
        self.last_error = None;
        self.last_error_kind = QuesterFailureKind::Other;
        self.failed_acquisition_child = None;
        self.parked_step = None;
    }

    pub(super) fn set_last_error(&mut self, kind: QuesterFailureKind, message: Arc<str>) {
        self.last_error = Some(message);
        self.last_error_kind = kind;
        self.dirty = true;
    }
    pub(super) fn capture_failed_acquisition_child(&mut self) {
        self.failed_acquisition_child = self.step.as_ref().and_then(|run| {
            Some((
                Arc::clone(run.child_recipe_id()?),
                Arc::clone(&run.child_step_id()?.0),
            ))
        });
    }

    pub(super) fn record_failure(&mut self, error: ActionError) {
        let (kind, message) = match error {
            ActionError::NeedsEvidence(gates) => {
                let message = if gates.is_empty() {
                    match self.step.as_ref().and_then(|step| step.waiting_for()) {
                        Some((reason, name)) => {
                            Arc::<str>::from(format!("needs evidence: {reason}: {name}"))
                        }
                        None => Arc::from("needs evidence: no current wait detail"),
                    }
                } else {
                    quest_gate_evidence_detail(gates.as_ref())
                };
                self.set_last_error(QuesterFailureKind::NeedsEvidence, message);
                return;
            }
            ActionError::UserInput => (
                QuesterFailureKind::ManualMovement,
                super::super::families::manual_movement_message(),
            ),
            ActionError::Unavailable(reason)
            | ActionError::Failed(reason)
            | ActionError::Blocked(reason) => (QuesterFailureKind::Other, reason),
            ActionError::BankDeposit(reason) => {
                (QuesterFailureKind::Other, Arc::from(reason.message()))
            }
            ActionError::CombatInterrupted => (
                QuesterFailureKind::Other,
                Arc::from("dialogue interrupted by combat"),
            ),
            ActionError::Relocated(relocation) => {
                (QuesterFailureKind::Other, Arc::from(relocation.to_string()))
            }
            error => (
                QuesterFailureKind::Other,
                Arc::from(format!("step error: {error:?}")),
            ),
        };
        self.set_last_error(kind, message);
    }
}

/// The step a stopped quest names: its parked step, else the step at its
/// cursor, else an empty name.
pub(super) fn stop_step_id(active: &Quester) -> Arc<str> {
    if let Some(parked) = active.parked_step.as_ref() {
        return Arc::clone(&parked.id);
    }
    if let Some(step) = active.current_step() {
        return Arc::clone(&step.id.0);
    }
    static EMPTY_STEP: std::sync::LazyLock<Arc<str>> = std::sync::LazyLock::new(|| Arc::from(""));
    Arc::clone(&EMPTY_STEP)
}
