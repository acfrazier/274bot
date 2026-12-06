//! The port's outcome mapping for the shared Combat core's end and errors.
use super::super::request::{AbortReason, CombatEnd, PrepItem, PrepReadiness, Unprotected};
use crate::native::ActionError;
use api::random::{FightOutcome, FightPrep, FightReadiness, FightReason};

/// What the Guardian knows about the fight when the core ends: whether the
/// exact actor still shows in the scene, and whether the episode has time left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct EndContext {
    pub(super) actor_in_view: bool,
    pub(super) budget_left: bool,
}

/// Map the end of the shared core to the port's outcome (design V11D 6.1).
/// Every variant is named: a new core end needs an explicit mapping here.
pub(super) fn outcome_of_end(end: CombatEnd, context: EndContext) -> FightOutcome {
    match end {
        CombatEnd::Killed => FightOutcome::Killed,
        CombatEnd::TargetGone => FightOutcome::TargetGone,
        CombatEnd::NoTarget if !context.actor_in_view => FightOutcome::TargetGone,
        CombatEnd::NoTarget => FightOutcome::FleeRequired(FightReason::NoTarget),
        CombatEnd::Budget if context.budget_left => {
            FightOutcome::FleeRequired(FightReason::CombatBudget)
        }
        CombatEnd::Budget => FightOutcome::Failed(FightReason::EpisodeBudget),
        CombatEnd::Died => FightOutcome::Died,
        CombatEnd::Aborted(reason) => outcome_of_abort(reason),
    }
}

fn outcome_of_abort(reason: AbortReason) -> FightOutcome {
    match reason {
        AbortReason::Unprotected(unprotected) => {
            FightOutcome::FleeRequired(unprotected_reason(unprotected))
        }
        AbortReason::Unattackable => FightOutcome::FleeRequired(FightReason::Unattackable),
        AbortReason::SingleWayBlocked => FightOutcome::FleeRequired(FightReason::SingleWayBlocked),
        AbortReason::Unresponsive => FightOutcome::FleeRequired(FightReason::Unresponsive),
        AbortReason::PrepFailed(item) => {
            FightOutcome::FleeRequired(FightReason::Preparation(prep_item(item)))
        }
        AbortReason::PrepReadiness(readiness) => {
            FightOutcome::FleeRequired(FightReason::Readiness(readiness_reason(readiness)))
        }
        // Open and Abort never raise these; if they appear they still
        // never imply success.
        AbortReason::SafespotBroken | AbortReason::Retreated | AbortReason::RetreatFailed => {
            FightOutcome::FleeRequired(FightReason::UnexpectedEnd)
        }
        AbortReason::PvpRefused(_) => FightOutcome::Failed(FightReason::InvalidEventTarget),
    }
}

fn unprotected_reason(unprotected: Unprotected) -> FightReason {
    match unprotected {
        // An Open, Abort fight raises the no-food abort when the escape
        // reserve is crossed, so it is the reserve in this context.
        Unprotected::NoFood => FightReason::EscapeReserve,
        Unprotected::Dragonfire => FightReason::Dragonfire,
        Unprotected::NoAmmo => FightReason::NoAmmo,
        Unprotected::NoRunes => FightReason::NoRunes,
    }
}

fn prep_item(item: PrepItem) -> FightPrep {
    match item {
        PrepItem::Weapon => FightPrep::Weapon,
        PrepItem::Shield => FightPrep::Shield,
        PrepItem::Ammo => FightPrep::Ammo,
        PrepItem::Staff => FightPrep::Staff,
        PrepItem::Arm => FightPrep::Arm,
    }
}

fn readiness_reason(readiness: PrepReadiness) -> FightReadiness {
    match readiness {
        PrepReadiness::CombatRootMissing => FightReadiness::CombatRootMissing,
        PrepReadiness::CombatRootWrong => FightReadiness::CombatRootWrong,
        PrepReadiness::StyleEchoMissing => FightReadiness::StyleEchoMissing,
    }
}

/// The reason an action error from the core ends the child.
pub(super) fn outcome_of_error(error: &ActionError) -> FightOutcome {
    match error {
        ActionError::Cancelled | ActionError::Stale => {
            FightOutcome::FleeRequired(FightReason::AdmissionFailed)
        }
        ActionError::Unavailable(_) | ActionError::PvpRefused(_) => {
            FightOutcome::FleeRequired(FightReason::UnknownFacts)
        }
        ActionError::Held | ActionError::Busy | ActionError::BudgetExhausted => {
            FightOutcome::FleeRequired(FightReason::AdmissionFailed)
        }
        _ => FightOutcome::Failed(FightReason::Internal),
    }
}
