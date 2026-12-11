//! Named-bank facts: distance, eligibility and the catalog value a script reads.

use api::named_banks::{BankPreferences, NamedBank, NamedBankFacts};
use api::snapshot::{QuestListStatus, QuestStatusView, StatView, WorldTile};
use serde_json::{json, Value};
use std::sync::Arc;

pub fn air_distance_squared(a: WorldTile, b: WorldTile) -> i64 {
    let dx = i64::from(a.x) - i64::from(b.x);
    let dz = i64::from(a.z) - i64::from(b.z);
    dx * dx + dz * dz
}

pub fn nearest_eligible_bank(
    facts: &NamedBankFacts,
    from: WorldTile,
    mut eligible: impl FnMut(&NamedBank) -> bool,
) -> Option<NamedBank> {
    facts
        .banks()
        .iter()
        .filter(|bank| eligible(bank))
        .min_by_key(|bank| air_distance_squared(from, bank.air_tile()))
        .copied()
}

pub fn bank_value(bank: &NamedBank) -> Value {
    let mut value = json!({"name": bank.name, "tile": {"x": bank.tile.x, "z": bank.tile.z, "level": bank.tile.level}});
    if let Some(definition) = bank.definition {
        if let Some(approach) = definition.approach {
            value["approach"] = json!({"x": approach.x, "z": approach.z, "level": approach.level});
        }
        if let Some(npc) = definition.npc {
            value["npcAccess"] = json!({"name": npc.name, "op": npc.op});
            if let Some(choose) = definition.choose {
                value["npcAccess"]["choose"] = json!(choose);
            }
        } else if let Some(object) = definition.object {
            value["access"] = json!({"name": object.name, "op": object.op});
            if let Some(open) = definition.open_first {
                value["access"]["openFirst"] = json!({"name": open.name, "op": open.op});
            }
        }
        if definition.skill.is_some() || definition.quest.is_some() || definition.setting.is_some()
        {
            value["requires"] = json!({});
            if let Some((_, level)) = definition.skill {
                value["requires"]["skill"] = json!({"name": "fishing", "level": level});
            }
            if let Some(quest) = definition.quest {
                value["requires"]["quest"] = json!(quest);
            }
            if let Some(setting) = definition.setting {
                value["requires"]["setting"] = json!(setting);
            }
        }
    }
    value
}

#[derive(Clone)]
pub struct BankSelector {
    facts: Arc<NamedBankFacts>,
    preferences: BankPreferences,
}

/// The base level of skill `id` in the live stat rows, once posted.
fn stat_base(stats: &[StatView], id: i32) -> Option<i32> {
    stats
        .iter()
        .find(|stat| stat.index == id)
        .map(|stat| stat.base)
}

/// Whether a live quest row with this name is complete.
fn quest_complete(quests: &[QuestStatusView], name: &str) -> bool {
    quests.iter().any(|quest| {
        quest.name.eq_ignore_ascii_case(name) && quest.status() == QuestListStatus::Complete
    })
}

/// Whether a live quest row admits a bank into route-verified selection.
/// `legends_door.rs2:6` opens the Legends' Guild main doors at stage 50
/// (`^legends_returned_to_radimus`) while `quest.constant:42` completes the
/// quest at 75, so yellow `InProgress` rows stay admissible for the host
/// router and journal gate (`Window(legends, legendsquest, 50..=75)`) to prove.
fn quest_route_admissible(quests: &[QuestStatusView], name: &str) -> bool {
    let allow_in_progress = name.eq_ignore_ascii_case("Legends Quest");
    quests.iter().any(|quest| {
        if !quest.name.eq_ignore_ascii_case(name) {
            return false;
        }
        match quest.status() {
            QuestListStatus::Complete => true,
            QuestListStatus::InProgress => allow_in_progress,
            QuestListStatus::NotStarted | QuestListStatus::Unknown => false,
        }
    })
}

/// A roster index as the `u16` the selector speaks; `u16::MAX` is reserved.
fn roster_index(index: usize) -> Option<u16> {
    u16::try_from(index).ok().filter(|index| *index != u16::MAX)
}

impl BankSelector {
    pub fn new(facts: Arc<NamedBankFacts>, preferences: BankPreferences) -> Self {
        Self { facts, preferences }
    }

    pub(crate) fn eligible(
        &self,
        bank: &NamedBank,
        stats: &[StatView],
        quests: &[QuestStatusView],
    ) -> bool {
        bank.eligible(
            |id| stat_base(stats, id),
            |name| quest_complete(quests, name),
            self.preferences,
        )
    }

    pub(crate) fn route_eligible(
        &self,
        bank: &NamedBank,
        stats: &[StatView],
        quests: &[QuestStatusView],
    ) -> bool {
        bank.eligible(
            |id| stat_base(stats, id),
            |name| quest_route_admissible(quests, name),
            self.preferences,
        )
    }

    /// Return eligible roster indices in catalog order. Unknown live skill or
    /// quest facts fail only the banks gated by those facts; preference gates
    /// are always evaluated explicitly.
    pub fn eligible_indices(&self, stats: &[StatView], quests: &[QuestStatusView]) -> Vec<u16> {
        self.facts
            .banks()
            .iter()
            .enumerate()
            .filter_map(|(index, bank)| {
                let index = roster_index(index)?;
                self.eligible(bank, stats, quests).then_some(index)
            })
            .collect()
    }

    /// Return roster indices admissible for route-verified native selection.
    pub fn route_eligible_indices(
        &self,
        stats: &[StatView],
        quests: &[QuestStatusView],
    ) -> Vec<u16> {
        self.facts
            .banks()
            .iter()
            .enumerate()
            .filter_map(|(index, bank)| {
                let index = roster_index(index)?;
                self.route_eligible(bank, stats, quests).then_some(index)
            })
            .collect()
    }

    pub fn named(&self, name: &str, stats: &[StatView], quests: &[QuestStatusView]) -> Option<u16> {
        self.facts
            .banks()
            .iter()
            .enumerate()
            .find_map(|(index, bank)| {
                if !bank.name.eq_ignore_ascii_case(name) || !self.eligible(bank, stats, quests) {
                    return None;
                }
                roster_index(index)
            })
    }

    /// Look up a named bank admissible for route-verified native selection.
    pub fn route_named(
        &self,
        name: &str,
        stats: &[StatView],
        quests: &[QuestStatusView],
    ) -> Option<u16> {
        self.facts
            .banks()
            .iter()
            .enumerate()
            .find_map(|(index, bank)| {
                if !bank.name.eq_ignore_ascii_case(name)
                    || !self.route_eligible(bank, stats, quests)
                {
                    return None;
                }
                roster_index(index)
            })
    }

    pub fn facts(&self) -> &NamedBankFacts {
        &self.facts
    }
}
