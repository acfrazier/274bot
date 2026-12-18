use crate::quest_gates::{gate_matches_bypass, test_gate_list_with_bypass, QuestEvidence};
use api_read::prereq_knowledge::Observation;
use api_read::quest_progress::{EvidenceProvider, EvidenceStamp};
use api_read::selected::{FactKey, InclusiveRange, QuestGate, RunKey, StageWindow, Truth};
use std::sync::Arc;

struct StaticProvider(Truth);

impl EvidenceProvider for StaticProvider {
    fn observe_gate(
        &self,
        _gate: &QuestGate,
        required_after: EvidenceStamp,
    ) -> Option<Observation> {
        Some(Observation {
            truth: self.0,
            observed: Some(required_after),
        })
    }
}

fn complete(id: &str) -> QuestGate {
    QuestGate::Complete(FactKey::new(id))
}

fn window(quest: &str, signal: &str, min: i32) -> QuestGate {
    QuestGate::Window(StageWindow {
        quest: FactKey::new(quest),
        signal: FactKey::new(signal),
        values: InclusiveRange {
            min: Some(min),
            max: None,
        },
    })
}

#[test]
fn bypass_quest_matches_active_quest_only() {
    let legends_done = complete("legends");
    let legends_win = window("legends", "legendsquest", 50);
    let tree_done = complete("tree");

    assert!(gate_matches_bypass(&legends_done, Some("legends")));
    assert!(gate_matches_bypass(&legends_win, Some("LEGENDS")));
    assert!(!gate_matches_bypass(&tree_done, Some("legends")));
    assert!(!gate_matches_bypass(&legends_done, None));
}

#[test]
fn bypass_quest_admits_active_quest_while_keeping_unrelated_quests_closed() {
    let stamp = EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick: 1,
        sequence: 1,
    };
    let denied = QuestEvidence::new(Arc::new(StaticProvider(Truth::False)), stamp);
    let active_gates = [complete("legends"), window("legends", "legendsquest", 50)];
    let unrelated = [complete("tree")];
    let mixed = [complete("legends"), complete("upass")];

    assert_eq!(
        test_gate_list_with_bypass(&active_gates, Some(&denied), None),
        Truth::False
    );
    assert_eq!(
        test_gate_list_with_bypass(&active_gates, Some(&denied), Some("legends")),
        Truth::True
    );
    assert_eq!(
        test_gate_list_with_bypass(&active_gates, None, Some("legends")),
        Truth::True
    );
    assert_eq!(
        test_gate_list_with_bypass(&unrelated, Some(&denied), Some("legends")),
        Truth::False
    );
    assert_eq!(
        test_gate_list_with_bypass(&unrelated, None, Some("legends")),
        Truth::Unknown
    );
    assert_eq!(
        test_gate_list_with_bypass(&mixed, Some(&denied), Some("legends")),
        Truth::False
    );
    let proven = QuestEvidence::new(Arc::new(StaticProvider(Truth::True)), stamp);
    assert_eq!(
        test_gate_list_with_bypass(&mixed, Some(&proven), Some("legends")),
        Truth::True
    );
}
