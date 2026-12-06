//! Policy-C search: candidate evaluation, food-count sweep and stat-raise policy.
use script::combat::select::facts::npc_max_hit;

use super::facts::{FightError, NpcRoll, Weapon};
use super::query::{CombatStat, Stats, Style};
use super::report::Evaluation;
use super::survival::{solve_survival, SurvivalModel};
use super::weapon_rules::validate_wear;
use crate::food;

pub fn roll(stat: u32, bonus: i32) -> Result<u32, FightError> {
    let value = i64::from(stat) * (i64::from(bonus) + 64);
    u32::try_from(value)
        .map_err(|_| FightError::Input("negative or overflowing combat roll".into()))
}

/// P(U[0,A] > U[0,D]). A tie misses, including A=D=0.
pub fn hit_chance(attack: u32, defence: u32) -> f64 {
    let a = f64::from(attack);
    let d = f64::from(defence);
    if attack > defence {
        1.0 - (d + 2.0) / (2.0 * (a + 1.0))
    } else {
        a / (2.0 * (d + 1.0))
    }
}

pub struct EvaluationSetup<'a> {
    pub row: &'a api::game_data::NpcNameRow,
    pub npc: &'a NpcRoll,
    pub weapon: &'a Weapon,
    pub worn: &'a [&'a super::facts::ItemFact],
    pub style: Style,
    pub initiates: bool,
    pub sequential_kills: u8,
}

pub fn evaluate(
    stats: Stats,
    setup: &EvaluationSetup<'_>,
    food_rule: Option<&food::FoodRule>,
    food_count: u8,
) -> Result<Evaluation, FightError> {
    validate_wear(stats, setup.weapon, setup.worn)?;
    if !setup.style.melee() {
        return Err(FightError::Input(
            "ranged and magic attacks are not modelled".into(),
        ));
    }
    if food_count > 0 && food_rule.is_none() {
        return Err(FightError::Input(
            "food count has no product-backed food rule".into(),
        ));
    }
    let [attack, strength, defence] = setup.style.bonuses();
    let damage_type = style_damage_type(setup)?;
    let npc_type = match setup.row.damagetype.as_deref() {
        Some("^stab_style") => 0,
        Some("^slash_style") => 1,
        Some("^crush_style") => 2,
        _ => {
            return Err(FightError::Input(
                "NPC melee damage type unavailable".into(),
            ))
        }
    };
    let [equipment_attack_bonus, equipment_defence_bonus] = equipment_bonuses(setup);
    let equipment_strength_bonus = worn_strength_bonus(setup);
    let equipment_range_bonus = worn_range_bonus(setup);
    let player_hit_chance =
        roll_player_hit_chance(stats, setup, &equipment_attack_bonus, damage_type, attack)?;
    let npc_hit_chance =
        roll_npc_hit_chance(stats, setup, &equipment_defence_bonus, npc_type, defence)?;
    let player_max_hit = roll_player_max_hit(stats, equipment_strength_bonus, strength)?;
    let npc_max_hit = roll_npc_max_hit(setup)?;
    let model = SurvivalModel {
        player_hp: stats.hitpoints,
        npc_hp: u16::try_from(setup.row.hitpoints)
            .map_err(|_| FightError::Input("NPC Hitpoints out of range".into()))?,
        player_chance: player_hit_chance,
        npc_chance: npc_hit_chance,
        player_max: player_max_hit,
        npc_max: npc_max_hit,
        player_interval: setup.weapon.attackrate,
        npc_interval: setup.npc.attackrate,
        npc_first_tick: if setup.initiates {
            1 + setup.npc.attackrate / 2
        } else {
            0
        },
        sequential_kills: setup.sequential_kills,
        food_rule,
        food_count,
    };
    Ok(Evaluation {
        stats,
        food_count,
        outcome: solve_survival(model)?,
        player_hit_chance,
        npc_hit_chance,
        player_max_hit,
        npc_max_hit,
        player_interval: setup.weapon.attackrate,
        npc_interval: setup.npc.attackrate,
        equipment_attack_bonus,
        equipment_defence_bonus,
        equipment_strength_bonus,
        equipment_range_bonus,
    })
}

/// Damage mode index for the selected style, from weapon facts.
fn style_damage_type(setup: &EvaluationSetup<'_>) -> Result<usize, FightError> {
    setup.weapon.damage_types[usize::from(setup.style.code())]
        .ok_or_else(|| FightError::Input("style unavailable".into()))
}

/// Weapon plus worn strength bonus.
fn worn_strength_bonus(setup: &EvaluationSetup<'_>) -> i32 {
    setup.weapon.strength_bonus
        + setup
            .worn
            .iter()
            .map(|item| item.strength_bonus)
            .sum::<i32>()
}

/// Weapon plus worn range bonus.
fn worn_range_bonus(setup: &EvaluationSetup<'_>) -> i32 {
    setup.weapon.range_bonus + setup.worn.iter().map(|item| item.range_bonus).sum::<i32>()
}

/// Player hit chance against the NPC for the selected damage type.
fn roll_player_hit_chance(
    stats: Stats,
    setup: &EvaluationSetup<'_>,
    equipment_attack_bonus: &[i32; 3],
    damage_type: usize,
    attack: u32,
) -> Result<f64, FightError> {
    let attack_roll = roll(
        u32::from(stats.attack) + 8 + attack,
        equipment_attack_bonus[damage_type],
    )?;
    let defence_roll = roll(setup.npc.defence + 9, setup.npc.defence_bonus[damage_type])?;
    Ok(hit_chance(attack_roll, defence_roll))
}

/// NPC hit chance against the player for the NPC damage type.
fn roll_npc_hit_chance(
    stats: Stats,
    setup: &EvaluationSetup<'_>,
    equipment_defence_bonus: &[i32; 3],
    npc_type: usize,
    defence: u32,
) -> Result<f64, FightError> {
    let attack_roll = roll(setup.npc.attack + 9, setup.npc.attack_bonus)?;
    let defence_roll = roll(
        u32::from(stats.defence) + 8 + defence,
        equipment_defence_bonus[npc_type],
    )?;
    Ok(hit_chance(attack_roll, defence_roll))
}

/// Player maximum hit from the rolled strength bonus.
fn roll_player_max_hit(
    stats: Stats,
    equipment_strength_bonus: i32,
    strength: u32,
) -> Result<u16, FightError> {
    let strength_roll = roll(
        u32::from(stats.strength) + 8 + strength,
        equipment_strength_bonus,
    )?;
    u16::try_from((strength_roll + 320) / 640)
        .map_err(|_| FightError::Input("player maximum hit overflow".into()))
}

/// NPC maximum hit from product facts.
fn roll_npc_max_hit(setup: &EvaluationSetup<'_>) -> Result<u16, FightError> {
    let max_hit = npc_max_hit(setup.row)
        .ok_or_else(|| FightError::NotModelled("NPC maximum hit unavailable".into()))?;
    Ok(u16::from(max_hit))
}

/// Weapon plus worn-item bonuses per damage mode (stab, slash, crush).
fn equipment_bonuses(setup: &EvaluationSetup<'_>) -> [[i32; 3]; 2] {
    let mut equipment_attack_bonus = [0i32; 3];
    let mut equipment_defence_bonus = [0i32; 3];
    for damage in 0..3 {
        equipment_attack_bonus[damage] = setup.weapon.attack_bonus[damage]
            + setup
                .worn
                .iter()
                .map(|item| item.attack_bonus[damage])
                .sum::<i32>();
        equipment_defence_bonus[damage] = setup.weapon.defence_bonus[damage]
            + setup
                .worn
                .iter()
                .map(|item| item.defence_bonus[damage])
                .sum::<i32>();
    }
    [equipment_attack_bonus, equipment_defence_bonus]
}

pub struct FoodSearch {
    pub accepted: Option<(Evaluation, &'static str)>,
    pub previous_candidate: Option<Evaluation>,
    pub max_explored_states: usize,
}

pub fn search_food_candidates(
    stats: Stats,
    food_limit: u8,
    mut evaluate: impl FnMut(Stats, u8) -> Result<Evaluation, FightError>,
) -> Result<FoodSearch, FightError> {
    let mut within_five = None;
    let mut previous_candidate: Option<Evaluation> = None;
    let mut max_explored_states = 0;
    for food_count in 0..=food_limit {
        let evaluation = evaluate(stats, food_count)?;
        max_explored_states = max_explored_states.max(evaluation.outcome.explored_states);
        let death_probability = evaluation.outcome.death_probability;
        if death_probability <= 0.01 {
            return Ok(FoodSearch {
                accepted: Some((evaluation, "1%")),
                previous_candidate,
                max_explored_states,
            });
        }
        if death_probability <= 0.05 {
            if within_five.is_none() {
                within_five = Some(evaluation);
            }
            continue;
        }
        if previous_candidate
            .as_ref()
            .is_none_or(|current| death_probability < current.outcome.death_probability)
        {
            previous_candidate = Some(evaluation);
        }
    }
    if let Some(evaluation) = within_five {
        return Ok(FoodSearch {
            accepted: Some((evaluation, "5%")),
            previous_candidate,
            max_explored_states,
        });
    }
    Ok(FoodSearch {
        accepted: None,
        previous_candidate,
        max_explored_states,
    })
}

pub struct PolicySearch {
    pub accepted: Option<(Evaluation, &'static str)>,
    pub previous_candidate: Option<Evaluation>,
    pub max_explored_states: usize,
    pub reason: String,
}

pub fn search_policy(
    style: Style,
    mut search: impl FnMut(Stats) -> Result<FoodSearch, FightError>,
) -> Result<PolicySearch, FightError> {
    let base = search(Stats::policy(40, style))?;
    let mut max_explored_states = base.max_explored_states;
    let mut previous_candidate = base.previous_candidate;
    if let Some((evaluation, bound)) = base.accepted {
        return Ok(PolicySearch {
            accepted: Some((evaluation, bound)),
            previous_candidate,
            max_explored_states,
            reason: format!("Policy C: base-40 stats meet {bound} without a stat raise."),
        });
    }

    for level in 41..=99 {
        for stat in CombatStat::POLICY_ORDER {
            let candidate = search(Stats::policy(40, style).with_raise(stat, level))?;
            max_explored_states = max_explored_states.max(candidate.max_explored_states);
            previous_candidate = candidate.previous_candidate;
            if let Some((evaluation, bound)) = candidate.accepted {
                return Ok(PolicySearch {
                    accepted: Some((evaluation, bound)),
                    previous_candidate,
                    max_explored_states,
                    reason: format!(
                        "Policy C: no base-40 food count met 5%; {} alone raised to {level} is the smallest single-stat raise that meets {bound}.",
                        stat.name()
                    ),
                });
            }
        }
    }

    for level in 41..=99 {
        let candidate = search(Stats::policy(level, style))?;
        max_explored_states = max_explored_states.max(candidate.max_explored_states);
        previous_candidate = candidate.previous_candidate;
        if let Some((evaluation, bound)) = candidate.accepted {
            return Ok(PolicySearch {
                accepted: Some((evaluation, bound)),
                previous_candidate,
                max_explored_states,
                reason: format!(
                    "Policy C: no base-40 or single-stat food search met 5%; the combined combat-stat raise to {level} is the first that meets {bound}."
                ),
            });
        }
    }

    Ok(PolicySearch {
        accepted: None,
        previous_candidate,
        max_explored_states,
        reason: "Policy C: no base-40, single-stat, or combined candidate through 99 met 5%."
            .into(),
    })
}
