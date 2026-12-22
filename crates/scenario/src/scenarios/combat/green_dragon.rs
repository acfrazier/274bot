use super::*;
mod cells;
pub(crate) use cells::*;
mod bank;
pub(crate) use bank::*;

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

use crate::catalog_constants::{
    GREEN_DRAGON_BANK_PREPARED_FOOD, GREEN_DRAGON_BANK_PREPARED_RESTOCK,
};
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
/// The measured JiveDragons teleport/Edgeville/return path predicts 475.2s
/// including fresh post-return XP and route margin.
const GREEN_DRAGON_TELE_QUALIFICATION_DEADLINE: Duration = Duration::from_secs(480);
const GREEN_DRAGON_TELE_QUALIFICATION_WATCH_TICKS: u32 = 1200;
/// The pinned JiveDragons source only enters `Escape` when it is both foodless
/// and below `panicHp`. At 70/99 HP and a configured 98% threshold the branch
/// is deterministic while retaining enough absolute health for the south run.
use crate::catalog_constants::{GREEN_DRAGON_TELE_PREPARED_HP, GREEN_DRAGON_TELE_PREPARED_LEVEL};
const GREEN_DRAGON_TELE_PANIC_PERCENT: i32 = 98;
pub(crate) const DRAGONFIRE_SHIELD_ID: i32 = 1540;
const DRAGON_DAGGER_ID: i32 = 1215;
const DRAGON_DAGGER_ATTACK_LEVEL: i32 = 60;
use crate::catalog_constants::{DRAGON_DAGGER_SPECIAL_COST, SPECIAL_ENERGY_VARP};
const SUPER_ATTACK_3_ID: i32 = 145;
const SUPER_ATTACK_2_ID: i32 = 147;
const SUPER_STRENGTH_3_ID: i32 = 157;
const SUPER_STRENGTH_2_ID: i32 = 159;
pub(crate) const DRAGON_BONES_ID: i32 = 536;
const NOTED_DRAGON_BONES_ID: i32 = 537;
pub(crate) const GREEN_DRAGONHIDE_ID: i32 = 1753;
const NOTED_GREEN_DRAGONHIDE_ID: i32 = 1754;
use crate::catalog_constants::GREEN_DRAGON_FIELD;
pub(crate) use crate::catalog_constants::VARROCK_TELE_LAND;
pub(crate) const FIRE_RUNE_ID: i32 = 554;
pub(crate) use crate::catalog_constants::VARROCK_TELE_MAGIC;
use crate::catalog_constants::{
    GREEN_DRAGON_BANK_RESTOCK, VARROCK_TELE_AIR, VARROCK_TELE_FIRE, VARROCK_TELE_LAW,
};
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
        id: "site",
        value: ScriptInjectValue::Str("wilderness-green"),
    },
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon food"),
    },
    ScriptSettingInject {
        id: "wild_combatStyle",
        value: ScriptInjectValue::Str("melee"),
    },
    ScriptSettingInject {
        id: "wild_meleeStyle",
        value: ScriptInjectValue::Str("strength"),
    },
    ScriptSettingInject {
        id: "wild_useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "wild_usePotions",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "wild_escape",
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
        id: "wild_weapon",
        value: ScriptInjectValue::Str("Rune scimitar"),
    },
    ScriptSettingInject {
        id: "wild_shield",
        value: ScriptInjectValue::Str("Dragonfire shield"),
    },
];
const GREEN_DRAGON_MAGE_PREPARED_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "site",
        value: ScriptInjectValue::Str("wilderness-green"),
    },
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon trip food"),
    },
    ScriptSettingInject {
        id: "wild_combatStyle",
        value: ScriptInjectValue::Str("mage"),
    },
    ScriptSettingInject {
        id: "wild_spell",
        value: ScriptInjectValue::Str("Fire Strike"),
    },
    ScriptSettingInject {
        id: "wild_staff",
        value: ScriptInjectValue::Str("Staff of fire"),
    },
    ScriptSettingInject {
        id: "wild_runesWithdraw",
        value: ScriptInjectValue::Num(AUTO_FIGHTER_MAGE_CASTS as f64),
    },
    ScriptSettingInject {
        id: "wild_useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "wild_usePotions",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "wild_escape",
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
        id: "wild_shield",
        value: ScriptInjectValue::Str("Dragonfire shield"),
    },
];
const GREEN_DRAGON_SPECIAL_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "site",
        value: ScriptInjectValue::Str("wilderness-green"),
    },
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon trip food"),
    },
    ScriptSettingInject {
        id: "wild_combatStyle",
        value: ScriptInjectValue::Str("melee"),
    },
    ScriptSettingInject {
        id: "wild_meleeStyle",
        value: ScriptInjectValue::Str("strength"),
    },
    ScriptSettingInject {
        id: "wild_useSpecial",
        value: ScriptInjectValue::Bool(true),
    },
    ScriptSettingInject {
        id: "wild_usePotions",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "wild_escape",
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
        id: "wild_weapon",
        value: ScriptInjectValue::Str("Dragon dagger"),
    },
    ScriptSettingInject {
        id: "wild_shield",
        value: ScriptInjectValue::Str("Dragonfire shield"),
    },
];
const GREEN_DRAGON_POTIONS_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "site",
        value: ScriptInjectValue::Str("wilderness-green"),
    },
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon trip food"),
    },
    ScriptSettingInject {
        id: "wild_combatStyle",
        value: ScriptInjectValue::Str("melee"),
    },
    ScriptSettingInject {
        id: "wild_meleeStyle",
        value: ScriptInjectValue::Str("strength"),
    },
    ScriptSettingInject {
        id: "wild_useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "wild_usePotions",
        value: ScriptInjectValue::Bool(true),
    },
    ScriptSettingInject {
        id: "wild_escape",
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
        id: "wild_weapon",
        value: ScriptInjectValue::Str("Rune scimitar"),
    },
    ScriptSettingInject {
        id: "wild_shield",
        value: ScriptInjectValue::Str("Dragonfire shield"),
    },
];
const GREEN_DRAGON_TELE_PREPARED_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "site",
        value: ScriptInjectValue::Str("wilderness-green"),
    },
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon trip food"),
    },
    ScriptSettingInject {
        id: "wild_combatStyle",
        value: ScriptInjectValue::Str("melee"),
    },
    ScriptSettingInject {
        id: "wild_meleeStyle",
        value: ScriptInjectValue::Str("strength"),
    },
    ScriptSettingInject {
        id: "wild_useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "wild_usePotions",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "wild_escape",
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
        id: "wild_weapon",
        value: ScriptInjectValue::Str("Rune scimitar"),
    },
    ScriptSettingInject {
        id: "wild_shield",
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
        id: "site",
        value: ScriptInjectValue::Str("wilderness-green"),
    },
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon trip food"),
    },
    ScriptSettingInject {
        id: "wild_combatStyle",
        value: ScriptInjectValue::Str("melee"),
    },
    ScriptSettingInject {
        id: "wild_meleeStyle",
        value: ScriptInjectValue::Str("strength"),
    },
    ScriptSettingInject {
        id: "wild_useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "wild_usePotions",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "wild_escape",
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
        id: "wild_weapon",
        value: ScriptInjectValue::Str("Rune scimitar"),
    },
    ScriptSettingInject {
        id: "wild_shield",
        value: ScriptInjectValue::Str("Dragonfire shield"),
    },
];
const GREEN_DRAGON_BANK_PREPARED_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "site",
        value: ScriptInjectValue::Str("wilderness-green"),
    },
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon trip food"),
    },
    ScriptSettingInject {
        id: "wild_combatStyle",
        value: ScriptInjectValue::Str("melee"),
    },
    ScriptSettingInject {
        id: "wild_meleeStyle",
        value: ScriptInjectValue::Str("strength"),
    },
    ScriptSettingInject {
        id: "wild_useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "wild_usePotions",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "wild_escape",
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
        id: "wild_weapon",
        value: ScriptInjectValue::Str("Rune scimitar"),
    },
    ScriptSettingInject {
        id: "wild_shield",
        value: ScriptInjectValue::Str("Dragonfire shield"),
    },
    ScriptSettingInject {
        id: "wild_loot",
        value: ScriptInjectValue::StrList(&["Dragon bones", "Dragonhide"]),
    },
];
/// Same prepared inventory-pressure loadout as `green_dragon_bank_prepared`,
/// but the `wild_loot` setting is omitted so the wilderness default
/// (`DEFAULT_LOOT`, the green dragon drop table minus `Bass`) is the
/// catalog that must earn both guaranteed drops. Existing accepted inject stays
/// untouched.
const GREEN_DRAGON_BANK_DEFAULT_PREPARED_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "site",
        value: ScriptInjectValue::Str("wilderness-green"),
    },
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario Green Dragon trip food"),
    },
    ScriptSettingInject {
        id: "wild_combatStyle",
        value: ScriptInjectValue::Str("melee"),
    },
    ScriptSettingInject {
        id: "wild_meleeStyle",
        value: ScriptInjectValue::Str("strength"),
    },
    ScriptSettingInject {
        id: "wild_useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "wild_usePotions",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "wild_escape",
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
        id: "wild_weapon",
        value: ScriptInjectValue::Str("Rune scimitar"),
    },
    ScriptSettingInject {
        id: "wild_shield",
        value: ScriptInjectValue::Str("Dragonfire shield"),
    },
];
pub(crate) const GREEN_DRAGON_BANK_DEPOSIT: [i32; 2] = [DRAGON_BONES_ID, GREEN_DRAGONHIDE_ID];
