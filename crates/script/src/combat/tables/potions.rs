//! Combat potion families: each dose ladder, its single stat change and the
//! checks that refuse a table whose facts do not form a chain.
use super::{unavailable, validate_delay, CombatStat, PotionDose, PotionFamily, PotionKind};
use crate::native::ActionError;
use api::game_data::{ConsumptionFact, SelectedGameData};

pub struct CombatPotions<'a> {
    selected: &'a SelectedGameData,
    families: [Option<PotionFamily>; 9],
}

impl<'a> CombatPotions<'a> {
    pub fn build(selected: &'a SelectedGameData) -> Result<Self, ActionError> {
        Ok(Self {
            selected,
            families: build_potions(selected, selected.consumption_facts())?,
        })
    }
}

pub struct BoostPotion<'a> {
    pub skill: &'static str,
    pub short: &'static str,
    pub doses: [&'a str; 4],
    pub vial: &'a str,
}

macro_rules! dose_labels {
    ($stem:literal) => {
        [
            concat!($stem, "(4)"),
            concat!($stem, "(3)"),
            concat!($stem, "(2)"),
            concat!($stem, "(1)"),
        ]
    };
}

impl<'a> BoostPotion<'a> {
    /// Unbound imports expose the frozen display vocabulary, never item IDs.
    pub fn descriptor(kind: PotionKind, tables: Option<&CombatPotions<'a>>) -> Option<Self> {
        let (skill, short, doses) = match kind {
            PotionKind::SuperAttack => ("attack", "Att", dose_labels!("Super attack")),
            PotionKind::SuperStrength => ("strength", "Str", dose_labels!("Super strength")),
            PotionKind::SuperDefence => ("defence", "Def", dose_labels!("Super defence")),
            PotionKind::Ranging => ("ranged", "Rng", dose_labels!("Ranging potion")),
            _ => return None,
        };
        let Some(tables) = tables else {
            return Some(Self {
                skill,
                short,
                doses,
                vial: "Vial",
            });
        };
        let [one, two, three, four] = tables.families[kind.index()]?.doses;
        let name = |id| tables.selected.item_by_id(id)?.name.as_deref();
        Some(BoostPotion {
            skill,
            short,
            doses: [
                name(four?.id)?,
                name(three?.id)?,
                name(two?.id)?,
                name(one?.id)?,
            ],
            vial: name(one?.next_id)?,
        })
    }
}

/// Dose ladders, stat effects and presence of the combat potion families,
/// built up one consumption fact at a time.
struct DoseTable {
    doses: [[Option<PotionDose>; 4]; 9],
    present: [bool; 9],
    effects: [Option<(CombatStat, i32, i32)>; 9],
}

pub(super) fn build_potions(
    selected: &SelectedGameData,
    consumption: &[ConsumptionFact],
) -> Result<[Option<PotionFamily>; 9], ActionError> {
    let mut table = DoseTable {
        doses: [[None; 4]; 9],
        present: [false; 9],
        effects: [None; 9],
    };
    for fact in consumption {
        table.add(selected, fact)?;
    }
    table.families()
}

impl DoseTable {
    /// Record one consumption fact that belongs to a combat potion family.
    fn add(
        &mut self,
        selected: &SelectedGameData,
        fact: &ConsumptionFact,
    ) -> Result<(), ActionError> {
        let Some(kind) = fact
            .dose_family
            .as_deref()
            .and_then(PotionKind::from_family)
        else {
            return Ok(());
        };
        let dose = parse_dose(selected, fact)?;
        let effect = parse_effect(fact)?;
        let family_index = kind.index();
        if let Some(effect) = effect {
            if self.effects[family_index].is_some_and(|existing| existing != effect) {
                return Err(unavailable(
                    "combat potion family has conflicting stat changes",
                ));
            }
            self.effects[family_index] = Some(effect);
        }
        let dose_slot = usize::from(dose.doses - 1);
        if self.doses[family_index][dose_slot].is_some() {
            return Err(unavailable("combat potion family has a duplicate dose"));
        }
        self.doses[family_index][dose_slot] = Some(dose);
        self.present[family_index] = true;
        Ok(())
    }

    fn families(self) -> Result<[Option<PotionFamily>; 9], ActionError> {
        let mut families = [None; 9];
        for kind in PotionKind::ALL {
            let index = kind.index();
            if !self.present[index] {
                continue;
            }
            for pair in self.doses[index].windows(2) {
                if let [Some(lower), Some(upper)] = pair {
                    if upper.next_id != lower.id || upper.next_doses != lower.doses {
                        return Err(unavailable("combat potion dose stages do not form a chain"));
                    }
                }
            }
            let (stat, constant, percent) = self.effects[index]
                .map_or((None, 0, 0), |(stat, constant, percent)| {
                    (Some(stat), constant, percent)
                });
            families[index] = Some(PotionFamily {
                kind,
                doses: self.doses[index],
                stat,
                constant,
                percent,
            });
        }
        Ok(families)
    }
}

/// One dose of a combat potion family, checked against its stage item and delays.
fn parse_dose(
    selected: &SelectedGameData,
    fact: &ConsumptionFact,
) -> Result<PotionDose, ActionError> {
    let Some(count) = fact.dose_count.filter(|count| (1..=4).contains(count)) else {
        return Err(unavailable("combat potion has an invalid dose count"));
    };
    let Some(next_stage) = fact
        .next_stage
        .as_deref()
        .and_then(|alias| selected.item_by_alias(alias))
    else {
        return Err(unavailable("combat potion next stage is unresolved"));
    };
    if fact.item.id < 0
        || next_stage.id < 0
        || !validate_delay(fact.eat_delay_arg)
        || !validate_delay(fact.skill_delay_arg)
        || !validate_delay(fact.message_delay)
    {
        return Err(unavailable("combat potion fact has an invalid id or delay"));
    }
    Ok(PotionDose {
        id: fact.item.id,
        doses: count,
        next_id: next_stage.id,
        next_doses: count.saturating_sub(1),
    })
}

/// The stat change a combat potion fact applies, if it has one.
fn parse_effect(fact: &ConsumptionFact) -> Result<Option<(CombatStat, i32, i32)>, ActionError> {
    if fact.stat_change.len() > 1 {
        return Err(unavailable("combat potion has multiple stat changes"));
    }
    let Some(change) = fact.stat_change.first() else {
        return Ok(None);
    };
    let Some(stat) = CombatStat::from_source(&change.stat) else {
        return Err(unavailable("combat potion has an unsupported stat change"));
    };
    Ok(Some((stat, change.base, change.percent)))
}
