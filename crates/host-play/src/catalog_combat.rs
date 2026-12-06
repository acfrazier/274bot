use super::*;

pub use super::combat_cycles::{
    combat_loot_id, qualified_mage_branch, ChickenKillerBankCycle, CombatApproachCycle,
    CombatBankCycle, CombatCoreCycle, CombatDartBranchCycle,
};
pub use super::combat_ready::combat_baseline_ready;
pub(super) use super::combat_ready::prepared_combat_baseline_ready;

/// Bank-only MossGiant dart Start. Worn-gear combat_baseline_ready(Ranged) is
/// the wrong predicate here: the script has to withdraw and equip 806.
pub fn moss_giant_dart_baseline_ready(baseline: &Observation) -> bool {
    let bank_ready = baseline.bank_open
        && baseline.bank_loaded
        && baseline.bank_count("bronze_dart") == MOSS_GIANT_DART_SUPPLY
        && baseline.bank_count("lobster") == MOSS_GIANT_DART_BANK_FOOD;
    near(baseline.tile, MOSS_GIANT_BANK, 2)
        && empty_pack(baseline)
        && empty_worn(baseline)
        && baseline.level("ranged") >= MOSS_GIANT_DART_RANGED
        && baseline.level("defence") >= COMBAT_ATTACK_LEVEL
        && baseline.level("hitpoints") >= COMBAT_ATTACK_LEVEL
        && held_id(baseline, catalog_item_id("bronze_dart")) == 0
        && held_id(baseline, catalog_item_id("rune_arrow")) == 0
        && baseline.inventory_count("lobster") == 0
        && baseline.bank_count("rune_arrow") == 0
        && bank_ready
}
#[derive(Debug, Clone, Copy)]
pub struct CombatSpec {
    pub target: &'static str,
    pub stand: (i32, i32, i32),
    pub radius: i32,
    pub food_id: i32,
    pub food_count: i32,
    pub weapon_id: i32,
    pub style: CombatStyleWitness,
    pub loot: CombatLoot,
    pub extra: CombatExtra,
    /// Worn projectile the ranged branch consumes (arrows in the ammo slot).
    pub projectile: Option<i32>,
    /// The extra consumable transition this branch must actually execute.
    pub consumable: CombatConsumable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombatStyleWitness {
    Strength,
    FireStrike,
    Ranged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombatConsumable {
    None,
    /// `useSpecial=true`: the spec bar arms and `%sa_energy` pays the cost.
    Special,
    /// `usePotions=true`: a dose leaves the flask and the boost lands mid-fight.
    Potions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombatLoot {
    HerbLawNature,
    BigBones,
    BigBonesOrLimpwurt,
    DragonBonesOrHide,
    /// Both guaranteed Green dragon drops must increase after Start.
    /// `DragonBonesOrHide` cannot distinguish that pair from two of one id.
    DragonBonesAndHide,
    /// Guard-drop pack stock: any one of the six verifiable Guard drops
    /// ([`GUARD_DROP_IDS`]) landing in the pack. ArdyFighter lists the same
    /// names in `DEFAULT_LOOT`.
    GuardDrop,
    /// Plain Bones (526) in the pack: the Guard's guaranteed death drop that
    /// AutoFighter bank injects as its only `loot` with burial off.
    Bones,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombatExtra {
    None,
    DungeonKey,
    RockActivation,
    WornShield,
    DungeonAmulet,
    StolenFood,
    /// FireGiant `EnterDungeon` from the raft: Start is on the surface.
    DungeonApproach,
}

/// The combat spec for a case, from the first group that names it.
pub fn combat_spec(case: CoreCase) -> Option<CombatSpec> {
    super::combat_specs::combat_spec_chaos_druid(case)
        .or_else(|| super::combat_specs::combat_spec_moss_giant_prepared(case))
        .or_else(|| super::combat_specs::combat_spec_auto_fighter_mage(case))
        .or_else(|| super::combat_specs::combat_spec_green_dragon(case))
        .or_else(|| super::combat_specs::combat_spec_fire_giant(case))
        .or_else(|| super::combat_specs::combat_spec_moss_giant_bank(case))
        .or_else(|| super::combat_specs::combat_spec_green_dragon_bank(case))
        .or_else(|| super::combat_specs::combat_spec_fire_giant_approach(case))
}

/// The declared bank trip a bank cell has to execute: the pack stock that has
/// to land in the bank, the card's own booth stand, the food the card restocks
/// there (when it restocks at all) and the tile the trip returns to before
/// further work. Values are the frozen cards' own tiles and keep-lists; see
/// `docs/compat/05-options-149.md` and `docs/compat/05-options-150.md`.
#[derive(Debug, Clone, Copy)]
pub struct CombatBankSpec {
    /// Pack-to-bank stock: the card's own loot or carried-food class. Any one
    /// of these ids counts, because the source's matcher is per item.
    pub deposit: &'static [i32],
    /// The bank the card's own walk opens a booth at.
    pub stand: (i32, i32, i32),
    pub stand_radius: i32,
    /// Food the trip withdraws back into the pack, when the card restocks.
    pub restock: Option<i32>,
    /// Exact post-withdrawal pack count when this fixture selects one.
    pub restock_count: Option<i32>,
    /// Where the trip returns before further work.
    pub ret: (i32, i32, i32),
    pub ret_radius: i32,
    /// Optional waypoint the trip has to visit before the booth: Varrock land
    /// for GreenDragon tele, barrel wash-up for FireGiant barrel exit.
    pub via: Option<(i32, i32, i32)>,
    pub via_radius: i32,
    /// The via tile is a spellbook teleport: Magic XP has to land with it.
    pub via_magic: bool,
    /// When false, the bank trip itself is the cell (tele escape). The
    /// reviewed two-engagement combat core is not required.
    pub require_combat: bool,
    /// A death/recovery path cannot substitute for this fixture's intended
    /// escape route.
    pub forbid_death: bool,
}

pub fn combat_bank_spec(case: CoreCase) -> Option<CombatBankSpec> {
    super::combat_bank_specs::combat_bank_spec_auto_fighter_bank(case)
        .or_else(|| super::combat_bank_specs::combat_bank_spec_chaos_druid_bank(case))
        .or_else(|| super::combat_bank_specs::combat_bank_spec_green_dragon_tele(case))
}

pub fn combat_noted(observation: &Observation) -> bool {
    noted_herb_id_held(observation)
        || observation.inventory_count("cert_big_bones") > 0
        || observation.bank_count("cert_big_bones") > 0
        || observation.inventory_count("cert_limpwurt_root") > 0
        || observation.bank_count("cert_limpwurt_root") > 0
        || observation.inventory_count("cert_bones") > 0
        || observation.bank_count("cert_bones") > 0
        || observation.inventory_count("cert_dragon_bones") > 0
        || observation.bank_count("cert_dragon_bones") > 0
        || observation.inventory_count("cert_dragonhide_green") > 0
        || observation.bank_count("cert_dragonhide_green") > 0
        || observation.inventory_count("cert_antidragonbreathshield") > 0
        || observation.bank_count("cert_antidragonbreathshield") > 0
        || observation.inventory_count("cert_casket") > 0
        || observation.bank_count("cert_casket") > 0
        || observation.inventory_count("cert_uncut_sapphire") > 0
        || observation.bank_count("cert_uncut_sapphire") > 0
        || noted_stall_food(observation) > 0
}

pub fn noted_herb_id_held(observation: &Observation) -> bool {
    observation
        .item_ids
        .keys()
        .copied()
        .chain(observation.bank_ids.keys().copied())
        .any(noted_herb_id)
}

pub fn combat_loot_count(observation: &Observation, loot: CombatLoot) -> i32 {
    match loot {
        CombatLoot::HerbLawNature => {
            observation.inventory_count("naturerune")
                + observation.inventory_count("lawrune")
                + observation
                    .item_ids
                    .iter()
                    .filter(|(id, _)| unidentified_herb_id(**id))
                    .map(|(_, count)| *count)
                    .sum::<i32>()
        }
        CombatLoot::BigBones => observation.inventory_count("big_bones"),
        CombatLoot::BigBonesOrLimpwurt => {
            observation.inventory_count("big_bones") + observation.inventory_count("limpwurt_root")
        }
        CombatLoot::DragonBonesOrHide | CombatLoot::DragonBonesAndHide => {
            observation.inventory_count("dragon_bones")
                + observation.inventory_count("dragonhide_green")
        }
        CombatLoot::GuardDrop => GUARD_DROP_IDS
            .iter()
            .map(|id| observation.item_id(*id))
            .sum(),
        CombatLoot::Bones => observation.inventory_count("bones"),
        CombatLoot::None => 0,
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct CombatNpcLast {
    pub name: String,
    pub health: i32,
    pub animation: i32,
    pub tile: (i32, i32, i32),
    pub engaged: bool,
    pub defeated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CombatFact {
    pub kind: &'static str,
    pub index: usize,
    pub name: String,
    pub health: i32,
    pub animation: i32,
    pub loot_id: Option<i32>,
    pub zero_health: bool,
}

// JSON objects cannot encode tuple keys. Retain each ground-count fact as a
// named row while keeping the observer's keyed map unchanged.
pub fn serialize_ground_counts<S: serde::Serializer>(
    counts: &BTreeMap<(i32, i32, i32, i32), i32>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct GroundCount {
        id: i32,
        x: i32,
        z: i32,
        level: i32,
        count: i32,
    }
    serializer.collect_seq(
        counts
            .iter()
            .map(|(&(id, x, z, level), &count)| GroundCount {
                id,
                x,
                z,
                level,
                count,
            }),
    )
}
