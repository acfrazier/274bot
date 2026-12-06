use super::production::*;
use crate::*;
mod chaos_druid;
use chaos_druid::CHAOS_DRUID_FIXTURE_LOADOUTS;
pub(crate) use chaos_druid::*;
mod moss_giant;
use moss_giant::MOSS_GIANT_FIXTURE_LOADOUTS;
pub(crate) use moss_giant::*;
mod hill_giant;
use hill_giant::HILL_GIANT_FIXTURE_LOADOUTS;
pub(crate) use hill_giant::*;
mod auto_fighter;
pub(crate) use auto_fighter::*;
mod rock_crab;
pub use rock_crab::ROCK_CRAB_BANK_CONTENT_FOOD;
use rock_crab::ROCK_CRAB_FIXTURE_LOADOUTS;
pub(crate) use rock_crab::{
    rock_crab_bank_content_scenario, rock_crab_range_scenario, rock_crab_scenario,
};
mod green_dragon;
pub(crate) use green_dragon::*;
mod quest_journal;
pub(crate) use quest_journal::{quest_prereq_steps, NativeQuestPrereq, SHILO_VILLAGE_PREREQ};
mod style;
pub(crate) use style::select_strength_combat_style_step;
mod bank_builder;
mod core_builder;
mod ranged_builder;
use bank_builder::combat_bank_scenario_with_preparation;
use core_builder::combat_core_scenario_with_preparation;
use ranged_builder::combat_range_scenario;

pub(crate) const TROUT_ID: i32 = 333;
pub(crate) const COMBAT_SCIMITAR_ID: i32 = 1331;
const MIND_RUNE_ID: i32 = 558;
pub(crate) const BIG_BONES_ID: i32 = 532;
const NOTED_BIG_BONES_ID: i32 = 533;
pub(crate) const LIMPWURT_ROOT_ID: i32 = 225;
const NOTED_LIMPWURT_ROOT_ID: i32 = 226;
pub(crate) const LAW_RUNE_ID: i32 = 563;
const AUTO_FIGHTER_MAGE_CASTS: i32 = 150;
const AUTO_FIGHTER_MAGE_AIR_RUNES: i32 = AUTO_FIGHTER_MAGE_CASTS * 2;
const AUTOCAST_MAGIC_VARP: i32 = 108;
const AUTOCAST_ARMED_VALUE: i32 = 3;
const RANGED_STAT: i32 = 4;
const COMBAT_MODE_VARP: i32 = 43;
const RAPID_COMBAT_MODE: i32 = 1;
const MAPLE_SHORTBOW_ID: i32 = 853;
pub(crate) const BRONZE_ARROW_ID: i32 = 882;
const RANGE_AMMO: i32 = 200;
/// Spare bank stock so the keep-list deposit can withdraw teleStock+1 again.
const CAMELOT_BANK_AIR: i32 = 20;
const CAMELOT_BANK_LAW: i32 = 5;
const GREEN_DRAGON_BASE_FOOD: i32 = 20;
const GREEN_DRAGON_FOOD: i32 = 12;
pub(crate) const COMBAT_ATTACK_LEVEL: i32 = 40;
const REMAINING_COMBAT_PREPARED_LEVEL: i32 = 70;
const BANK_PRESSURE_PREPARED_LEVEL: i32 = 99;
const COMBAT_QUALIFICATION_DEADLINE: Duration = Duration::from_secs(300);
/// Observed game-tick cap (one per `PLAYER_INFO`, about 600ms on 289). The
/// 750-game-tick wait allows 450s, so the 300s whole-run wall stays controlling
/// instead of the ordinary 150-game-tick arm.
const COMBAT_QUALIFICATION_WATCH_TICKS: u32 = 750;
/// Measured GreenDragon pressure reached its loaded deposit 268s after the
/// post-Start baseline, before the roughly 320-tile return and resumed combat.
/// The 1500-game-tick cap is a per-step budget, not a whole-run deadline.
const BANK_QUALIFICATION_WATCH_TICKS: u32 = 1500;
pub(crate) const RUNE_SCIMITAR_ID: i32 = 1333;
const DEFENCE_STAT: i32 = 1;
const RUNE_PLATELEGS_ID: i32 = 1079;
const RUNE_FULL_HELM_ID: i32 = 1163;
pub(crate) const BRASS_KEY_ID: i32 = 983;

const ROCK_CRAB_SPOT: WorldTile = WorldTile {
    x: 2704,
    z: 3726,
    level: 0,
};
pub(super) const SEERS_BANK: WorldTile = WorldTile {
    x: 2725,
    z: 3491,
    level: 0,
};

const GREEN_DRAGON_FIXTURE_LOADOUTS: &[FixtureLoadout] = &[
    FixtureLoadout {
        name: "Scenario Green Dragon food",
        carry: &[("Lobster", GREEN_DRAGON_BASE_FOOD as u32)],
    },
    FixtureLoadout {
        name: "Scenario Green Dragon trip food",
        carry: &[("Lobster", GREEN_DRAGON_FOOD as u32)],
    },
];
const FIRE_GIANT_FIXTURE_LOADOUTS: &[FixtureLoadout] = &[FixtureLoadout {
    name: "Scenario Fire Giant food",
    carry: &[("Lobster", FIRE_GIANT_FOOD as u32)],
}];

pub(crate) fn combat_fixture_loadouts(card: &str) -> Option<&'static [FixtureLoadout]> {
    match card {
        "ChaosDruidKiller" => Some(CHAOS_DRUID_FIXTURE_LOADOUTS),
        "MossGiant" => Some(MOSS_GIANT_FIXTURE_LOADOUTS),
        "HillGiant" => Some(HILL_GIANT_FIXTURE_LOADOUTS),
        "GreenDragon" => Some(GREEN_DRAGON_FIXTURE_LOADOUTS),
        "FireGiant" => Some(FIRE_GIANT_FIXTURE_LOADOUTS),
        "RockCrab" => Some(ROCK_CRAB_FIXTURE_LOADOUTS),
        "AutoFighter" => Some(AUTO_FIGHTER_FIXTURE_LOADOUTS),
        "ArdyFighter" => Some(ARDY_FIGHTER_FIXTURE_LOADOUTS),
        _ => None,
    }
}

/// Shared melee-core seed: legal stats, food, ordinary weapon, empty loot,
/// then Start. Banking policy is explicit in the inject; these cells are not
/// bank-roundtrip proof. Scenario watch is selected-style XP; catalog adds
/// two engagements, a verified defeat, and exact loot where required.
struct CombatCorePlan {
    name: &'static str,
    card: &'static str,
    tele: WorldTile,
    radius: i32,
    food_alias: &'static str,
    food_id: i32,
    food_count: i32,
    weapon_alias: &'static str,
    weapon_id: i32,
    extra_give: &'static [(&'static str, i32, i32)],
    /// Pre-Start wear step: the step's own name plus the item id its
    /// `Proof::EquipmentId` arm acknowledges. The label belongs to the item
    /// ("Dragonfire shield", "Adamant scimitar"), so it stays accurate when
    /// the helper is reused outside the shield cells.
    wear: Option<(&'static str, i32)>,
    loot_empty: &'static [i32],
    inject: &'static [ScriptSettingInject],
    /// The native quest prerequisite completed before the stat/inventory
    /// reset and the hostile-field teleport (never a fabricated stage: the
    /// quest's own completion script runs and its journal row is
    /// acknowledged before Start).
    complete_quest: Option<NativeQuestPrereq>,
    thieving: i32,
    agility: i32,
}

#[derive(Clone, Copy)]
struct PreparedCombatPlan {
    level: i32,
    extra_give: &'static [(&'static str, i32, i32)],
    wear: &'static [(&'static str, i32)],
}

const TIER40_RUNE_ARMOUR_GIVE: &[(&str, i32, i32)] = &[
    ("rune_chainbody", RUNE_CHAINBODY_ID, 1),
    ("rune_platelegs", RUNE_PLATELEGS_ID, 1),
    ("rune_full_helm", RUNE_FULL_HELM_ID, 1),
];

const TIER40_RUNE_ARMOUR_WEAR: &[(&str, i32)] = &[
    (
        "wear and acknowledge Rune chainbody before hostile-field teleport",
        RUNE_CHAINBODY_ID,
    ),
    (
        "wear and acknowledge Rune platelegs before hostile-field teleport",
        RUNE_PLATELEGS_ID,
    ),
    (
        "wear and acknowledge Rune full helm before hostile-field teleport",
        RUNE_FULL_HELM_ID,
    ),
];

fn combat_core_scenario(plan: CombatCorePlan) -> Scenario {
    combat_core_scenario_with_preparation(plan, None)
}

fn prepared_combat_core_scenario(
    plan: CombatCorePlan,
    preparation: PreparedCombatPlan,
) -> Scenario {
    let mut scenario = combat_core_scenario_with_preparation(plan, Some(preparation));
    insert_setstat_drain_before_hostile_tele(&mut scenario);
    scenario
}

fn apply_combat_qualification_budget(
    scenario: &mut Scenario,
    deadline: Duration,
    watch_game_ticks: u32,
) {
    scenario.settings.deadline = deadline;
    let start = scenario
        .steps
        .iter()
        .position(|step| matches!(step.kind, StepKind::StartScript))
        .expect("combat qualification has a Start step");
    for step in &mut scenario.steps[start + 1..] {
        step.wait.budget_ticks = step.wait.budget_ticks.max(watch_game_ticks);
    }
}

pub(crate) fn wear_combat_item_step(name: &'static str, id: i32) -> Step {
    Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(move |c, snapshot| {
                matches!(
                    Interactions::new(snapshot, c).wear(id),
                    SendResult::Sent { .. }
                )
            }),
        },
        wait: Wait {
            arm: Proof::EquipmentId { id },
            budget_ticks: 200,
        },
    }
}

/// Where a combat scenario teleports to fight and what it is called.
#[derive(Clone, Copy)]
struct CombatSite {
    name: &'static str,
    card: &'static str,
    tele: WorldTile,
    radius: i32,
}

/// The food a combat scenario seeds.
#[derive(Clone, Copy)]
struct CombatFood {
    food_alias: &'static str,
    food_id: i32,
    food_count: i32,
}

/// The weapon, extra gear, loot and bank settings of a banking combat scenario.
#[derive(Clone, Copy)]
struct CombatKit {
    weapon_alias: &'static str,
    weapon_id: i32,
    extra_give: &'static [(&'static str, i32, i32)],
    loot_empty: &'static [i32],
    inject: &'static [ScriptSettingInject],
    bank_alias: &'static str,
    bank_food_count: i32,
}

fn combat_bank_scenario(
    site: CombatSite,
    food: CombatFood,
    kit: CombatKit,
    thieving: i32,
    watches: &[(&'static str, Proof)],
) -> Scenario {
    combat_bank_scenario_with_preparation(site, food, kit, thieving, watches, None)
}

struct RemainingPreparedCombatBank {
    site: CombatSite,
    food: CombatFood,
    kit: CombatKit,
    prepared_level: i32,
    deadline: Duration,
    watch_ticks: u32,
    watches: &'static [(&'static str, Proof)],
}

fn remaining_prepared_combat_bank_scenario(plan: RemainingPreparedCombatBank) -> Scenario {
    let mut scenario = combat_bank_scenario_with_preparation(
        plan.site,
        plan.food,
        plan.kit,
        0,
        plan.watches,
        Some(PreparedCombatPlan {
            level: plan.prepared_level,
            extra_give: TIER40_RUNE_ARMOUR_GIVE,
            wear: TIER40_RUNE_ARMOUR_WEAR,
        }),
    );
    apply_combat_qualification_budget(&mut scenario, plan.deadline, plan.watch_ticks);
    scenario
}

mod ardy_fighter;
use ardy_fighter::ARDY_FIGHTER_FIXTURE_LOADOUTS;
mod fire_giant;
pub(crate) use ardy_fighter::*;
use fire_giant::FIRE_GIANT_FOOD;
pub(crate) use fire_giant::*;
