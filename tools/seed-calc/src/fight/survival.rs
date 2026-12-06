//! Finite-state absorbing survival model: state expansion and value iteration.
use std::collections::HashMap;

use super::facts::FightError;
use super::report::Outcome;
use crate::food;

#[derive(Clone, Copy)]
pub struct SurvivalModel<'a> {
    pub player_hp: u8,
    pub npc_hp: u16,
    pub player_chance: f64,
    pub npc_chance: f64,
    pub player_max: u16,
    pub npc_max: u16,
    pub player_interval: u8,
    pub npc_interval: u8,
    pub npc_first_tick: u8,
    pub sequential_kills: u8,
    pub food_rule: Option<&'a food::FoodRule>,
    pub food_count: u8,
}

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
pub struct SurvivalState {
    pub player_hp: u8,
    pub npc_hp: u16,
    pub food: u8,
    pub player_wait: u16,
    pub npc_wait: u16,
    pub pending_damage: u16,
    pub pending_wait: u8,
    pub regen_wait: u16,
    pub food_wait: u16,
    pub kills_left: u8,
}

#[derive(Clone, Copy)]
struct Branch {
    state: SurvivalState,
    probability: f64,
    terminal: Option<bool>,
    ate: bool,
}

#[derive(Clone, Copy)]
pub struct RawTransition {
    pub next: Option<SurvivalState>,
    pub won: bool,
    pub probability: f64,
    pub ticks: u16,
}

struct Edge {
    next: Option<usize>,
    won: bool,
    probability: f64,
    ticks: u16,
}

struct Node {
    state: SurvivalState,
    edges: Vec<Edge>,
}

const MAX_SURVIVAL_STATES: usize = 8_000_000;
const MAX_VALUE_ITERATIONS: usize = 100_000;

fn damage_distribution(chance: f64, maximum: u16) -> Vec<(u16, f64)> {
    let positive = chance / (f64::from(maximum) + 1.0);
    std::iter::once((0, 1.0 - positive * f64::from(maximum)))
        .chain((1..=maximum).map(|damage| (damage, positive)))
        .collect()
}

pub fn spawn_next(model: SurvivalModel<'_>, state: &mut SurvivalState) {
    state.npc_hp = model.npc_hp;
    state.kills_left -= 1;
    state.pending_damage = 0;
    state.pending_wait = 0;
    state.player_wait = 0;
    state.npc_wait = u16::from(model.npc_first_tick);
}

fn next_food_delay(rule: &food::FoodRule, hp: u8, remaining: u16) -> Option<u16> {
    (0..remaining).rev().find_map(|cooldown| {
        let cooldown = u8::try_from(cooldown).ok()?;
        rule.should_eat(hp, cooldown)
            .then_some(remaining - u16::from(cooldown))
    })
}

pub fn advance(state: &mut SurvivalState, model: SurvivalModel<'_>) -> Result<u16, FightError> {
    let mut delay = state.player_wait.min(state.npc_wait).min(state.regen_wait);
    if state.pending_damage > 0 {
        delay = delay.min(u16::from(state.pending_wait));
    }
    if state.food > 0 {
        if let Some(food_delay) = model
            .food_rule
            .and_then(|rule| next_food_delay(rule, state.player_hp, state.food_wait))
        {
            delay = delay.min(food_delay);
        }
    }
    if delay == 0 || delay == u16::MAX {
        return Err(FightError::Input(
            "survival event scheduler failed to advance".into(),
        ));
    }
    state.player_wait -= delay;
    state.npc_wait -= delay;
    state.regen_wait -= delay;
    state.food_wait = state.food_wait.saturating_sub(delay);
    if state.pending_damage > 0 {
        state.pending_wait = state
            .pending_wait
            .saturating_sub(u8::try_from(delay).unwrap_or(u8::MAX));
    }
    Ok(delay)
}

pub fn expand_survival(
    original: SurvivalState,
    model: SurvivalModel<'_>,
) -> Result<Vec<RawTransition>, FightError> {
    let mut branches = vec![Branch {
        state: original,
        probability: 1.0,
        terminal: None,
        ate: false,
    }];
    apply_pending_npc_damage(&mut branches, model);
    let after_npc = npc_attack_step(branches, model);
    let after_regen = regen_step(after_npc, model);
    let after_food = food_step(after_regen, model);
    let after_player = player_attack_step(after_food, model);
    build_transitions(after_player, model)
}

/// Applies damage already queued on each branch when its delay expires.
fn apply_pending_npc_damage(branches: &mut [Branch], model: SurvivalModel<'_>) {
    for branch in branches {
        if branch.state.pending_damage == 0 || branch.state.pending_wait != 0 {
            continue;
        }
        let damage = branch.state.pending_damage;
        branch.state.pending_damage = 0;
        branch.state.pending_wait = 0;
        branch.state.npc_hp = branch.state.npc_hp.saturating_sub(damage);
        if branch.state.npc_hp == 0 {
            if branch.state.kills_left == 1 {
                branch.terminal = Some(true);
            } else {
                spawn_next(model, &mut branch.state);
            }
        }
    }
}

/// Rolls the NPC attack for each non-terminal branch whose NPC wait expired.
fn npc_attack_step(branches: Vec<Branch>, model: SurvivalModel<'_>) -> Vec<Branch> {
    let mut after_npc = Vec::new();
    for branch in branches {
        if branch.terminal.is_some() || branch.state.npc_wait != 0 {
            after_npc.push(branch);
            continue;
        }
        for (damage, probability) in damage_distribution(model.npc_chance, model.npc_max) {
            let mut next = branch;
            next.state.player_hp = next
                .state
                .player_hp
                .saturating_sub(u8::try_from(damage).unwrap_or(u8::MAX));
            next.state.npc_wait = u16::from(model.npc_interval);
            next.probability *= probability;
            if next.state.player_hp == 0 {
                next.terminal = Some(false);
            }
            after_npc.push(next);
        }
    }
    after_npc
}

/// Applies one point of regeneration when the regen timer is ready.
fn regen_step(branches: Vec<Branch>, model: SurvivalModel<'_>) -> Vec<Branch> {
    let mut after_regen = Vec::with_capacity(branches.len());
    for mut branch in branches {
        if branch.terminal.is_none() && branch.state.regen_wait == 0 {
            branch.state.player_hp = branch
                .state
                .player_hp
                .saturating_add(1)
                .min(model.player_hp);
            branch.state.regen_wait = 100;
        }
        after_regen.push(branch);
    }
    after_regen
}

/// Takes the product-backed food choice for each eligible branch.
fn food_step(branches: Vec<Branch>, model: SurvivalModel<'_>) -> Vec<Branch> {
    let mut after_food = Vec::with_capacity(branches.len());
    for mut branch in branches {
        if branch.terminal.is_none()
            && branch.state.food > 0
            && model.food_rule.is_some_and(|rule| {
                rule.should_eat(branch.state.player_hp, branch.state.food_wait as u8)
            })
        {
            let rule = model.food_rule.expect("food choice needs its rule");
            branch.state.food -= 1;
            branch.state.player_hp = branch
                .state
                .player_hp
                .saturating_add(rule.heal)
                .min(model.player_hp);
            branch.state.food_wait = u16::from(rule.eat_delay);
            branch.state.player_wait = branch
                .state
                .player_wait
                .saturating_add(u16::from(rule.skill_delay));
            branch.ate = true;
        }
        after_food.push(branch);
    }
    after_food
}

/// Rolls the player attack for each branch that did not eat and has no queued damage.
fn player_attack_step(branches: Vec<Branch>, model: SurvivalModel<'_>) -> Vec<Branch> {
    let mut after_player = Vec::new();
    for branch in branches {
        if branch.terminal.is_some() || branch.ate || branch.state.player_wait != 0 {
            after_player.push(branch);
            continue;
        }
        for (damage, probability) in damage_distribution(model.player_chance, model.player_max) {
            let mut next = branch;
            next.state.player_wait = u16::from(model.player_interval);
            if damage > 0 {
                next.state.pending_damage = damage.min(next.state.npc_hp);
                next.state.pending_wait = 1;
            }
            next.probability *= probability;
            after_player.push(next);
        }
    }
    after_player
}

/// Converts the final branch set into scheduler transitions.
fn build_transitions(
    branches: Vec<Branch>,
    model: SurvivalModel<'_>,
) -> Result<Vec<RawTransition>, FightError> {
    let mut transitions = Vec::with_capacity(branches.len());
    for mut branch in branches {
        if let Some(won) = branch.terminal {
            transitions.push(RawTransition {
                next: None,
                won,
                probability: branch.probability,
                ticks: 0,
            });
        } else {
            let ticks = advance(&mut branch.state, model)?;
            transitions.push(RawTransition {
                next: Some(branch.state),
                won: false,
                probability: branch.probability,
                ticks,
            });
        }
    }
    Ok(transitions)
}

pub fn solve_survival(model: SurvivalModel<'_>) -> Result<Outcome, FightError> {
    if model.player_interval < 2
        || model.npc_interval == 0
        || model.player_hp == 0
        || model.npc_hp == 0
        || model.sequential_kills == 0
    {
        return Err(FightError::Input(
            "invalid survival model timing or Hitpoints".into(),
        ));
    }
    if model.player_max == 0 || model.player_chance == 0.0 {
        return Err(FightError::Input(
            "player cannot deal positive damage".into(),
        ));
    }
    if model.food_count > 0 && model.food_rule.is_none() {
        return Err(FightError::Input(
            "food count has no product-backed food rule".into(),
        ));
    }
    let initial = initial_state(model);
    let (nodes, _indices) = build_state_graph(initial, model)?;
    let (wins, lengths) = value_iteration(&nodes)?;
    Ok(Outcome {
        win_probability: wins[0].clamp(0.0, 1.0),
        death_probability: (1.0 - wins[0]).clamp(0.0, 1.0),
        expected_ticks: lengths[0],
        explored_states: nodes.len(),
    })
}

fn initial_state(model: SurvivalModel<'_>) -> SurvivalState {
    SurvivalState {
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
    }
}

/// Expand every state into edges until the worklist is exhausted.
fn build_state_graph(
    initial: SurvivalState,
    model: SurvivalModel<'_>,
) -> Result<(Vec<Node>, HashMap<SurvivalState, usize>), FightError> {
    let mut nodes = vec![Node {
        state: initial,
        edges: Vec::new(),
    }];
    let mut indices = HashMap::from([(initial, 0usize)]);
    let mut cursor = 0;
    while cursor < nodes.len() {
        if nodes.len() > MAX_SURVIVAL_STATES {
            return Err(FightError::StateLimit {
                limit: MAX_SURVIVAL_STATES,
                states: nodes.len(),
            });
        }
        let transitions = expand_survival(nodes[cursor].state, model)?;
        let mut edges = Vec::with_capacity(transitions.len());
        for transition in transitions {
            let next = transition.next.map(|state| {
                if let Some(index) = indices.get(&state) {
                    *index
                } else {
                    let index = nodes.len();
                    nodes.push(Node {
                        state,
                        edges: Vec::new(),
                    });
                    indices.insert(state, index);
                    index
                }
            });
            edges.push(Edge {
                next,
                won: transition.won,
                probability: transition.probability,
                ticks: transition.ticks,
            });
        }
        nodes[cursor].edges = edges;
        cursor += 1;
    }
    Ok((nodes, indices))
}

/// Value-iterate win probability and expected length to a fixed point.
fn value_iteration(nodes: &[Node]) -> Result<(Vec<f64>, Vec<f64>), FightError> {
    let mut wins = vec![0.0; nodes.len()];
    let mut lengths = vec![0.0; nodes.len()];
    for _ in 0..MAX_VALUE_ITERATIONS {
        let mut max_win_delta: f64 = 0.0;
        let mut max_tick_delta: f64 = 0.0;
        for index in (0..nodes.len()).rev() {
            let mut win = 0.0;
            let mut ticks = 0.0;
            for edge in &nodes[index].edges {
                if let Some(next) = edge.next {
                    win += edge.probability * wins[next];
                    ticks += edge.probability * (f64::from(edge.ticks) + lengths[next]);
                } else {
                    win += edge.probability * f64::from(edge.won);
                    ticks += edge.probability * f64::from(edge.ticks);
                }
            }
            max_win_delta = max_win_delta.max((win - wins[index]).abs());
            max_tick_delta = max_tick_delta.max((ticks - lengths[index]).abs());
            wins[index] = win;
            lengths[index] = ticks;
        }
        if max_win_delta < 1e-13 && max_tick_delta < 1e-9 {
            return Ok((wins, lengths));
        }
    }
    Err(FightError::NotModelled(
        "survival state graph did not converge within 100000 value iterations".into(),
    ))
}
