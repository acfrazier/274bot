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
