//! Poison pulse readings for the replay: what a tile or the account charges
//! per poison tick, and whether a state still owes a charge.

use super::crossings::rows;
use crate::combat::risk::*;
use crate::combat::risk::{self as risk};
use crate::combat::tables::FoodFact;

pub(super) fn poison_pulse_now(poison: PoisonState, q_unknown: u8) -> u8 {
    match poison {
        PoisonState::Onset { .. } => q_unknown,
        PoisonState::Poisoned {
            per_tick,
            hit_since_mark,
            ..
        } if hit_since_mark => per_tick.max(q_unknown),
        PoisonState::Poisoned { per_tick, .. } => per_tick,
        PoisonState::Unknown { .. } | PoisonState::Clear | PoisonState::Immune { .. } => 0,
    }
}

pub(super) fn poison_charged(poison: PoisonState) -> bool {
    match poison {
        PoisonState::Onset { .. } => true,
        PoisonState::Poisoned {
            per_tick,
            hit_since_mark,
            ..
        } => per_tick != 0 || hit_since_mark,
        PoisonState::Unknown { .. } | PoisonState::Clear | PoisonState::Immune { .. } => false,
    }
}

pub(super) fn tile_poison(
    path: RoutePath<'_>,
    plan: &RoutePlan,
    crossing: &CrossingGeom,
    i: u16,
    input: &RiskInput,
) -> Result<u8, UnknownWhy> {
    let tick = path.point(i).ok_or(UnknownWhy::Overflow)?.tick;
    if !input.map_members() || tick <= risk::poison::immune_through(input) {
        return Ok(0);
    }
    Ok(rows(plan, crossing)
        .iter()
        .filter(|row| row.attack_first() <= i && i <= row.b)
        .map(|row| row.poison())
        .max()
        .unwrap_or(0))
}

pub(super) fn ordinary(food: &FoodFact) -> bool {
    food.eat_delay_arg == Some(2)
        && food.message_delay.is_none_or(|delay| delay <= 0)
        && food.heal > 0
}
