use super::*;

/// The safe-tile bank seed step: legal stats, the scoped weapon, trip stock
/// rules, extra gear and the acknowledged bank stock the trip draws from. A
/// step builder so `combat_bank_scenario_with_preparation` assembles steps
/// instead of seeding them inline.
fn combat_bank_seed_step(
    food: CombatFood,
    kit: CombatKit,
    thieving: i32,
    preparation: Option<PreparedCombatPlan>,
    combat_level: i32,
) -> Step {
    let CombatFood {
        food_alias,
        food_count,
        ..
    } = food;
    let CombatKit {
        weapon_alias,
        extra_give,
        bank_alias,
        bank_food_count,
        ..
    } = kit;
    Step {
        name: "prepare melee stats, trip stock and bank stock on the safe tile before Start",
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
                cheat(c, "~clearinv");
                cheat(c, &format!("give {weapon_alias} 1"));
                // Zero-count food is a declared empty baseline, never a
                // `give`: the native `::give` handler clamps to at least
                // one (`Math.max(1, …)`), so `give cake 0` seeded the Cake
                // the ardy_fighter_bank baseline is supposed to lack.
                // Full-pack prepared cells wear their kit first, then stock
                // food below. Giving all armour plus 24/26 food in one debug
                // command batch would exceed the native 28-slot pack.
                if food_count > 0 && preparation.is_none() {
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
                if bank_food_count > 0 {
                    cheat(c, &format!("givebank {bank_alias} {bank_food_count}"));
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
/// profiles, skilling levels, trip food, extra gear, tier-40 armour, the
/// weapon carried and worn, and the empty-loot confirmations. A step-list
/// builder so `combat_bank_scenario_with_preparation` assembles steps instead
/// of acknowledging them inline.
fn combat_bank_acknowledgement_steps(
    kit: &CombatKit,
    food: CombatFood,
    thieving: i32,
    preparation: Option<PreparedCombatPlan>,
    combat_level: i32,
) -> Vec<Step> {
    let mut steps = Vec::new();
    let CombatFood {
        food_alias,
        food_id,
        food_count,
        ..
    } = food;
    for (step_name, arm) in [
        (
            "acknowledge prepared Attack profile",
            Proof::Stat {
                id: 0,
                min: combat_level,
            },
        ),
        (
            "acknowledge prepared Strength profile",
            Proof::Stat {
                id: STRENGTH_STAT,
                min: combat_level,
            },
        ),
        (
            "acknowledge prepared Hitpoints profile",
            Proof::Stat {
                id: 3,
                min: combat_level,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    if let Some(preparation) = preparation {
        steps.push(bank_fletcher_watch(
            "acknowledge prepared Defence profile",
            Proof::Stat {
                id: DEFENCE_STAT,
                min: preparation.level,
            },
        ));
    }
    if thieving > 0 {
        steps.push(bank_fletcher_watch(
            "acknowledge prepared Thieving before Start",
            Proof::Stat {
                id: THIEVING_STAT,
                min: thieving,
            },
        ));
    }
    if food_count > 0 && preparation.is_none() {
        steps.push(bank_fletcher_watch(
            "acknowledge the trip's carried food before Start",
            Proof::ItemId {
                id: food_id,
                count: food_count,
            },
        ));
    }
    for &(_, id, count) in kit.extra_give {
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
    for &id in kit.loot_empty {
        steps.push(bank_fletcher_watch(
            "confirm no seeded kill loot in pack before Start",
            Proof::ItemIdAtMost { id, count: 0 },
        ));
    }
    steps.push(bank_fletcher_watch(
        "acknowledge the weapon carried onto the safe tile",
        Proof::ItemId {
            id: kit.weapon_id,
            count: 1,
        },
    ));
    steps.push(wear_combat_item_step(
        "wield and acknowledge the weapon before the hostile-field teleport",
        kit.weapon_id,
    ));
    if let Some(preparation) = preparation {
        for &(label, id) in preparation.wear {
            steps.push(wear_combat_item_step(label, id));
        }
        if food_count > 0 {
            steps.push(Step {
                name: "stock prepared trip food after wearing the combat kit",
                kind: StepKind::Perform {
                    send: Box::new(move |c, _| {
                        cheat(c, &format!("give {food_alias} {food_count}"));
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::ItemId {
                        id: food_id,
                        count: food_count,
                    },
                    budget_ticks: 200,
                },
            });
        }
    }
    steps
}

/// The hostile-field teleport step: it only fires once the bank preparation
/// and every acknowledgement above have landed. A step builder so the
/// scenario assembles steps instead of teleporting inline.
fn combat_bank_teleport_step(site: CombatSite) -> Step {
    Step {
        name: "teleport into the hostile field only after preparation is acknowledged",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, &tele_args(site.tele.level, site.tele.x, site.tele.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: site.tele.x,
                z: site.tele.z,
                level: site.tele.level,
                radius: site.radius,
            },
            budget_ticks: 200,
        },
    }
}

pub(super) fn combat_bank_scenario_with_preparation(
    site: CombatSite,
    food: CombatFood,
    kit: CombatKit,
    thieving: i32,
    watches: &[(&'static str, Proof)],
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
    let name = site.name;
    let card = site.card;
    let acknowledgements =
        combat_bank_acknowledgement_steps(&kit, food, thieving, preparation, combat_level);
    steps.push(combat_bank_seed_step(
        food,
        kit,
        thieving,
        preparation,
        combat_level,
    ));
    steps.extend(acknowledgements);
    steps.push(combat_bank_teleport_step(site));
    steps.push(start_catalog_step());
    // Bank-first cells deliberately start with banking (no food and/or seeded
    // deposit cargo). Their ordered watches require combat after the return;
    // waiting for incidental auto-retaliation XP here gates the wrong phase.
    const COMBAT_BANK_SKIPS_PREFIGHT_XP: &[&str] = &[
        "chaos_druid_bank",
        "moss_giant_bank_start",
        "rock_crab_bank_content",
        "ardy_fighter_bank_seeded",
        "green_dragon_tele",
        "auto_fighter_food_override",
    ];
    if !COMBAT_BANK_SKIPS_PREFIGHT_XP.contains(&name) {
        steps.push(bank_fletcher_watch(
            "watch Strength XP from the selected melee style after Start",
            xp,
        ));
    }
    for (step_name, arm) in watches {
        steps.push(bank_fletcher_watch(step_name, *arm));
    }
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
            script_settings_inject: Some(kit.inject),
            fixture_loadouts: combat_fixture_loadouts(card),
            terminal_shot: Some(name),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}
