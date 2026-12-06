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

/// Prepared GreenDragon Fire Strike option. Exact AutoFighter mage rune
/// constants stay intact. No rune armour or scimitar; shield stays worn.
pub(crate) fn green_dragon_mage_prepared_scenario() -> Scenario {
    let magic_xp = Proof::StatXpGain {
        id: MAGIC_STAT,
        min: 1,
    };
    let mut steps = script_live_seed_steps();
    steps.push(Step {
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
    });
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
fn wear_shield_before_hostile_teleport(scenario: &mut Scenario) {
    let hostile_teleport = scenario
        .steps
        .iter()
        .position(|step| {
            step.name == "teleport into the hostile field only after preparation is acknowledged"
        })
        .expect("combat bank has a hostile-field teleport");
    scenario.steps.insert(
        hostile_teleport,
        wear_combat_item_step(
            "wear and acknowledge Dragonfire shield before hostile-field teleport",
            DRAGONFIRE_SHIELD_ID,
        ),
    );
}

fn prepare_safe_empty_food_escape_before_hostile_teleport(scenario: &mut Scenario) {
    let hostile_teleport = scenario
        .steps
        .iter()
        .position(|step| {
            step.name == "teleport into the hostile field only after preparation is acknowledged"
        })
        .expect("combat bank has a hostile-field teleport");
    scenario.steps.splice(
        hostile_teleport..hostile_teleport,
        [
            bank_fletcher_watch(
                "confirm the prepared escape profile carries no food before Start",
                Proof::ItemIdAtMost {
                    id: LOBSTER_ID,
                    count: 0,
                },
            ),
            Step {
                name: "prepare and acknowledge 70 of 99 Hitpoints for the configured panic trigger",
                kind: StepKind::Perform {
                    send: Box::new(|c, _| {
                        cheat(
                            c,
                            &format!(
                                "~hit {}",
                                GREEN_DRAGON_TELE_PREPARED_LEVEL - GREEN_DRAGON_TELE_PREPARED_HP
                            ),
                        );
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::StatAtMost {
                        id: 3,
                        max: GREEN_DRAGON_TELE_PREPARED_HP,
                    },
                    budget_ticks: 200,
                },
            },
            bank_fletcher_watch(
                "confirm the prepared teleport retains 70 Hitpoints before Start",
                Proof::Stat {
                    id: 3,
                    min: GREEN_DRAGON_TELE_PREPARED_HP,
                },
            ),
        ],
    );
}

/// GreenDragon's food-gone BankRun to Edgeville at the unprepared 40-stat
/// profile: the card eats its twelve Lobsters, walks to Edgeville, restocks
/// Lobster to `foodWithdraw` 20 and walks back past the wilderness ditch.
///
/// This profile does not kill a 75-HP green dragon before its food is gone:
/// Engine A 2026-10-19 (`FIX-024/combat-bank/diagA1`, `diagA2`) measured the
/// last Lobster eaten 270 dirties after the first hit with no kill, so the
/// first trip deposits nothing. A deposit of bones or hide on this trip
/// would be a chance outcome; the prepared siblings own the earned-kill
/// deposit. The watches below follow the trip the profile always makes.
pub(crate) fn green_dragon_bank_scenario() -> Scenario {
    let mut scenario = combat_bank_scenario(
        CombatSite {
            name: "green_dragon_bank",
            card: "GreenDragon",
            tele: GREEN_DRAGON_FIELD,
            radius: 22,
        },
        CombatFood {
            food_alias: "lobster",
            food_id: LOBSTER_ID,
            food_count: GREEN_DRAGON_FOOD,
        },
        CombatKit {
            weapon_alias: "rune_scimitar",
            weapon_id: RUNE_SCIMITAR_ID,
            extra_give: &[("antidragonbreathshield", DRAGONFIRE_SHIELD_ID, 1)],
            loot_empty: GREEN_DRAGON_LOOT_EMPTY,
            inject: GREEN_DRAGON_BANK_INJECT,
            bank_alias: "lobster",
            bank_food_count: 24,
        },
        0,
        &[
            (
                "watch the carried Lobsters run out before the bank trip",
                Proof::ItemIdAtMost {
                    id: LOBSTER_ID,
                    count: 0,
                },
            ),
            (
                "watch the restock of Lobster to the card's foodWithdraw 20",
                Proof::ItemId {
                    id: LOBSTER_ID,
                    count: GREEN_DRAGON_BANK_RESTOCK,
                },
            ),
            ("watch GreenDragon close its bank", Proof::BankClosed),
            (
                "watch return to the dragon field after banking",
                Proof::ArrivedNear {
                    x: GREEN_DRAGON_FIELD.x,
                    z: GREEN_DRAGON_FIELD.z,
                    level: GREEN_DRAGON_FIELD.level,
                    radius: 22,
                },
            ),
            (
                "watch fresh Strength XP after the bank return",
                Proof::FreshStatXpGain {
                    id: STRENGTH_STAT,
                    min: 1,
                },
            ),
        ],
    );
    scenario.settings.deadline = GREEN_DRAGON_BANK_DEADLINE;
    // A death drops the pack and respawns the bot with its kept items; a
    // later restock, return and fresh XP would then pass as this trip
    // (`FIX-024/combat-bank/fixB2` died with eight Lobsters left).
    scenario.settings.fail_on_death = true;
    for step in &mut scenario.steps {
        match step.name {
            "watch the carried Lobsters run out before the bank trip" => {
                step.wait.budget_ticks = GREEN_DRAGON_BANK_FOOD_WATCH_TICKS;
            }
            "watch the restock of Lobster to the card's foodWithdraw 20"
            | "watch return to the dragon field after banking" => {
                step.wait.budget_ticks = GREEN_DRAGON_BANK_ROUTE_WATCH_TICKS;
            }
            _ => {}
        }
    }
    wear_shield_before_hostile_teleport(&mut scenario);
    scenario
}

/// Prepared earned-kill full-bank witness. The stock names `Dragon bones` and
/// `Dragonhide` are selected explicitly because the compatibility drop catalog
/// omits the hide. Twenty-six Lobsters leave two slots for that guaranteed pair;
/// exact upstream-preparation stats keep the pressure cycle inside its bound.
pub(crate) fn green_dragon_bank_prepared_scenario() -> Scenario {
    let mut scenario = remaining_prepared_combat_bank_scenario(RemainingPreparedCombatBank {
        site: CombatSite {
            name: "green_dragon_bank_prepared",
            card: "GreenDragon",
            tele: GREEN_DRAGON_FIELD,
            radius: 22,
        },
        food: CombatFood {
            food_alias: "lobster",
            food_id: LOBSTER_ID,
            food_count: GREEN_DRAGON_BANK_PREPARED_FOOD,
        },
        kit: CombatKit {
            weapon_alias: "rune_scimitar",
            weapon_id: RUNE_SCIMITAR_ID,
            extra_give: &[("antidragonbreathshield", DRAGONFIRE_SHIELD_ID, 1)],
            loot_empty: GREEN_DRAGON_LOOT_EMPTY,
            inject: GREEN_DRAGON_BANK_PREPARED_INJECT,
            bank_alias: "lobster",
            bank_food_count: 40,
        },
        prepared_level: BANK_PRESSURE_PREPARED_LEVEL,
        deadline: GREEN_DRAGON_BANK_QUALIFICATION_DEADLINE,
        watch_ticks: BANK_QUALIFICATION_WATCH_TICKS,
        watches: &[
            (
                "watch earned dragon bones or hide enter a fresh Edgeville bank",
                Proof::BankItemIdAny {
                    ids: &GREEN_DRAGON_BANK_DEPOSIT,
                    count: 1,
                },
            ),
            (
                "watch the inventory-pressure trip draw Lobster to 27",
                Proof::ItemId {
                    id: LOBSTER_ID,
                    count: GREEN_DRAGON_BANK_PREPARED_RESTOCK,
                },
            ),
            (
                "watch prepared GreenDragon close its bank",
                Proof::BankClosed,
            ),
            (
                "watch prepared return to the dragon field after banking",
                Proof::ArrivedNear {
                    x: GREEN_DRAGON_FIELD.x,
                    z: GREEN_DRAGON_FIELD.z,
                    level: GREEN_DRAGON_FIELD.level,
                    radius: 22,
                },
            ),
            (
                "watch fresh Strength XP after the prepared bank return",
                Proof::FreshStatXpGain {
                    id: STRENGTH_STAT,
                    min: 1,
                },
            ),
        ],
    });
    wear_shield_before_hostile_teleport(&mut scenario);
    insert_setstat_drain_before_hostile_tele(&mut scenario);
    scenario
}

/// Default-loot Green full cycle. Same prepared bank loadout as
/// `green_dragon_bank_prepared` (99/Rune/26+40 Lobster, no potions/clues/
/// burial/special/teleport) but the `loot` inject is omitted so the generated
/// source default must earn both guaranteed drops. No seeded cargo counts.
pub(crate) fn green_dragon_bank_default_prepared_scenario() -> Scenario {
    let mut scenario = remaining_prepared_combat_bank_scenario(RemainingPreparedCombatBank {
        site: CombatSite {
            name: "green_dragon_bank_default_prepared",
            card: "GreenDragon",
            tele: GREEN_DRAGON_FIELD,
            radius: 22,
        },
        food: CombatFood {
            food_alias: "lobster",
            food_id: LOBSTER_ID,
            food_count: GREEN_DRAGON_BANK_PREPARED_FOOD,
        },
        kit: CombatKit {
            weapon_alias: "rune_scimitar",
            weapon_id: RUNE_SCIMITAR_ID,
            extra_give: &[("antidragonbreathshield", DRAGONFIRE_SHIELD_ID, 1)],
            loot_empty: GREEN_DRAGON_LOOT_EMPTY,
            inject: GREEN_DRAGON_BANK_DEFAULT_PREPARED_INJECT,
            bank_alias: "lobster",
            bank_food_count: 40,
        },
        prepared_level: BANK_PRESSURE_PREPARED_LEVEL,
        deadline: GREEN_DRAGON_BANK_DEFAULT_PREPARED_QUALIFICATION_DEADLINE,
        watch_ticks: GREEN_DRAGON_BANK_DEFAULT_PREPARED_QUALIFICATION_WATCH_TICKS,
        watches: &[
            (
                "watch earned Dragon bones in pack after the selected defeat",
                Proof::ItemId {
                    id: DRAGON_BONES_ID,
                    count: 1,
                },
            ),
            (
                "watch earned Dragonhide in pack after the selected defeat",
                Proof::ItemId {
                    id: GREEN_DRAGONHIDE_ID,
                    count: 1,
                },
            ),
            (
                "watch earned Dragonhide enter a fresh Edgeville bank",
                Proof::BankItemId {
                    id: GREEN_DRAGONHIDE_ID,
                    count: 1,
                },
            ),
            (
                "watch the inventory-pressure trip draw Lobster to 27",
                Proof::ItemId {
                    id: LOBSTER_ID,
                    count: GREEN_DRAGON_BANK_PREPARED_RESTOCK,
                },
            ),
            (
                "watch default-loot GreenDragon close its bank",
                Proof::BankClosed,
            ),
            (
                "watch prepared return to the dragon field after banking",
                Proof::ArrivedNear {
                    x: GREEN_DRAGON_FIELD.x,
                    z: GREEN_DRAGON_FIELD.z,
                    level: GREEN_DRAGON_FIELD.level,
                    radius: 22,
                },
            ),
            (
                "watch fresh Strength XP after the prepared bank return",
                Proof::FreshStatXpGain {
                    id: STRENGTH_STAT,
                    min: 1,
                },
            ),
        ],
    });
    wear_shield_before_hostile_teleport(&mut scenario);
    insert_setstat_drain_before_hostile_tele(&mut scenario);
    scenario
}

/// `escape=Teleport to Varrock`: Magic XP and a Varrock land, then the
/// Edgeville booth restock and a return past the ditch. A south-walk flee
/// without the teleport fails this cell. The pinned `escapeNeeded`
/// (`GreenDragonLogic.ts:92-97`) only selects `Escape` when foodless *and*
/// below `panicHp` away from the bank, so this is the prepared fixture:
/// no carried food, the max-stat profile at a safe 70/99 HP, and
/// `panicHp=98`. Seeding 12 Lobsters at the default `panicHp=30` left
/// the teleport leg unreachable (the bot was still eating through its
/// food when the Magic XP watch expired, and empty food above 30% HP
/// selects `BankRun`, not `Escape`).
pub(crate) fn green_dragon_tele_scenario() -> Scenario {
    let mut scenario = remaining_prepared_combat_bank_scenario(RemainingPreparedCombatBank {
        site: CombatSite {
            name: "green_dragon_tele",
            card: "GreenDragon",
            tele: GREEN_DRAGON_FIELD,
            radius: 22,
        },
        food: CombatFood {
            food_alias: "lobster",
            food_id: LOBSTER_ID,
            food_count: 0,
        },
        kit: CombatKit {
            weapon_alias: "rune_scimitar",
            weapon_id: RUNE_SCIMITAR_ID,
            extra_give: &[
                ("antidragonbreathshield", DRAGONFIRE_SHIELD_ID, 1),
                ("lawrune", LAW_RUNE_ID, VARROCK_TELE_LAW),
                ("airrune", AIR_RUNE_ID, VARROCK_TELE_AIR),
                ("firerune", FIRE_RUNE_ID, VARROCK_TELE_FIRE),
            ],
            loot_empty: GREEN_DRAGON_LOOT_EMPTY,
            inject: GREEN_DRAGON_TELE_PREPARED_INJECT,
            bank_alias: "lobster",
            bank_food_count: 40,
        },
        prepared_level: GREEN_DRAGON_TELE_PREPARED_LEVEL,
        deadline: GREEN_DRAGON_TELE_QUALIFICATION_DEADLINE,
        watch_ticks: GREEN_DRAGON_TELE_QUALIFICATION_WATCH_TICKS,
        watches: &[
            (
                "watch Magic XP from the Varrock teleport after Start",
                Proof::StatXpGain {
                    id: MAGIC_STAT,
                    min: 1,
                },
            ),
            (
                "watch the Varrock teleport land, not a queued button",
                Proof::ArrivedNear {
                    x: VARROCK_TELE_LAND.x,
                    z: VARROCK_TELE_LAND.z,
                    level: VARROCK_TELE_LAND.level,
                    radius: 8,
                },
            ),
            (
                "watch the restock of Lobster to the card's foodWithdraw 20",
                Proof::ItemId {
                    id: LOBSTER_ID,
                    count: GREEN_DRAGON_BANK_RESTOCK,
                },
            ),
            (
                "watch GreenDragon close its bank after the teleport",
                Proof::BankClosed,
            ),
            (
                "watch return to the dragon field after banking",
                Proof::ArrivedNear {
                    x: GREEN_DRAGON_FIELD.x,
                    z: GREEN_DRAGON_FIELD.z,
                    level: GREEN_DRAGON_FIELD.level,
                    radius: 22,
                },
            ),
            (
                "watch fresh Strength XP after the bank return",
                Proof::FreshStatXpGain {
                    id: STRENGTH_STAT,
                    min: 1,
                },
            ),
        ],
    });
    wear_shield_before_hostile_teleport(&mut scenario);
    let hostile_teleport = scenario
        .steps
        .iter()
        .position(|step| {
            step.name == "teleport into the hostile field only after preparation is acknowledged"
        })
        .expect("combat bank has a hostile-field teleport");
    scenario.steps.insert(
        hostile_teleport,
        Step {
            name: "prepare and acknowledge Magic 25 for Varrock teleport before Start",
            kind: StepKind::Perform {
                send: Box::new(|c, _| {
                    cheat(c, &format!("setstat magic {VARROCK_TELE_MAGIC}"));
                    true
                }),
            },
            wait: Wait {
                arm: Proof::Stat {
                    id: MAGIC_STAT,
                    min: VARROCK_TELE_MAGIC,
                },
                budget_ticks: 200,
            },
        },
    );
    insert_setstat_drain_before_hostile_tele(&mut scenario);
    prepare_safe_empty_food_escape_before_hostile_teleport(&mut scenario);
    scenario
}

const GREEN_DRAGON_BANK_PREPARED_FOOD: i32 = 26;
const GREEN_DRAGON_BANK_PREPARED_RESTOCK: i32 = 27;
/// Whole-cell cap for `green_dragon_bank_prepared`. Completed passes 539.5 and
/// 539.7 s (`NIGHTLY-QUAL-1025/report.md`, cell 2) and 556.543, 542.680 and
/// 546.270 s (`NIGHTLY-QUAL-1025/deadlines/report.md`): slowest completed pass
/// plus 20 %, rounded up (556.543 x 1.2 = 667.85 -> 668 s). A failed run is
/// censored and does not size it; the 1500-tick watches are unchanged.
const GREEN_DRAGON_BANK_QUALIFICATION_DEADLINE: Duration = Duration::from_secs(668);
/// Whole-cell wall deadline for the default-loot bank cell. Measured live on
/// Engine A at the 289 engine's 600 ms game tick: six passes (three lifted
/// measurement runs, then three at the interim 1641 s deadline) at 1093.660 s
/// (1677 game ticks), 570.909 s (869), 571.446 s (871), 1044.705 s (1597),
/// 552.207 s (839) and 1610.792 s (2475). The largest is 1610.792 s; the
/// deadline is that plus 50% headroom, rounded up to a whole second
/// (2416.19 s -> 2417 s). The per-step 1800-game-tick budgets are unchanged.
pub(crate) const GREEN_DRAGON_BANK_DEFAULT_PREPARED_QUALIFICATION_DEADLINE: Duration =
    Duration::from_secs(2417);
const GREEN_DRAGON_BANK_DEFAULT_PREPARED_QUALIFICATION_WATCH_TICKS: u32 = 1800;
/// The measured GreenDragon teleport/Edgeville/return path predicts 475.2s
/// including fresh post-return XP and route margin.
const GREEN_DRAGON_TELE_QUALIFICATION_DEADLINE: Duration = Duration::from_secs(480);
const GREEN_DRAGON_TELE_QUALIFICATION_WATCH_TICKS: u32 = 1200;
/// The pinned GreenDragon source only enters `Escape` when it is both foodless
/// and below `panicHp`. At 70/99 HP and a configured 98% threshold the branch
/// is deterministic while retaining enough absolute health for the south run.
const GREEN_DRAGON_TELE_PREPARED_LEVEL: i32 = 99;
const GREEN_DRAGON_TELE_PREPARED_HP: i32 = 70;
const GREEN_DRAGON_TELE_PANIC_PERCENT: i32 = 98;
pub(crate) const DRAGONFIRE_SHIELD_ID: i32 = 1540;
const DRAGON_DAGGER_ID: i32 = 1215;
const DRAGON_DAGGER_ATTACK_LEVEL: i32 = 60;
const SPECIAL_ENERGY_VARP: i32 = 300;
const DRAGON_DAGGER_SPECIAL_COST: i32 = 250;
const SUPER_ATTACK_3_ID: i32 = 145;
const SUPER_ATTACK_2_ID: i32 = 147;
const SUPER_STRENGTH_3_ID: i32 = 157;
const SUPER_STRENGTH_2_ID: i32 = 159;
pub(crate) const DRAGON_BONES_ID: i32 = 536;
const NOTED_DRAGON_BONES_ID: i32 = 537;
pub(crate) const GREEN_DRAGONHIDE_ID: i32 = 1753;
const NOTED_GREEN_DRAGONHIDE_ID: i32 = 1754;
const GREEN_DRAGON_FIELD: WorldTile = WorldTile {
    x: 3096,
    z: 3814,
    level: 0,
};
pub(crate) const VARROCK_TELE_LAND: WorldTile = WorldTile {
    x: 3213,
    z: 3424,
    level: 0,
};
pub(crate) const FIRE_RUNE_ID: i32 = 554;
pub(crate) const VARROCK_TELE_MAGIC: i32 = 25;
const VARROCK_TELE_LAW: i32 = 3;
const VARROCK_TELE_AIR: i32 = 9;
const VARROCK_TELE_FIRE: i32 = 3;
const GREEN_DRAGON_BANK_RESTOCK: i32 = 20;
/// Food-leg cap in observed game ticks (one per `PLAYER_INFO`). Engine A
/// 2026-10-19 measured 270 (`FIX-024/combat-bank/diagA2`) and 208 (`fixB1`)
/// old dirty snapshots; `diagA1` ate nine of twelve in its first 150 dirty
/// snapshots. The current 400-game-tick cap allows 240s at 600ms per game tick.
const GREEN_DRAGON_BANK_FOOD_WATCH_TICKS: u32 = 400;
/// Each foot leg between the field `(3096, 3814)` and the Edgeville booth
/// `(3096, 3494)` is 320 Chebyshev tiles. The old bank-cell calibration
/// predicted 1.25 dirty snapshots per tile plus the 7.5-snapshot booth
/// component (`rock_crab.rs`), or 407.5 old dirty snapshots. The old receipts
/// measured 220 and 246 to restock, about 325 and 330 back (`diagA2`, `fixB1`;
/// the card runs part of each leg). This numeric cap now means 420 game ticks
/// (252s at 600ms per game tick) per route arm.
const GREEN_DRAGON_BANK_ROUTE_WATCH_TICKS: u32 = 420;
/// The prior estimate used two 320-tile walks (384s), food (45–60s) and
/// seed/Start (~20s), about 464s total. The fixed 540s wall remains separate
/// from the per-arm game-tick caps; it can pre-empt them if several arms run
/// long. No live evidence justifies raising the whole-scenario deadline.
pub(crate) const GREEN_DRAGON_BANK_DEADLINE: Duration = Duration::from_secs(540);
const GREEN_DRAGON_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon food"),
    },
    ScriptSettingInject {
        id: "combatStyle",
        value: ScriptInjectValue::Str("melee"),
    },
    ScriptSettingInject {
        id: "meleeStyle",
        value: ScriptInjectValue::Str("strength"),
    },
    ScriptSettingInject {
        id: "useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "usePotions",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "escape",
        value: ScriptInjectValue::Str("Flee to bank"),
    },
    ScriptSettingInject {
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "buryBones",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "weapon",
        value: ScriptInjectValue::Str("Rune scimitar"),
    },
    ScriptSettingInject {
        id: "shield",
        value: ScriptInjectValue::Str("Dragonfire shield"),
    },
];
const GREEN_DRAGON_MAGE_PREPARED_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon trip food"),
    },
    ScriptSettingInject {
        id: "combatStyle",
        value: ScriptInjectValue::Str("mage"),
    },
    ScriptSettingInject {
        id: "spell",
        value: ScriptInjectValue::Str("Fire Strike"),
    },
    ScriptSettingInject {
        id: "staff",
        value: ScriptInjectValue::Str("Staff of fire"),
    },
    ScriptSettingInject {
        id: "runesWithdraw",
        value: ScriptInjectValue::Num(AUTO_FIGHTER_MAGE_CASTS as f64),
    },
    ScriptSettingInject {
        id: "useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "usePotions",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "escape",
        value: ScriptInjectValue::Str("Flee to bank"),
    },
    ScriptSettingInject {
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "buryBones",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "shield",
        value: ScriptInjectValue::Str("Dragonfire shield"),
    },
];
const GREEN_DRAGON_SPECIAL_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon trip food"),
    },
    ScriptSettingInject {
        id: "combatStyle",
        value: ScriptInjectValue::Str("melee"),
    },
    ScriptSettingInject {
        id: "meleeStyle",
        value: ScriptInjectValue::Str("strength"),
    },
    ScriptSettingInject {
        id: "useSpecial",
        value: ScriptInjectValue::Bool(true),
    },
    ScriptSettingInject {
        id: "usePotions",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "escape",
        value: ScriptInjectValue::Str("Flee to bank"),
    },
    ScriptSettingInject {
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "buryBones",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "weapon",
        value: ScriptInjectValue::Str("Dragon dagger"),
    },
    ScriptSettingInject {
        id: "shield",
        value: ScriptInjectValue::Str("Dragonfire shield"),
    },
];
const GREEN_DRAGON_POTIONS_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon trip food"),
    },
    ScriptSettingInject {
        id: "combatStyle",
        value: ScriptInjectValue::Str("melee"),
    },
    ScriptSettingInject {
        id: "meleeStyle",
        value: ScriptInjectValue::Str("strength"),
    },
    ScriptSettingInject {
        id: "useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "usePotions",
        value: ScriptInjectValue::Bool(true),
    },
    ScriptSettingInject {
        id: "escape",
        value: ScriptInjectValue::Str("Flee to bank"),
    },
    ScriptSettingInject {
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "buryBones",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "weapon",
        value: ScriptInjectValue::Str("Rune scimitar"),
    },
    ScriptSettingInject {
        id: "shield",
        value: ScriptInjectValue::Str("Dragonfire shield"),
    },
];
const GREEN_DRAGON_TELE_PREPARED_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon trip food"),
    },
    ScriptSettingInject {
        id: "combatStyle",
        value: ScriptInjectValue::Str("melee"),
    },
    ScriptSettingInject {
        id: "meleeStyle",
        value: ScriptInjectValue::Str("strength"),
    },
    ScriptSettingInject {
        id: "useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "usePotions",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "escape",
        value: ScriptInjectValue::Str("Teleport to Varrock"),
    },
    ScriptSettingInject {
        id: "foodWithdraw",
        value: ScriptInjectValue::Num(GREEN_DRAGON_BANK_RESTOCK as f64),
    },
    ScriptSettingInject {
        id: "panicHp",
        value: ScriptInjectValue::Num(GREEN_DRAGON_TELE_PANIC_PERCENT as f64),
    },
    ScriptSettingInject {
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "buryBones",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "weapon",
        value: ScriptInjectValue::Str("Rune scimitar"),
    },
    ScriptSettingInject {
        id: "shield",
        value: ScriptInjectValue::Str("Dragonfire shield"),
    },
];
const GREEN_DRAGON_LOOT_EMPTY: &[i32] = &[
    DRAGON_BONES_ID,
    NOTED_DRAGON_BONES_ID,
    GREEN_DRAGONHIDE_ID,
    NOTED_GREEN_DRAGONHIDE_ID,
];
/// Lost City Of Zanaris (`quest_names_enum` 34, journal row `[zanaris]`):
/// `levelrequire_zanaris_quest_attack(60, last_slot)` gates
/// `opheld2 dragon_dagger` (`content/scripts/levelrequire/scripts/tier60.rs2`,
/// `content/scripts/levelrequire/scripts/levelrequire.rs2`).
pub(crate) const LOST_CITY_PREREQ: NativeQuestPrereq = NativeQuestPrereq {
    dialog: "Lost City",
    acknowledgement: Proof::QuestDone { name: "Lost City" },
};
const GREEN_DRAGON_BANK_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon trip food"),
    },
    ScriptSettingInject {
        id: "combatStyle",
        value: ScriptInjectValue::Str("melee"),
    },
    ScriptSettingInject {
        id: "meleeStyle",
        value: ScriptInjectValue::Str("strength"),
    },
    ScriptSettingInject {
        id: "useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "usePotions",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "escape",
        value: ScriptInjectValue::Str("Flee to bank"),
    },
    ScriptSettingInject {
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "buryBones",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "weapon",
        value: ScriptInjectValue::Str("Rune scimitar"),
    },
    ScriptSettingInject {
        id: "shield",
        value: ScriptInjectValue::Str("Dragonfire shield"),
    },
];
const GREEN_DRAGON_BANK_PREPARED_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon trip food"),
    },
    ScriptSettingInject {
        id: "combatStyle",
        value: ScriptInjectValue::Str("melee"),
    },
    ScriptSettingInject {
        id: "meleeStyle",
        value: ScriptInjectValue::Str("strength"),
    },
    ScriptSettingInject {
        id: "useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "usePotions",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "escape",
        value: ScriptInjectValue::Str("Flee to bank"),
    },
    ScriptSettingInject {
        id: "foodReserve",
        value: ScriptInjectValue::Num(GREEN_DRAGON_BANK_PREPARED_FOOD as f64),
    },
    ScriptSettingInject {
        id: "foodWithdraw",
        value: ScriptInjectValue::Num(GREEN_DRAGON_BANK_PREPARED_RESTOCK as f64),
    },
    ScriptSettingInject {
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "buryBones",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "weapon",
        value: ScriptInjectValue::Str("Rune scimitar"),
    },
    ScriptSettingInject {
        id: "shield",
        value: ScriptInjectValue::Str("Dragonfire shield"),
    },
    ScriptSettingInject {
        id: "loot",
        value: ScriptInjectValue::StrList(&["Dragon bones", "Dragonhide"]),
    },
];
/// Same prepared inventory-pressure loadout as `green_dragon_bank_prepared`,
/// but the `loot` setting is omitted so the generated Green default
/// (`DROP_DB["Green dragon"]` minus `Bass`) is the catalog that must earn
/// both guaranteed drops. Existing accepted inject stays untouched.
const GREEN_DRAGON_BANK_DEFAULT_PREPARED_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon trip food"),
    },
    ScriptSettingInject {
        id: "combatStyle",
        value: ScriptInjectValue::Str("melee"),
    },
    ScriptSettingInject {
        id: "meleeStyle",
        value: ScriptInjectValue::Str("strength"),
    },
    ScriptSettingInject {
        id: "useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "usePotions",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "escape",
        value: ScriptInjectValue::Str("Flee to bank"),
    },
    ScriptSettingInject {
        id: "foodReserve",
        value: ScriptInjectValue::Num(GREEN_DRAGON_BANK_PREPARED_FOOD as f64),
    },
    ScriptSettingInject {
        id: "foodWithdraw",
        value: ScriptInjectValue::Num(GREEN_DRAGON_BANK_PREPARED_RESTOCK as f64),
    },
    ScriptSettingInject {
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "buryBones",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "weapon",
        value: ScriptInjectValue::Str("Rune scimitar"),
    },
    ScriptSettingInject {
        id: "shield",
        value: ScriptInjectValue::Str("Dragonfire shield"),
    },
];
pub(crate) const GREEN_DRAGON_BANK_DEPOSIT: [i32; 2] = [DRAGON_BONES_ID, GREEN_DRAGONHIDE_ID];
