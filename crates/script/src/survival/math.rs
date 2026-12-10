//! Pure poison-exposure classification and survival arithmetic.

use api::condition::{poison_math, BotCondition, Exposure, FoodSummary, PoisonState, SessionMark};

use crate::combat::request::ActorKind;
use crate::combat::select;
use crate::combat::tables::CombatTables;
use crate::combat::threats::{StyleObs, ThreatSet};

/// Classify whether the current live threat set can expose the player to poison.
///
/// The result is conservative. Any incomplete set, non-NPC row, unsupported
/// style, or missing poison fact returns [`Exposure::Unknown`].
pub fn exposure(threats: &ThreatSet, tables: &CombatTables, tick: u16) -> Exposure {
    if threats.has_overflow(tick) || threats.has_unattributed_event(tick) {
        return Exposure::Unknown;
    }

    let mut any = false;
    let mut max_pulse = 0;
    for threat in threats.iter(tick) {
        any = true;
        if threat.actor.kind != ActorKind::Npc
            || !matches!(threat.style, StyleObs::Melee | StyleObs::Ranged)
        {
            return Exposure::Unknown;
        }
        let Some(npc) = tables.npc(threat.ident) else {
            return Exposure::Unknown;
        };
        let Some(pulse) = crate::combat::risk::poison_pulse(npc.poison_severity) else {
            return Exposure::Unknown;
        };
        max_pulse = max_pulse.max(pulse);
    }

    if any {
        Exposure::Attributable { max_pulse }
    } else {
        Exposure::None
    }
}

/// The next poison fire's damage for this frame's condition fact.
///
/// An absent fact gives 0. The exposure comes from the caller's own threat
/// set at the same tick. The unknown-source bound comes from the caller's
/// selected tables. Callers add the result to their danger lines. One fire
/// can land on any accessible tick.
pub fn poison_fire(
    condition: Option<&BotCondition>,
    threats: &ThreatSet,
    tables: &CombatTables,
    tick: u16,
) -> i32 {
    let Some(condition) = condition else {
        return 0;
    };
    if !matches!(
        condition.poison,
        PoisonState::Onset { .. } | PoisonState::Poisoned { .. }
    ) {
        return 0;
    }
    i32::from(
        poison_math::remaining(
            condition.poison,
            exposure(threats, tables, tick),
            tick,
            tables.unknown_poison_pulse(),
        )
        .per_fire_now,
    )
}

/// The reason that the shared survival need requires a cure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NeedWhy {
    /// Current HP is at or below the poison-adjusted emergency line.
    Emergency,
    /// Held food cannot carry HP through the remaining poison outlook.
    Lethal,
}

/// Additional held supplies required to clear a survival need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurvivalNeed {
    /// One cure dose, or this many ordinary food items when no cure is allowed.
    Cure {
        /// Ordinary food items to add as a cure alternative.
        or_food: u8,
        /// Heal value used to estimate the food quantity.
        ref_heal: u8,
        /// Why the poison requires a cure.
        why: NeedWhy,
    },
    /// Ordinary food items required to reach the effective eating line.
    Food {
        /// Ordinary food items to add.
        count: u8,
        /// Heal value used to estimate the food quantity.
        ref_heal: u8,
    },
}

/// Return the heal the held ordinary food can deliver below the eating line.
///
/// The smallest held heal is credited for each held item. This is a
/// conservative lower bound that does not copy or inspect inventory rows.
pub fn food_credit(food: &FoodSummary, hp_max: u8, eat_line: i32) -> u16 {
    let cap = i32::from(hp_max).saturating_sub(eat_line).max(0);
    let heal = food.smallest_heal.min(u8::try_from(cap).unwrap_or(u8::MAX));
    u16::from(food.ordinary_count).saturating_mul(u16::from(heal))
}

/// Poison inputs for one frame: the threat exposure, the tick and the
/// unknown-source pulse bound.
#[derive(Debug, Clone, Copy)]
pub struct PoisonView {
    /// Exposure from the caller's own threat set at `tick`.
    pub exposure: Exposure,
    /// The frame tick the outlook is evaluated at.
    pub tick: u16,
    /// The unknown-source pulse bound from the caller's selected tables.
    pub q_unknown: u8,
}

/// Return the additional held supplies needed to satisfy the current condition.
///
/// `eat_line` is the caller's effective line. It may include a caller-specific
/// floor in addition to the poison-adjusted combat line. `heal_to_full` is set
/// while a selected step's own hit is survivable at full Hitpoints: the line
/// may then reach the Hitpoints maximum, where no food fits above it, and
/// healing to full is still the need.
pub fn survival_need(
    condition: Option<&BotCondition>,
    danger: Option<i32>,
    poison: PoisonView,
    bank_best_heal: Option<u8>,
    eat_line: i32,
    heal_to_full: bool,
) -> Option<SurvivalNeed> {
    let condition = condition
        .filter(|condition| condition.session == SessionMark::Live && condition.hp_known)?;
    let lines = select::lines(danger, i32::from(condition.hp_max));
    let outlook = poison_math::remaining(
        condition.poison,
        poison.exposure,
        poison.tick,
        poison.q_unknown,
    );
    let lines = lines.with_poison(i32::from(outlook.per_fire_now));
    let eat_line = eat_line.max(lines.eat);
    let ref_heal = ref_heal(condition, bank_best_heal);
    let unit = i32::from(ref_heal).min(i32::from(condition.hp_max).saturating_sub(eat_line).max(0));
    let food = food_credit(&condition.food, condition.hp_max, eat_line);
    let hp = i32::from(condition.hp);
    if is_poison_active(condition.poison) {
        let why = poison_why(hp, &lines, outlook.total, i32::from(food))?;
        let deficit = poison_deficit(why, hp, &lines, outlook.total, i32::from(food));
        return Some(SurvivalNeed::Cure {
            or_food: quantity(deficit, unit),
            ref_heal,
            why,
        });
    }
    if hp <= eat_line && condition.food.ordinary_count == 0 {
        let hp_max = i32::from(condition.hp_max);
        let (deficit, unit) = if unit > 0 {
            (eat_line.saturating_sub(hp).saturating_add(1), unit)
        } else if heal_to_full && hp < hp_max {
            (hp_max - hp, i32::from(ref_heal))
        } else {
            return None;
        };
        return Some(SurvivalNeed::Food {
            count: quantity(deficit, unit),
            ref_heal,
        });
    }
    None
}

fn is_poison_active(poison: PoisonState) -> bool {
    matches!(
        poison,
        PoisonState::Onset { .. } | PoisonState::Poisoned { .. }
    )
}

/// The heal value used to estimate food quantity: the held ordinary food's
/// best heal, else the bank's best heal, else 12.
fn ref_heal(condition: &BotCondition, bank_best_heal: Option<u8>) -> u8 {
    if condition.food.ordinary_count > 0 && condition.food.best_heal > 0 {
        condition.food.best_heal
    } else {
        bank_best_heal.filter(|heal| *heal > 0).unwrap_or(12)
    }
}

fn poison_why(hp: i32, lines: &select::Lines, total: u16, food: i32) -> Option<NeedWhy> {
    if hp <= lines.emergency {
        Some(NeedWhy::Emergency)
    } else if hp.saturating_add(food) <= i32::from(total) {
        Some(NeedWhy::Lethal)
    } else {
        None
    }
}

fn poison_deficit(why: NeedWhy, hp: i32, lines: &select::Lines, total: u16, food: i32) -> i32 {
    match why {
        NeedWhy::Emergency => lines.emergency.saturating_sub(hp).saturating_add(1),
        NeedWhy::Lethal => i32::from(total)
            .saturating_sub(hp)
            .saturating_sub(food)
            .saturating_add(1),
    }
}

fn quantity(deficit: i32, unit: i32) -> u8 {
    if unit <= 0 {
        return 0;
    }
    let units = deficit.max(1).saturating_add(unit.saturating_sub(1)) / unit;
    u8::try_from(units).unwrap_or(u8::MAX)
}
