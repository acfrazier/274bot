//! Failure reasons: the typed mapping from a native action error, or a path
//! compile error, to the short reason string a progress page carries.

use super::*;

/// The reason an `ActionError` carries. The busy, transient and relocation
/// group matches here; the refusals delegate below so no single match crosses
/// the branch limit.
pub(super) fn error_reason(error: ActionError) -> Arc<str> {
    match error {
        ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted => "busy".into(),
        ActionError::Stale => "stale".into(),
        ActionError::Cancelled => "cancelled".into(),
        ActionError::UserInput => "manual-movement".into(),
        ActionError::Unavailable(reason) => format!("unavailable:{reason}").into(),
        ActionError::Failed(reason) | ActionError::Blocked(reason) => {
            format!("failed:{reason}").into()
        }
        ActionError::BankDeposit(reason) => format!("failed:{reason}").into(),
        ActionError::CombatInterrupted => "combat-interrupted".into(),
        ActionError::Relocated(relocation) => format!("relocated:{relocation}").into(),
        rest => step_error_reason(&rest),
    }
}

/// The navigation-step refusals, matched on a reference; everything else
/// delegates. The caller only reaches this for a refusal, so the delegate arm
/// is unreachable.
fn step_error_reason(error: &ActionError) -> Arc<str> {
    match error {
        ActionError::NeedsEvidence(gates) => format!("needs-evidence:{gates:?}").into(),
        ActionError::NeedsStep(gates) => format!("needs-step:{gates:?}").into(),
        ActionError::GateRefused(observation) => format!("gate-refused:{observation:?}").into(),
        ActionError::Prerequisite(refusal) => format!("prerequisite:{refusal}").into(),
        rest => refusal_error_reason(rest.clone()),
    }
}

/// The ground-take and walk refusals. The owned payloads feed the by-value
/// arms below; the clone in [`step_error_reason`] keeps the original intact.
fn refusal_error_reason(error: ActionError) -> Arc<str> {
    match error {
        ActionError::GroundTake(api::ground_take::GroundRefusal::Capacity) => {
            "ground-take-capacity".into()
        }
        ActionError::GroundTake(api::ground_take::GroundRefusal::AlreadyOwned { id }) => {
            format!("ground-take-already-owned:{id}").into()
        }
        ActionError::WalkGoals(reason) => format!("walk-goals:{reason:?}").into(),
        ActionError::WalkRefused(reason) => format!("walk-refused:{reason}").into(),
        ActionError::ServerOrdered(reason) => format!("server-ordered:{reason}").into(),
        ActionError::PvpRefused(refusal) => format!("pvp-refused:{}", refusal.code()).into(),
        rest => unreachable!("refusal handled by error_reason or step_error_reason: {rest:?}"),
    }
}

pub(super) fn compile_error_reason(error: crate::quester::compile::CompileError) -> Arc<str> {
    match error.detail.as_deref() {
        Some(detail) => format!("failed:{}: {detail}", error.code).into(),
        None => format!("failed:{}", error.code).into(),
    }
}
