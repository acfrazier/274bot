use super::*;
/// GreenDragon melee in the wilderness field. Shield 1540 is worn with the
/// native fixture operation on the safe tile before hostile-field teleport;
/// this does not qualify the frozen GearEquip branch. Catalog Start baseline
/// and cycle both require worn 1540 plus real dragon combat and exact bones 536
/// or green hide 1753. Escape/bank is not this cell.
pub(crate) fn green_dragon_scenario() -> Scenario {
    combat_core_scenario(CombatCorePlan {
        name: "green_dragon",
        card: "GreenDragon",
        tele: GREEN_DRAGON_FIELD,
        radius: 22,
        food_alias: "lobster",
        food_id: LOBSTER_ID,
        food_count: GREEN_DRAGON_BASE_FOOD,
        weapon_alias: "rune_scimitar",
        weapon_id: RUNE_SCIMITAR_ID,
        extra_give: &[("antidragonbreathshield", DRAGONFIRE_SHIELD_ID, 1)],
        wear: Some((
            "wear and acknowledge Dragonfire shield before hostile-field teleport",
            DRAGONFIRE_SHIELD_ID,
        )),
        loot_empty: GREEN_DRAGON_LOOT_EMPTY,
        inject: GREEN_DRAGON_INJECT,
        complete_quest: None,
        thieving: 0,
        agility: 0,
    })
}

/// Prepared GreenDragon melee core. The strict core needs one kill, its loot
/// and further work on a second dragon; the measured first 75-HP kill alone
/// took 265 game ticks after the first Attack at 40/40/40 with the Rune scimitar,
/// which leaves the 180s gold wall no room for the rest.
pub(crate) fn green_dragon_prepared_scenario() -> Scenario {
    let mut scenario = prepared_combat_core_scenario(
        CombatCorePlan {
            name: "green_dragon_prepared",
            card: "GreenDragon",
            tele: GREEN_DRAGON_FIELD,
            radius: 22,
            food_alias: "lobster",
            food_id: LOBSTER_ID,
            food_count: GREEN_DRAGON_BASE_FOOD,
            weapon_alias: "rune_scimitar",
            weapon_id: RUNE_SCIMITAR_ID,
            extra_give: &[("antidragonbreathshield", DRAGONFIRE_SHIELD_ID, 1)],
            wear: Some((
                "wear and acknowledge Dragonfire shield before hostile-field teleport",
                DRAGONFIRE_SHIELD_ID,
            )),
            loot_empty: GREEN_DRAGON_LOOT_EMPTY,
            inject: GREEN_DRAGON_INJECT,
            complete_quest: None,
            thieving: 0,
            agility: 0,
        },
        PreparedCombatPlan {
            level: COMBAT_ATTACK_LEVEL,
            extra_give: TIER40_RUNE_ARMOUR_GIVE,
            wear: TIER40_RUNE_ARMOUR_WEAR,
        },
    );
    apply_combat_qualification_budget(
        &mut scenario,
        COMBAT_QUALIFICATION_DEADLINE,
        COMBAT_QUALIFICATION_WATCH_TICKS,
    );
    scenario
}

/// 70-stat Fire Strike seed: the prepared kit, shield, food and exact rune
/// supplies on the safe tile. A step builder so the scenario assembles steps
/// instead of seeding them inline.
fn green_dragon_mage_prepared_seed_step() -> Step {
    Step {
        name: "prepare 70-stat Fire Strike kit and shield on the safe tile",
        kind: StepKind::Perform {
            send: Box::new(|c, _| {
                cheat(
                    c,
                    &format!("setstat magic {REMAINING_COMBAT_PREPARED_LEVEL}"),
                );
                cheat(
                    c,
                    &format!("setstat defence {REMAINING_COMBAT_PREPARED_LEVEL}"),
                );
                cheat(
                    c,
                    &format!("setstat hitpoints {REMAINING_COMBAT_PREPARED_LEVEL}"),
                );
                cheat(c, "~clearinv");
                cheat(c, "give staff_of_fire 1");
                cheat(c, "give antidragonbreathshield 1");
                cheat(c, &format!("give lobster {GREEN_DRAGON_FOOD}"));
                cheat(c, &format!("give mindrune {AUTO_FIGHTER_MAGE_CASTS}"));
                cheat(c, &format!("give airrune {AUTO_FIGHTER_MAGE_AIR_RUNES}"));
                true
            }),
        },
        wait: Wait {
            arm: Proof::Stat {
                id: MAGIC_STAT,
                min: REMAINING_COMBAT_PREPARED_LEVEL,
            },
            budget_ticks: 200,
        },
    }
}

/// Prepared GreenDragon Fire Strike option. Exact AutoFighter mage rune
/// constants stay intact. No rune armour or scimitar; shield stays worn.
pub(crate) fn green_dragon_mage_prepared_scenario() -> Scenario {
    let magic_xp = Proof::StatXpGain {
        id: MAGIC_STAT,
        min: 1,
    };
    let mut steps = script_live_seed_steps();
    steps.push(green_dragon_mage_prepared_seed_step());
    for (name, arm) in [
        (
            "acknowledge prepared Defence 70 before Start",
            Proof::Stat {
                id: DEFENCE_STAT,
                min: REMAINING_COMBAT_PREPARED_LEVEL,
            },
        ),
        (
            "acknowledge prepared Hitpoints 70 before Start",
            Proof::Stat {
                id: 3,
                min: REMAINING_COMBAT_PREPARED_LEVEL,
            },
        ),
        (
            "acknowledge exact lobster 12 before Start",
            Proof::ItemId {
                id: LOBSTER_ID,
                count: GREEN_DRAGON_FOOD,
            },
        ),
        (
            "acknowledge 150 Mind runes before Start",
            Proof::ItemId {
                id: MIND_RUNE_ID,
                count: AUTO_FIGHTER_MAGE_CASTS,
            },
        ),
        (
            "acknowledge 300 Air runes before Start",
            Proof::ItemId {
                id: AIR_RUNE_ID,
                count: AUTO_FIGHTER_MAGE_AIR_RUNES,
            },
        ),
        (
            "acknowledge Staff of fire before wielding",
            Proof::ItemId {
                id: STAFF_OF_FIRE_ID,
                count: 1,
            },
        ),
        (
            "acknowledge Dragonfire shield before wearing",
            Proof::ItemId {
                id: DRAGONFIRE_SHIELD_ID,
                count: 1,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(name, arm));
    }
    for (name, id) in [
        (
            "wield and acknowledge Staff of fire before hostile-field teleport",
            STAFF_OF_FIRE_ID,
        ),
        (
            "wear and acknowledge Dragonfire shield before hostile-field teleport",
            DRAGONFIRE_SHIELD_ID,
        ),
    ] {
        steps.push(wear_combat_item_step(name, id));
    }
    steps.push(Step {
        name: "teleport into the hostile field only after preparation is acknowledged",
        kind: StepKind::Perform {
            send: Box::new(|c, _| {
                cheat(
                    c,
                    &tele_args(
                        GREEN_DRAGON_FIELD.level,
                        GREEN_DRAGON_FIELD.x,
                        GREEN_DRAGON_FIELD.z,
                    ),
                );
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: GREEN_DRAGON_FIELD.x,
                z: GREEN_DRAGON_FIELD.z,
                level: GREEN_DRAGON_FIELD.level,
                radius: 22,
            },
            budget_ticks: 200,
        },
    });
    steps.push(start_catalog_step());
    for (name, arm) in [
        (
            "watch native Fire Strike autocast become armed",
            Proof::Varp {
                id: AUTOCAST_MAGIC_VARP,
                min: AUTOCAST_ARMED_VALUE,
            },
        ),
        ("watch Magic XP from real Fire Strike combat", magic_xp),
        (
            "watch a Mind rune consumed by Fire Strike",
            Proof::ItemIdAtMost {
                id: MIND_RUNE_ID,
                count: AUTO_FIGHTER_MAGE_CASTS - 1,
            },
        ),
        (
            "watch two Air runes consumed by Fire Strike",
            Proof::ItemIdAtMost {
                id: AIR_RUNE_ID,
                count: AUTO_FIGHTER_MAGE_AIR_RUNES - 2,
            },
        ),
        (
            "watch the Dragonfire shield stay worn during mage combat",
            Proof::EquipmentId {
                id: DRAGONFIRE_SHIELD_ID,
            },
        ),
        (
            "watch a Green dragon in the wilderness field",
            Proof::NpcNameNear {
                name: "Green dragon",
                x: GREEN_DRAGON_FIELD.x,
                z: GREEN_DRAGON_FIELD.z,
                level: GREEN_DRAGON_FIELD.level,
                radius: 22,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(name, arm));
    }
    let mut scenario = Scenario {
        name: "green_dragon_mage_prepared",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: magic_xp,
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: COMBAT_QUALIFICATION_DEADLINE,
            start_script: Some("GreenDragon"),
            script_settings_inject: Some(GREEN_DRAGON_MAGE_PREPARED_INJECT),
            fixture_loadouts: combat_fixture_loadouts("GreenDragon"),
            terminal_shot: Some("green_dragon_mage_prepared"),
            nav: gold_script_nav(),
            ..Default::default()
        },
    };
    insert_setstat_drain_before_hostile_tele(&mut scenario);
    apply_combat_qualification_budget(
        &mut scenario,
        COMBAT_QUALIFICATION_DEADLINE,
        COMBAT_QUALIFICATION_WATCH_TICKS,
    );
    scenario
}

fn green_dragon_special_scenario_with_preparation(
    name: &'static str,
    preparation: Option<PreparedCombatPlan>,
) -> Scenario {
    let prepared_level = preparation.map(|prepared| prepared.level);
    let plan = CombatCorePlan {
        name,
        card: "GreenDragon",
        tele: GREEN_DRAGON_FIELD,
        radius: 22,
        food_alias: "lobster",
        food_id: LOBSTER_ID,
        food_count: GREEN_DRAGON_FOOD,
        weapon_alias: "dragon_dagger",
        weapon_id: DRAGON_DAGGER_ID,
        extra_give: &[("antidragonbreathshield", DRAGONFIRE_SHIELD_ID, 1)],
        wear: Some((
            "wear and acknowledge Dragonfire shield before hostile-field teleport",
            DRAGONFIRE_SHIELD_ID,
        )),
        loot_empty: GREEN_DRAGON_LOOT_EMPTY,
        inject: GREEN_DRAGON_SPECIAL_INJECT,
        complete_quest: Some(LOST_CITY_PREREQ),
        thieving: 0,
        agility: 0,
    };
    let mut scenario = if let Some(preparation) = preparation {
        prepared_combat_core_scenario(plan, preparation)
    } else {
        combat_core_scenario(plan)
    };
    let hostile_teleport = scenario
        .steps
        .iter()
        .position(|step| {
            step.name == "teleport into the hostile field only after preparation is acknowledged"
        })
        .expect("combat core has a hostile-field teleport");
    scenario.steps.splice(
        hostile_teleport..hostile_teleport,
        [
            Step {
                name: "prepare and acknowledge the Dragon-dagger Attack profile before Start",
                kind: StepKind::Perform {
                    send: Box::new(move |c, _| {
                        let attack = prepared_level.unwrap_or(DRAGON_DAGGER_ATTACK_LEVEL);
                        cheat(c, &format!("setstat attack {attack}"));
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::Stat {
                        id: 0,
                        min: prepared_level.unwrap_or(DRAGON_DAGGER_ATTACK_LEVEL),
                    },
                    budget_ticks: 200,
                },
            },
            wear_combat_item_step(
                "wield and acknowledge Dragon dagger before hostile-field teleport",
                DRAGON_DAGGER_ID,
            ),
            // The card only arms when `Special.energy() >= cost`, so the pool
            // has to already cover the dagger's 250 before Start; a low pool
            // must fail this acknowledgement instead of passing unarmed.
            bank_fletcher_watch(
                "acknowledge the worn dagger's special cost is covered before Start",
                Proof::Varp {
                    id: SPECIAL_ENERGY_VARP,
                    min: DRAGON_DAGGER_SPECIAL_COST,
                },
            ),
        ],
    );
    if preparation.is_some() {
        apply_combat_qualification_budget(
            &mut scenario,
            COMBAT_QUALIFICATION_DEADLINE,
            COMBAT_QUALIFICATION_WATCH_TICKS,
        );
    }
    scenario
}

pub(crate) fn green_dragon_special_scenario() -> Scenario {
    green_dragon_special_scenario_with_preparation("green_dragon_special", None)
}

pub(crate) fn green_dragon_special_prepared_scenario() -> Scenario {
    green_dragon_special_scenario_with_preparation(
        "green_dragon_special_prepared",
        Some(PreparedCombatPlan {
            level: REMAINING_COMBAT_PREPARED_LEVEL,
            extra_give: TIER40_RUNE_ARMOUR_GIVE,
            wear: TIER40_RUNE_ARMOUR_WEAR,
        }),
    )
}

fn green_dragon_potions_scenario_with_preparation(
    name: &'static str,
    preparation: Option<PreparedCombatPlan>,
) -> Scenario {
    let plan = CombatCorePlan {
        name,
        card: "GreenDragon",
        tele: GREEN_DRAGON_FIELD,
        radius: 22,
        food_alias: "lobster",
        food_id: LOBSTER_ID,
        food_count: GREEN_DRAGON_FOOD,
        weapon_alias: "rune_scimitar",
        weapon_id: RUNE_SCIMITAR_ID,
        extra_give: &[
            ("antidragonbreathshield", DRAGONFIRE_SHIELD_ID, 1),
            ("3dose2attack", SUPER_ATTACK_3_ID, 1),
            ("3dose2strength", SUPER_STRENGTH_3_ID, 1),
        ],
        wear: Some((
            "wear and acknowledge Dragonfire shield before hostile-field teleport",
            DRAGONFIRE_SHIELD_ID,
        )),
        loot_empty: GREEN_DRAGON_LOOT_EMPTY,
        inject: GREEN_DRAGON_POTIONS_INJECT,
        complete_quest: None,
        thieving: 0,
        agility: 0,
    };
    let attack_boost_min = preparation
        .as_ref()
        .map(|prep| prep.level + 1)
        .unwrap_or(COMBAT_ATTACK_LEVEL + 1);
    let mut scenario = if let Some(preparation) = preparation {
        prepared_combat_core_scenario(plan, preparation)
    } else {
        combat_core_scenario(plan)
    };
    let hostile_teleport = scenario
        .steps
        .iter()
        .position(|step| {
            step.name == "teleport into the hostile field only after preparation is acknowledged"
        })
        .expect("combat core has a hostile-field teleport");
    scenario.steps.splice(
        hostile_teleport..hostile_teleport,
        [
            bank_fletcher_watch(
                "confirm no seeded Super attack(2) flask before Start",
                Proof::ItemIdAtMost {
                    id: SUPER_ATTACK_2_ID,
                    count: 0,
                },
            ),
            bank_fletcher_watch(
                "confirm no seeded Super strength(2) flask before Start",
                Proof::ItemIdAtMost {
                    id: SUPER_STRENGTH_2_ID,
                    count: 0,
                },
            ),
        ],
    );
    let start = scenario
        .steps
        .iter()
        .position(|step| matches!(step.kind, StepKind::StartScript))
        .expect("combat core has a Start step");
    scenario.steps.splice(
        start + 1..start + 1,
        [
            bank_fletcher_watch(
                "watch the Super attack(3) dose leave the pack after Start",
                Proof::ItemIdAtMost {
                    id: SUPER_ATTACK_3_ID,
                    count: 0,
                },
            ),
            bank_fletcher_watch(
                "watch the Super attack(2) dose enter the pack after Start",
                Proof::ItemId {
                    id: SUPER_ATTACK_2_ID,
                    count: 1,
                },
            ),
            bank_fletcher_watch(
                "watch the native Super attack boost before further combat",
                Proof::Stat {
                    id: 0,
                    min: attack_boost_min,
                },
            ),
        ],
    );
    if preparation.is_some() {
        apply_combat_qualification_budget(
            &mut scenario,
            COMBAT_QUALIFICATION_DEADLINE,
            COMBAT_QUALIFICATION_WATCH_TICKS,
        );
    }
    scenario
}

pub(crate) fn green_dragon_potions_scenario() -> Scenario {
    green_dragon_potions_scenario_with_preparation("green_dragon_potions", None)
}

pub(crate) fn green_dragon_potions_prepared_scenario() -> Scenario {
    green_dragon_potions_scenario_with_preparation(
        "green_dragon_potions_prepared",
        Some(PreparedCombatPlan {
            level: REMAINING_COMBAT_PREPARED_LEVEL,
            extra_give: TIER40_RUNE_ARMOUR_GIVE,
            wear: TIER40_RUNE_ARMOUR_WEAR,
        }),
    )
}
