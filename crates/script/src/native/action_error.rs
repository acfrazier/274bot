//! Action errors, defer budgets and hold-resume records.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ActionError {
    #[error("the native action owner is busy")]
    Busy,
    #[error("the native action is held")]
    Held,
    #[error("this native runtime exhausted its observed-tick emission allowance or owner storage")]
    BudgetExhausted,
    #[error("the native action identity is stale")]
    Stale,
    #[error("the native action was cancelled")]
    Cancelled,
    /// A step adapter was interrupted by manual movement, not owner revocation.
    #[error("manual input interrupted the native action")]
    UserInput,
    #[error("the native action is unavailable: {0}")]
    Unavailable(Arc<str>),
    #[error("the native action failed: {0}")]
    Failed(Arc<str>),
    /// A typed permanent refusal from the shared bank-deposit machine.
    #[error("bank deposit was refused: {0:?}")]
    BankDeposit(crate::bank::ops::DepositFailure),
    /// A hit on the local player closed the dialogue before it finished.
    #[error("combat interrupted the dialogue")]
    CombatInterrupted,
    /// The server moved the player mid walk or approach (`WalkEnd::Relocated`); the owning step
    /// reselects from the new position.
    #[error("{0}")]
    Relocated(Arc<WalkRelocation>),
    /// The step cannot continue safely without an explicit operator retry.
    #[error("the native action is blocked: {0}")]
    Blocked(Arc<str>),
    /// The action requires typed quest evidence before it can continue.
    #[error("the native action needs quest evidence: {0:?}")]
    NeedsEvidence(Arc<[QuestGate]>),
    #[error("the native action needs a navigation prerequisite: {0:?}")]
    NeedsStep(Arc<[api::prereq_steps::ActionableGate]>),
    #[error("a navigation crossing refused the account: {0:?}")]
    GateRefused(Arc<api::prereq_knowledge::RefusalObservation>),
    #[error(transparent)]
    Prerequisite(Arc<PrereqRefusal>),
    /// Typed capacity or duplicate refusal from exact ground-item Take.
    #[error("ground-item Take was refused: {0:?}")]
    GroundTake(crate::ground_take::GroundRefusal),
    /// A typed permanent refusal of a player-combat request at `begin`.
    #[error("player combat was refused: {0:?}")]
    PvpRefused(crate::combat::PvpRefusal),
    /// Invalid bounded candidate-goal request, rejected before host admission.
    #[error("walk goals were refused: {0}")]
    WalkGoals(WalkGoalsError),
    /// The host denied a walk with a typed admission reason.
    #[error("walk refused: {0}")]
    WalkRefused(Arc<WalkDenial>),
    /// A typed server-ordered admission refusal, before host dispatch.
    #[error(transparent)]
    ServerOrdered(#[from] api::interact::server_ordered::ServerOrderedError),
}

/// A poll-time admission that has used this tick's event must retry later.
/// Callers commit request state only after this returns `Ready(Ok(_))`.
pub fn defer_budget<T>(result: Result<T, ActionError>) -> Poll<Result<T, ActionError>> {
    match result {
        Err(ActionError::BudgetExhausted) => Poll::Pending,
        result => Poll::Ready(result),
    }
}

/// What a machine did when it resumed after a guardian hold; `NativeActions::poll` logs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldResume {
    /// The request needs nothing: its goal is already met, or the host still
    /// holds it, or the machine has none in flight. The text says which.
    Kept(&'static str),
    /// The machine sent its request again, once. The text names the request.
    Reissued(&'static str),
    /// The host dropped the request unsent; the machine ends so its owner checks the goal first.
    Returned(&'static str),
}

/// The one `info` line for a resume after a guardian hold.
pub fn log_hold_resume(action: &str, resume: HoldResume) {
    let (what, text) = match resume {
        HoldResume::Kept(text) => ("kept its request", text),
        HoldResume::Reissued(text) => ("re-issued its request once", text),
        HoldResume::Returned(text) => ("returned its dropped request to its owner", text),
    };
    api::host_log!(
        api::hostlog::Category::ScriptLifecycle,
        api::hostlog::Level::Info,
        "native action {action} resumed after a guardian hold and {what}: {text}"
    );
}
