use super::*;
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
