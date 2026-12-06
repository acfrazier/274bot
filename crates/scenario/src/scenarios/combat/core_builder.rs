use super::*;

/// The safe-tile seed step: legal stats, food, ordinary weapon and extra
/// gear, plus the prepared tier-40 kit when the cell prepares. A step
/// builder so `combat_core_scenario_with_preparation` assembles steps
/// instead of seeding them inline.
fn combat_core_seed_step(
    plan: CombatCorePlan,
    preparation: Option<PreparedCombatPlan>,
    combat_level: i32,
) -> Step {
    let CombatCorePlan {
        food_alias,
        food_count,
        weapon_alias,
        extra_give,
        thieving,
        agility,
        ..
    } = plan;
    Step {
        name: "prepare melee stats, food and gear on the safe tile before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, &format!("setstat attack {combat_level}"));
                cheat(c, &format!("setstat strength {combat_level}"));
                cheat(c, &format!("setstat hitpoints {combat_level}"));
                if let Some(preparation) = preparation {
                    cheat(c, &format!("setstat defence {}", preparation.level));
                }
                if thieving > 0 {
                    cheat(c, &format!("setstat thieving {thieving}"));
                }
                if agility > 0 {
                    cheat(c, &format!("setstat agility {agility}"));
                }
                cheat(c, "~clearinv");
                cheat(c, &format!("give {weapon_alias} 1"));
                if food_count > 0 {
                    cheat(c, &format!("give {food_alias} {food_count}"));
                }
                for &(alias, _, count) in extra_give {
                    cheat(c, &format!("give {alias} {count}"));
                }
                if let Some(preparation) = preparation {
                    for &(alias, _, count) in preparation.extra_give {
                        cheat(c, &format!("give {alias} {count}"));
                    }
                }
                true
            }),
        },
        wait: Wait {
            arm: Proof::Stat {
                id: 0,
                min: combat_level,
            },
            budget_ticks: 200,
        },
    }
}

/// The pre-Start acknowledgement chain in its original order: prepared
/// profiles, skilling levels, carried food, weapon, extra gear, tier-40
/// armour, worn items and the empty-loot confirmations. A step-list builder
/// so `combat_core_scenario_with_preparation` assembles steps instead of
/// acknowledging them inline.
fn combat_core_acknowledgement_steps(
    plan: &CombatCorePlan,
    preparation: Option<PreparedCombatPlan>,
    combat_level: i32,
) -> Vec<Step> {
    let mut steps = Vec::new();
    steps.push(bank_fletcher_watch(
        "acknowledge prepared Attack profile",
        Proof::Stat {
            id: 0,
            min: combat_level,
        },
    ));
    steps.push(bank_fletcher_watch(
        "acknowledge prepared Strength profile",
        Proof::Stat {
            id: STRENGTH_STAT,
            min: combat_level,
        },
    ));
    if let Some(preparation) = preparation {
        steps.push(bank_fletcher_watch(
            "acknowledge prepared Defence profile",
            Proof::Stat {
                id: DEFENCE_STAT,
                min: preparation.level,
            },
        ));
    }
    steps.push(bank_fletcher_watch(
        "acknowledge prepared Hitpoints profile",
        Proof::Stat {
            id: 3,
            min: combat_level,
        },
    ));
    if plan.thieving > 0 {
        steps.push(bank_fletcher_watch(
            "acknowledge prepared Thieving before Start",
            Proof::Stat {
                id: THIEVING_STAT,
                min: plan.thieving,
            },
        ));
    }
    if plan.agility > 0 {
        steps.push(bank_fletcher_watch(
            "acknowledge prepared Agility before Start",
            Proof::Stat {
                id: AGILITY_STAT,
                min: plan.agility,
            },
        ));
    }
    if plan.food_count > 0 {
        steps.push(bank_fletcher_watch(
            "acknowledge prepared food in pack before Start",
            Proof::ItemId {
                id: plan.food_id,
                count: plan.food_count,
            },
        ));
    }
    steps.push(bank_fletcher_watch(
        "acknowledge prepared weapon before Start",
        Proof::ItemId {
            id: plan.weapon_id,
            count: 1,
        },
    ));
    for &(_, id, count) in plan.extra_give {
        steps.push(bank_fletcher_watch(
            "acknowledge prepared extra gear before Start",
            Proof::ItemId { id, count },
        ));
    }
    if let Some(preparation) = preparation {
        for &(_, id, count) in preparation.extra_give {
            steps.push(bank_fletcher_watch(
                "acknowledge prepared tier-40 armour before Start",
                Proof::ItemId { id, count },
            ));
        }
    }
    if let Some((label, id)) = plan.wear {
        steps.push(wear_combat_item_step(label, id));
    }
    if let Some(preparation) = preparation {
        for &(label, id) in preparation.wear {
            steps.push(wear_combat_item_step(label, id));
        }
    }
    for &id in plan.loot_empty {
        steps.push(bank_fletcher_watch(
            "confirm no seeded combat loot in pack before Start",
            Proof::ItemIdAtMost { id, count: 0 },
        ));
    }
    steps
}

/// The hostile-field teleport step: it only fires once every preparation
/// acknowledgement above has landed. A step builder so the scenario assembles
/// steps instead of teleporting inline.
fn combat_core_teleport_step(tele: WorldTile, radius: i32) -> Step {
    Step {
        name: "teleport into the hostile field only after preparation is acknowledged",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, &tele_args(tele.level, tele.x, tele.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: tele.x,
                z: tele.z,
                level: tele.level,
                radius,
            },
            budget_ticks: 200,
        },
    }
}

pub(super) fn combat_core_scenario_with_preparation(
    plan: CombatCorePlan,
    preparation: Option<PreparedCombatPlan>,
) -> Scenario {
    let xp = Proof::StatXpGain {
        id: STRENGTH_STAT,
        min: 1,
    };
    let mut steps = script_live_seed_steps();
    let combat_level = preparation
        .map(|prepared| prepared.level)
        .unwrap_or(COMBAT_ATTACK_LEVEL);
    let name = plan.name;
    let card = plan.card;
    let tele = plan.tele;
    let radius = plan.radius;
    let inject = plan.inject;
    if let Some(prereq) = plan.complete_quest {
        steps.extend(quest_prereq_steps(prereq));
    }
    let acknowledgements = combat_core_acknowledgement_steps(&plan, preparation, combat_level);
    steps.push(combat_core_seed_step(plan, preparation, combat_level));
    steps.extend(acknowledgements);
    steps.push(combat_core_teleport_step(tele, radius));
    steps.push(start_catalog_step());
    steps.push(bank_fletcher_watch(
        "watch Strength XP from the selected melee style after Start",
        xp,
    ));
    Scenario {
        name,
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: xp,
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: SCRIPT_GOLD_DEADLINE,
            start_script: Some(card),
            script_settings_inject: Some(inject),
            fixture_loadouts: combat_fixture_loadouts(card),
            terminal_shot: Some(name),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}
