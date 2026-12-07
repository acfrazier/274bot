//! Exact finite-state model for guide steps that damage the player on failure.
use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use script::combat::tables::CombatTables;

mod model;
mod simulate;

use model::{
    describe_plan, extract_plan, food_facts, read_json, seed_level, select_role, value_u8,
    FoodFacts, Operation, Run, State,
};
use simulate::{execute, sum_stops};

#[cfg(test)]
use model::{
    parse_bounded_step, parse_swing_acquire, rockslide_hazard, rope_hazard, stat_random_successes,
    BoundedStep, Damage, Distribution, FoodPolicy, Hazard, PreRoll, Skill, TickAccess, Timing,
};
#[cfg(test)]
use simulate::{advance, advance_pre_roll};

const ROLL_BUCKETS: u16 = 256;
const REGEN_TICKS: u8 = 100;
const INVENTORY_SLOTS: u8 = 28;
const ROPE_START_TILE: [i64; 2] = [38 * 64 + 30, 151 * 64 + 35];
const DEATH_BOUND: f64 = 0.01;
const RELAXED_DEATH_BOUND: f64 = 0.05;

#[derive(Debug, Error)]
pub enum SelfDamageError {
    #[error("cannot read self-damage input: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot decode self-damage input: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Input(String),
    #[error("self-damage model unavailable: {0}")]
    NotModelled(String),
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SelfDamageQuery {
    #[serde(default)]
    pub label: Option<String>,
    pub guide: PathBuf,
    pub seed: PathBuf,
    /// Override the seed's Hitpoints level for a controlled comparison.
    #[serde(default)]
    pub hitpoints: Option<u8>,
    /// Search at most this many lobsters. The default is one full inventory.
    #[serde(default = "default_lobster_limit")]
    pub lobster_limit: u8,
    /// Required only when a guide has more than one role.
    #[serde(default)]
    pub role: Option<String>,
}

fn default_lobster_limit() -> u8 {
    INVENTORY_SLOTS
}

#[derive(Debug, Serialize)]
pub struct SelfDamageResult {
    pub label: String,
    pub guide: String,
    pub role: Option<String>,
    pub hitpoints: u8,
    pub agility: u8,
    pub crafting: u8,
    pub food_result_condition: &'static str,
    pub seed_lobsters: u8,
    pub eat_line: u8,
    pub lobster_heal: u8,
    pub no_food_death_probability: f64,
    pub no_food_budget_stop_probability: f64,
    pub minimum_lobsters: Option<u8>,
    pub accepted_death_bound: Option<f64>,
    pub death_probability_with_policy_food: f64,
    pub budget_stop_probability_with_policy_food: f64,
    pub food_search_limit: u8,
    pub budget_stops: Vec<BudgetStopResult>,
    pub steps: Vec<StepModelResult>,
    pub exact_state_recursion: bool,
    pub model_limit: String,
}

#[derive(Debug, Serialize)]
pub struct BudgetStopResult {
    pub stop: String,
    pub probability_without_food: f64,
    pub probability_with_policy_food: f64,
}

#[derive(Debug, Serialize)]
pub struct StepModelResult {
    pub id: String,
    pub skill: String,
    pub level: u8,
    pub successes_per_256: u16,
    pub attempts_per_entry: u8,
    pub entries_per_parent_pass: u8,
    pub failure_damage: String,
    pub attempt_ticks: String,
    pub source: String,
}

struct Candidate {
    count: u8,
    death_probability: f64,
    budget_stops: BTreeMap<String, f64>,
}

/// The guide's display name: the guide JSON's `id`, else the file stem, else "guide".
fn guide_name(guide: &Value, query: &SelfDamageQuery) -> String {
    if let Some(id) = guide.get("id").and_then(Value::as_str) {
        return id.to_owned();
    }
    if let Some(stem) = query.guide.file_stem().and_then(|name| name.to_str()) {
        return stem.to_owned();
    }
    "guide".to_owned()
}

/// One food-policy candidate per lobster count from zero through the search limit.
fn food_candidates(
    plan: &[Operation],
    initial: State,
    hitpoints: u8,
    food_facts: &FoodFacts,
    lobster_limit: u8,
) -> Vec<Candidate> {
    let mut candidates = Vec::with_capacity(usize::from(lobster_limit) + 1);
    for count in 0..=lobster_limit {
        let food_state = State {
            food: count,
            ..initial
        };
        let run = execute(plan, food_state, hitpoints, Some(food_facts.policy));
        candidates.push(Candidate {
            count,
            death_probability: run.death_probability,
            budget_stops: run.budget_stops,
        });
    }
    candidates
}

/// The first candidate within the strict death bound, else the relaxed bound.
fn select_candidate(candidates: &[Candidate]) -> Option<(&Candidate, f64)> {
    if let Some(candidate) = candidates
        .iter()
        .find(|candidate| candidate.death_probability <= DEATH_BOUND)
    {
        return Some((candidate, DEATH_BOUND));
    }
    candidates
        .iter()
        .find(|candidate| candidate.death_probability <= RELAXED_DEATH_BOUND)
        .map(|candidate| (candidate, RELAXED_DEATH_BOUND))
}

/// Pair each budget stop's probability without food and with policy food.
fn budget_stop_results(no_food: &Run, selected: &Candidate) -> Vec<BudgetStopResult> {
    let mut stop_names = BTreeMap::<String, (f64, f64)>::new();
    for (name, probability) in &no_food.budget_stops {
        stop_names.entry(name.clone()).or_default().0 = *probability;
    }
    for (name, probability) in &selected.budget_stops {
        stop_names.entry(name.clone()).or_default().1 = *probability;
    }
    stop_names
        .into_iter()
        .map(
            |(stop, (probability_without_food, probability_with_policy_food))| BudgetStopResult {
                stop,
                probability_without_food,
                probability_with_policy_food,
            },
        )
        .collect()
}

/// The guide/seed facts and parsed plan needed before simulation.
struct ModelInputs {
    seed: Value,
    guide_name: String,
    role_name: Option<String>,
    hitpoints: u8,
    agility: u8,
    crafting: u8,
    plan: Vec<Operation>,
}

/// The starting Hitpoints level: the query override, else the seed's stats.hitpoints.
fn starting_hitpoints(query: &SelfDamageQuery, seed: &Value) -> Result<u8, SelfDamageError> {
    let hitpoints = query
        .hitpoints
        .or_else(|| value_u8(seed.pointer("/stats/hitpoints")))
        .ok_or_else(|| {
            SelfDamageError::Input(
                "seed has no stats.hitpoints; pass hitpoints to set the starting level".into(),
            )
        })?;
    if !(1..=99).contains(&hitpoints) {
        return Err(SelfDamageError::Input(
            "Hitpoints must be between 1 and 99".into(),
        ));
    }
    Ok(hitpoints)
}

/// Read the guide and seed JSON, then resolve the role, levels, and step plan.
fn model_inputs(query: &SelfDamageQuery) -> Result<ModelInputs, SelfDamageError> {
    let guide: Value = read_json(&query.guide)?;
    let seed: Value = read_json(&query.seed)?;
    let guide_name = guide_name(&guide, query);
    let role_value = select_role(&guide, query.role.as_deref())?;
    let role_name = role_value
        .get("role")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let hitpoints = starting_hitpoints(query, &seed)?;
    let agility = seed_level(&seed, "agility")?;
    let crafting = seed_level(&seed, "crafting")?;
    let plan = extract_plan(&guide, role_value, agility, crafting)?;
    if plan.is_empty() {
        return Err(SelfDamageError::NotModelled(
            "the selected guide role has no supported self-damaging steps".into(),
        ));
    }
    Ok(ModelInputs {
        seed,
        guide_name,
        role_name,
        hitpoints,
        agility,
        crafting,
        plan,
    })
}

/// Assemble the printed result from the simulation facts.
fn build_result(
    query: &SelfDamageQuery,
    inputs: &ModelInputs,
    food_facts: &FoodFacts,
    no_food: &Run,
    selected: Option<(&Candidate, f64)>,
    selected_candidate: &Candidate,
) -> SelfDamageResult {
    SelfDamageResult {
        label: query.label.clone().unwrap_or_else(|| inputs.guide_name.clone()),
        guide: inputs.guide_name.clone(),
        role: inputs.role_name.clone(),
        hitpoints: inputs.hitpoints,
        agility: inputs.agility,
        crafting: inputs.crafting,
        seed_lobsters: food_facts.seed_count,
        food_result_condition:
            "Conditional: the live Quester does not eat during these modeled steps.",
        eat_line: food_facts.policy.line,
        lobster_heal: food_facts.policy.heal,
        no_food_death_probability: no_food.death_probability,
        no_food_budget_stop_probability: sum_stops(&no_food.budget_stops),
        minimum_lobsters: selected.map(|(candidate, _)| candidate.count),
        accepted_death_bound: selected.map(|(_, bound)| bound),
        death_probability_with_policy_food: selected_candidate.death_probability,
        budget_stop_probability_with_policy_food: sum_stops(&selected_candidate.budget_stops),
        food_search_limit: query.lobster_limit,
        budget_stops: budget_stop_results(no_food, selected_candidate),
        steps: describe_plan(&inputs.plan),
        exact_state_recursion: true,
        model_limit: "Exact for listed self-damage actions, their authored retry limits, observed p_delay and same-tick arrival delays, per-tile rope setup movement (each forcemove tile ends in p_delay(0)), and the 100-tick health_regen timer from phase zero. Delayed and modal ticks, including every p_delay(0) and rope setup walk tick, do not regenerate health; each eligible tick processes at most one overdue timer event (engine/src/engine/World.ts:687-709, engine/src/engine/entity/Player.ts:816-830,945-959, engine/src/engine/script/handlers/PlayerOps.ts:359-380). It excludes travel outside those actions, controller handoff time, unrelated guide actions, and their elapsed ticks.".into(),
    }
}

pub fn calculate(
    query: &SelfDamageQuery,
    tables: &CombatTables,
) -> Result<SelfDamageResult, SelfDamageError> {
    if query.lobster_limit > INVENTORY_SLOTS {
        return Err(SelfDamageError::Input(format!(
            "lobster_limit cannot exceed {INVENTORY_SLOTS} inventory slots"
        )));
    }
    let inputs = model_inputs(query)?;
    let food_facts = food_facts(tables, &inputs.seed, inputs.hitpoints)?;
    let initial = State {
        hp: inputs.hitpoints,
        regen_phase: 0,
        food: 0,
        food_cooldown: 0,
    };
    let no_food = execute(&inputs.plan, initial, inputs.hitpoints, None);
    let candidates = food_candidates(
        &inputs.plan,
        initial,
        inputs.hitpoints,
        &food_facts,
        query.lobster_limit,
    );
    let selected = select_candidate(&candidates);
    let selected_candidate = match selected {
        Some((candidate, _)) => candidate,
        None => candidates
            .last()
            .ok_or_else(|| SelfDamageError::Input("lobster search produced no candidate".into()))?,
    };
    Ok(build_result(
        query,
        &inputs,
        &food_facts,
        &no_food,
        selected,
        selected_candidate,
    ))
}

#[cfg(test)]
#[path = "self_damage_tests.rs"]
mod tests;
