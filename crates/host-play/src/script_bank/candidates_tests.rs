use super::quest_admitted;
use api::prereq_knowledge::Observation;
use api::quest_progress::{EvidenceProvider, EvidenceStamp};
use api::selected::{InclusiveRange, QuestGate, RunKey};
use nav_planner::quest_gates::QuestEvidence;
use nav_planner::WorldState;
use std::sync::Arc;

struct LegendsStage(InclusiveRange);

impl EvidenceProvider for LegendsStage {
    fn observe_gate(&self, gate: &QuestGate, required_after: EvidenceStamp) -> Option<Observation> {
        let (QuestGate::Window(w) | QuestGate::WindowOrComplete(w)) = gate else {
            return None;
        };
        (w.quest.0.as_ref() == "legends" && w.signal.0.as_ref() == "legendsquest").then(|| {
            Observation {
                truth: w.values.test(&self.0),
                observed: Some(required_after),
            }
        })
    }
}

fn state_with_legends(min: i32, max: i32) -> WorldState {
    let stamp = EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick: 1,
        sequence: 1,
    };
    let range = InclusiveRange {
        min: Some(min),
        max: Some(max),
    };
    WorldState::empty()
        .with_quest_evidence(QuestEvidence::new(Arc::new(LegendsStage(range)), stamp))
}

#[test]
fn quest_admitted_accepts_proven_stage_50_legends_and_rejects_unproven() {
    assert!(!quest_admitted("Legends Quest", &WorldState::empty()));
    assert!(!quest_admitted("Legends Quest", &state_with_legends(0, 0)));
    assert!(!quest_admitted("Legends Quest", &state_with_legends(1, 49)));
    assert!(!quest_admitted("Legends Quest", &state_with_legends(1, 74)));
    assert!(quest_admitted("Legends Quest", &state_with_legends(50, 50)));
    assert!(quest_admitted("Legends Quest", &state_with_legends(51, 74)));
    assert!(quest_admitted("Legends Quest", &state_with_legends(75, 75)));
    assert!(!quest_admitted(
        "Priest in Peril",
        &state_with_legends(50, 75)
    ));
}
