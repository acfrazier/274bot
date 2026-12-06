//! Quest-evidence state builders shared by the case groups.
use super::rich_state;
use api::prereq_knowledge::Observation;
use api::quest_facts::QuestCatalog;
use api::quest_progress::{EvidenceProvider, EvidenceStamp, QuestListEvidenceProvider};
use api::selected::{InclusiveRange, QuestGate, RunKey, Truth};
use api::snapshot::{GameSnapshot, QuestStatusView, SnapshotView};
use nav_planner::quest_gates::QuestEvidence;
use nav_planner::world_state::WorldState;
use std::sync::Arc;

/// Explicit stage ranges take precedence over ordinary quest-list evidence.
/// An unlisted signal uses the same colour-range proof as a live account.
struct CorpusEvidence {
    completion: QuestListEvidenceProvider,
    signals: Vec<(&'static str, &'static str, InclusiveRange)>,
    stamp: EvidenceStamp,
}

impl EvidenceProvider for CorpusEvidence {
    fn observe_gate(&self, gate: &QuestGate, required_after: EvidenceStamp) -> Option<Observation> {
        let (QuestGate::Window(window) | QuestGate::WindowOrComplete(window)) = gate else {
            return self.completion.observe_gate(gate, required_after);
        };
        let Some((_, _, value)) = self.signals.iter().find(|(quest, signal, _)| {
            window.quest.0.as_ref() == *quest && window.signal.0.as_ref() == *signal
        }) else {
            return self.completion.observe_gate(gate, required_after);
        };
        let truth = if self.stamp.meets(required_after) {
            window.values.test(value)
        } else {
            Truth::Unknown
        };
        Some(Observation {
            truth,
            observed: Some(self.stamp),
        })
    }
}

pub fn quest_state(
    data: &api::game_data::SelectedGameData,
    signals: &[(&'static str, &'static str, i32)],
) -> Result<WorldState, String> {
    quest_state_with_colours(data, signals, &[], true)
}

pub fn quest_state_with_colours(
    data: &api::game_data::SelectedGameData,
    signals: &[(&'static str, &'static str, i32)],
    colours: &[(&str, i32)],
    complete_others: bool,
) -> Result<WorldState, String> {
    let ranges: Vec<_> = signals
        .iter()
        .map(|(quest, signal, value)| {
            (
                *quest,
                *signal,
                InclusiveRange {
                    min: Some(*value),
                    max: Some(*value),
                },
            )
        })
        .collect();
    quest_state_with_ranges(data, &ranges, colours, complete_others)
}

fn stage_witnessed(
    facts: &api::game_data::QuestIdentityFacts,
    quest: &api::quest_facts::QuestFacts,
    signals: &[(&'static str, &'static str, InclusiveRange)],
) -> bool {
    let Some((_, _, value)) = signals.iter().find(|(id, _, _)| quest.id.0.as_ref() == *id) else {
        return false;
    };
    facts.rows.iter().any(|row| {
        row.id == quest.id.0.as_ref()
            && value.min == Some(row.complete)
            && value.max == Some(row.complete)
    })
}

fn seed_quest_selected(
    facts: &api::game_data::QuestIdentityFacts,
    quest: &api::quest_facts::QuestFacts,
    colours: &[(&str, i32)],
    signals: &[(&'static str, &'static str, InclusiveRange)],
    complete_others: bool,
) -> bool {
    if colours.iter().any(|(id, _)| quest.id.0.as_ref() == *id) {
        return true;
    }
    complete_others && stage_witnessed(facts, quest, signals)
}

fn quest_colour(colours: &[(&str, i32)], quest_id: &str) -> i32 {
    colours.iter().find(|(id, _)| quest_id == *id).map_or(
        nav_planner::world_state::QUEST_COMPLETE_COLOUR,
        |(_, colour)| *colour,
    )
}

pub fn quest_state_with_ranges(
    data: &api::game_data::SelectedGameData,
    signals: &[(&'static str, &'static str, InclusiveRange)],
    colours: &[(&str, i32)],
    complete_others: bool,
) -> Result<WorldState, String> {
    let facts = data
        .quest_identity()
        .ok_or_else(|| "quest facts unavailable".to_string())?;
    let catalog =
        QuestCatalog::from_identity(Some(facts)).map_err(|error| format!("catalog: {error:?}"))?;
    let stamp = EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick: 1,
        sequence: 1,
    };
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_tick(1);
    // A stage witness asserts completion only at the selected terminal value.
    let statuses = quest_statuses(&catalog, facts, colours, signals, complete_others);
    snapshot.seed_quest_statuses(statuses, true);
    // Each canonical account starts with its first post-login quest list.
    snapshot.begin_fresh_login_quest_colours();
    let provider = quest_provider(&catalog, &snapshot, signals, stamp);
    let mut state = rich_state::rich_state();
    for (quest, _, _) in signals {
        let facts = catalog
            .quest(quest)
            .map_err(|error| format!("quest {quest}: {error:?}"))?;
        state.quests.remove(facts.display.as_ref());
    }
    for (quest, _) in colours {
        let facts = catalog
            .quest(quest)
            .map_err(|error| format!("quest {quest}: {error:?}"))?;
        state.quests.remove(facts.display.as_ref());
    }
    state.inventory_ready = true;
    state.equipment_ready = true;
    state.quest_evidence = Some(QuestEvidence::new(Arc::new(provider), stamp));
    Ok(state)
}

fn quest_statuses(
    catalog: &QuestCatalog,
    facts: &api::game_data::QuestIdentityFacts,
    colours: &[(&str, i32)],
    signals: &[(&'static str, &'static str, InclusiveRange)],
    complete_others: bool,
) -> Vec<QuestStatusView> {
    catalog
        .iter()
        .filter(|quest| seed_quest_selected(facts, quest, colours, signals, complete_others))
        .enumerate()
        .map(|(index, quest)| QuestStatusView {
            component_id: index as i32,
            name: quest.display.to_string(),
            colour: quest_colour(colours, quest.id.0.as_ref()),
        })
        .collect()
}

fn quest_provider(
    catalog: &QuestCatalog,
    snapshot: &GameSnapshot,
    signals: &[(&'static str, &'static str, InclusiveRange)],
    stamp: EvidenceStamp,
) -> CorpusEvidence {
    CorpusEvidence {
        completion: QuestListEvidenceProvider::from_snapshot(
            catalog,
            SnapshotView::new(Some(snapshot), stamp),
        ),
        signals: signals.to_vec(),
        stamp,
    }
}

pub fn completed_quest_state(
    data: &api::game_data::SelectedGameData,
) -> Result<WorldState, String> {
    let green = ["zombiequeen", "grandtree", "ikov", "priestperil", "death"];
    let colours: Vec<_> = green
        .iter()
        .map(|quest| (*quest, nav_planner::world_state::QUEST_COMPLETE_COLOUR))
        .collect();
    let mut state = quest_state_with_colours(data, &[], &colours, false)?;
    // Production retains every green row's name as well as quest-list evidence.
    state.quests = data
        .quest_identity()
        .ok_or("quest facts unavailable")?
        .rows
        .iter()
        .filter(|quest| green.contains(&quest.id.as_str()))
        .map(|quest| quest.display.clone())
        .collect();
    Ok(state)
}
