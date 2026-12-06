//! Consent, admission and precondition gates that run before a prerequisite is approached.
use super::{PrereqBudget, PrereqRun, RunEntry, StepOutcome};
use crate::local_state::SlotState;
use crate::native::{ActionContext, PrereqMissing, PrereqRefusal, PrereqSwitch};
use api::prereq_knowledge::{Observation, RefusalObservation, SessionMemory};
use api::prereq_steps::{
    ActionableGate, ConsentSwitch, PrereqCatalog, PrereqPrecondition, PrereqStep,
};
use api::quest_progress::{EvidenceProvider, EvidenceStamp};
use api::selected::{QuestGate, Truth};
use std::sync::Arc;

pub(super) fn gate_matches_refusal(
    gate: &ActionableGate,
    observation: &RefusalObservation,
    catalog: &PrereqCatalog,
) -> bool {
    gate.leg == observation.leg
        && gate.crossing == observation.crossing
        && catalog
            .for_gate(&gate.gate, &gate.crossing)
            .is_some_and(|(row, _)| row == observation.matched.row)
}

struct ObservationProvider(Option<Observation>);
impl EvidenceProvider for ObservationProvider {
    fn observe_gate(&self, _: &QuestGate, _: EvidenceStamp) -> Option<Observation> {
        self.0
    }
}
fn frame_observation(
    gate: &QuestGate,
    cx: &ActionContext<'_>,
    floor: EvidenceStamp,
) -> Option<Observation> {
    let data = api::game_data::for_revision(cx.revision()).ok()?;
    api::quest_progress::observe_quest_gate(data.try_quests()?.as_ref(), gate, cx.snapshot(), floor)
}

impl PrereqRun {
    pub(super) fn step_resolve(
        &mut self,
        budget: &mut PrereqBudget,
        ordinal: u16,
        row: &PrereqStep,
    ) -> StepOutcome {
        // No handle, precondition or probe exists before consent.
        let switch = match row.consent {
            ConsentSwitch::PrereqDialogue => PrereqSwitch::Dialogue,
            ConsentSwitch::QuestStart => PrereqSwitch::QuestStart,
        };
        let allowed = match switch {
            PrereqSwitch::Dialogue => self.allow.dialogue,
            PrereqSwitch::QuestStart => self.allow.quest_start,
        };
        if !allowed {
            return StepOutcome::Ready(Err(PrereqRefusal::NotAllowed {
                step: self.step(row),
                switch,
            }));
        }
        if !budget.row(ordinal) {
            return StepOutcome::Ready(Err(PrereqRefusal::StepRepeated {
                gate: self.gate.gate.clone(),
            }));
        }
        self.repeats_left = Some(
            row.talk
                .repeat_after
                .as_ref()
                .map_or(0, |repeat| repeat.reclaimed),
        );
        self.phase =
            if matches!(self.entry, RunEntry::GateRefused(_)) || self.gate.truth == Truth::False {
                super::Phase::Preconditions(0)
            } else {
                super::Phase::ProbeApproach(None)
            };
        StepOutcome::Continue
    }

    pub(super) fn step_preconditions(
        &mut self,
        cx: &ActionContext<'_>,
        state: Option<&SlotState>,
        catalog: &Arc<PrereqCatalog>,
        row: &PrereqStep,
        index: usize,
    ) -> StepOutcome {
        let Some(precondition) = row.preconditions.get(index) else {
            self.phase = super::Phase::Approach(None);
            return StepOutcome::Continue;
        };
        match precondition {
            PrereqPrecondition::Gate { gate, .. } => {
                let truth = self.truth(gate, cx, state);
                let child = catalog
                    .iter()
                    .find(|(_, row)| api::prereq_steps::proves(&row.establishes, gate));
                if truth != Truth::True && self.depth < 2 {
                    if let Some((_, child_row)) = child {
                        // This identity locates the child row; its approach
                        // selects among all authored takeoffs in ProbeApproach.
                        if let Some(crossing) = child_row.crossings.first() {
                            let mut run = Self::begin(
                                ActionableGate {
                                    gate: gate.clone(),
                                    truth,
                                    leg: self.gate.leg,
                                    crossing: crossing.crossing,
                                },
                                RunEntry::NeedsStep,
                                self.allow,
                            )
                            .with_evidence(self.explicit.clone());
                            run.catalog = Some(Arc::clone(catalog));
                            run.depth = self.depth + 1;
                            self.phase = super::Phase::Child {
                                run: Box::new(run),
                                next: index + 1,
                            };
                            return StepOutcome::Continue;
                        }
                    }
                }
                if truth == Truth::False || (child.is_some() && truth != Truth::True) {
                    return StepOutcome::Ready(Err(PrereqRefusal::PreconditionMissing {
                        step: self.step(row),
                        missing: PrereqMissing::Quest(gate.clone()),
                    }));
                }
            }
            // The server chooses the reclaim branch using inventory, worn and bank.
            // Unknown bank ownership cannot refuse an otherwise safe conversation.
            PrereqPrecondition::OwnedAnywhere { .. } => {}
        }
        self.phase = super::Phase::Preconditions(index + 1);
        StepOutcome::Continue
    }

    pub(super) fn truth(
        &self,
        gate: &QuestGate,
        cx: &ActionContext<'_>,
        state: Option<&SlotState>,
    ) -> Truth {
        let floor = self.required_after.unwrap_or_else(|| cx.evidence());
        let ordinary = ObservationProvider(frame_observation(gate, cx, floor));
        let compose = |memory: &SessionMemory| {
            api::prereq_knowledge::compose(gate, floor, memory, self.explicit.as_deref(), &ordinary)
                .truth
        };
        state.map_or_else(
            || compose(&SessionMemory::default()),
            |state| state.with_prereq_memory(compose),
        )
    }
}
