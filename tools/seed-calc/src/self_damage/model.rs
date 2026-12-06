//! Model types, guide/seed parsing, and step descriptions for the self-damage model.
use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;

use serde_json::Value;

use script::combat::tables::{CombatTables, FoodFact};

use super::{StepModelResult, ROLL_BUCKETS, ROPE_START_TILE};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreRoll {
    /// Delayed ticks from `p_delay` calls before the setup walk.
    pub delay_before_walk: u8,
    /// Teleport steps of a forced walk. Each step ends in `p_delay(0)` inside `agility_walk`
    /// (`content/scripts/skill_agility/scripts/agility.rs2:40-41`), so its tick is delayed.
    pub walk_ticks: u8,
    /// Delayed ticks from `p_delay` calls after the setup walk.
    pub delay_after_walk: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub first_attempt_before_roll: PreRoll,
    pub retry_before_roll: PreRoll,
    pub failure_before_damage: u8,
    pub after_failure: u8,
    pub after_success: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TickAccess {
    Available,
    /// The player cannot run normal timers because of a delay or modal state.
    Blocked,
}

#[derive(Clone, Copy, Debug)]
pub enum Skill {
    Agility,
    Crafting,
}

impl Skill {
    pub fn name(self) -> &'static str {
        match self {
            Self::Agility => "agility",
            Self::Crafting => "crafting",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Damage {
    Fixed(u8),
    CurrentPercentPlus { percent: u8, plus: u8 },
    BasePercentCapped { percent: u8, cap: u8 },
}

impl Damage {
    pub fn amount(self, current_hp: u8, base_hp: u8) -> u8 {
        match self {
            Self::Fixed(amount) => amount,
            Self::CurrentPercentPlus { percent, plus } => {
                ((u16::from(current_hp) * u16::from(percent)) / 100 + u16::from(plus))
                    .min(u16::from(u8::MAX)) as u8
            }
            Self::BasePercentCapped { percent, cap } => {
                ((u16::from(base_hp) * u16::from(percent)) / 100).min(u16::from(cap)) as u8
            }
        }
    }

    pub fn description(self) -> String {
        match self {
            Self::Fixed(amount) => format!("{amount} HP"),
            Self::CurrentPercentPlus { percent, plus } => {
                format!("floor(current HP * {percent} / 100) + {plus}")
            }
            Self::BasePercentCapped { percent, cap } => {
                format!("min(floor(base HP * {percent} / 100), {cap})")
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Hazard {
    pub id: &'static str,
    pub skill: Skill,
    pub level: u8,
    pub low: i32,
    pub high: i32,
    pub damage: Damage,
    pub timing: Timing,
    pub source: &'static str,
    pub timing_note: &'static str,
}

impl Hazard {
    pub fn successes_per_256(self) -> u16 {
        stat_random_successes(self.level, self.low, self.high)
    }
}

#[derive(Clone, Debug)]
pub struct BoundedStep {
    pub id: String,
    pub attempts: u8,
    pub stop: String,
    pub hazard: Hazard,
    pub entries_per_parent_pass: u8,
}

#[derive(Clone, Debug)]
pub enum Operation {
    Bounded(BoundedStep),
    SwingAcquire {
        id: String,
        restarts: u8,
        stop: String,
        swing: Hazard,
        recovery: Vec<BoundedStep>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct State {
    pub hp: u8,
    pub regen_phase: u8,
    pub food: u8,
    pub food_cooldown: u8,
}

/// States are visited in `Ord` order at every merge and every sum. Floating-point addition is
/// not associative, so a map with a per-process order (a hash map) changes the stored bits from
/// run to run. Sorting only at print would not help: the sums are built during the merge.
pub type Distribution = BTreeMap<State, f64>;

#[derive(Default)]
pub struct Run {
    pub live: Distribution,
    pub death_probability: f64,
    pub budget_stops: BTreeMap<String, f64>,
}

#[derive(Clone, Copy)]
pub struct FoodPolicy {
    pub line: u8,
    pub heal: u8,
    pub eat_delay: u8,
    pub skill_delay: u8,
}

#[derive(Clone, Copy)]
pub struct FoodFacts {
    pub policy: FoodPolicy,
    pub seed_count: u8,
}

pub(crate) fn read_json(path: &PathBuf) -> Result<Value, super::SelfDamageError> {
    let file = File::open(path)?;
    Ok(serde_json::from_reader(BufReader::new(file))?)
}

pub(crate) fn value_u8(value: Option<&Value>) -> Option<u8> {
    value
        .and_then(Value::as_u64)
        .and_then(|number| u8::try_from(number).ok())
}

pub(crate) fn seed_level(seed: &Value, name: &str) -> Result<u8, super::SelfDamageError> {
    let value = seed
        .pointer(&format!("/skills/{name}"))
        .or_else(|| seed.pointer(&format!("/stats/{name}")));
    let Some(level) = value_u8(value) else {
        return Ok(1);
    };
    if !(1..=99).contains(&level) {
        return Err(super::SelfDamageError::Input(format!(
            "seed skill {name} must be between 1 and 99"
        )));
    }
    Ok(level)
}

pub(crate) fn select_role<'a>(
    guide: &'a Value,
    requested: Option<&str>,
) -> Result<&'a Value, super::SelfDamageError> {
    let roles = guide
        .get("roles")
        .and_then(Value::as_array)
        .ok_or_else(|| super::SelfDamageError::Input("guide has no roles array".into()))?;
    if let Some(requested) = requested {
        return roles
            .iter()
            .find(|role| role.get("role").and_then(Value::as_str) == Some(requested))
            .ok_or_else(|| {
                super::SelfDamageError::Input(format!("guide has no role named {requested:?}"))
            });
    }
    if roles.len() != 1 {
        return Err(super::SelfDamageError::Input(
            "guide has multiple roles; select one with the role field".into(),
        ));
    }
    roles
        .first()
        .ok_or_else(|| super::SelfDamageError::Input("guide has no roles".into()))
}

pub(crate) fn extract_plan(
    guide: &Value,
    role: &Value,
    agility: u8,
    crafting: u8,
) -> Result<Vec<Operation>, super::SelfDamageError> {
    let sequences = role
        .get("sequences")
        .and_then(Value::as_array)
        .ok_or_else(|| super::SelfDamageError::Input("guide role has no sequences array".into()))?;
    let mut plan = Vec::new();
    for sequence in sequences {
        let steps = sequence
            .get("steps")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                super::SelfDamageError::Input("guide sequence has no steps array".into())
            })?;
        for step in steps {
            if let Some(loc) = step.pointer("/args/target/loc").and_then(Value::as_str) {
                if loc == "rockslide2_obstacle_upass" {
                    plan.push(Operation::Bounded(parse_bounded_step(
                        step,
                        rockslide_hazard(agility),
                        None,
                        1,
                    )?));
                    continue;
                }
                if loc.starts_with("mcannonrailing") {
                    plan.push(Operation::Bounded(parse_bounded_step(
                        step,
                        railing_hazard(crafting),
                        None,
                        1,
                    )?));
                    continue;
                }
            }
            if step.pointer("/args/recipe").and_then(Value::as_str) == Some("swing-and-recover") {
                plan.push(parse_swing_acquire(step, guide, agility)?);
            }
        }
    }
    Ok(plan)
}

pub(crate) fn parse_bounded_step(
    step: &Value,
    hazard: Hazard,
    restarts: Option<u8>,
    entries_per_parent_pass: u8,
) -> Result<BoundedStep, super::SelfDamageError> {
    let id = step
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| super::SelfDamageError::Input("self-damage step has no id".into()))?
        .to_owned();
    let attempts = if let Some(max_attempts) = value_u8(step.get("max_attempts")) {
        max_attempts
    } else if let Some(max_restarts) = restarts {
        max_restarts.saturating_add(1)
    } else {
        return Err(super::SelfDamageError::NotModelled(format!(
            "self-damage step {id} has no max_attempts budget"
        )));
    };
    if attempts == 0 {
        return Err(super::SelfDamageError::Input(format!(
            "self-damage step {id} has a zero attempt budget"
        )));
    }
    let stop = step
        .get("stop")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{id} exhausted after {attempts} attempts"));
    Ok(BoundedStep {
        id,
        attempts,
        stop,
        hazard,
        entries_per_parent_pass,
    })
}

pub(crate) fn parse_swing_acquire(
    parent: &Value,
    guide: &Value,
    agility: u8,
) -> Result<Operation, super::SelfDamageError> {
    let id = parent
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| super::SelfDamageError::Input("swing acquire step has no id".into()))?
        .to_owned();
    let restarts = value_u8(parent.pointer("/args/max_restarts")).ok_or_else(|| {
        super::SelfDamageError::NotModelled(format!("{id} does not declare max_restarts"))
    })?;
    let acquire = guide
        .pointer("/quest/acquire")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            super::SelfDamageError::NotModelled(format!("{id} has no quest acquire map"))
        })?;
    let recipe = acquire
        .get("swing-and-recover")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            super::SelfDamageError::NotModelled(format!("{id} has no swing-and-recover recipe"))
        })?;
    let swing = rope_swing(agility, recipe)?;
    let recovery = recovery_steps(recipe, acquire, agility)?;
    if recovery.len() != 8 {
        return Err(super::SelfDamageError::NotModelled(format!(
            "{id} recovery recipe has {} rockslides, expected the authored eight",
            recovery.len()
        )));
    }
    Ok(Operation::SwingAcquire {
        id: id.clone(),
        restarts,
        stop: format!(
            "{id} exhausted after {} attempts",
            restarts.saturating_add(1)
        ),
        swing,
        recovery,
    })
}

/// The modeled rope swing hazard for one guide recipe, rejecting unmodeled anchors or items.
fn rope_swing(agility: u8, recipe: &[Value]) -> Result<Hazard, super::SelfDamageError> {
    let swing_step = recipe
        .iter()
        .find(|step| step.get("id").and_then(Value::as_str) == Some("swing-attempt"))
        .ok_or_else(|| {
            super::SelfDamageError::NotModelled("swing recipe has no swing-attempt".into())
        })?;
    let setup_ticks = rope_setup_ticks(swing_step)?;
    let swing = rope_hazard(agility, setup_ticks);
    if swing_step.pointer("/args/item").and_then(Value::as_str) != Some("rope") {
        return Err(super::SelfDamageError::NotModelled(
            "swing-attempt does not use the modeled rope".into(),
        ));
    }
    Ok(swing)
}

/// The eight authored recovery rockslides for one swing-and-recover recipe.
fn recovery_steps(
    recipe: &[Value],
    acquire: &serde_json::Map<String, Value>,
    agility: u8,
) -> Result<Vec<BoundedStep>, super::SelfDamageError> {
    let mut recovery = Vec::new();
    for child in recipe {
        let Some(step) = recovery_step(child, acquire, agility)? else {
            continue;
        };
        recovery.push(step);
    }
    Ok(recovery)
}

/// One authored recovery rockslide step, or `None` when the child is not a recovery step.
fn recovery_step(
    child: &Value,
    acquire: &serde_json::Map<String, Value>,
    agility: u8,
) -> Result<Option<BoundedStep>, super::SelfDamageError> {
    let Some(recipe_name) = child.pointer("/args/recipe").and_then(Value::as_str) else {
        return Ok(None);
    };
    if !recipe_name.starts_with("recovery-rockslide-") {
        return Ok(None);
    }
    let child_id = child
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| super::SelfDamageError::Input("recovery step has no id".into()))?;
    let max_restarts = value_u8(child.pointer("/args/max_restarts")).ok_or_else(|| {
        super::SelfDamageError::NotModelled(format!("{child_id} has no max_restarts"))
    })?;
    let child_step = recovery_attempt(recipe_name, child_id, acquire)?;
    Ok(Some(parse_bounded_step(
        &child_step,
        rockslide_hazard(agility),
        Some(max_restarts),
        1,
    )?))
}

/// The rockslide attempt object inside one recovery recipe, re-id'd as the child step.
fn recovery_attempt(
    recipe_name: &str,
    child_id: &str,
    acquire: &serde_json::Map<String, Value>,
) -> Result<Value, super::SelfDamageError> {
    let child_recipe = acquire
        .get(recipe_name)
        .and_then(Value::as_array)
        .ok_or_else(|| {
            super::SelfDamageError::NotModelled(format!("{child_id} has no {recipe_name} recipe"))
        })?;
    let attempt = child_recipe
        .iter()
        .find(|step| {
            step.pointer("/args/target/loc").and_then(Value::as_str)
                == Some("rockslide2_obstacle_upass")
        })
        .ok_or_else(|| {
            super::SelfDamageError::NotModelled(format!(
                "{child_id} recipe has no rockslide attempt"
            ))
        })?;
    let mut fields = attempt.as_object().cloned().ok_or_else(|| {
        super::SelfDamageError::Input("rockslide attempt is not an object".into())
    })?;
    fields.insert("id".into(), Value::String(child_id.to_owned()));
    Ok(Value::Object(fields))
}

pub(crate) fn rockslide_hazard(level: u8) -> Hazard {
    Hazard {
        id: "rockslide2_obstacle_upass",
        skill: Skill::Agility,
        level,
        low: 160,
        high: 300,
        damage: Damage::Fixed(3),
        timing: Timing {
            first_attempt_before_roll: PreRoll {
                delay_before_walk: 1,
                ..PreRoll::default()
            },
            retry_before_roll: PreRoll::default(),
            failure_before_damage: 1,
            after_failure: 0,
            after_success: 3,
        },
        source: "content/scripts/quests/quest_upass/scripts/upass_obstacles.rs2:19-31",
        timing_note: "p_arrivedelay waits one tick only after movement in the current tick. Failure p_delay(0) adds 1 delayed tick before damage; success agility_exactmove movement_delay=2 calls p_delay(2), adding 3 delayed ticks.",
    }
}

fn rope_setup_ticks(swing_step: &Value) -> Result<u8, super::SelfDamageError> {
    let tile = swing_step
        .pointer("/args/anchor/tile")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            super::SelfDamageError::NotModelled("swing-attempt has no guide anchor tile".into())
        })?;
    if tile.len() != 3 || tile[2].as_i64() != Some(0) {
        return Err(super::SelfDamageError::NotModelled(
            "swing-attempt anchor is not on the modeled rope plane".into(),
        ));
    }
    let x = tile[0]
        .as_i64()
        .ok_or_else(|| super::SelfDamageError::Input("swing anchor has no x coordinate".into()))?;
    let z = tile[1]
        .as_i64()
        .ok_or_else(|| super::SelfDamageError::Input("swing anchor has no z coordinate".into()))?;
    let ticks = x
        .abs_diff(ROPE_START_TILE[0])
        .max(z.abs_diff(ROPE_START_TILE[1]));
    u8::try_from(ticks).map_err(|_| {
        super::SelfDamageError::NotModelled("rope setup walk is too long to model".into())
    })
}

pub(crate) fn rope_hazard(level: u8, setup_ticks: u8) -> Hazard {
    let (delay_before_walk, delay_after_walk) = (1, 4);
    Hazard {
        id: "swing-attempt",
        skill: Skill::Agility,
        level,
        low: 100,
        high: 410,
        damage: Damage::CurrentPercentPlus {
            percent: 15,
            plus: 1,
        },
        timing: Timing {
            first_attempt_before_roll: PreRoll {
                delay_before_walk,
                walk_ticks: setup_ticks,
                delay_after_walk,
            },
            retry_before_roll: PreRoll {
                delay_before_walk,
                walk_ticks: setup_ticks,
                delay_after_walk,
            },
            failure_before_damage: 2,
            after_failure: 0,
            after_success: 3,
        },
        source: "content/scripts/quests/quest_upass/scripts/upass_obstacles.rs2:93-128",
        timing_note: "Five p_delay ticks precede the roll, with the guide-anchor forcemove walk between the first and later delays. Each walk step is a p_delay(0) inside agility_walk (content/scripts/skill_agility/scripts/agility.rs2:38-43), so every walk tick is delayed and cannot regenerate. Failure p_delay(1) adds 2 delayed ticks before damage; success adds 3 delayed ticks.",
    }
}

fn railing_hazard(level: u8) -> Hazard {
    Hazard {
        id: "mcannonrailing",
        skill: Skill::Crafting,
        level,
        low: 60,
        high: 150,
        damage: Damage::BasePercentCapped { percent: 10, cap: 3 },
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
        source: "content/scripts/quests/quest_mcannon/scripts/locs/railings.rs2:64-92",
        timing_note: "Three p_delay(2) calls add 9 delayed ticks before each roll. Success p_delay(2) adds 3 delayed ticks; failure damages immediately.",
    }
}

/// Return the exact number of successful byte-roll values in STAT_RANDOM.
pub(crate) fn stat_random_successes(level: u8, low: i32, high: i32) -> u16 {
    let level = i32::from(level.min(99));
    let value = (low * (99 - level)) / 98 + (high * (level - 1)) / 98 + 1;
    value.clamp(0, i32::from(ROLL_BUCKETS)) as u16
}

pub(crate) fn food_facts(
    tables: &CombatTables,
    seed: &Value,
    hitpoints: u8,
) -> Result<FoodFacts, super::SelfDamageError> {
    let selected = tables.selected();
    let lobster = selected.item_by_alias("lobster").ok_or_else(|| {
        super::SelfDamageError::NotModelled(format!(
            "revision-{} selected data has no lobster item",
            selected.revision()
        ))
    })?;
    let fact = tables.food(lobster.id).ok_or_else(|| {
        super::SelfDamageError::NotModelled("lobster has no selected fixed-heal food fact".into())
    })?;
    let (heal, eat_delay, skill_delay) = lobster_food(fact)?;
    let line = script::combat::select::lines(None, i32::from(hitpoints))
        .eat
        .clamp(0, i32::from(hitpoints)) as u8;
    Ok(FoodFacts {
        policy: FoodPolicy {
            line,
            heal,
            eat_delay,
            skill_delay,
        },
        seed_count: seed_lobsters(seed),
    })
}

/// The modeled heal, eat delay, and skill delay of one lobster food fact.
fn lobster_food(fact: &FoodFact) -> Result<(u8, u8, u8), super::SelfDamageError> {
    let heal = u8::try_from(fact.heal).map_err(|_| {
        super::SelfDamageError::NotModelled("lobster heal is outside the model range".into())
    })?;
    let eat_delay = u8::try_from(
        fact.eat_delay_arg
            .ok_or_else(|| {
                super::SelfDamageError::NotModelled("lobster eat delay is unknown".into())
            })?
            .saturating_add(1),
    )
    .map_err(|_| {
        super::SelfDamageError::NotModelled("lobster eat delay is outside the model range".into())
    })?;
    let skill_delay = u8::try_from(fact.skill_delay_arg.ok_or_else(|| {
        super::SelfDamageError::NotModelled("lobster skill delay is unknown".into())
    })?)
    .map_err(|_| {
        super::SelfDamageError::NotModelled("lobster skill delay is outside the model range".into())
    })?;
    Ok((heal, eat_delay, skill_delay))
}

fn seed_lobsters(seed: &Value) -> u8 {
    let total = seed
        .get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item.get("alias").and_then(Value::as_str) == Some("lobster"))
        .filter_map(|item| value_u8(item.get("count")))
        .fold(0u16, |sum, count| sum.saturating_add(u16::from(count)));
    total.min(u16::from(u8::MAX)) as u8
}

pub(crate) fn describe_plan(plan: &[Operation]) -> Vec<StepModelResult> {
    let mut output = Vec::new();
    for operation in plan {
        match operation {
            Operation::Bounded(step) => output.push(describe_step(step)),
            Operation::SwingAcquire {
                id,
                restarts,
                swing,
                recovery,
                ..
            } => {
                output.push(StepModelResult {
                    id: format!("{id}/{}", swing.id),
                    skill: swing.skill.name().into(),
                    level: swing.level,
                    successes_per_256: swing.successes_per_256(),
                    attempts_per_entry: restarts.saturating_add(1),
                    entries_per_parent_pass: 1,
                    failure_damage: swing.damage.description(),
                    attempt_ticks: swing.timing_note.into(),
                    source: swing.source.into(),
                });
                for step in recovery {
                    output.push(describe_step(step));
                }
            }
        }
    }
    output
}

fn describe_step(step: &BoundedStep) -> StepModelResult {
    StepModelResult {
        id: step.id.clone(),
        skill: step.hazard.skill.name().into(),
        level: step.hazard.level,
        successes_per_256: step.hazard.successes_per_256(),
        attempts_per_entry: step.attempts,
        entries_per_parent_pass: step.entries_per_parent_pass,
        failure_damage: step.hazard.damage.description(),
        attempt_ticks: step.hazard.timing_note.into(),
        source: step.hazard.source.into(),
    }
}
