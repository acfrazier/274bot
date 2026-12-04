use super::*;
pub(crate) const ROCK_CRAB_FOOD: i32 = 8;
const CASKET_ID: i32 = 405;
const NOTED_CASKET_ID: i32 = 406;
const NOTED_UNCUT_SAPPHIRE_ID: i32 = 1624;

/// Default source-script reset tile: inside the native visibility window but
/// outside the wake radius, so dormant `Rocks` can be observed before Start.
const ROCK_CRAB_SAFE_STAND: WorldTile = WorldTile {
    x: 2712,
    z: 3707,
    level: 0,
};
const ROCK_CRAB_BANK_RET: WorldTile = WorldTile {
    x: 2710,
    z: 3717,
    level: 0,
};
pub(super) const ROCK_CRAB_FIXTURE_LOADOUTS: &[FixtureLoadout] = &[FixtureLoadout {
    name: "Scenario Rock Crab food",
    carry: &[("Lobster", ROCK_CRAB_FOOD as u32)],
}];

const ROCK_CRAB_BANK_CONTENT_LOADOUTS: &[FixtureLoadout] = &[FixtureLoadout {
    name: "Scenario Rock Crab bank food",
    carry: &[("Lobster", ROCK_CRAB_BANK_CONTENT_FOOD as u32)],
}];
const ROCK_CRAB_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Rock Crab food"),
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
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "bankStrategy",
        value: ScriptInjectValue::Str("Off"),
    },
];
const ROCK_CRAB_RANGE_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Rock Crab food"),
    },
    ScriptSettingInject {
        id: "combatStyle",
        value: ScriptInjectValue::Str("range"),
    },
    ScriptSettingInject {
        id: "rangeStyle",
        value: ScriptInjectValue::Str("rapid"),
    },
    ScriptSettingInject {
        id: "bow",
        value: ScriptInjectValue::Str("Maple shortbow"),
    },
    ScriptSettingInject {
        id: "ammo",
        value: ScriptInjectValue::Str("Bronze arrow"),
    },
    ScriptSettingInject {
        id: "ammoWithdraw",
        value: ScriptInjectValue::Num(RANGE_AMMO as f64),
    },
    ScriptSettingInject {
        id: "minStack",
        value: ScriptInjectValue::Num(1.0),
    },
    ScriptSettingInject {
        id: "collectRange",
        value: ScriptInjectValue::Num(12.0),
    },
    ScriptSettingInject {
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "bankStrategy",
        value: ScriptInjectValue::Str("Off"),
    },
];
const ROCK_CRAB_BANK_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Rock Crab bank food"),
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
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "bankStrategy",
        value: ScriptInjectValue::Str("Loot count"),
    },
    ScriptSettingInject {
        id: "bankEveryItems",
        value: ScriptInjectValue::Num(1.0),
    },
];
const ROCK_CRAB_LOOT_EMPTY: &[i32] = &[
    UNCUT_SAPPHIRE_ID,
    NOTED_UNCUT_SAPPHIRE_ID,
    CASKET_ID,
    NOTED_CASKET_ID,
];
/// Q1 at `(2712,3707,0)` → Seers on the revision 289 pack is survivable with
/// zero Lobster at combat 36 / 40 HP with a sapphire slot reserved. The fixture
/// seeds `max(k, 1)` per `NAV-S2C-PLAN-1026/plan-r2.md:345`, verified by
/// `bank_pick_card_request_selects_seers_from_rock_crab_field`.
pub const ROCK_CRAB_BANK_CONTENT_FOOD: i32 = 1;
/// The 10 + 10 split for Start/pick and booth/open/deposit fits the 21-tick
/// ceiling (`UPSTREAM-ROCKCRAB-1026/report.md:41-43`;
/// `NAV-S2C-PLAN-1026/MAIN-ACCEPTANCE.md:13`).
const ROCK_CRAB_BANK_START_TICKS: u32 = 10;
const ROCK_CRAB_BANK_BOOTH_TICKS: u32 = 10;
/// Walking the out leg takes 2 × 147 movement ticks; the return leg takes
/// 2 × 146. Neither uses transports (`FIX-025/nav-rockcrab/policy-combat36.log:5-8,11`;
/// `NAV-S2C-PLAN-1026/plan-r3.md:198-205`). Allow three ticks per bite
/// (`player/scripts/consumption/consume.rs2:3-7,122-126`).
const ROCK_CRAB_BANK_OUT_TICKS: u32 = 2 * 147
    + ROCK_CRAB_BANK_START_TICKS
    + 3 * ROCK_CRAB_BANK_CONTENT_FOOD as u32
    + ROCK_CRAB_BANK_BOOTH_TICKS;
const ROCK_CRAB_BANK_RET_TICKS: u32 = 2 * 146 + 3 * ROCK_CRAB_BANK_CONTENT_FOOD as u32;
/// From `(2710,3717)` to the far corner of the field is 38 Chebyshev steps
/// (`FIX-025/nav-rockcrab/policy-combat36.log:13`), plus two ticks to wake
/// (`horror_rockcrab.npc:34,37`, `horror_rockcrab.rs2:1-3`) and five attack cycles
/// at the default four-tick rate (`combat.param:76-79`, `scimitars.obj:146-170`;
/// `NAV-S2C-PLAN-1026/plan-r3.md:206`).
const ROCK_CRAB_BANK_XP_TICKS: u32 = 38 + 2 + 5 * 4;
/// After deposit, `BankNearest` waits one `Job::Settle` tick before starting
/// the async return walk (`PrereqWalk::begin`), whose first move closes the
/// bank; allow 10 ticks for settle + async route compute + first move close.
const ROCK_CRAB_BANK_CLOSE_TICKS: u32 = 10;
/// (317 out + 10 deposit-to-close + 295 return + 60 XP) × 600 ms = 409.2 s.
const ROCK_CRAB_BANK_CONTENT_DEADLINE: Duration = Duration::from_millis(
    600 * (ROCK_CRAB_BANK_OUT_TICKS
        + ROCK_CRAB_BANK_CLOSE_TICKS
        + ROCK_CRAB_BANK_RET_TICKS
        + ROCK_CRAB_BANK_XP_TICKS) as u64,
);

/// RockCrab default melee/strength at spot 1. Ordinary bank policy Off.
/// Catalog requires native Rocks activation into Rock Crab, and the melee
/// fixture arrives already wearing the scoped scimitar: the frozen card's own
/// `GearEquip` refuses a carried melee fixture, so a packed 1331 would fight
/// unarmed (the native pre-Start wear is the proof). Banking is not this cell.
/// SolveClue stays injected off.
pub(crate) fn rock_crab_scenario() -> Scenario {
    let mut scenario = combat_core_scenario(CombatCorePlan {
        name: "rock_crab",
        card: "RockCrab",
        tele: ROCK_CRAB_SAFE_STAND,
        radius: 2,
        food_alias: "lobster",
        food_id: LOBSTER_ID,
        food_count: ROCK_CRAB_FOOD,
        weapon_alias: "adamant_scimitar",
        weapon_id: COMBAT_SCIMITAR_ID,
        extra_give: &[],
        wear: Some((
            "wield and acknowledge the prepared Adamant scimitar before the hostile-field teleport",
            COMBAT_SCIMITAR_ID,
        )),
        loot_empty: ROCK_CRAB_LOOT_EMPTY,
        inject: ROCK_CRAB_INJECT,
        complete_quest: None,
        thieving: 0,
        agility: 0,
    });
    let start = scenario
        .steps
        .iter()
        .position(|step| matches!(step.kind, StepKind::StartScript))
        .expect("combat core has a Start step");
    scenario.steps.insert(
        start,
        bank_fletcher_watch(
            "acknowledge dormant Rocks in the supported field before Start",
            Proof::NpcNameNear {
                name: "Rocks",
                x: ROCK_CRAB_SPOT.x,
                z: ROCK_CRAB_SPOT.z,
                level: ROCK_CRAB_SPOT.level,
                radius: 50,
            },
        ),
    );
    scenario
}

pub(crate) fn rock_crab_range_scenario() -> Scenario {
    let mut scenario = combat_range_scenario(
        CombatSite {
            name: "rock_crab_range",
            card: "RockCrab",
            tele: ROCK_CRAB_SAFE_STAND,
            radius: 2,
        },
        CombatFood {
            food_alias: "lobster",
            food_id: LOBSTER_ID,
            food_count: ROCK_CRAB_FOOD,
        },
        ROCK_CRAB_RANGE_INJECT,
        true,
    );
    apply_combat_qualification_budget(
        &mut scenario,
        COMBAT_QUALIFICATION_DEADLINE,
        COMBAT_QUALIFICATION_WATCH_TICKS,
    );
    scenario.settings.fixture_loadouts = Some(ROCK_CRAB_FIXTURE_LOADOUTS);
    scenario
}
fn acknowledge_dormant_rocks_before_start(scenario: &mut Scenario) {
    let start = scenario
        .steps
        .iter()
        .position(|step| matches!(step.kind, StepKind::StartScript))
        .expect("combat bank has a Start step");
    scenario.steps.insert(
        start,
        bank_fletcher_watch(
            "acknowledge dormant Rocks in the supported field before Start",
            Proof::NpcNameNear {
                name: "Rocks",
                x: ROCK_CRAB_SPOT.x,
                z: ROCK_CRAB_SPOT.z,
                level: ROCK_CRAB_SPOT.level,
                radius: 50,
            },
        ),
    );
}
/// Bank-first RockCrab witness at the Q1 loadout. One sapphire triggers the
/// card's own PeriodicBank trip, independently of any loot roll.
pub(crate) fn rock_crab_bank_content_scenario() -> Scenario {
    let mut scenario = combat_bank_scenario(
        CombatSite {
            name: "rock_crab_bank_content",
            card: "RockCrab",
            tele: ROCK_CRAB_SAFE_STAND,
            radius: 2,
        },
        CombatFood {
            food_alias: "lobster",
            food_id: LOBSTER_ID,
            food_count: ROCK_CRAB_BANK_CONTENT_FOOD,
        },
        CombatKit {
            weapon_alias: "adamant_scimitar",
            weapon_id: COMBAT_SCIMITAR_ID,
            extra_give: &[("uncut_sapphire", UNCUT_SAPPHIRE_ID, 1)],
            loot_empty: &[NOTED_UNCUT_SAPPHIRE_ID, NOTED_CASKET_ID],
            inject: ROCK_CRAB_BANK_INJECT,
            bank_alias: "",
            bank_food_count: 0,
        },
        0,
        &[
            (
                "watch the Sapphire leave the backpack after PeriodicBank deposit",
                Proof::ItemIdAtMost {
                    id: UNCUT_SAPPHIRE_ID,
                    count: 0,
                },
            ),
            (
                "watch the Sapphire enter a fresh Seers bank",
                Proof::BankItemId {
                    id: UNCUT_SAPPHIRE_ID,
                    count: 1,
                },
            ),
            (
                "watch the RockCrab cargo reach the Seers bank after deposit",
                Proof::ArrivedNear {
                    x: SEERS_BANK.x,
                    z: SEERS_BANK.z,
                    level: SEERS_BANK.level,
                    radius: 6,
                },
            ),
            ("watch RockCrab PeriodicBank close", Proof::BankClosed),
            (
                "watch return toward the nearest RockCrab spot after banking",
                Proof::ArrivedNear {
                    x: ROCK_CRAB_BANK_RET.x,
                    z: ROCK_CRAB_BANK_RET.z,
                    level: ROCK_CRAB_BANK_RET.level,
                    radius: 6,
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
    scenario.settings.deadline = ROCK_CRAB_BANK_CONTENT_DEADLINE;
    scenario.settings.fail_on_death = true;
    acknowledge_dormant_rocks_before_start(&mut scenario);
    scenario.settings.fixture_loadouts = Some(ROCK_CRAB_BANK_CONTENT_LOADOUTS);
    let trip = scenario.steps.len() - 6;
    for (step, ticks) in scenario.steps[trip..].iter_mut().zip([
        ROCK_CRAB_BANK_OUT_TICKS,
        ROCK_CRAB_BANK_CLOSE_TICKS,
        ROCK_CRAB_BANK_CLOSE_TICKS,
        ROCK_CRAB_BANK_CLOSE_TICKS,
        ROCK_CRAB_BANK_RET_TICKS,
        ROCK_CRAB_BANK_XP_TICKS,
    ]) {
        step.wait.budget_ticks = ticks;
    }
    scenario
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rock_crab_bank_content_values_are_derived() {
        let food = ROCK_CRAB_BANK_CONTENT_FOOD as u32;
        assert_eq!(food, 1);
        assert_eq!(ROCK_CRAB_BANK_START_TICKS, 10);
        assert_eq!(ROCK_CRAB_BANK_BOOTH_TICKS, 10);
        // The measured ceiling is 21, not an extra tick in the 10 + 10 split.
        assert!(
            std::hint::black_box(ROCK_CRAB_BANK_START_TICKS + ROCK_CRAB_BANK_BOOTH_TICKS) <= 21
        );
        assert_eq!(ROCK_CRAB_BANK_OUT_TICKS, 2 * 147 + 10 + 3 * food + 10);
        assert_eq!(ROCK_CRAB_BANK_RET_TICKS, 2 * 146 + 3 * food);
        assert_eq!(ROCK_CRAB_BANK_XP_TICKS, 38 + 2 + 5 * 4);
        assert_eq!(
            ROCK_CRAB_BANK_CONTENT_DEADLINE,
            Duration::from_millis(600 * (317 + 10 + 295 + 60)),
        );
        let cell = rock_crab_bank_content_scenario();
        assert_eq!(cell.settings.deadline, Duration::from_millis(409_200));
        assert_eq!(
            cell.steps
                .iter()
                .rev()
                .take(6)
                .map(|step| step.wait.budget_ticks)
                .collect::<Vec<_>>(),
            [60, 295, 10, 10, 10, 317],
        );
        assert_eq!(
            rock_crab_scenario().settings.deadline,
            Duration::from_secs(180)
        );
        assert_eq!(
            rock_crab_range_scenario().settings.deadline,
            Duration::from_secs(300)
        );
    }
}
