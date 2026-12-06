//! Exact finite-state simulation over the parsed self-damage plan.
use std::collections::BTreeMap;

use super::model::{
    BoundedStep, Distribution, FoodPolicy, Hazard, Operation, PreRoll, Run, State, TickAccess,
};
use super::{REGEN_TICKS, ROLL_BUCKETS};

#[derive(Default)]
struct OnceBranches {
    success: Distribution,
    failure: Distribution,
    death_probability: f64,
}

/// The guide-authored swing-acquire budget and hazards simulated as one operation.
struct SwingAcquireSpec<'a> {
    restarts: u8,
    stop: &'a str,
    swing: Hazard,
    recovery: &'a [BoundedStep],
}

/// Mutable targets shared by the success and failure branches of one bounded attempt.
struct BoundedRun<'a> {
    run: &'a mut Run,
    completed: &'a mut Distribution,
    next_attempt: &'a mut Distribution,
    step: &'a BoundedStep,
    chance: f64,
    miss_chance: f64,
    base_hp: u8,
    food_policy: Option<FoodPolicy>,
}

pub fn execute(
    plan: &[Operation],
    initial: State,
    base_hp: u8,
    food_policy: Option<FoodPolicy>,
) -> Run {
    let mut distribution = Distribution::new();
    distribution.insert(initial, 1.0);
    let mut run = Run {
        live: distribution,
        ..Run::default()
    };
    for operation in plan {
        if run.live.is_empty() {
            break;
        }
        match operation {
            Operation::Bounded(step) => run_bounded(&mut run, step, base_hp, food_policy),
            Operation::SwingAcquire {
                restarts,
                stop,
                swing,
                recovery,
                ..
            } => run_swing_acquire(
                &mut run,
                SwingAcquireSpec {
                    restarts: *restarts,
                    stop,
                    swing: *swing,
                    recovery,
                },
                base_hp,
                food_policy,
            ),
        }
    }
    run
}

fn run_bounded(run: &mut Run, step: &BoundedStep, base_hp: u8, food_policy: Option<FoodPolicy>) {
    let successes = step.hazard.successes_per_256();
    let chance = f64::from(successes) / f64::from(ROLL_BUCKETS);
    let miss_chance = 1.0 - chance;
    let mut pending = std::mem::take(&mut run.live);
    let mut completed = Distribution::new();
    for attempt in 0..step.attempts {
        let mut next_attempt = Distribution::new();
        for (state, probability) in pending {
            let before = if attempt == 0 {
                step.hazard.timing.first_attempt_before_roll
            } else {
                step.hazard.timing.retry_before_roll
            };
            let ready = advance_pre_roll(state, before, base_hp);
            let mut branches = BoundedRun {
                run: &mut *run,
                completed: &mut completed,
                next_attempt: &mut next_attempt,
                step,
                chance,
                miss_chance,
                base_hp,
                food_policy,
            };
            bounded_attempt(&mut branches, ready, attempt, probability);
        }
        pending = next_attempt;
    }
    run.live = completed;
}

/// One attempt's success and failure branches over a ready state.
fn bounded_attempt(branches: &mut BoundedRun<'_>, ready: State, attempt: u8, probability: f64) {
    let success_probability = probability * branches.chance;
    if success_probability > 0.0 {
        bounded_success(branches, ready, success_probability);
    }
    let failure_probability = probability * branches.miss_chance;
    if failure_probability > 0.0 {
        bounded_failure(branches, ready, attempt, failure_probability);
    }
}

fn bounded_success(branches: &mut BoundedRun<'_>, ready: State, success_probability: f64) {
    let successful = advance(
        ready,
        u16::from(branches.step.hazard.timing.after_success),
        branches.base_hp,
        TickAccess::Blocked,
    );
    let successful = apply_due_regen(successful, branches.base_hp);
    let successful = branches
        .food_policy
        .map(|policy| eat_at_boundary(successful, policy, branches.base_hp))
        .unwrap_or(successful);
    add_state(branches.completed, successful, success_probability);
}

fn bounded_failure(
    branches: &mut BoundedRun<'_>,
    ready: State,
    attempt: u8,
    failure_probability: f64,
) {
    let before_damage = advance(
        ready,
        u16::from(branches.step.hazard.timing.failure_before_damage),
        branches.base_hp,
        TickAccess::Blocked,
    );
    let damage = branches
        .step
        .hazard
        .damage
        .amount(before_damage.hp, branches.base_hp);
    if before_damage.hp <= damage {
        branches.run.death_probability += failure_probability;
        return;
    }
    let failed = State {
        hp: before_damage.hp - damage,
        ..before_damage
    };
    let failed = advance(
        failed,
        u16::from(branches.step.hazard.timing.after_failure),
        branches.base_hp,
        TickAccess::Blocked,
    );
    let failed = apply_due_regen(failed, branches.base_hp);
    if attempt + 1 == branches.step.attempts {
        add_stop(
            &mut branches.run.budget_stops,
            &branches.step.stop,
            failure_probability,
        );
    } else {
        let failed = branches
            .food_policy
            .map(|policy| eat_at_boundary(failed, policy, branches.base_hp))
            .unwrap_or(failed);
        add_state(branches.next_attempt, failed, failure_probability);
    }
}

fn run_swing_acquire(
    run: &mut Run,
    spec: SwingAcquireSpec<'_>,
    base_hp: u8,
    food_policy: Option<FoodPolicy>,
) {
    let mut pending = std::mem::take(&mut run.live);
    let mut completed = Distribution::new();
    for pass in 0..=spec.restarts {
        if pending.is_empty() {
            break;
        }
        let branches = run_once(std::mem::take(&mut pending), spec.swing, base_hp);
        run.death_probability += branches.death_probability;
        let mut failed = branches.failure;
        let mut successful = branches.success;
        if let Some(policy) = food_policy {
            apply_food(&mut successful, policy, base_hp);
            apply_food(&mut failed, policy, base_hp);
        }
        merge_states(&mut completed, successful);

        for recovery_step in spec.recovery {
            if failed.is_empty() {
                break;
            }
            let mut child = Run {
                live: failed,
                ..Run::default()
            };
            run_bounded(&mut child, recovery_step, base_hp, food_policy);
            run.death_probability += child.death_probability;
            merge_stops(&mut run.budget_stops, child.budget_stops);
            failed = child.live;
        }

        if pass == spec.restarts {
            for (_, probability) in failed {
                add_stop(&mut run.budget_stops, spec.stop, probability);
            }
        } else {
            pending = failed;
        }
    }
    run.live = completed;
}

fn run_once(input: Distribution, hazard: Hazard, base_hp: u8) -> OnceBranches {
    let chance = f64::from(hazard.successes_per_256()) / f64::from(ROLL_BUCKETS);
    let miss_chance = 1.0 - chance;
    let mut branches = OnceBranches::default();
    for (state, probability) in input {
        let ready = advance_pre_roll(state, hazard.timing.first_attempt_before_roll, base_hp);
        let success_probability = probability * chance;
        if success_probability > 0.0 {
            let successful = advance(
                ready,
                u16::from(hazard.timing.after_success),
                base_hp,
                TickAccess::Blocked,
            );
            add_state(
                &mut branches.success,
                apply_due_regen(successful, base_hp),
                success_probability,
            );
        }
        let failure_probability = probability * miss_chance;
        if failure_probability > 0.0 {
            let before_damage = advance(
                ready,
                u16::from(hazard.timing.failure_before_damage),
                base_hp,
                TickAccess::Blocked,
            );
            let damage = hazard.damage.amount(before_damage.hp, base_hp);
            if before_damage.hp <= damage {
                branches.death_probability += failure_probability;
            } else {
                let failed = advance(
                    State {
                        hp: before_damage.hp - damage,
                        ..before_damage
                    },
                    u16::from(hazard.timing.after_failure),
                    base_hp,
                    TickAccess::Blocked,
                );
                add_state(
                    &mut branches.failure,
                    apply_due_regen(failed, base_hp),
                    failure_probability,
                );
            }
        }
    }
    branches
}

pub fn advance_pre_roll(state: State, before_roll: PreRoll, base_hp: u8) -> State {
    // Every pre-roll tick is delayed. `P_DELAY` sets `delayed` and suspends the script through
    // the following tick even with a zero argument (`engine/src/engine/script/handlers/PlayerOps.ts:376-380`),
    // and normal timers require `canAccess`, which rejects a delayed player
    // (`engine/src/engine/entity/Player.ts:821-831,945-955`).
    // A forced walk is a chain of `p_delay(0)` steps inside `agility_walk`
    // (`content/scripts/skill_agility/scripts/agility.rs2:18-43`), reached from `forcemove`
    // (`agility.rs2:125-128`, `content/scripts/quests/quest_upass/scripts/upass_obstacles.rs2:102`).
    // The resumed script delays again before timers run (`engine/src/engine/World.ts:692-704`),
    // so the walk ticks cannot regenerate health either.
    let state = advance(
        state,
        u16::from(before_roll.delay_before_walk),
        base_hp,
        TickAccess::Blocked,
    );
    let state = advance(
        state,
        u16::from(before_roll.walk_ticks),
        base_hp,
        TickAccess::Blocked,
    );
    advance(
        state,
        u16::from(before_roll.delay_after_walk),
        base_hp,
        TickAccess::Blocked,
    )
}

pub fn advance(mut state: State, ticks: u16, base_hp: u8, access: TickAccess) -> State {
    for _ in 0..ticks {
        state.food_cooldown = state.food_cooldown.saturating_sub(1);
        state.regen_phase = state.regen_phase.saturating_add(1).min(REGEN_TICKS);
        if access == TickAccess::Available {
            state = apply_due_regen(state, base_hp);
        }
    }
    state
}

fn apply_due_regen(mut state: State, base_hp: u8) -> State {
    if state.regen_phase == REGEN_TICKS {
        state.hp = state.hp.saturating_add(1).min(base_hp);
        state.regen_phase = 0;
    }
    state
}

fn eat_at_boundary(mut state: State, policy: FoodPolicy, base_hp: u8) -> State {
    while state.food > 0 && state.hp <= policy.line {
        if state.food_cooldown > 0 {
            state = advance(
                state,
                u16::from(state.food_cooldown),
                base_hp,
                TickAccess::Available,
            );
            if state.hp > policy.line {
                break;
            }
        }
        state.food -= 1;
        state.hp = state.hp.saturating_add(policy.heal).min(base_hp);
        state.food_cooldown = policy.eat_delay;
        let wait = if state.hp <= policy.line && state.food > 0 {
            policy.eat_delay.max(policy.skill_delay)
        } else {
            policy.skill_delay
        };
        state = advance(state, u16::from(wait), base_hp, TickAccess::Available);
    }
    state
}

fn apply_food(states: &mut Distribution, policy: FoodPolicy, base_hp: u8) {
    let input = std::mem::take(states);
    for (state, probability) in input {
        add_state(states, eat_at_boundary(state, policy, base_hp), probability);
    }
}

fn add_state(states: &mut Distribution, state: State, probability: f64) {
    *states.entry(state).or_default() += probability;
}

fn merge_states(target: &mut Distribution, source: Distribution) {
    for (state, probability) in source {
        add_state(target, state, probability);
    }
}

fn add_stop(stops: &mut BTreeMap<String, f64>, name: &str, probability: f64) {
    *stops.entry(name.to_owned()).or_default() += probability;
}

fn merge_stops(target: &mut BTreeMap<String, f64>, source: BTreeMap<String, f64>) {
    for (name, probability) in source {
        add_stop(target, &name, probability);
    }
}

pub fn sum_stops(stops: &BTreeMap<String, f64>) -> f64 {
    stops.values().sum()
}
