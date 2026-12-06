use super::*;

// The per-case combat specs, grouped so each lookup stays within the complexity budget.
/// Cases starting at ChaosDruid.
pub(super) fn combat_spec_chaos_druid(case: CoreCase) -> Option<CombatSpec> {
    match case {
        CoreCase::ChaosDruid => Some(CombatSpec {
            target: "Chaos druid",
            stand: CHAOS_DRUID_FIELD,
            radius: 14,
            food_id: catalog_item_id("lobster"),
            food_count: CHAOS_DRUID_FOOD,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::HerbLawNature,
            extra: CombatExtra::None,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        // `location=Chaos Druid Tower`: surface camp r4, Thieving 46 door, same
        // Chaos druid display name and Herb/Law/Nature pickup as Edgeville.
        CoreCase::ChaosDruidTower => Some(CombatSpec {
            target: "Chaos druid",
            stand: CHAOS_DRUID_TOWER_FIELD,
            radius: 4,
            food_id: catalog_item_id("lobster"),
            food_count: CHAOS_DRUID_FOOD,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::HerbLawNature,
            extra: CombatExtra::None,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        // `location=Yanille Dungeon`: warrior room target identity differs; loot
        // still the card's selected Herb/Law/Nature set.
        CoreCase::ChaosDruidYanille => Some(CombatSpec {
            target: "Chaos druid warrior",
            stand: CHAOS_DRUID_YANILLE_FIELD,
            radius: 8,
            food_id: catalog_item_id("lobster"),
            food_count: CHAOS_DRUID_FOOD,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::HerbLawNature,
            extra: CombatExtra::None,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        CoreCase::MossGiant => Some(CombatSpec {
            target: "Moss giant",
            stand: MOSS_GIANT_SAFESPOT,
            radius: 10,
            food_id: catalog_item_id("lobster"),
            food_count: MOSS_GIANT_FOOD,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::BigBones,
            extra: CombatExtra::None,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        _ => None,
    }
}

/// Cases starting at MossGiantPrepared.
pub(super) fn combat_spec_moss_giant_prepared(case: CoreCase) -> Option<CombatSpec> {
    match case {
        CoreCase::MossGiantPrepared => Some(CombatSpec {
            target: "Moss giant",
            stand: MOSS_GIANT_SAFESPOT,
            radius: 10,
            food_id: catalog_item_id("lobster"),
            food_count: MOSS_GIANT_FOOD,
            weapon_id: catalog_item_id("rune_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::BigBones,
            extra: CombatExtra::None,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        // Observe reuse only. Bank-only dart Start is empty; do not feed this
        // spec to combat_baseline_ready(Ranged) or CombatCoreCycle::qualified().
        CoreCase::MossGiantDart => Some(CombatSpec {
            target: "Moss giant",
            stand: MOSS_GIANT_SAFESPOT,
            radius: MOSS_GIANT_DART_FIELD_RADIUS,
            food_id: catalog_item_id("lobster"),
            food_count: 0,
            weapon_id: catalog_item_id("bronze_dart"),
            style: CombatStyleWitness::Ranged,
            loot: CombatLoot::None,
            extra: CombatExtra::None,
            projectile: Some(catalog_item_id("bronze_dart")),
            consumable: CombatConsumable::None,
        }),
        CoreCase::HillGiant => Some(CombatSpec {
            target: "Giant",
            stand: HILL_GIANT_PIT,
            radius: 16,
            food_id: catalog_item_id("trout"),
            food_count: HILL_GIANT_FOOD,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::BigBonesOrLimpwurt,
            extra: CombatExtra::DungeonKey,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        CoreCase::AutoFighter => Some(CombatSpec {
            target: "Guard",
            stand: ARDY_THIEVER_STAND,
            radius: 8,
            food_id: catalog_item_id("trout"),
            food_count: AUTO_FIGHTER_FOOD,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::None,
            extra: CombatExtra::None,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        _ => None,
    }
}

/// Cases starting at AutoFighterMage.
pub(super) fn combat_spec_auto_fighter_mage(case: CoreCase) -> Option<CombatSpec> {
    match case {
        CoreCase::AutoFighterMage => Some(CombatSpec {
            target: "Guard",
            stand: ARDY_THIEVER_STAND,
            radius: 8,
            food_id: catalog_item_id("trout"),
            food_count: AUTO_FIGHTER_FOOD,
            weapon_id: catalog_item_id("staff_of_fire"),
            style: CombatStyleWitness::FireStrike,
            loot: CombatLoot::None,
            extra: CombatExtra::None,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        // `combatStyle=range`: the source selects the rapid combat mode itself
        // and fires the worn Bronze arrow stack, so both transitions are the
        // witnessed outcome instead of a prepared state.
        CoreCase::AutoFighterRange => Some(CombatSpec {
            target: "Guard",
            stand: ARDY_THIEVER_STAND,
            radius: 8,
            food_id: catalog_item_id("trout"),
            food_count: AUTO_FIGHTER_FOOD,
            weapon_id: catalog_item_id("maple_shortbow"),
            style: CombatStyleWitness::Ranged,
            loot: CombatLoot::None,
            extra: CombatExtra::None,
            projectile: Some(catalog_item_id("bronze_arrow")),
            consumable: CombatConsumable::None,
        }),
        CoreCase::RockCrab => Some(CombatSpec {
            target: "Rock Crab",
            stand: ROCK_CRAB_SAFE_STAND,
            radius: 2,
            food_id: catalog_item_id("lobster"),
            food_count: ROCK_CRAB_FOOD,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::None,
            extra: CombatExtra::RockActivation,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        // RockCrab's own `AmmoLogic.sweepPlan` branch: dormant Rocks into a crab,
        // rapid combat mode, and a worn projectile stack that actually shrinks.
        CoreCase::RockCrabRange => Some(CombatSpec {
            target: "Rock Crab",
            stand: ROCK_CRAB_SAFE_STAND,
            radius: 2,
            food_id: catalog_item_id("lobster"),
            food_count: ROCK_CRAB_FOOD,
            weapon_id: catalog_item_id("maple_shortbow"),
            style: CombatStyleWitness::Ranged,
            loot: CombatLoot::None,
            extra: CombatExtra::RockActivation,
            projectile: Some(catalog_item_id("bronze_arrow")),
            consumable: CombatConsumable::None,
        }),
        _ => None,
    }
}

/// Cases starting at GreenDragon.
pub(super) fn combat_spec_green_dragon(case: CoreCase) -> Option<CombatSpec> {
    match case {
        CoreCase::GreenDragon | CoreCase::GreenDragonPrepared => Some(CombatSpec {
            target: "Green dragon",
            stand: GREEN_DRAGON_FIELD,
            radius: 22,
            food_id: catalog_item_id("lobster"),
            food_count: GREEN_DRAGON_BASE_FOOD,
            weapon_id: catalog_item_id("rune_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::DragonBonesOrHide,
            extra: CombatExtra::WornShield,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        // Fire Strike branch on the enabled GreenDragon card. Loot stays None:
        // this cell does not claim a full kill unless a later hop proves one.
        CoreCase::GreenDragonMagePrepared => Some(CombatSpec {
            target: "Green dragon",
            stand: GREEN_DRAGON_FIELD,
            radius: 22,
            food_id: catalog_item_id("lobster"),
            food_count: GREEN_DRAGON_FOOD,
            weapon_id: catalog_item_id("staff_of_fire"),
            style: CombatStyleWitness::FireStrike,
            loot: CombatLoot::None,
            extra: CombatExtra::WornShield,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        // `useSpecial=true` with the dragon dagger: the bar arms and `%sa_energy`
        // pays the 250 cost, so a queued-but-unspent arming cannot qualify.
        CoreCase::GreenDragonSpecial | CoreCase::GreenDragonSpecialPrepared => Some(CombatSpec {
            target: "Green dragon",
            stand: GREEN_DRAGON_FIELD,
            radius: 22,
            food_id: catalog_item_id("lobster"),
            food_count: GREEN_DRAGON_FOOD,
            weapon_id: catalog_item_id("dragon_dagger"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::None,
            extra: CombatExtra::WornShield,
            projectile: None,
            consumable: CombatConsumable::Special,
        }),
        // `usePotions=true`: a three-dose flask becomes its two-dose form and the
        // native boost has to land on the matching skill during the fight.
        CoreCase::GreenDragonPotions | CoreCase::GreenDragonPotionsPrepared => Some(CombatSpec {
            target: "Green dragon",
            stand: GREEN_DRAGON_FIELD,
            radius: 22,
            food_id: catalog_item_id("lobster"),
            food_count: GREEN_DRAGON_FOOD,
            weapon_id: catalog_item_id("rune_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::None,
            extra: CombatExtra::WornShield,
            projectile: None,
            consumable: CombatConsumable::Potions,
        }),
        _ => None,
    }
}

/// Cases starting at FireGiant.
pub(super) fn combat_spec_fire_giant(case: CoreCase) -> Option<CombatSpec> {
    match case {
        CoreCase::FireGiant => Some(CombatSpec {
            target: "Fire giant",
            stand: FIRE_GIANT_ROOM,
            radius: 10,
            food_id: catalog_item_id("lobster"),
            food_count: FIRE_GIANT_FOOD,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::BigBones,
            extra: CombatExtra::DungeonAmulet,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        CoreCase::FireGiantPrepared => Some(CombatSpec {
            target: "Fire giant",
            stand: FIRE_GIANT_ROOM,
            radius: 10,
            food_id: catalog_item_id("lobster"),
            food_count: FIRE_GIANT_FOOD,
            weapon_id: catalog_item_id("rune_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::BigBones,
            extra: CombatExtra::DungeonAmulet,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        CoreCase::ArdyFighter => Some(CombatSpec {
            target: "Guard",
            stand: ARDY_THIEVER_STAND,
            radius: 12,
            food_id: catalog_item_id("cake"),
            food_count: 0,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::None,
            extra: CombatExtra::StolenFood,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        // The five bank cells keep their card's combat shape; the bank trip
        // itself is declared in `combat_bank_spec`. Prepared food differs from
        // the plain core where the card's own trip rule needs a shortfall
        // (MossGiant banks when the pack runs dry, ChaosDruidKiller when the
        // carried food is under `foodWithdraw`). AutoFighter finishes its
        // fights instantly at these levels, so the cell's trip end is the
        // injected `bankAtLootSlots=1`: the loot class is the card's injected
        // `loot=[Bones]` (the Guard's guaranteed drop, burial off), and the
        // pack starts empty of it.
        CoreCase::AutoFighterBank => Some(CombatSpec {
            target: "Guard",
            stand: ARDY_THIEVER_STAND,
            radius: 8,
            food_id: catalog_item_id("trout"),
            food_count: AUTO_FIGHTER_FOOD,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::Bones,
            extra: CombatExtra::None,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        _ => None,
    }
}

/// Cases starting at MossGiantBank.
pub(super) fn combat_spec_moss_giant_bank(case: CoreCase) -> Option<CombatSpec> {
    match case {
        CoreCase::MossGiantBank => Some(CombatSpec {
            target: "Moss giant",
            stand: MOSS_GIANT_SAFESPOT,
            radius: 10,
            food_id: catalog_item_id("lobster"),
            food_count: MOSS_GIANT_BANK_FOOD,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::BigBones,
            extra: CombatExtra::None,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        CoreCase::HillGiantBank | CoreCase::HillGiantBankPrepared => Some(CombatSpec {
            target: "Giant",
            stand: HILL_GIANT_PIT,
            radius: 16,
            food_id: catalog_item_id("trout"),
            food_count: HILL_GIANT_FOOD,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::BigBonesOrLimpwurt,
            extra: CombatExtra::DungeonKey,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        CoreCase::ChaosDruidBank => Some(CombatSpec {
            target: "Chaos druid",
            stand: CHAOS_DRUID_FIELD,
            radius: 14,
            food_id: catalog_item_id("lobster"),
            food_count: CHAOS_DRUID_BANK_FOOD,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::HerbLawNature,
            extra: CombatExtra::None,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        CoreCase::ArdyFighterBank => Some(CombatSpec {
            target: "Guard",
            stand: ARDY_THIEVER_STAND,
            radius: 12,
            food_id: catalog_item_id("cake"),
            food_count: 0,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            // The card's own DEFAULT_LOOT is already the Guard-reachable
            // names; `bankEveryItems=1` ends the trip on the first of those
            // drops. Pack starts empty of the class so the deposit cannot be
            // a pre-Start seed. StolenFood extra stays: the Baker's stall is
            // this card's restock.
            loot: CombatLoot::GuardDrop,
            extra: CombatExtra::StolenFood,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        _ => None,
    }
}

/// Cases starting at GreenDragonBank.
pub(super) fn combat_spec_green_dragon_bank(case: CoreCase) -> Option<CombatSpec> {
    match case {
        CoreCase::GreenDragonBank => Some(CombatSpec {
            target: "Green dragon",
            stand: GREEN_DRAGON_FIELD,
            radius: 22,
            food_id: catalog_item_id("lobster"),
            food_count: GREEN_DRAGON_FOOD,
            weapon_id: catalog_item_id("rune_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::DragonBonesOrHide,
            extra: CombatExtra::WornShield,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        CoreCase::GreenDragonBankPrepared => Some(CombatSpec {
            target: "Green dragon",
            stand: GREEN_DRAGON_FIELD,
            radius: 22,
            food_id: catalog_item_id("lobster"),
            food_count: GREEN_DRAGON_BANK_PREPARED_FOOD,
            weapon_id: catalog_item_id("rune_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::DragonBonesOrHide,
            extra: CombatExtra::WornShield,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        CoreCase::GreenDragonBankDefaultPrepared => Some(CombatSpec {
            target: "Green dragon",
            stand: GREEN_DRAGON_FIELD,
            radius: 22,
            food_id: catalog_item_id("lobster"),
            food_count: GREEN_DRAGON_BANK_PREPARED_FOOD,
            weapon_id: catalog_item_id("rune_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::DragonBonesAndHide,
            extra: CombatExtra::WornShield,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        // Teleport escape is Magic XP + Varrock land, then the Edgeville bank
        // trip. Combat kills are not this cell: a flee-walk to Edgeville
        // without Magic XP / Varrock land fails it.
        CoreCase::GreenDragonTele => Some(CombatSpec {
            target: "Green dragon",
            stand: GREEN_DRAGON_FIELD,
            radius: 22,
            food_id: catalog_item_id("lobster"),
            food_count: 0,
            weapon_id: catalog_item_id("rune_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::None,
            extra: CombatExtra::WornShield,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        _ => None,
    }
}

/// Cases starting at FireGiantApproach.
pub(super) fn combat_spec_fire_giant_approach(case: CoreCase) -> Option<CombatSpec> {
    match case {
        CoreCase::FireGiantApproach => Some(CombatSpec {
            target: "Fire giant",
            stand: FIRE_GIANT_RAFT,
            radius: 5,
            food_id: catalog_item_id("lobster"),
            food_count: FIRE_GIANT_FOOD,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::None,
            extra: CombatExtra::DungeonApproach,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        CoreCase::FireGiantBank => Some(CombatSpec {
            target: "Fire giant",
            stand: FIRE_GIANT_ROOM,
            radius: 10,
            food_id: catalog_item_id("lobster"),
            food_count: FIRE_GIANT_FOOD,
            weapon_id: catalog_item_id("adamant_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::BigBones,
            extra: CombatExtra::DungeonAmulet,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        CoreCase::FireGiantBankPrepared | CoreCase::FireGiantCamelotPrepared => Some(CombatSpec {
            target: "Fire giant",
            stand: FIRE_GIANT_ROOM,
            radius: 10,
            food_id: catalog_item_id("lobster"),
            food_count: FIRE_GIANT_BANK_PREPARED_INITIAL_FOOD,
            weapon_id: catalog_item_id("rune_scimitar"),
            style: CombatStyleWitness::Strength,
            loot: CombatLoot::BigBones,
            extra: CombatExtra::DungeonAmulet,
            projectile: None,
            consumable: CombatConsumable::None,
        }),
        _ => None,
    }
}
