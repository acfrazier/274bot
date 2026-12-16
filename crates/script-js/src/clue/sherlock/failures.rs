//! Maps the Sherlock walk and prayer-hygiene outcomes onto script failures.

use super::*;
use script::native::{WalkEnd, WalkReceipt, WalkRecoveryFailure};

pub(super) fn clue_walk_recovery_failure(failure: WalkRecoveryFailure) -> ScriptFailure {
    match failure {
        WalkRecoveryFailure::Receipt(receipt) => clue_walk_receipt_failure(&receipt),
        WalkRecoveryFailure::Interrupted(error) => clue_walk_action_failure(error),
    }
}

pub(super) fn clue_walk_receipt_failure(receipt: &WalkReceipt) -> ScriptFailure {
    if receipt.end == WalkEnd::UserInput {
        return clue_walk_action_failure(ActionError::UserInput);
    }
    ScriptFailure {
        code: Arc::from("clue-walk-failed"),
        message: receipt
            .failure_detail()
            .unwrap_or_else(|| Arc::from("clue walk ended before arrival")),
    }
}

pub(super) fn clue_walk_action_failure(error: ActionError) -> ScriptFailure {
    let (code, message) = match error {
        ActionError::UserInput => ("manual-movement", Arc::from("manual movement")),
        ActionError::Failed(message)
        | ActionError::Blocked(message)
        | ActionError::Unavailable(message) => ("clue-walk-failed", message),
        _ => ("clue-walk-failed", Arc::from("clue walk action failed")),
    };
    ScriptFailure {
        code: Arc::from(code),
        message,
    }
}

pub(super) fn hygiene_failure(error: ActionError) -> ScriptFailure {
    let message = match error {
        ActionError::Failed(message)
        | ActionError::Blocked(message)
        | ActionError::Unavailable(message) => message,
        _ => Arc::from("prayer hygiene failed"),
    };
    ScriptFailure {
        code: Arc::from("combat-failed"),
        message,
    }
}
