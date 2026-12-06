//! Food sizing constants and estimators for the survival reserve.
use crate::combat::risk::{self, RiskInput, SupplyExposure};
use crate::combat::tables::CombatTables;
use crate::combat::FoodReserve;
use crate::quester::compile::CompiledProvisioning;

pub(super) fn food_reserves(owner: Option<&CompiledProvisioning>) -> &[FoodReserve] {
    owner
        .and_then(|owner| owner.food_reserves.as_deref())
        .unwrap_or(&[])
}

pub(super) fn food_candidate_better(
    candidate: (i32, &str, i32, i32),
    previous: (i32, &str, i32, i32),
) -> bool {
    candidate.2 > previous.2
        || (candidate.2 == previous.2
            && (candidate.3 < previous.3
                || (candidate.3 == previous.3 && candidate.0 < previous.0)))
}

/// A policy reserve, not an admission bound. Four ordinary bites replace the
/// old full-pack guess. Underground Pass has repeatable, unbounded failures
/// (quest-guides.md, "Damage from a step"), so retain two such reserves there.
const UNKNOWN_FOOD_DEFAULT: u8 = 4;
const UNKNOWN_FOOD_OVERRIDES: &[(&str, u8)] = &[("upass", 8)];

fn fallback_food_count(quest: Option<&str>) -> u8 {
    UNKNOWN_FOOD_OVERRIDES
        .iter()
        .find(|(id, _)| Some(*id) == quest)
        .map_or(UNKNOWN_FOOD_DEFAULT, |(_, count)| *count)
}

pub(super) fn estimated_food_count(
    exposures: impl IntoIterator<Item = SupplyExposure>,
    tables: &CombatTables,
    input: &RiskInput,
    duration_ticks: u64,
    heal: i32,
    quest: Option<&str>,
) -> u8 {
    let Some((twice_damage, max_hit, poison)) = expected_damage(exposures, tables) else {
        return fallback_food_count(quest);
    };
    let poison = match input.poison {
        api::condition::PoisonState::Clear | api::condition::PoisonState::Immune { .. } => poison,
        api::condition::PoisonState::Poisoned { per_tick, .. }
        | api::condition::PoisonState::Onset {
            q: Some(per_tick), ..
        } => poison.max(u64::from(per_tick)),
        _ => poison.max(u64::from(tables.unknown_poison_pulse())),
    };
    // Content skill_combat/scripts/poison.rs2:72-75 arms the next pulse
    // with settimer(poison, 30); concurrent attackers share that one clock.
    let twice_damage = twice_damage + 2 * poison * duration_ticks.div_ceil(30);
    damage_food_count(twice_damage, max_hit, input.hp_max, heal)
        .unwrap_or_else(|| fallback_food_count(quest))
}

/// Uniform randominc(max_hit) has mean max_hit / 2. Charge every attack as a
/// hit, with no defence or prayer credit.
fn expected_damage(
    exposures: impl IntoIterator<Item = SupplyExposure>,
    tables: &CombatTables,
) -> Option<(u64, u64, u64)> {
    let (mut twice_damage, mut max_hit, mut poison) = (0u64, 0, 0);
    for exposure in exposures {
        if exposure.ticks == 0 {
            continue;
        }
        let kind = exposure.kind;
        let hit = if kind.unknown_for().is_none() {
            u64::from(kind.max_hit)
        } else {
            let row = tables.npc(exposure.ident)?;
            // death_troll_thrower.rs2:20-32 calls npc_ranged_maxhit and
            // randominc, without an accuracy roll or a poison operation.
            if kind.unknown != risk::UnknownKind::Bespoke
                || !matches!(
                    row.config.as_str(),
                    "death_troll_thrower1"
                        | "death_troll_thrower2"
                        | "death_troll_thrower3"
                        | "death_troll_thrower4"
                        | "death_troll_thrower5"
                )
            {
                return None;
            }
            let ranged = u64::try_from(row.ranged?).ok()?;
            let bonus = u64::try_from(row.rangebonus?.checked_add(64)?).ok()?;
            // npc/npc_combat_ranged.rs2:7-13 and combat.rs2:7-12.
            u64::from(u8::try_from(((ranged + 9) * bonus + 320) / 640).ok()?)
        };
        let rate = u64::from(kind.rate);
        if rate == 0 || exposure.ticks == 0 {
            return None;
        }
        twice_damage += if kind.hazard() || kind.unknown_for().is_none() && !kind.shared_attack() {
            2 * hit
                * if kind.hazard() {
                    1
                } else {
                    u64::from(exposure.ticks).div_ceil(rate)
                }
        } else {
            u64::from(exposure.ticks).div_ceil(rate) * hit
        };
        max_hit = max_hit.max(hit);
        poison = poison.max(u64::from(kind.poison));
    }
    Some((twice_damage, max_hit, poison))
}

fn damage_food_count(twice_damage: u64, max_hit: u64, hp_max: u8, heal: i32) -> Option<u8> {
    let heal = u64::try_from(heal).ok()?.min(u64::from(hp_max));
    if heal == 0 {
        return None;
    }
    // 50% above the mean plus one full opening hit covers the maximum of
    // <=4 uniform throws: .75*n*m + m >= n*m. For the verified throwers
    // (m=7), its distance above the mean is >=3.05 standard deviations for
    // every n>=5: (.25*n*7+7)/sqrt(n*7*9/12), minimized near n=4.
    // The opening hit also covers a due projectile before a bite heals
    // (supplies.rs:7-10). This is a reserve, not a death-probability bound.
    let damage = twice_damage
        .checked_mul(3)?
        .div_ceil(4)
        .checked_add(max_hit)?;
    Some(damage.div_ceil(heal).min(28) as u8)
}
