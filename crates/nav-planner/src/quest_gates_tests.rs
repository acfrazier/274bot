use crate::quest_gates::{gate_matches_bypass, test_gate_list_with_bypass, QuestEvidence};
use api::prereq_knowledge::Observation;
use api::quest_progress::{EvidenceProvider, EvidenceStamp};
use api::selected::{FactKey, InclusiveRange, QuestBypass, QuestGate, RunKey, StageWindow, Truth};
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

fn window(quest: &str, signal: &str, min: i32, max: Option<i32>) -> QuestGate {
    QuestGate::Window(StageWindow {
        quest: FactKey::new(quest),
        signal: FactKey::new(signal),
        values: InclusiveRange {
            min: Some(min),
            max,
        },
    })
}

fn bypass(quest: &str, stage: Option<i32>) -> QuestBypass {
    QuestBypass {
        quest: Arc::from(quest),
        stage,
    }
}

#[test]
fn bypass_quest_matches_active_quest_window_for_current_stage_only() {
    let legends_done = complete("legends");
    let legends_win = window("legends", "legendsquest", 50, None);
    let fishing_shortcut = window("fishingcompo", "fishingcompo", 5, Some(5));
    let tree_win = window("tree", "treequest", 1, None);

    assert!(!gate_matches_bypass(
        &legends_done,
        Some(&bypass("legends", None))
    ));
    assert!(gate_matches_bypass(
        &legends_win,
        Some(&bypass("LEGENDS", None))
    ));
    assert!(gate_matches_bypass(
        &legends_win,
        Some(&bypass("LEGENDS", Some(50)))
    ));
    assert!(!gate_matches_bypass(
        &legends_win,
        Some(&bypass("LEGENDS", Some(49)))
    ));
    assert!(!gate_matches_bypass(
        &fishing_shortcut,
        Some(&bypass("fishingcompo", Some(0)))
    ));
    assert!(gate_matches_bypass(
        &fishing_shortcut,
        Some(&bypass("fishingcompo", Some(5)))
    ));
    assert!(!gate_matches_bypass(
        &tree_win,
        Some(&bypass("legends", None))
    ));
    assert!(!gate_matches_bypass(&legends_win, None));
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
    let active_gates = [window("legends", "legendsquest", 50, None)];
    let unrelated = [complete("tree")];
    let mixed = [
        window("legends", "legendsquest", 50, None),
        complete("upass"),
    ];
    let legends_b = bypass("legends", Some(50));

    assert_eq!(
        test_gate_list_with_bypass(&active_gates, Some(&denied), None),
        Truth::False
    );
    assert_eq!(
        test_gate_list_with_bypass(&active_gates, Some(&denied), Some(&legends_b)),
        Truth::True
    );
    assert_eq!(
        test_gate_list_with_bypass(&active_gates, None, Some(&legends_b)),
        Truth::True
    );
    assert_eq!(
        test_gate_list_with_bypass(&unrelated, Some(&denied), Some(&legends_b)),
        Truth::False
    );
    assert_eq!(
        test_gate_list_with_bypass(&unrelated, None, Some(&legends_b)),
        Truth::Unknown
    );
    assert_eq!(
        test_gate_list_with_bypass(&mixed, Some(&denied), Some(&legends_b)),
        Truth::False
    );
    let proven = QuestEvidence::new(Arc::new(StaticProvider(Truth::True)), stamp);
    assert_eq!(
        test_gate_list_with_bypass(&mixed, Some(&proven), Some(&legends_b)),
        Truth::True
    );
}
