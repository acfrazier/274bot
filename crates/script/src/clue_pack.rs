//! Trail pack budgeting, hard-kit status, and the trail bank-stop keep
//! predicate: pure arithmetic and name matching over the caller's own facts.
//! Nothing here reads `host().snapshot`, `trails()`, `items()`,
//! equipment, the bank, `questStatus`, `identify_step`, or `clue_row`, so a
//! missing page or family is not an error of any method.
//!
//! Frozen source of truth: `packPlan.ts` (`trailFoodTarget`,
//! `teleportRuneTarget`, `weaponNeeded`, `casketRewardSlots`), `hardClueKit.ts`
//! (`superantiDoses`, `hardClueKit`), and the `isKeep` predicate of
//! `SolveClue.ts` (`bankFirst`) in
//! `release-0.1.9/reference/rs2b0t-00d39a17e0/`. Where the older preflight
//! arithmetic disagrees with those files, the files control. The four pack
//! helpers widen to `i64`: `perCast = i32::MAX` publishes `42949672940`, not a
//! wrapped or saturated `i32`. The dose and shark sums widen the same way, so a
//! huge stack cannot wrap into a false failure.
//!
//! The V8 wrapper is the only production caller.

use serde_json::{json, Value};

/// Hosts size `foodWithdraw()` for sustained combat (20+), which fills the pack
/// and starves the trail kit, the runes especially. Applied inside `food` only:
/// it is not a published field.
pub const TRAIL_FOOD_CAP: i64 = 10;

/// Sextant + watch + chart, fetched after banking when the bank had none.
pub const COORD_TOOL_SLOTS: i64 = 3;

/// Casts of each catalogued teleport a trail carries runes for. Runes stack, so
/// a bigger cast budget costs no extra slot: `food` carries no rune-slot term.
pub const TELEPORT_CASTS: i64 = 20;

/// The caller asked for food and the pack cannot spare a slot: the whole
/// result, with no value. The frozen `trailFoodTarget` returns `0` for the same
/// arithmetic and its bank loop reads that as "withdraw nothing"; the public
/// envelope names the state instead of publishing `ok` food `0`.
pub const NO_ROOM: &str = "no-room";

/// The caller's four budget numbers. An absent field is already `0`: the wire
/// rejects a negative or non-`i32` value instead of clamping it.
pub struct PackBudget {
    pub host_want: i32,
    pub held_food: i32,
    pub free_slots: i32,
    pub reserve_slots: i32,
}

/// The caller's fields as presence, not truthiness. `Some` publishes the field
/// even when it cannot change the output (`perCast: 0`, `weaponName: ""`,
/// `casketAlias: ""`); the wrapper settles presence with `hasOwnProperty`.
pub struct PackPlanInput<'a> {
    pub budget: PackBudget,
    pub per_cast: Option<i32>,
    pub weapon_name: Option<&'a str>,
    pub weapon_in_backpack: bool,
    pub weapon_equipped: bool,
    pub casket_alias: Option<&'a str>,
}

/// The frozen `trailFoodTarget`, widened so a huge room cannot wrap into a
/// false `no-room`: `i32::MAX + i32::MAX` is `4294967294`, not `-2`. Every
/// valid input still yields `0..=10`.
pub fn trail_food_target(budget: &PackBudget) -> i64 {
    let capped = i64::from(budget.host_want).min(TRAIL_FOOD_CAP);
    let spare = (i64::from(budget.free_slots) - i64::from(budget.reserve_slots)).max(0);
    let room = i64::from(budget.held_food) + spare;
    capped.min(room).max(0)
}

/// The frozen `teleportRuneTarget`: `perCast * 20`. `2147483647` is
/// `42949672940`; a present `0` is a target of `0`, not an omitted field.
pub fn teleport_rune_target(per_cast: i32) -> i64 {
    i64::from(per_cast) * TELEPORT_CASTS
}

/// Where the caller's weapon is, as the frozen `weaponNeeded` reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeaponCarry {
    /// The weapon sits in the pack, not yet worn.
    pub in_backpack: bool,
    /// The weapon is worn.
    pub equipped: bool,
}

/// The frozen `weaponNeeded`: a weapon already worn or in the pack is a weapon
/// we have, and an empty name never withdraws one.
pub fn weapon_needed(weapon_name: &str, carry: WeaponCarry) -> bool {
    !weapon_name.is_empty() && !carry.in_backpack && !carry.equipped
}

/// The frozen `casketRewardSlots`: hard before medium, and an unrecognised
/// alias still reserves the easy-tier minimum. A count over the landed 71
/// casket aliases is evidence, not a lookup: nothing here reads the family.
pub fn casket_reward_slots(casket_alias: &str) -> i64 {
    if casket_alias.contains("_hard_") {
        6
    } else if casket_alias.contains("_medium_") {
        5
    } else {
        4
    }
}

/// The whole published value, or [`NO_ROOM`]: `coordToolSlots`, `teleportCasts`,
/// and `food` always, and `runeTarget`, `weaponNeeded`, and `rewardSlots` only
/// when the caller asked for them. Nothing outside those six fields is
/// published, and no field is ever `null`.
pub fn pack_plan(input: &PackPlanInput<'_>) -> Result<Value, &'static str> {
    let food = trail_food_target(&input.budget);
    if input.budget.host_want > 0 && food == 0 {
        return Err(NO_ROOM);
    }
    let mut value = json!({
        "coordToolSlots": COORD_TOOL_SLOTS,
        "teleportCasts": TELEPORT_CASTS,
        "food": food,
    });
    if let Some(per_cast) = input.per_cast {
        value["runeTarget"] = json!(teleport_rune_target(per_cast));
    }
    if let Some(weapon_name) = input.weapon_name {
        value["weaponNeeded"] = json!(weapon_needed(
            weapon_name,
            WeaponCarry {
                in_backpack: input.weapon_in_backpack,
                equipped: input.weapon_equipped,
            },
        ));
    }
    if let Some(casket_alias) = input.casket_alias {
        value["rewardSlots"] = json!(casket_reward_slots(casket_alias));
    }
    Ok(value)
}

/// Frozen `hardClueKit` minimums and identities. The kit check reads the
/// caller's facts only: the quest tab, skills, equipment, and the bank stay
/// with the caller who resolved them.
pub const MIN_ATTACK: i32 = 60;

/// Frozen `DDS_IDS`: the poisoned dragon dagger and the unpoisoned local one.
pub const DDS_IDS: [i32; 2] = [1231, 1215];

/// Frozen `SUPERANTI`: `(id, doses)` of the four superantipoison sizes.
/// Ordinary antipoison (`2446`) is not one of them and contributes no dose.
pub const SUPERANTI: [(i32, i64); 4] = [(2448, 4), (181, 3), (183, 2), (185, 1)];

/// Frozen `SHARK_ID`: the only food this check counts.
pub const SHARK_ID: i32 = 385;

/// Frozen `MIN_SHARKS`: fifteen, however the stacks are split.
pub const MIN_SHARKS: i64 = 15;

const READY: &str = "ready";
const ATTACK: &str = "attack";
const LOST_CITY: &str = "lost-city";
const DDS: &str = "dds";
const SUPERANTIPOISON: &str = "superantipoison";
const SHARKS: &str = "sharks";

/// One kit row. The frozen reduce reads `id` and `count` only: a `worn`,
/// `slot`, or `name` key is not an input and is not an error.
pub struct HardKitItem {
    pub id: i32,
    pub count: i32,
}

/// The caller's kit facts as required fields. `attack` is non-negative and
/// `lost_city` is already resolved: the wrapper rejects a missing or
/// wrong-typed field before anything here compares, so an omitted `attack` is
/// never the status `attack` and an omitted `lostCity` is never `lost-city`.
pub struct HardKitInput<'a> {
    pub attack: i32,
    pub lost_city: bool,
    pub items: &'a [HardKitItem],
}

/// The dose count one item contributes from the frozen superantipoison table.
fn superanti_dose_count(item: &HardKitItem) -> i64 {
    let doses = SUPERANTI
        .iter()
        .find(|(id, _)| *id == item.id)
        .map_or(0, |(_, doses)| *doses);
    i64::from(item.count) * doses
}

/// The frozen `superantiDoses`, widened: `1073741824` of `2448` is `4294967296`
/// doses, so it is not a wrapped `0`.
pub fn superanti_doses(items: &[HardKitItem]) -> i64 {
    items.iter().map(superanti_dose_count).sum()
}

/// The frozen shark reduce, widened: two `i32::MAX` stacks are `4294967294`,
/// so they are not a wrapped `-2` under the minimum.
pub fn shark_count(items: &[HardKitItem]) -> i64 {
    items
        .iter()
        .filter(|item| item.id == SHARK_ID)
        .map(|item| i64::from(item.count))
        .sum()
}

/// The frozen `hardClueKit` status, first failure wins: `attack`, then
/// `lost-city`, then `dds`, then `superantipoison`, then `sharks`, else the one
/// ok value `{ status: "ready" }`. A failure is the whole result, with no
/// value: neither sum is ever published.
pub fn hard_clue_kit(input: &HardKitInput<'_>) -> Result<Value, &'static str> {
    if input.attack < MIN_ATTACK {
        return Err(ATTACK);
    }
    if !input.lost_city {
        return Err(LOST_CITY);
    }
    if !input
        .items
        .iter()
        .any(|item| DDS_IDS.contains(&item.id) && item.count > 0)
    {
        return Err(DDS);
    }
    if superanti_doses(input.items) == 0 {
        return Err(SUPERANTIPOISON);
    }
    if shark_count(input.items) < MIN_SHARKS {
        return Err(SHARKS);
    }
    Ok(json!({ "status": READY }))
}

/// Frozen `isKeep` identities, after the frozen ASCII lower: `SPADE_NAME`
/// (`Spade`), the ship-fare `Coins`, the Shantay pass, and the `coordItems`
/// trio. Six names the frozen predicate matches outright, in its own order.
pub const KEEP_NAMES: [&str; 6] = [
    "spade",
    "coins",
    "shantay pass",
    "sextant",
    "watch",
    "chart",
];

/// Frozen `isKeep` substrings, matched anywhere in the lowered name. The
/// breadth is itself frozen: the predicate is the substring, not a scroll, a
/// casket, or a trail-family membership row.
pub const KEEP_SUBSTRINGS: [&str; 2] = ["clue", "casket"];

/// The frozen `isKeep` deposit predicate: the six identities, either
/// substring, or the caller's own additive names by ASCII equality. Nothing is
/// trimmed, so `" spade"` is not `spade`, and no name is food: `Shark` is
/// deposited unless the caller asked for it. `extra` cannot un-keep, and a
/// miss is `{ keep: false }` rather than an error. The Entrana veto and the
/// caller-gathered sets (`protectedNames`, weapon, teleport kit, jungle, row
/// items) stay with the caller who resolved them.
pub fn keep_clue_kit(name: &str, extra: &[String]) -> Value {
    let lowered = name.to_ascii_lowercase();
    let keep = KEEP_NAMES.contains(&lowered.as_str())
        || KEEP_SUBSTRINGS
            .iter()
            .any(|substring| lowered.contains(substring))
        || extra
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(&lowered));
    json!({ "keep": keep })
}
