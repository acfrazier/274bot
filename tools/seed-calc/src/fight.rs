//! Finite-state absorbing fight model with product-backed food decisions.
use std::sync::Arc;

use script::combat::CombatTables;

mod facts;
mod policy;
mod query;
mod report;
mod survival;
mod weapon_rules;

pub use facts::{FightError, ItemFact, Weapon, WeaponKind};
pub use policy::hit_chance;
pub use query::{FightQuery, Selector, Stats, Style};
pub use report::{Evaluation, FightResult, Outcome};

use facts::{
    display_name, resolve_item, resolve_selected_ammunition, unarmed_weapon, unsupported, Facts,
    FoodSource,
};
use policy::{evaluate, search_food_candidates, search_policy, EvaluationSetup, FoodSearch};
use weapon_rules::{validate_weapon, validate_wear};

#[cfg(test)]
use std::path::PathBuf;

use crate::food;

fn validate_query(query: &FightQuery) -> Result<(), FightError> {
    if query.sequential_kills == 0 {
        return Err(FightError::Input(
            "sequential_kills must be positive".into(),
        ));
    }
    if query.free_slots > 28 || query.food_count > query.free_slots {
        return Err(FightError::Input(
            "food_count must fit within the 28-slot inventory and declared free_slots".into(),
        ));
    }
    if query.food_count > 0 && query.food.is_none() {
        return Err(FightError::Input(
            "food_count requires one selected food item".into(),
        ));
    }
    Ok(())
}

fn weapon_kind_matches_style(query: &FightQuery, weapon: &Weapon) -> Result<(), FightError> {
    if (query.style == Style::Ranged && weapon.kind != WeaponKind::Ranged)
        || (query.style.melee() && weapon.kind != WeaponKind::Melee)
    {
        return Err(FightError::Input(
            "weapon kind does not match requested combat style".into(),
        ));
    }
    Ok(())
}

fn resolve_npc<'a>(
    query: &FightQuery,
    selected: &'a api::game_data::SelectedGameData,
) -> Result<(&'a api::game_data::NpcNameRow, Facts), FightError> {
    let rows = &selected
        .npc_names()
        .ok_or_else(|| FightError::Input("NPC facts unavailable".into()))?
        .rows;
    let matches: Vec<_> = rows
        .iter()
        .filter(|row| {
            query
                .npc
                .matches(row.id, &row.config, row.display.as_deref())
        })
        .collect();
    let expected_revision = selected.revision();
    match matches.as_slice() {
        [row] => {
            let facts: Facts = serde_json::from_reader(std::fs::File::open(&query.facts)?)?;
            check_supplement_revision(&facts, expected_revision)?;
            Ok((*row, facts))
        }
        [] => {
            if let Ok(file) = std::fs::File::open(&query.facts) {
                if let Ok(facts) = serde_json::from_reader::<_, Facts>(file) {
                    check_supplement_revision(&facts, expected_revision)?;
                }
            }
            Err(FightError::Input("NPC not found".into()))
        }
        _ => Err(FightError::Input(format!(
            "NPC name is ambiguous; use one of ids {:?}",
            matches.iter().map(|r| r.id).collect::<Vec<_>>()
        ))),
    }
}

fn check_supplement_revision(facts: &Facts, expected_revision: i32) -> Result<(), FightError> {
    if facts.revision != expected_revision {
        return Err(FightError::Input(format!(
            "supplement describes revision {}, expected revision {expected_revision}",
            facts.revision
        )));
    }
    Ok(())
}

fn resolve_weapon<'a>(
    query: &FightQuery,
    selected: &api::game_data::SelectedGameData,
    facts: &'a Facts,
    unarmed: &'a Weapon,
) -> Result<&'a Weapon, FightError> {
    let Some(selector) = &query.weapon else {
        return Ok(unarmed);
    };
    let weapons: Vec<_> = facts
        .weapons
        .iter()
        .filter(|weapon| weapon_matches_selector(weapon, selector, selected))
        .collect();
    let weapon = match weapons.as_slice() {
        [weapon] => *weapon,
        _ => {
            return Err(FightError::Input(
                "weapon missing or ambiguous in source supplement".into(),
            ))
        }
    };
    let weapon_id = weapon
        .id
        .ok_or_else(|| FightError::Input("weapon fact has no item id".into()))?;
    let weapon_item = resolve_item(selected, &facts.items, &Selector::Id(weapon_id))?;
    if weapon_item.attack_bonus != weapon.attack_bonus[..5]
        || weapon_item.defence_bonus != weapon.defence_bonus[..5]
        || weapon_item.strength_bonus != weapon.strength_bonus
        || weapon_item.range_bonus != weapon.range_bonus
    {
        return Err(FightError::Input(
            "weapon roll supplement disagrees with its source item facts".into(),
        ));
    }
    Ok(weapon)
}

/// True when the weapon fact's id or config matches the selector.
fn weapon_matches_selector(
    weapon: &Weapon,
    selector: &Selector,
    selected: &api::game_data::SelectedGameData,
) -> bool {
    weapon
        .id
        .is_some_and(|id| selector.matches(id, &weapon.config, display_name(selected, id)))
}

fn resolve_worn<'a>(
    query: &FightQuery,
    selected: &api::game_data::SelectedGameData,
    facts: &'a Facts,
    weapon: &Weapon,
) -> Result<Vec<&'a ItemFact>, FightError> {
    let mut worn = Vec::with_capacity(query.worn_items.len());
    for selector in &query.worn_items {
        let item = resolve_item(selected, &facts.items, selector)?;
        if weapon.id == Some(item.id) || worn.iter().any(|known: &&ItemFact| known.id == item.id) {
            return Err(FightError::Input(
                "worn_items must not repeat the weapon or another worn item".into(),
            ));
        }
        if selected.item_combat_bonus(item.id).is_some_and(|bonus| {
            bonus.strengthbonus != item.strength_bonus || bonus.rangebonus != item.range_bonus
        }) {
            return Err(FightError::Input(
                "worn item strength or ranged bonus disagrees with selected facts".into(),
            ));
        }
        worn.push(item);
    }
    Ok(worn)
}

fn resolve_food<'a>(
    query: &FightQuery,
    selected: &'a api::game_data::SelectedGameData,
) -> Result<Option<&'a api::game_data::GameItem>, FightError> {
    let Some(selector) = &query.food else {
        return Ok(None);
    };
    let matches: Vec<_> = selected
        .items()
        .iter()
        .filter(|item| {
            selector.matches(
                item.id,
                item.alias.as_deref().unwrap_or(""),
                item.name.as_deref(),
            )
        })
        .collect();
    match matches.as_slice() {
        [item] => Ok(Some(*item)),
        [] => Err(FightError::Input("food item not found".into())),
        _ => Err(FightError::Input(
            "food selector is ambiguous; use an id".into(),
        )),
    }
}

fn resolve_food_source<'a>(
    facts: &'a Facts,
    food_item: Option<&api::game_data::GameItem>,
) -> Result<Option<&'a FoodSource>, FightError> {
    let Some(food) = food_item else {
        return Ok(None);
    };
    let alias = food.alias.as_deref().ok_or_else(|| {
        FightError::Input("selected food has no content alias for source validation".into())
    })?;
    facts
        .foods
        .iter()
        .find(|source| source.id == food.id && source.alias == alias)
        .ok_or_else(|| FightError::Input("food source row missing from source supplement".into()))
        .map(Some)
}

/// Everything `build_result` needs to seed a `FightResult` before the policy search.
struct ResultSeed<'a> {
    query: &'a FightQuery,
    row: &'a api::game_data::NpcNameRow,
    weapon: &'a Weapon,
    worn: &'a [&'a ItemFact],
    food_item: Option<&'a api::game_data::GameItem>,
    ammunition_item: Option<&'a api::game_data::GameItem>,
    reasons: Vec<String>,
}

fn build_result(seed: ResultSeed<'_>) -> FightResult {
    FightResult {
        label: seed.query.label.clone(),
        status: if seed.reasons.is_empty() {
            "modelled"
        } else {
            "not_modelled"
        },
        npc_id: seed.row.id,
        npc: seed.row.config.clone(),
        weapon: seed.weapon.config.clone(),
        worn_items: seed.worn.iter().map(|item| item.config.clone()).collect(),
        food: seed.food_item.and_then(|item| item.alias.clone()),
        ammunition: seed.ammunition_item.and_then(|item| item.alias.clone()),
        spell: seed.query.spell.clone(),
        food_search_limit: seed.query.food_count,
        free_slots: seed.query.free_slots,
        selected_food_count: None,
        accepted_death_bound: None,
        style: seed.query.style,
        sequential_kills: seed.query.sequential_kills,
        poison_changes_result: if seed.row.poison_severity == Some(0) && !seed.weapon.poisoned {
            "no: neither participant inflicts poison"
        } else {
            "yes: poison can change survival; calibration needed"
        },
        reasons: seed.reasons,
        candidate: None,
        minimum: None,
        previous_candidate: None,
        max_explored_states: 0,
        policy_reason: "not evaluated because combat is outside the modeled scope".into(),
        sources: vec![
            seed.weapon.source.clone(),
            "content/scripts/skill_combat/scripts/player/player_combat_stat.rs2:62-100".into(),
            "content/scripts/skill_combat/scripts/player/player_combat.rs2:52-85".into(),
            "content/scripts/skill_combat/scripts/player/player_melee.rs2:18-28,46-57".into(),
            "content/scripts/skill_combat/scripts/npc/npc_combat_melee.rs2:2-48".into(),
            "content/scripts/skill_combat/scripts/npc/npc_combat.rs2:7-24,315-343,391-428".into(),
            "content/scripts/login_logout/login.rs2:34-38".into(),
            "content/scripts/player/scripts/stat.rs2:58-60".into(),
        ],
        timing: if seed.query.player_initiates {
            "player swing tick 0; queued damage lands one tick later; NPC first attacks at 1 + floor(interval/2); eat action adds its content skill delay to the next player action; HP regeneration ticks every 100"
        } else {
            "NPC and player are ready at tick 0; queued player damage lands one tick later; NPC damage resolves before food and player actions; eat action adds its content skill delay to the next player action; HP regeneration ticks every 100"
        },
    }
}

fn push_sources(
    result: &mut FightResult,
    worn: &[&ItemFact],
    weapon: &Weapon,
    food_item: Option<&api::game_data::GameItem>,
    food_source: Option<&FoodSource>,
) {
    for item in worn {
        result.sources.push(item.source.clone());
        if !item.wear_source.is_empty() {
            result.sources.push(item.wear_source.clone());
        }
    }
    if !weapon.wear_source.is_empty() {
        result.sources.push(weapon.wear_source.clone());
    }
    if food_item.is_some() {
        if let Some(source) = food_source {
            result.sources.push(source.source.clone());
        }
        result
            .sources
            .push("content/scripts/player/scripts/consumption/consume.rs2:114-134".into());
        result.sources.push(
            "content/scripts/player/scripts/consumption/effects/scripts/consume_effects.rs2:39-74"
                .into(),
        );
        result
            .sources
            .push("crates/script/src/combat/guard.rs:470-483".into());
        result
            .sources
            .push("crates/script/src/combat/policy.rs:333-386".into());
        result
            .sources
            .push("crates/script/src/combat/schedule.rs:85-87,118-131".into());
    }
}

fn validate_npc_roll(
    result: &mut FightResult,
    facts: &Facts,
    row: &api::game_data::NpcNameRow,
    tables: &CombatTables,
) -> Result<(), FightError> {
    let npc = facts
        .npcs
        .iter()
        .find(|n| n.id == row.id && n.config == row.config)
        .ok_or_else(|| FightError::Input("NPC roll supplement missing".into()))?;
    if npc.hitpoints != row.hitpoints
        || Some(npc.strength) != row.strength
        || Some(npc.strength_bonus) != row.strengthbonus
        || npc.attackrate != tables.npc_rate(row)
    {
        return Err(FightError::Input(
            "source supplement disagrees with selected NPC facts".into(),
        ));
    }
    result.sources.push(npc.source.clone());
    Ok(())
}

fn run_candidate_evaluation(
    result: &mut FightResult,
    stats: Stats,
    setup: &EvaluationSetup<'_>,
) -> Result<(), FightError> {
    let candidate_food = None;
    match evaluate(stats, setup, candidate_food, 0) {
        Ok(candidate) => {
            result.max_explored_states = result
                .max_explored_states
                .max(candidate.outcome.explored_states);
            result.candidate = Some(candidate);
        }
        Err(error @ FightError::StateLimit { states, .. }) => {
            result.max_explored_states = result.max_explored_states.max(states);
            result
                .reasons
                .push(format!("candidate comparison not modelled: {error}"));
        }
        Err(FightError::NotModelled(reason)) => {
            result
                .reasons
                .push(format!("candidate comparison not modelled: {reason}"));
        }
        Err(error) => return Err(error),
    }
    Ok(())
}

/// Everything Policy C search needs beyond the result it updates.
struct PolicySearchContext<'a> {
    query: &'a FightQuery,
    setup: &'a EvaluationSetup<'a>,
    food_item: Option<&'a api::game_data::GameItem>,
    tables: &'a Arc<CombatTables>,
    row: &'a api::game_data::NpcNameRow,
}

/// One policy candidate: validate wear, build the food rule, search food counts.
fn policy_candidate(
    stats: Stats,
    context: &PolicySearchContext<'_>,
) -> Result<FoodSearch, FightError> {
    validate_wear(stats, context.setup.weapon, context.setup.worn)?;
    let food_rule = context
        .food_item
        .map(|food| food::build(context.tables, context.row, food, stats.hitpoints))
        .transpose()
        .map_err(FightError::Input)?;
    let food_limit = if context.food_item.is_some() {
        context.query.food_count
    } else {
        0
    };
    search_food_candidates(stats, food_limit, |stats, food_count| {
        evaluate(stats, context.setup, food_rule.as_ref(), food_count)
    })
}

fn run_policy_search(
    result: &mut FightResult,
    context: &PolicySearchContext<'_>,
) -> Result<(), FightError> {
    let policy = search_policy(context.query.style, |stats| {
        policy_candidate(stats, context)
    });
    let policy = match policy {
        Ok(policy) => policy,
        Err(error @ FightError::StateLimit { states, .. }) => {
            result.max_explored_states = result.max_explored_states.max(states);
            result.status = "not_modelled";
            result.reasons.push(error.to_string());
            result.policy_reason = "Policy C search stopped at the survival state limit.".into();
            return Ok(());
        }
        Err(FightError::NotModelled(reason)) => {
            result.status = "not_modelled";
            result.reasons.push(reason);
            result.policy_reason = "Policy C search could not be completed.".into();
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    result.max_explored_states = result.max_explored_states.max(policy.max_explored_states);
    result.previous_candidate = policy.previous_candidate;
    result.policy_reason = policy.reason;
    if let Some((evaluation, bound)) = policy.accepted {
        result.selected_food_count = Some(evaluation.food_count);
        result.accepted_death_bound = Some(bound);
        result.minimum = Some(evaluation);
    } else {
        result.status = "no_seed_within_policy";
    }
    Ok(())
}

/// Product-content checks that run after fact resolution and before result seeding.
fn validate_selected_content(
    row: &api::game_data::NpcNameRow,
    tables: &Arc<CombatTables>,
    query: &FightQuery,
    weapon: &Weapon,
    worn: &[&ItemFact],
    food_item: Option<&api::game_data::GameItem>,
) -> Result<Vec<String>, FightError> {
    let selected = tables.selected();
    let reasons = unsupported(row, tables, query.npc_count, weapon, query.style);
    weapon_kind_matches_style(query, weapon)?;
    if query.style != Style::Magic {
        validate_weapon(selected, weapon, query.style)?;
        validate_wear(Stats::policy(40, query.style), weapon, worn)?;
    }
    if let Some(food) = food_item {
        if tables.food(food.id).is_none() {
            return Err(FightError::Input(format!(
                "{} is not recognized by product food facts",
                food.alias.as_deref().unwrap_or("selected food")
            )));
        }
    }
    Ok(reasons)
}

pub fn calculate(
    query: &FightQuery,
    tables: &Arc<CombatTables>,
) -> Result<FightResult, FightError> {
    validate_query(query)?;
    let selected = tables.selected();
    let (row, facts) = resolve_npc(query, selected)?;
    let unarmed = unarmed_weapon();
    let weapon = resolve_weapon(query, selected, &facts, &unarmed)?;
    weapon_kind_matches_style(query, weapon)?;
    let worn = resolve_worn(query, selected, &facts, weapon)?;
    let food_item = resolve_food(query, selected)?;
    let ammunition_item = query
        .ammunition
        .as_ref()
        .map(|selector| resolve_selected_ammunition(selected, selector))
        .transpose()?;
    let reasons = validate_selected_content(row, tables, query, weapon, &worn, food_item)?;
    let food_source = resolve_food_source(&facts, food_item)?;
    let mut result = build_result(ResultSeed {
        query,
        row,
        weapon,
        worn: &worn,
        food_item,
        ammunition_item,
        reasons,
    });
    push_sources(&mut result, &worn, weapon, food_item, food_source);
    validate_npc_roll(&mut result, &facts, row, tables)?;
    if !result.reasons.is_empty() {
        return Ok(result);
    }
    let setup = EvaluationSetup {
        row,
        npc: facts
            .npcs
            .iter()
            .find(|n| n.id == row.id && n.config == row.config)
            .ok_or_else(|| FightError::Input("NPC roll supplement missing".into()))?,
        weapon,
        worn: &worn,
        style: query.style,
        initiates: query.player_initiates,
        sequential_kills: query.sequential_kills,
    };
    if let Some(stats) = query.candidate {
        run_candidate_evaluation(&mut result, stats, &setup)?;
    }
    let context = PolicySearchContext {
        query,
        setup: &setup,
        food_item,
        tables,
        row,
    };
    run_policy_search(&mut result, &context)?;
    Ok(result)
}

#[cfg(test)]
use policy::roll;
#[cfg(test)]
use query::default_weapon;
#[cfg(test)]
use survival::{
    advance, expand_survival, solve_survival, spawn_next, SurvivalModel, SurvivalState,
};

#[cfg(test)]
#[derive(Clone, Copy)]
struct Model {
    player_hp: u16,
    npc_hp: u16,
    player_chance: f64,
    npc_chance: f64,
    player_max: u16,
    npc_max: u16,
    player_interval: u8,
    npc_interval: u8,
    npc_first_tick: u8,
}
#[cfg(test)]
#[derive(Clone, Copy)]
struct Event {
    tick: u32,
    player: bool,
    maximum: u16,
    positive: f64,
    zero: f64,
}
#[cfg(test)]
fn events(model: Model) -> Result<(Vec<Event>, u32), FightError> {
    if model.player_interval < 2
        || model.npc_interval == 0
        || model.npc_first_tick > model.npc_interval
        || model.player_hp == 0
        || model.npc_hp == 0
    {
        return Err(FightError::Input(
            "invalid fight timing or Hitpoints".into(),
        ));
    }
    let mut divisor = u32::from(model.player_interval);
    let mut other = u32::from(model.npc_interval);
    while other != 0 {
        (divisor, other) = (other, divisor % other);
    }
    let period = u32::from(model.player_interval) / divisor * u32::from(model.npc_interval);
    let mut events = Vec::new();
    let start = u32::from(model.npc_first_tick > 0);
    for tick in start..period + start {
        // NPC queues run before NPC attacks. A killing queued melee hit cancels that NPC's attack.
        for (due, player, maximum, chance) in [
            (
                tick % u32::from(model.player_interval) == 1,
                true,
                model.player_max,
                model.player_chance,
            ),
            (
                tick % u32::from(model.npc_interval)
                    == u32::from(model.npc_first_tick) % u32::from(model.npc_interval),
                false,
                model.npc_max,
                model.npc_chance,
            ),
        ] {
            if due {
                let positive = chance / (f64::from(maximum) + 1.0);
                events.push(Event {
                    tick,
                    player,
                    maximum,
                    positive,
                    zero: 1.0 - positive * f64::from(maximum),
                });
            }
        }
    }
    Ok((events, period))
}
#[cfg(test)]
fn solve(model: Model, sequential_kills: u8) -> Result<Outcome, FightError> {
    let (events, period) = events(model)?;
    let phases = events.len();
    let cycle_zero = events.iter().map(|e| e.zero).product::<f64>();
    if cycle_zero >= 1.0 {
        return Err(FightError::Input(
            "neither participant can deal damage".into(),
        ));
    }
    let width = usize::from(model.npc_hp) + 1;
    let cells = (usize::from(model.player_hp) + 1)
        .checked_mul(width)
        .and_then(|n| n.checked_mul(phases))
        .filter(|n| *n <= 50_000_000)
        .ok_or_else(|| FightError::Input("fight state space too large".into()))?;
    let mut wins = vec![0.0; cells];
    let mut lengths = vec![0.0; cells];
    let mut b_win = vec![0.0; phases];
    let mut b_length = vec![0.0; phases];
    let index = |hp: usize, npc: usize, phase: usize| (hp * width + npc) * phases + phase;
    let mut remaining_wins = vec![1.0; usize::from(model.player_hp) + 1];
    let mut remaining_lengths = vec![0.0; remaining_wins.len()];
    for _ in 0..sequential_kills {
        for hp in 1..=usize::from(model.player_hp) {
            for npc in 1..=usize::from(model.npc_hp) {
                for (phase, event) in events.iter().enumerate() {
                    let next = (phase + 1) % phases;
                    let gap = f64::from(if next == 0 {
                        period + events[0].tick - event.tick
                    } else {
                        events[next].tick - event.tick
                    });
                    let mut win = 0.0;
                    let mut length = event.zero * gap;
                    for damage in 1..=usize::from(event.maximum) {
                        if event.player && damage >= npc {
                            win += event.positive * remaining_wins[hp];
                            length += event.positive * remaining_lengths[hp];
                        } else if !event.player && damage >= hp { /* Death is absorbing. */
                        } else {
                            let child = if event.player {
                                index(hp, npc - damage, next)
                            } else {
                                index(hp - damage, npc, next)
                            };
                            win += event.positive * wins[child];
                            length += event.positive * (gap + lengths[child]);
                        }
                    }
                    b_win[phase] = win;
                    b_length[phase] = length;
                }
                // Compose all phase equations and solve the one remaining zero-damage loop.
                let mut win = 0.0;
                let mut length = 0.0;
                let mut weight = 1.0;
                for phase in 0..phases {
                    win += weight * b_win[phase];
                    length += weight * b_length[phase];
                    weight *= events[phase].zero;
                }
                win /= 1.0 - cycle_zero;
                length /= 1.0 - cycle_zero;
                wins[index(hp, npc, 0)] = win;
                lengths[index(hp, npc, 0)] = length;
                for phase in (1..phases).rev() {
                    win = b_win[phase] + events[phase].zero * win;
                    length = b_length[phase] + events[phase].zero * length;
                    wins[index(hp, npc, phase)] = win;
                    lengths[index(hp, npc, phase)] = length;
                }
            }
        }
        // A new encounter resets both clocks, not the player's remaining HP.
        for hp in 1..=usize::from(model.player_hp) {
            let start = index(hp, usize::from(model.npc_hp), 0);
            remaining_wins[hp] = wins[start];
            remaining_lengths[hp] = lengths[start] + f64::from(events[0].tick);
        }
    }
    let start = index(usize::from(model.player_hp), usize::from(model.npc_hp), 0);
    let win = wins[start].clamp(0.0, 1.0);
    Ok(Outcome {
        win_probability: win,
        death_probability: 1.0 - win,
        expected_ticks: lengths[start] + f64::from(events[0].tick),
        explored_states: cells,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inclusive_roll_hand_cases() {
        // A=3,D=1 has 5 successful pairs among 8. A=1,D=3 has 1 among 8.
        assert_eq!(hit_chance(3, 1), 5.0 / 8.0);
        assert_eq!(hit_chance(1, 3), 1.0 / 8.0);
        assert_eq!(hit_chance(2, 2), 3.0 / 9.0);
        assert_eq!(hit_chance(0, 0), 0.0);
        for a in 0..=12 {
            for d in 0..=12 {
                let successes = (0..=a)
                    .map(|x| (0..=d).filter(|y| x > *y).count())
                    .sum::<usize>();
                assert!(
                    (hit_chance(a, d) - successes as f64 / f64::from((a + 1) * (d + 1))).abs()
                        < 1e-14
                );
            }
        }
    }
    #[test]
    fn armour_bonus_reduces_incoming_hit_chance_hand_case() {
        let npc_attack_roll = roll(18, 0).unwrap();
        let bare_defence_roll = roll(48, 0).unwrap();
        let armoured_defence_roll = roll(48, 40).unwrap();
        assert_eq!(bare_defence_roll, 3_072);
        assert_eq!(armoured_defence_roll, 4_992);
        assert_eq!(
            hit_chance(npc_attack_roll, armoured_defence_roll),
            1_152.0 / (2.0 * 4_993.0)
        );
        assert!(
            hit_chance(npc_attack_roll, armoured_defence_roll)
                < hit_chance(npc_attack_roll, bare_defence_roll)
        );
    }
    fn sample(seed: &mut u64) -> f64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 11) as f64 / ((1u64 << 53) as f64)
    }
    fn monte_carlo(model: Model) -> Outcome {
        let (events, period) = events(model).unwrap();
        let mut seed = 0x0192_dab4_bafe_7135u64;
        let mut wins = 0;
        let mut ticks = 0u64;
        const TRIALS: u32 = 200_000;
        for _ in 0..TRIALS {
            let mut hp = model.player_hp;
            let mut npc = model.npc_hp;
            let mut cycle = 0;
            'fight: loop {
                for event in &events {
                    // Independent accuracy and uniform damage draws, not the DP's compressed probabilities.
                    let chance = if event.player {
                        model.player_chance
                    } else {
                        model.npc_chance
                    };
                    let damage = if sample(&mut seed) < chance {
                        (sample(&mut seed) * f64::from(event.maximum + 1)) as u16
                    } else {
                        0
                    };
                    if event.player {
                        npc = npc.saturating_sub(damage);
                    } else {
                        hp = hp.saturating_sub(damage);
                    }
                    if hp == 0 || npc == 0 {
                        wins += u32::from(npc == 0);
                        ticks += u64::from(cycle + event.tick);
                        break 'fight;
                    }
                }
                cycle += period;
            }
        }
        let win = f64::from(wins) / f64::from(TRIALS);
        Outcome {
            win_probability: win,
            death_probability: 1.0 - win,
            expected_ticks: ticks as f64 / f64::from(TRIALS),
            explored_states: 0,
        }
    }
    fn product_food_rule(hp_max: u8) -> food::FoodRule {
        let selected = api::game_data::for_revision(client::io::ClientRevision::R289).unwrap();
        let tables = CombatTables::build(selected).unwrap();
        let npc = tables.npc(95).unwrap().clone();
        let lobster = tables
            .selected()
            .items()
            .iter()
            .find(|item| item.alias.as_deref() == Some("lobster"))
            .unwrap();
        food::build(&tables, &npc, lobster, hp_max).unwrap()
    }

    fn test_evaluation(stats: Stats, food_count: u8, death_probability: f64) -> Evaluation {
        Evaluation {
            stats,
            food_count,
            outcome: Outcome {
                win_probability: 1.0 - death_probability,
                death_probability,
                expected_ticks: 10.0,
                explored_states: 128,
            },
            player_hit_chance: 0.5,
            npc_hit_chance: 0.5,
            player_max_hit: 1,
            npc_max_hit: 1,
            player_interval: 4,
            npc_interval: 4,
            equipment_attack_bonus: [0; 3],
            equipment_defence_bonus: [0; 3],
            equipment_strength_bonus: 0,
            equipment_range_bonus: 0,
        }
    }

    #[test]
    fn only_a_positive_food_count_meets_the_bound() {
        let stats = Stats::policy(40, Style::Accurate);
        let search = search_food_candidates(stats, 2, |stats, food_count| {
            let death_probability = if food_count == 0 { 0.06 } else { 0.04 };
            Ok(test_evaluation(stats, food_count, death_probability))
        })
        .unwrap();

        let (evaluation, bound) = search.accepted.unwrap();
        assert_eq!(evaluation.food_count, 1);
        assert_eq!(bound, "5%");
        assert_eq!(search.previous_candidate.unwrap().food_count, 0);
    }

    #[test]
    fn policy_search_prefers_the_smallest_single_stat_raise() {
        let mut searched = Vec::new();
        let policy = search_policy(Style::Accurate, |stats| {
            searched.push(stats);
            let reaches_bound = stats.attack == 40
                && stats.strength == 42
                && stats.defence == 40
                && stats.hitpoints == 40;
            Ok(FoodSearch {
                accepted: reaches_bound.then(|| (test_evaluation(stats, 0, 0.04), "5%")),
                previous_candidate: Some(test_evaluation(stats, 0, 0.06)),
                max_explored_states: 128,
            })
        })
        .unwrap();
        let (evaluation, _) = policy.accepted.unwrap();
        assert_eq!(evaluation.stats.strength, 42);
        assert_eq!(evaluation.stats.attack, 40);
        assert_eq!(evaluation.stats.defence, 40);
        assert_eq!(evaluation.stats.hitpoints, 40);
        assert_eq!(searched.len(), 7);
        assert!(policy.reason.contains("Strength alone raised to 42"));
    }

    fn sampled_damage(seed: &mut u64, chance: f64, maximum: u16) -> u16 {
        if sample(seed) < chance {
            (sample(seed) * f64::from(maximum + 1)) as u16
        } else {
            0
        }
    }

    fn monte_carlo_survival(model: SurvivalModel<'_>, trials: u32) -> Result<Outcome, FightError> {
        let initial = SurvivalState {
            player_hp: model.player_hp,
            npc_hp: model.npc_hp,
            food: model.food_count,
            player_wait: 0,
            npc_wait: u16::from(model.npc_first_tick),
            pending_damage: 0,
            pending_wait: 0,
            regen_wait: 100,
            food_wait: 0,
            kills_left: model.sequential_kills,
        };
        let mut seed = 0x0137_ade1_17ab_901du64;
        let mut wins = 0u32;
        let mut ticks = 0u64;
        for _ in 0..trials {
            let mut state = initial;
            let mut elapsed = 0u64;
            let won = loop {
                if state.pending_damage > 0 && state.pending_wait == 0 {
                    state.npc_hp = state.npc_hp.saturating_sub(state.pending_damage);
                    state.pending_damage = 0;
                    if state.npc_hp == 0 {
                        if state.kills_left == 1 {
                            break true;
                        }
                        spawn_next(model, &mut state);
                    }
                }
                if state.npc_wait == 0 {
                    let damage = sampled_damage(&mut seed, model.npc_chance, model.npc_max);
                    state.player_hp = state
                        .player_hp
                        .saturating_sub(u8::try_from(damage).unwrap_or(u8::MAX));
                    state.npc_wait = u16::from(model.npc_interval);
                    if state.player_hp == 0 {
                        break false;
                    }
                }
                if state.regen_wait == 0 {
                    state.player_hp = state.player_hp.saturating_add(1).min(model.player_hp);
                    state.regen_wait = 100;
                }
                let ate = state.food > 0
                    && model.food_rule.is_some_and(|rule| {
                        rule.should_eat(state.player_hp, state.food_wait as u8)
                    });
                if ate {
                    let rule = model.food_rule.expect("food choice needs its rule");
                    state.food -= 1;
                    state.player_hp = state
                        .player_hp
                        .saturating_add(rule.heal)
                        .min(model.player_hp);
                    state.food_wait = u16::from(rule.eat_delay);
                    state.player_wait = state
                        .player_wait
                        .saturating_add(u16::from(rule.skill_delay));
                } else if state.player_wait == 0 {
                    let damage = sampled_damage(&mut seed, model.player_chance, model.player_max);
                    state.player_wait = u16::from(model.player_interval);
                    if damage > 0 {
                        state.pending_damage = damage.min(state.npc_hp);
                        state.pending_wait = 1;
                    }
                }
                let delay = advance(&mut state, model)?;
                elapsed += u64::from(delay);
            };
            wins += u32::from(won);
            ticks += elapsed;
        }
        let win_probability = f64::from(wins) / f64::from(trials);
        Ok(Outcome {
            win_probability,
            death_probability: 1.0 - win_probability,
            expected_ticks: ticks as f64 / f64::from(trials),
            explored_states: 0,
        })
    }

    #[test]
    fn product_food_causes_one_heal_and_three_tick_player_delay() {
        if !api::test_support::game_data_available() {
            return;
        }
        let rule = product_food_rule(40);
        let hp = (1..40)
            .find(|hp| rule.should_eat(*hp, 0))
            .expect("product food policy should select lobster below its eat line");
        let model = SurvivalModel {
            player_hp: 40,
            npc_hp: 1,
            player_chance: 1.0,
            npc_chance: 0.0,
            player_max: 1,
            npc_max: 0,
            player_interval: 4,
            npc_interval: 4,
            npc_first_tick: 0,
            sequential_kills: 1,
            food_rule: Some(&rule),
            food_count: 1,
        };
        let state = SurvivalState {
            player_hp: hp,
            npc_hp: 1,
            food: 1,
            player_wait: 0,
            npc_wait: 100,
            pending_damage: 0,
            pending_wait: 0,
            regen_wait: 100,
            food_wait: 0,
            kills_left: 1,
        };
        let transitions = expand_survival(state, model).unwrap();
        assert_eq!(transitions.len(), 1);
        let transition = transitions[0];
        let next = transition.next.unwrap();
        assert_eq!(transition.ticks, 3);
        assert_eq!(rule.eat_delay, 3);
        assert_eq!(rule.skill_delay, 3);
        assert_eq!(next.player_hp, hp.saturating_add(rule.heal).min(40));
        assert_eq!(next.food, 0);
        assert_eq!(next.player_wait, 0);
        assert_eq!(next.food_wait, 0);
    }

    #[test]
    fn absorbing_solver_matches_deterministic_food_and_regeneration_simulation() {
        if !api::test_support::game_data_available() {
            return;
        }
        let rule = product_food_rule(24);
        assert!(
            (1..=24).any(|hp| rule.should_eat(hp, 0)),
            "product-backed food rule must select lobster in this fixture"
        );
        let model = SurvivalModel {
            player_hp: 24,
            npc_hp: 4,
            player_chance: 0.05,
            npc_chance: 0.65,
            player_max: 1,
            npc_max: 1,
            player_interval: 4,
            npc_interval: 4,
            npc_first_tick: 0,
            sequential_kills: 1,
            food_rule: Some(&rule),
            food_count: 1,
        };
        let exact = solve_survival(model).unwrap();
        assert!(exact.expected_ticks > 100.0);
        let sampled = monte_carlo_survival(model, 30_000).unwrap();
        assert!(
            (exact.death_probability - sampled.death_probability).abs() < 0.02,
            "{exact:?} {sampled:?}"
        );
        assert!(
            (exact.expected_ticks - sampled.expected_ticks).abs()
                < exact.expected_ticks * 0.08 + 2.0,
            "{exact:?} {sampled:?}"
        );
    }
    #[test]
    fn dp_matches_two_brute_force_monte_carlo_cases() {
        for model in [
            Model {
                player_hp: 3,
                npc_hp: 4,
                player_chance: 0.6,
                npc_chance: 0.4,
                player_max: 2,
                npc_max: 2,
                player_interval: 4,
                npc_interval: 4,
                npc_first_tick: 0,
            },
            Model {
                player_hp: 5,
                npc_hp: 3,
                player_chance: 0.35,
                npc_chance: 0.7,
                player_max: 3,
                npc_max: 1,
                player_interval: 3,
                npc_interval: 2,
                npc_first_tick: 1,
            },
        ] {
            let exact = solve(model, 1).unwrap();
            let sampled = monte_carlo(model);
            // 0.006 absolute probability and 0.25 tick tolerances, 200,000 deterministic trials per case.
            assert!(
                (exact.win_probability - sampled.win_probability).abs() < 0.006,
                "{exact:?} {sampled:?}"
            );
            assert!(
                (exact.expected_ticks - sampled.expected_ticks).abs() < 0.25,
                "{exact:?} {sampled:?}"
            );
        }
    }
    #[test]
    fn geometric_zero_cycles_and_tie_priority() {
        let model = Model {
            player_hp: 1,
            npc_hp: 1,
            player_chance: 1.0,
            npc_chance: 1.0,
            player_max: 1,
            npc_max: 1,
            player_interval: 4,
            npc_interval: 4,
            npc_first_tick: 1,
        };
        let outcome = solve(model, 1).unwrap();
        assert!((outcome.win_probability - 2.0 / 3.0).abs() < 1e-14);
        assert!((outcome.expected_ticks - (1.0 + 4.0 / 3.0)).abs() < 1e-14);
    }
    #[test]
    fn sequential_kills_carry_remaining_hp_and_absorb_death() {
        let model = Model {
            player_hp: 1,
            npc_hp: 1,
            player_chance: 1.0,
            npc_chance: 1.0,
            player_max: 1,
            npc_max: 1,
            player_interval: 4,
            npc_interval: 4,
            npc_first_tick: 1,
        };
        let single = solve(model, 1).unwrap();
        let triple = solve(model, 3).unwrap();
        assert!((triple.win_probability - (2.0_f64 / 3.0).powi(3)).abs() < 1e-14);
        assert!(
            (triple.expected_ticks - single.expected_ticks * (1.0 + 2.0 / 3.0 + 4.0 / 9.0)).abs()
                < 1e-14
        );
        let two_hp = solve(
            Model {
                player_hp: 2,
                ..model
            },
            2,
        )
        .unwrap();
        assert!((two_hp.win_probability - 20.0 / 27.0).abs() < 1e-14);
    }
    #[test]
    fn harmless_npc_and_retaliation_flinch_have_finite_exact_lengths() {
        let harmless = Model {
            player_hp: 1,
            npc_hp: 1,
            player_chance: 1.0,
            npc_chance: 1.0,
            player_max: 1,
            npc_max: 0,
            player_interval: 4,
            npc_interval: 4,
            npc_first_tick: 0,
        };
        let outcome = solve(harmless, 1).unwrap();
        assert_eq!(outcome.win_probability, 1.0);
        assert!((outcome.expected_ticks - 5.0).abs() < 1e-14);
        let passive = Model {
            npc_max: 1,
            npc_first_tick: 3,
            ..harmless
        };
        let (schedule, _) = events(passive).unwrap();
        assert_eq!((schedule[0].tick, schedule[0].player), (1, true));
        assert_eq!((schedule[1].tick, schedule[1].player), (3, false));
        let one_tick = Model {
            npc_interval: 1,
            npc_first_tick: 1,
            ..passive
        };
        let (schedule, _) = events(one_tick).unwrap();
        assert_eq!((schedule[0].tick, schedule[0].player), (1, true));
    }
    #[test]
    fn selected_facts_and_unsupported_classes_stay_explicit() {
        if !api::test_support::game_data_available() {
            return;
        }
        let selected = api::game_data::for_revision(client::io::ClientRevision::R289).unwrap();
        let tables = CombatTables::build(selected).unwrap();
        let weapon = Weapon {
            id: Some(1321),
            config: "bronze_scimitar".into(),
            kind: WeaponKind::Melee,
            attack_bonus: [1, 7, -2, 0, 0],
            defence_bonus: [0, 1, 0, 0, 0],
            strength_bonus: 6,
            range_bonus: 0,
            attackrate: 4,
            required_attack: 1,
            required_ranged: 1,
            damage_types: [Some(1), Some(1), Some(0), Some(1)],
            poisoned: false,
            source: "test".into(),
            wear_source: "test".into(),
        };
        validate_weapon(tables.selected(), &weapon, Style::Accurate).unwrap();
        let mut row = tables.npc(95).unwrap().clone();
        assert!(unsupported(&row, &tables, 1, &weapon, Style::Accurate).is_empty());
        assert!(!unsupported(&row, &tables, 2, &weapon, Style::Accurate).is_empty());
        row.bespoke = true;
        assert!(unsupported(&row, &tables, 1, &weapon, Style::Accurate)
            .iter()
            .any(|r| r.contains("bespoke")));
        row.bespoke = false;
        row.poison_severity = Some(5);
        assert!(unsupported(&row, &tables, 1, &weapon, Style::Accurate)
            .iter()
            .any(|r| r.contains("poison changes")));
        row.poison_severity = Some(0);
        row.strength = None;
        assert!(unsupported(&row, &tables, 1, &weapon, Style::Accurate)
            .iter()
            .any(|r| r.contains("unknown NPC maximum")));
    }
    #[test]
    fn null_weapon_is_unarmed_and_omitted_weapon_keeps_the_default() {
        let default: FightQuery =
            serde_json::from_str(r#"{"npc":"wolf","facts":"facts"}"#).unwrap();
        assert!(matches!(
            default.weapon,
            Some(Selector::Name(alias)) if alias == "bronze_scimitar"
        ));

        let unarmed: FightQuery =
            serde_json::from_str(r#"{"npc":"wolf","facts":"facts","weapon":null}"#).unwrap();
        assert!(unarmed.weapon.is_none());
    }

    #[test]
    fn unarmed_weapon_uses_the_content_crush_table_and_four_tick_interval() {
        if !api::test_support::game_data_available() {
            return;
        }
        let selected = api::game_data::for_revision(client::io::ClientRevision::R289).unwrap();
        let tables = CombatTables::build(selected).unwrap();
        let weapon = unarmed_weapon();
        assert_eq!(weapon.id, None);
        assert_eq!(weapon.attackrate, 4);
        assert_eq!(weapon.attack_bonus, [0; 5]);
        assert_eq!(weapon.strength_bonus, 0);
        assert_eq!(weapon.damage_types, [Some(2), Some(2), None, Some(2)]);
        for style in [Style::Accurate, Style::Aggressive, Style::Defensive] {
            validate_weapon(tables.selected(), &weapon, style).unwrap();
        }
        assert!(validate_weapon(tables.selected(), &weapon, Style::Controlled).is_err());
    }

    #[test]
    fn npc_names_do_not_select_an_arbitrary_variant() {
        if !api::test_support::game_data_available() {
            return;
        }
        let selected = api::game_data::for_revision(client::io::ClientRevision::R289).unwrap();
        let tables = CombatTables::build(selected).unwrap();
        let query = FightQuery {
            label: None,
            npc: Selector::Name("Skeleton".into()),
            facts: PathBuf::from("not-read"),
            weapon: default_weapon(),
            style: Style::Accurate,
            worn_items: Vec::new(),
            food: None,
            ammunition: None,
            spell: None,
            food_count: 0,
            free_slots: 28,
            candidate: None,
            npc_count: 1,
            player_initiates: false,
            sequential_kills: 1,
        };
        assert!(calculate(&query, &tables)
            .unwrap_err()
            .to_string()
            .contains("ambiguous"));
        assert_eq!(Stats::policy(1, Style::Accurate).hitpoints, 10);
        assert_eq!(Stats::policy(11, Style::Accurate).hitpoints, 11);
    }

    fn write_temp_facts(tag: &str, json: &serde_json::Value) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "seed-calc-{tag}-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, serde_json::to_vec(json).unwrap()).unwrap();
        path
    }

    fn minimal_377_facts_json(revision: i32) -> serde_json::Value {
        serde_json::json!({
            "revision": revision,
            "npcs": [
                {
                    "id": 1622,
                    "config": "slayer_rockslug",
                    "attack": 22,
                    "defence": 27,
                    "attack_bonus": 0,
                    "defence_bonus": [0, 0, 0],
                    "hitpoints": 27,
                    "strength": 27,
                    "strength_bonus": 0,
                    "attackrate": 4,
                    "source": "scripts/skill_slayer/configs/slayer_monsters.npc:1325-1347"
                },
                {
                    "id": 95,
                    "config": "wolf",
                    "attack": 50,
                    "defence": 52,
                    "attack_bonus": 0,
                    "defence_bonus": [0, 0, 0],
                    "hitpoints": 69,
                    "strength": 55,
                    "strength_bonus": 0,
                    "attackrate": 4,
                    "source": "scripts/_unpack/377/all.npc:2790-2816"
                }
            ],
            "weapons": [
                {
                    "id": 1333,
                    "config": "rune_scimitar",
                    "kind": "melee",
                    "attack_bonus": [7, 45, -2, 0, 0],
                    "defence_bonus": [0, 1, 0, 0, 0],
                    "strength_bonus": 44,
                    "range_bonus": 0,
                    "attackrate": 4,
                    "required_attack": 40,
                    "required_ranged": 1,
                    "damage_types": [1, 1, 0, 1],
                    "poisoned": false,
                    "source": "scripts/_unpack/377/all.obj:18239-18266",
                    "wear_source": "scripts/levelrequire/scripts/tier40.rs2:10"
                }
            ],
            "items": [
                {
                    "id": 1333,
                    "config": "rune_scimitar",
                    "attack_bonus": [7, 45, -2, 0, 0],
                    "defence_bonus": [0, 1, 0, 0, 0],
                    "strength_bonus": 44,
                    "range_bonus": 0,
                    "wear": {
                        "attack": 40,
                        "strength": 1,
                        "defence": 1,
                        "ranged": 1,
                        "magic": 1,
                        "quest_gated": false
                    },
                    "source": "scripts/_unpack/377/all.obj:18239-18266",
                    "wear_source": "scripts/levelrequire/scripts/tier40.rs2:10"
                }
            ],
            "foods": [
                {
                    "id": 379,
                    "alias": "lobster",
                    "source": "scripts/player/configs/consumption/consume_normal.dbrow:171-179"
                }
            ]
        })
    }

    #[test]
    fn revision_377_fight_uses_377_tables_food_and_whip_styles() {
        if !api::test_support::game_data_available() {
            return;
        }
        let tables_377 = crate::combat_tables(crate::Revision::R377).unwrap();
        let facts_path = write_temp_facts("r377-ok", &minimal_377_facts_json(377));
        let query = FightQuery {
            label: Some("r377 rockslug".into()),
            npc: Selector::Name("slayer_rockslug".into()),
            facts: facts_path.clone(),
            weapon: Some(Selector::Name("rune_scimitar".into())),
            style: Style::Accurate,
            worn_items: Vec::new(),
            food: Some(Selector::Id(379)),
            ammunition: None,
            spell: None,
            food_count: 4,
            free_slots: 28,
            candidate: None,
            npc_count: 1,
            player_initiates: false,
            sequential_kills: 1,
        };
        let result = calculate(&query, &tables_377).expect("377 rockslug fight should calculate");
        let _ = std::fs::remove_file(&facts_path);
        assert_eq!(result.status, "modelled");
        assert_eq!(result.npc_id, 1622);
        assert_eq!(result.npc, "slayer_rockslug");
        assert!(result.minimum.is_some());
        assert!(result.selected_food_count.is_some());

        // 377 abyssal whip has tab: None in weapon_styles; verify style validation uses style_bonus.
        let whip = Weapon {
            id: Some(4151),
            config: "abyssal_whip".into(),
            kind: WeaponKind::Melee,
            attack_bonus: [0, 82, 0, 0, 0],
            defence_bonus: [0, 0, 0, 0, 0],
            strength_bonus: 82,
            range_bonus: 0,
            attackrate: 4,
            required_attack: 70,
            required_ranged: 1,
            damage_types: [Some(1), None, Some(1), Some(1)],
            poisoned: false,
            source: "test".into(),
            wear_source: "test".into(),
        };
        for style in [Style::Accurate, Style::Controlled, Style::Defensive] {
            validate_weapon(tables_377.selected(), &whip, style).unwrap();
        }
        assert!(validate_weapon(tables_377.selected(), &whip, Style::Aggressive).is_err());
    }

    #[test]
    fn fight_fails_closed_on_revision_mismatch_in_both_directions() {
        if !api::test_support::game_data_available() {
            return;
        }
        let tables_289 = crate::combat_tables(crate::Revision::R289).unwrap();
        let tables_377 = crate::combat_tables(crate::Revision::R377).unwrap();
        let facts_377 = write_temp_facts("mismatch-377", &minimal_377_facts_json(377));
        let facts_289 = write_temp_facts("mismatch-289", &minimal_377_facts_json(289));
        let facts_274 = write_temp_facts("mismatch-274", &minimal_377_facts_json(274));
        let make_query = |npc: Selector, facts: PathBuf| FightQuery {
            label: None,
            npc,
            facts,
            weapon: Some(Selector::Name("rune_scimitar".into())),
            style: Style::Accurate,
            worn_items: Vec::new(),
            food: None,
            ammunition: None,
            spell: None,
            food_count: 0,
            free_slots: 28,
            candidate: None,
            npc_count: 1,
            player_initiates: false,
            sequential_kills: 1,
        };

        // 377 facts with 289 tables (shared NPC id 95) must fail closed.
        let err = calculate(
            &make_query(Selector::Id(95), facts_377.clone()),
            &tables_289,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("revision 377") && err.contains("expected revision 289"),
            "{err}"
        );

        // 377 facts with 289 tables (377-only NPC) must also report revision mismatch.
        let err = calculate(
            &make_query(Selector::Name("slayer_rockslug".into()), facts_377.clone()),
            &tables_289,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("revision 377") && err.contains("expected revision 289"),
            "{err}"
        );

        // 289 facts with 377 tables must fail closed.
        let err = calculate(
            &make_query(Selector::Id(95), facts_289.clone()),
            &tables_377,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("revision 289") && err.contains("expected revision 377"),
            "{err}"
        );

        // Unsupported revision (274) must fail closed for both 289 and 377.
        let err = calculate(
            &make_query(Selector::Id(95), facts_274.clone()),
            &tables_377,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("revision 274") && err.contains("expected revision 377"),
            "{err}"
        );
        let _ = std::fs::remove_file(&facts_377);
        let _ = std::fs::remove_file(&facts_289);
        let _ = std::fs::remove_file(&facts_274);
    }
}
