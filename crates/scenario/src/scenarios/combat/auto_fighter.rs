use super::*;
mod cells;
pub(crate) use cells::*;

pub(crate) const BONES_ID: i32 = 526;
pub(crate) const NOTED_BONES_ID: i32 = 527;
pub(crate) const AUTO_FIGHTER_FOOD: i32 = 8;
const AUTO_FIGHTER_BANK_RESTOCK: i32 = 10;
// Engine content: drop tables/configs/lootdrop.constant:1 gives 200 ticks.
// Two extra PLAYER_INFO observations cover the ordered ground-remove update.
const AUTO_FIGHTER_FLOOR_CLEAR_TICKS: u32 = 200 + 2;
const AUTO_FIGHTER_MAGE_LEVEL: i32 = 13;
const AUTO_FIGHTER_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "food",
        value: ScriptInjectValue::Str("Trout"),
    },
    ScriptSettingInject {
        id: "foodWithdraw",
        value: ScriptInjectValue::Num(AUTO_FIGHTER_FOOD as f64),
    },
    ScriptSettingInject {
        id: "target",
        value: ScriptInjectValue::Str("Guard"),
    },
    ScriptSettingInject {
        id: "spot",
        value: ScriptInjectValue::Str("Start position"),
    },
    ScriptSettingInject {
        id: "banking",
        value: ScriptInjectValue::Str("None"),
    },
    ScriptSettingInject {
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "useSpecial",
        value: ScriptInjectValue::Bool(false),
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
        id: "buryBones",
        value: ScriptInjectValue::Bool(false),
    },
];
const AUTO_FIGHTER_MAGE_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "target",
        value: ScriptInjectValue::Str("Guard"),
    },
    ScriptSettingInject {
        id: "spot",
        value: ScriptInjectValue::Str("Start position"),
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
        id: "runesWithdraw",
        value: ScriptInjectValue::Num(AUTO_FIGHTER_MAGE_CASTS as f64),
    },
    ScriptSettingInject {
        id: "food",
        value: ScriptInjectValue::Str("Trout"),
    },
    ScriptSettingInject {
        id: "foodWithdraw",
        value: ScriptInjectValue::Num(AUTO_FIGHTER_FOOD as f64),
    },
    ScriptSettingInject {
        id: "banking",
        value: ScriptInjectValue::Str("None"),
    },
    ScriptSettingInject {
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "buryBones",
        value: ScriptInjectValue::Bool(false),
    },
];
const AUTO_FIGHTER_RANGE_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "target",
        value: ScriptInjectValue::Str("Guard"),
    },
    ScriptSettingInject {
        id: "spot",
        value: ScriptInjectValue::Str("Start position"),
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
        id: "ammo",
        value: ScriptInjectValue::Str("Bronze arrow"),
    },
    ScriptSettingInject {
        id: "ammoWithdraw",
        value: ScriptInjectValue::Num(RANGE_AMMO as f64),
    },
    ScriptSettingInject {
        id: "food",
        value: ScriptInjectValue::Str("Trout"),
    },
    ScriptSettingInject {
        id: "foodWithdraw",
        value: ScriptInjectValue::Num(AUTO_FIGHTER_FOOD as f64),
    },
    ScriptSettingInject {
        id: "banking",
        value: ScriptInjectValue::Str("None"),
    },
    ScriptSettingInject {
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "useSpecial",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "buryBones",
        value: ScriptInjectValue::Bool(false),
    },
];
const AUTO_FIGHTER_LOOT_EMPTY: &[i32] = &[BONES_ID, NOTED_BONES_ID];
/// `banking=Auto` on AutoFighter: BankRun walks to the nearest bank from the
/// anchor, deposits everything its keep-list does not hold and restocks food.
/// Custom `loot=Bones` uses the Guard's guaranteed drop with burial disabled.
/// `bankAtLootSlots=1` ends the trip on that script-looted drop, without
/// depending on a random secondary drop or seeding deposit-class items.
const AUTO_FIGHTER_BANK_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "food",
        value: ScriptInjectValue::Str("Trout"),
    },
    ScriptSettingInject {
        id: "foodWithdraw",
        value: ScriptInjectValue::Num(AUTO_FIGHTER_BANK_RESTOCK as f64),
    },
    ScriptSettingInject {
        id: "target",
        value: ScriptInjectValue::Str("Guard"),
    },
    ScriptSettingInject {
        id: "spot",
        value: ScriptInjectValue::Str("Start position"),
    },
    ScriptSettingInject {
        id: "banking",
        value: ScriptInjectValue::Str("Auto"),
    },
    ScriptSettingInject {
        id: "bankAtLootSlots",
        value: ScriptInjectValue::Num(1.0),
    },
    ScriptSettingInject {
        id: "loot",
        value: ScriptInjectValue::StrList(&["Bones"]),
    },
    ScriptSettingInject {
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "useSpecial",
        value: ScriptInjectValue::Bool(false),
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
        id: "buryBones",
        value: ScriptInjectValue::Bool(false),
    },
];

/// The `auto_fighter_bank` cell's last watch, fresh Strength XP after the
/// bank return, in **observed game ticks** (one per `PLAYER_INFO`; see
/// [`Wait`]). The ordinary post-Start watch is
/// [`SCRIPT_GOLD_WATCH_TICKS`] (150) and stays the default everywhere else.
///
/// `NIGHTLY-QUAL-1025/report.md` cell 4 measured why this one watch is
/// wider. On two of three qualification runs the bot banked once,
/// returned, took new Bones and banked a second time before it earned
/// fresh Strength XP: the second Bones take to the qualifying attack took
/// 115 and 111 host ticks, leaving only 35 to 39 of the ordinary 150-tick
/// watch as slack. A trip slightly slower than the measured 115 would
/// spend the whole watch on that extra bank cycle and fail the cell.
///
/// 320 is the ordinary 150-tick watch plus 170 ticks: it holds one full
/// measured 111-115-tick extra bank cycle with 55 to 59 ticks to spare
/// beyond the ordinary watch, and it matches the bank watches peer cells
/// carry (the seeded Ardy Fighter's 320-tick style watch,
/// `ardy_fighter.rs:19`). Only this cell's last step uses it.
const AUTO_FIGHTER_BANK_FRESH_XP_WATCH_TICKS: u32 = 320;

pub(crate) const UNICORN_HORN_ID: i32 = 237;
pub(crate) const FUR_ID: i32 = 948;
/// The south-east Varrock wood between the catalog's Bear camp
/// (3296,3347) and Unicorn camp (3284,3352)
/// (`AccountLeveler/trainingCamps.ts`, `AccountLeveler/combat.ts`):
/// both populations wander the same open wood inside one leash.
const VARROCK_BEAR_UNICORN: WorldTile = WorldTile {
    x: 3290,
    z: 3350,
    level: 0,
};
/// Whole-cell wall deadline. Measured live on Engine A at the 289 engine's
/// 600 ms game tick: six passes at 189.676 s (283 game ticks), 206.892 s
/// (313), 188.062 s (279), 188.250 s (281), 580.326 s (901) and 420.234 s
/// (655). The largest is 580.326 s; the deadline is that plus 50% headroom,
/// rounded up to a whole second (870.49 s -> 871 s). The per-step
/// 1050-game-tick budgets are unchanged.
pub(crate) const AUTO_FIGHTER_TARGETS_DEADLINE: Duration = Duration::from_secs(871);
const AUTO_FIGHTER_TARGETS_WATCH_TICKS: u32 = 1050;
/// AutoFighter's schema carries the shared `loadout` setting, and Start
/// resolves it before `onStart`; with no loadout rows the resolution
/// fails (`loadouts_store::resolve_script_loadout`). Post the Trout
/// row every other combat card posts, named explicitly in the ported
/// cells' injects. Blank settings resolve to this first row, so the
/// older AutoFighter cells start from it unchanged.
pub(crate) const AUTO_FIGHTER_FIXTURE_LOADOUTS: &[FixtureLoadout] = &[FixtureLoadout {
    name: "Scenario AutoFighter food",
    carry: &[("Trout", AUTO_FIGHTER_FOOD as u32)],
}];
pub(crate) const CAKE_ID: i32 = 1891;
/// Trout the food-override cell carries onto the field; the script must
/// not count them as food when its setting names Cake.
const FOOD_OVERRIDE_PACK_TROUT: i32 = 5;
const FOOD_OVERRIDE_CAKE_WITHDRAW: i32 = 3;
const FOOD_OVERRIDE_BANK_CAKE: i32 = 20;

const AUTO_FIGHTER_TARGETS_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario AutoFighter food"),
    },
    ScriptSettingInject {
        id: "food",
        value: ScriptInjectValue::Str("Trout"),
    },
    ScriptSettingInject {
        id: "foodWithdraw",
        value: ScriptInjectValue::Num(AUTO_FIGHTER_BANK_RESTOCK as f64),
    },
    ScriptSettingInject {
        id: "target",
        value: ScriptInjectValue::Str("Bear, Unicorn"),
    },
    ScriptSettingInject {
        id: "spot",
        value: ScriptInjectValue::Str("Start position"),
    },
    ScriptSettingInject {
        id: "leashRadius",
        value: ScriptInjectValue::Num(16.0),
    },
    ScriptSettingInject {
        id: "banking",
        value: ScriptInjectValue::Str("Auto"),
    },
    ScriptSettingInject {
        id: "bankAtLootSlots",
        value: ScriptInjectValue::Num(2.0),
    },
    ScriptSettingInject {
        id: "loot",
        value: ScriptInjectValue::StrList(&["Unicorn horn", "Fur"]),
    },
    ScriptSettingInject {
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "useSpecial",
        value: ScriptInjectValue::Bool(false),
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
        id: "buryBones",
        value: ScriptInjectValue::Bool(false),
    },
];

const AUTO_FIGHTER_FOOD_OVERRIDE_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "loadout",
        value: ScriptInjectValue::Str("Scenario AutoFighter food"),
    },
    ScriptSettingInject {
        id: "food",
        value: ScriptInjectValue::Str("Cake"),
    },
    ScriptSettingInject {
        id: "foodWithdraw",
        value: ScriptInjectValue::Num(FOOD_OVERRIDE_CAKE_WITHDRAW as f64),
    },
    ScriptSettingInject {
        id: "target",
        value: ScriptInjectValue::Str("Guard"),
    },
    ScriptSettingInject {
        id: "spot",
        value: ScriptInjectValue::Str("Start position"),
    },
    ScriptSettingInject {
        id: "leashRadius",
        value: ScriptInjectValue::Num(14.0),
    },
    ScriptSettingInject {
        id: "banking",
        value: ScriptInjectValue::Str("Auto"),
    },
    ScriptSettingInject {
        id: "loot",
        value: ScriptInjectValue::StrList(&["clue scroll"]),
    },
    ScriptSettingInject {
        id: "solveClues",
        value: ScriptInjectValue::Bool(false),
    },
    ScriptSettingInject {
        id: "useSpecial",
        value: ScriptInjectValue::Bool(false),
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
        id: "buryBones",
        value: ScriptInjectValue::Bool(false),
    },
];
