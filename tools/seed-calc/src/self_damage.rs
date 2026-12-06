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
mod tests {
    use super::*;

    fn test_hazard(successes: u16, damage: Damage) -> Hazard {
        Hazard {
            id: "test",
            skill: Skill::Agility,
            level: 1,
            low: 0,
            high: 0,
            damage,
            timing: Timing {
                first_attempt_before_roll: PreRoll::default(),
                retry_before_roll: PreRoll::default(),
                failure_before_damage: 0,
                after_failure: 0,
                after_success: 0,
            },
            source: "test",
            timing_note: "test",
        }
        .with_test_successes(successes)
    }

    impl Hazard {
        fn with_test_successes(mut self, successes: u16) -> Self {
            self.low = i32::from(successes) - 1;
            self.high = i32::from(successes) - 1;
            self
        }
    }

    #[test]
    fn two_step_chain_matches_hand_computed_death_and_budget_stop() {
        let first = BoundedStep {
            id: "first".into(),
            attempts: 1,
            stop: "first-stop".into(),
            hazard: test_hazard(128, Damage::Fixed(1)),
            entries_per_parent_pass: 1,
        };
        let second = BoundedStep {
            id: "second".into(),
            attempts: 1,
            stop: "second-stop".into(),
            hazard: test_hazard(128, Damage::Fixed(2)),
            entries_per_parent_pass: 1,
        };
        let run = execute(
            &[Operation::Bounded(first), Operation::Bounded(second)],
            State {
                hp: 2,
                regen_phase: 0,
                food: 0,
                food_cooldown: 0,
            },
            2,
            None,
        );

        assert!((run.death_probability - 0.25).abs() < 1e-12);
        assert!((run.budget_stops["first-stop"] - 0.5).abs() < 1e-12);
        assert!((run.live.values().sum::<f64>() - 0.25).abs() < 1e-12);
    }

    #[test]
    fn five_attempt_three_damage_rockslide_uses_the_engine_roll() {
        let success_count = stat_random_successes(1, 160, 300);
        assert_eq!(success_count, 161);
        let step = BoundedStep {
            id: "cross-rockslide-1".into(),
            attempts: 5,
            stop: "rockslide-1-attempts-exhausted".into(),
            hazard: rockslide_hazard(1),
            entries_per_parent_pass: 1,
        };
        let run = execute(
            &[Operation::Bounded(step)],
            State {
                hp: 40,
                regen_phase: 0,
                food: 0,
                food_cooldown: 0,
            },
            40,
            None,
        );
        let expected_stop = (95.0_f64 / 256.0).powi(5);
        assert_eq!(run.death_probability, 0.0);
        assert!((run.budget_stops["rockslide-1-attempts-exhausted"] - expected_stop).abs() < 1e-12);
        let state_after_four_fails = State {
            hp: 28,
            regen_phase: 8,
            food: 0,
            food_cooldown: 0,
        };
        let expected_after_four_fails = (95.0_f64 / 256.0).powi(4) * (161.0_f64 / 256.0);
        let actual_after_four_fails = run
            .live
            .get(&state_after_four_fails)
            .copied()
            .unwrap_or_default();
        assert!((actual_after_four_fails - expected_after_four_fails).abs() < 1e-12);
    }

    #[test]
    fn a_due_regen_during_the_rope_setup_walk_cannot_heal_before_the_fall() {
        // `forcemove` walks the player to the rope anchor through `agility_walk`, and every
        // walked tile ends in `p_delay(0)` (`content/scripts/skill_agility/scripts/agility.rs2:40-41`;
        // reached from `content/scripts/quests/quest_upass/scripts/upass_obstacles.rs2:102`).
        // `P_DELAY` keeps the player delayed for the following tick even with a zero argument
        // (`engine/src/engine/script/handlers/PlayerOps.ts:376-380`), and normal timers need
        // `canAccess` (`engine/src/engine/entity/Player.ts:821-831,945-955`), so no walk tick heals.
        let before_roll = PreRoll {
            delay_before_walk: 1,
            walk_ticks: 2,
            delay_after_walk: 4,
        };
        let initial = State {
            hp: 1,
            regen_phase: REGEN_TICKS - 3,
            food: 0,
            food_cooldown: 0,
        };
        let ready = advance_pre_roll(initial, before_roll, 40);
        assert_eq!(
            ready.hp, initial.hp,
            "the rope setup walk must not regenerate health"
        );
        assert_eq!(ready.regen_phase, REGEN_TICKS);

        let swing = rope_hazard(1, 2);
        assert_eq!(swing.timing.first_attempt_before_roll, before_roll);
        let run = execute(
            &[Operation::SwingAcquire {
                id: "swing-rope".into(),
                restarts: 0,
                stop: "swing-rope exhausted".into(),
                swing,
                recovery: Vec::new(),
            }],
            initial,
            40,
            None,
        );
        let miss_chance = 1.0 - f64::from(swing.successes_per_256()) / f64::from(ROLL_BUCKETS);
        assert!(
            (run.death_probability - miss_chance).abs() < 1e-12,
            "a due heal landed before the rope fall: death {} != {miss_chance}",
            run.death_probability
        );
    }

    #[test]
    fn delayed_and_modal_ticks_defer_one_due_regeneration() {
        let initial = State {
            hp: 10,
            regen_phase: 99,
            food: 0,
            food_cooldown: 0,
        };
        let blocked = advance(initial, 300, 20, TickAccess::Blocked);
        assert_eq!(blocked.hp, 10);
        assert_eq!(blocked.regen_phase, REGEN_TICKS);

        let still_blocked = advance(blocked, 1, 20, TickAccess::Blocked);
        assert_eq!(still_blocked.hp, 10);
        assert_eq!(still_blocked.regen_phase, REGEN_TICKS);

        let available = advance(still_blocked, 1, 20, TickAccess::Available);
        assert_eq!(available.hp, 11);
        assert_eq!(available.regen_phase, 0);
    }

    #[test]
    fn a_due_regen_cannot_prevent_death_after_delay_damage() {
        let mut hazard = test_hazard(0, Damage::Fixed(1));
        hazard.timing.failure_before_damage = 1;
        let step = BoundedStep {
            id: "delayed-damage".into(),
            attempts: 1,
            stop: "attempts-exhausted".into(),
            hazard,
            entries_per_parent_pass: 1,
        };
        let run = execute(
            &[Operation::Bounded(step)],
            State {
                hp: 1,
                regen_phase: REGEN_TICKS - 1,
                food: 0,
                food_cooldown: 0,
            },
            2,
            None,
        );
        assert_eq!(run.death_probability, 1.0);
    }

    #[test]
    fn current_upass_attempt_fields_control_the_modeled_budgets() {
        let mut acquire = serde_json::Map::new();
        let mut swing_recipe = vec![serde_json::json!({
            "id": "swing-attempt",
            "args": {
                "item": "rope",
                "anchor": { "tile": [2460, 9699, 0] }
            }
        })];
        for index in 1..=8 {
            let recipe_name = format!("recovery-rockslide-{index}");
            swing_recipe.push(serde_json::json!({
                "id": recipe_name.clone(),
                "args": { "recipe": recipe_name.clone(), "max_restarts": 7 }
            }));
            acquire.insert(
                recipe_name,
                serde_json::json!([{
                    "args": { "target": { "loc": "rockslide2_obstacle_upass" } }
                }]),
            );
        }
        acquire.insert(
            "swing-and-recover".into(),
            serde_json::Value::Array(swing_recipe),
        );
        let guide = serde_json::json!({ "quest": { "acquire": acquire } });
        let parent = serde_json::json!({
            "id": "swing-rope",
            "args": { "max_restarts": 11 }
        });

        let Operation::SwingAcquire {
            restarts,
            swing,
            recovery,
            ..
        } = parse_swing_acquire(&parent, &guide, 1).unwrap()
        else {
            panic!("swing recipe did not produce a swing acquire operation");
        };
        assert_eq!(restarts, 11);
        assert_eq!(swing.successes_per_256(), 101);
        assert_eq!(
            swing.timing.first_attempt_before_roll,
            PreRoll {
                delay_before_walk: 1,
                walk_ticks: 2,
                delay_after_walk: 4,
            }
        );
        assert_eq!(recovery.len(), 8);
        assert!(recovery.iter().all(|step| step.attempts == 8));

        let rockslide = serde_json::json!({
            "id": "cross-rockslide-1",
            "max_attempts": 8,
            "stop": "rockslide-1-attempts-exhausted"
        });
        let rockslide = parse_bounded_step(&rockslide, rockslide_hazard(1), None, 1).unwrap();
        assert_eq!(rockslide.attempts, 8);
        let mut altered_parent = parent;
        altered_parent["args"]["max_restarts"] = serde_json::json!(3);
        let mut altered_guide = guide;
        altered_guide["quest"]["acquire"]["swing-and-recover"][1]["args"]["max_restarts"] =
            serde_json::json!(2);
        let Operation::SwingAcquire {
            restarts, recovery, ..
        } = parse_swing_acquire(&altered_parent, &altered_guide, 1).unwrap()
        else {
            panic!("altered swing recipe did not produce a swing acquire operation");
        };
        assert_eq!(restarts, 3);
        assert_eq!(recovery[0].attempts, 3);
        assert_eq!(recovery[1].attempts, 8);

        let rockslide = serde_json::json!({
            "id": "cross-rockslide-1",
            "max_attempts": 4,
            "stop": "rockslide-1-attempts-exhausted"
        });
        let rockslide = parse_bounded_step(&rockslide, rockslide_hazard(1), None, 1).unwrap();
        assert_eq!(rockslide.attempts, 4);
    }

    #[test]
    fn level_one_crafting_matches_the_61_of_256_guide_fact() {
        assert_eq!(stat_random_successes(1, 60, 150), 61);
    }

    fn sorted_probability_bits(states: &Distribution) -> Vec<((u8, u8, u8, u8), u64)> {
        let mut rows: Vec<((u8, u8, u8, u8), u64)> = states
            .iter()
            .map(|(state, probability)| {
                (
                    (state.hp, state.regen_phase, state.food, state.food_cooldown),
                    probability.to_bits(),
                )
            })
            .collect();
        rows.sort_unstable();
        rows
    }

    fn sorted_stop_bits(stops: &BTreeMap<String, f64>) -> Vec<(String, u64)> {
        stops
            .iter()
            .map(|(name, probability)| (name.clone(), probability.to_bits()))
            .collect()
    }

    #[test]
    fn the_same_model_twice_stores_bit_identical_probabilities() {
        // The railing shape below combines a 9-tick pre-roll delay, a 3-tick success tail and a
        // food policy. Eating folds several states into one key during a merge, so a stored
        // probability is a sum of several terms. Floating-point addition is not associative, and
        // a hash map visits those source states in a per-process order.
        let railing = |index: u8| {
            Operation::Bounded(BoundedStep {
                id: format!("railing-{index}"),
                attempts: 16,
                stop: format!("railing-{index}-exhausted"),
                hazard: Hazard {
                    id: "mcannonrailing",
                    skill: Skill::Crafting,
                    level: 1,
                    low: 0,
                    high: 0,
                    damage: Damage::Fixed(3),
                    timing: Timing {
                        first_attempt_before_roll: PreRoll {
                            delay_before_walk: 9,
                            ..PreRoll::default()
                        },
                        retry_before_roll: PreRoll {
                            delay_before_walk: 9,
                            ..PreRoll::default()
                        },
                        failure_before_damage: 0,
                        after_failure: 0,
                        after_success: 3,
                    },
                    source: "test",
                    timing_note: "test",
                }
                .with_test_successes(61),
                entries_per_parent_pass: 1,
            })
        };
        let plan: Vec<Operation> = (1..=4u8).map(railing).collect();
        let policy = FoodPolicy {
            line: 20,
            heal: 12,
            eat_delay: 2,
            skill_delay: 3,
        };
        let initial = State {
            hp: 40,
            regen_phase: 0,
            food: 8,
            food_cooldown: 0,
        };

        let first = execute(&plan, initial, 40, Some(policy));
        let second = execute(&plan, initial, 40, Some(policy));

        assert_eq!(
            first.death_probability.to_bits(),
            second.death_probability.to_bits(),
            "death probability changed between two runs of the same model"
        );
        assert_eq!(
            sorted_probability_bits(&first.live),
            sorted_probability_bits(&second.live),
            "stored probabilities changed between two runs of the same model"
        );
        assert_eq!(
            sorted_stop_bits(&first.budget_stops),
            sorted_stop_bits(&second.budget_stops),
            "budget stop probabilities changed between two runs of the same model"
        );
    }
}
