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
                        } else if !event.player && damage >= hp {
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
#[path = "fight_tests.rs"]
mod tests;
