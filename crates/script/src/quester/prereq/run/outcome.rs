//! Refusal and failure constructors, and the fact record, shared by every prerequisite step.
use crate::local_state::SlotState;
use crate::native::{ActionError, PrereqFailure, PrereqRefusal, PrereqStepIdentity, WalkEnd};
use api::prereq_knowledge::{Fact, FactSource};
use api::prereq_steps::{PrereqJournal, PrereqStep};
use api::quest_progress::EvidenceStamp;
use api::selected::InclusiveRange;
use std::sync::Arc;

pub(super) fn step_identity(row: &PrereqStep) -> PrereqStepIdentity {
    PrereqStepIdentity {
        id: Arc::clone(&row.id),
    }
}
pub(super) fn journal_identity(journal: &PrereqJournal) -> PrereqStepIdentity {
    PrereqStepIdentity {
        id: Arc::clone(&journal.id),
    }
}
pub(super) fn failed(step: PrereqStepIdentity, why: PrereqFailure) -> PrereqRefusal {
    PrereqRefusal::StepFailed { step, why }
}
/// The refusal for a prerequisite approach walk that did not arrive. A server
/// relocation is not a refusal: the walk's goal belonged to the old position,
/// so it goes on as its own outcome for the owner to plan again from.
pub(super) fn approach_refusal(step: PrereqStepIdentity, end: WalkEnd) -> PrereqRefusal {
    match end {
        WalkEnd::Relocated(relocation) => PrereqRefusal::Relocated(relocation),
        end => PrereqRefusal::NoRouteToStep { step, end },
    }
}
pub(super) fn action_refusal(step: PrereqStepIdentity, error: ActionError) -> PrereqRefusal {
    match error {
        ActionError::Relocated(relocation) => PrereqRefusal::Relocated(relocation),
        error => failed(step, action_failure(error)),
    }
}
pub(super) fn action_failure(error: ActionError) -> PrereqFailure {
    match error {
        ActionError::CombatInterrupted => PrereqFailure::CombatInterrupted,
        error => PrereqFailure::Action(Arc::from(error.to_string())),
    }
}
pub(super) fn record(
    state: Option<&SlotState>,
    row: &PrereqStep,
    possible: InclusiveRange,
    refused: Option<InclusiveRange>,
    source: FactSource,
    observed: EvidenceStamp,
) {
    let Some(after) = row
        .after
        .iter()
        .find(|rule| rule.proves == possible)
        .map(|rule| rule.after)
    else {
        return;
    };
    if let Some(state) = state {
        if state.record_prereq_fact(Fact {
            quest: row.establishes.quest.clone(),
            signal: row.establishes.signal.clone(),
            possible,
            after,
            refused,
            source,
            observed,
        }) {
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Info,
                "prereq fact row={} possible={possible:?} after={after:?} observed={observed:?}",
                row.id
            );
        }
    }
}
