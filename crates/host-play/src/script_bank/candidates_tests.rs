use super::quest_admitted_with_catalog;
use api::game_data::{decode_quest_identity, QuestIdentityFacts};
use api::prereq_knowledge::Observation;
use api::prereq_steps::{
    AfterRule, JournalRule, PrereqCatalog, PrereqJournal, PrereqSource,
    LEGENDS_GUILD_ACCESS_JOURNAL_ID,
};
use api::quest_progress::{EvidenceProvider, EvidenceStamp};
use api::selected::{FactKey, InclusiveRange, QuestGate, RunKey, StageWindow};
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

fn legends_catalog() -> PrereqCatalog {
    let window = StageWindow {
        quest: FactKey::new("legends"),
        signal: FactKey::new("legendsquest"),
        values: InclusiveRange {
            min: Some(50),
            max: Some(75),
        },
    };
    let proves = InclusiveRange {
        min: Some(50),
        max: Some(50),
    };
    let source = PrereqSource(Arc::from(
        "scripts/quests/quest_legends/scripts/legends_journal.rs2:441-443",
    ));
    let journal = PrereqJournal {
        id: Arc::from(LEGENDS_GUILD_ACCESS_JOURNAL_ID),
        quest: FactKey::new("legends"),
        establishes: window.clone(),
        after: Arc::from([AfterRule {
            proves,
            after: window.values,
        }]),
        reviewed_writes: Arc::from([]),
        rules: Arc::from([JournalRule {
            all: Arc::from([Arc::from("radimus asked me to join him")]),
            none: Arc::from([]),
            proves,
            source: source.clone(),
        }]),
        source,
    };
    PrereqCatalog::from_entries(Vec::new(), vec![journal]).expect("catalog")
}

fn legends_identity() -> QuestIdentityFacts {
    let raw = br#"{
      "schema": 2,
      "facts": {
        "rows": [
          {
            "id": "legends",
            "component": "legends",
            "display": "Legends Quest",
            "varp": "legendsquest",
            "varp_id": 139,
            "complete": 75,
            "quest_points": 4,
            "colour_authoritative": true,
            "completion_range": { "min": 75, "max": 75 },
            "completion_range_after_login": { "min": 75, "max": 75 },
            "stage_domain": { "min": 0, "max": 75 },
            "transmission": "not_transmitted",
            "unknown_sides": [],
            "requirements": {
              "qualification": "partial",
              "skills": [],
              "items": [],
              "empty_must_have": true,
              "unknown_as_satisfied": false
            },
            "members": true,
            "kind": "quest",
            "journal_title": "The Legends Quest",
            "journal_script": "scripts/quests/quest_legends/scripts/legends_journal.rs2",
            "completion_domain": [{ "min": 75, "max": 75 }],
            "journal_stage_keys": []
          }
        ]
      }
    }"#;
    decode_quest_identity(raw).expect("identity").0
}

#[test]
fn quest_admitted_accepts_proven_stage_50_legends_and_rejects_unproven() {
    let (catalog, identity) = (legends_catalog(), legends_identity());
    let check = |quest: &str, state: &WorldState| {
        quest_admitted_with_catalog(quest, state, Some(&catalog), Some(&identity))
    };
    assert!(!check("Legends Quest", &WorldState::empty()));
    assert!(!check("Legends Quest", &state_with_legends(0, 0)));
    assert!(!check("Legends Quest", &state_with_legends(1, 49)));
    assert!(!check("Legends Quest", &state_with_legends(1, 74)));
    assert!(check("Legends Quest", &state_with_legends(50, 50)));
    assert!(check("Legends Quest", &state_with_legends(51, 74)));
    assert!(check("Legends Quest", &state_with_legends(75, 75)));
    assert!(!check("Priest in Peril", &state_with_legends(50, 75)));
    assert!(!quest_admitted_with_catalog(
        "Legends Quest",
        &state_with_legends(50, 75),
        None,
        Some(&identity),
    ));
}
