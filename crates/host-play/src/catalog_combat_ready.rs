use super::*;

pub fn combat_baseline_ready(baseline: &Observation, spec: CombatSpec) -> bool {
    let food_ok = combat_food_ready(baseline, spec);
    let style_ok = combat_style_ready(baseline, spec);
    let extra_ok = combat_extra_ready(baseline, spec);
    // The consumable branch starts from an unspent, unboosted state: a seeded
    // boost or an already-armed bar would let the run "pass" without the sip
    // or the special it is meant to prove.
    let consumable_ok = combat_consumable_ready(baseline, spec);
    near(baseline.tile, spec.stand, spec.radius)
        && baseline.level("hitpoints") >= COMBAT_ATTACK_LEVEL
        && food_ok
        && style_ok
        && combat_loot_count(baseline, spec.loot) == 0
        && !combat_noted(baseline)
        && extra_ok
        && consumable_ok
}

fn combat_food_ready(baseline: &Observation, spec: CombatSpec) -> bool {
    match spec.style {
        CombatStyleWitness::FireStrike => baseline.item_id(spec.food_id) == spec.food_count,
        CombatStyleWitness::Ranged | CombatStyleWitness::Strength if spec.food_count == 0 => true,
        CombatStyleWitness::Ranged | CombatStyleWitness::Strength => {
            baseline.item_id(spec.food_id) >= spec.food_count
        }
    }
}

fn combat_style_ready(baseline: &Observation, spec: CombatSpec) -> bool {
    match spec.style {
        CombatStyleWitness::Strength => {
            baseline.level("attack") >= COMBAT_ATTACK_LEVEL
                && baseline.level("strength") >= COMBAT_ATTACK_LEVEL
                && held_id(baseline, spec.weapon_id) >= 1
        }
        CombatStyleWitness::FireStrike => {
            baseline.level("magic") >= AUTO_FIGHTER_MAGE_LEVEL
                && baseline.effective_level("magic") >= AUTO_FIGHTER_MAGE_LEVEL
                && baseline.equipment_id(spec.weapon_id) == 1
                && baseline.item_id(spec.weapon_id) == 0
                && baseline.inventory_count("mindrune") == AUTO_FIGHTER_MAGE_CASTS
                && baseline.inventory_count("airrune") == AUTO_FIGHTER_MAGE_AIR_RUNES
        }
        // Both ranged pieces worn: the bow in the weapon slot and the projectile
        // stack in the ammo slot the source fires from.
        CombatStyleWitness::Ranged => {
            baseline.level("ranged") >= RANGED_LEVEL
                && baseline.equipment_id(spec.weapon_id) >= 1
                && spec
                    .projectile
                    .is_some_and(|ammo| baseline.equipment_id(ammo) >= 1)
        }
    }
}

fn combat_extra_ready(baseline: &Observation, spec: CombatSpec) -> bool {
    match spec.extra {
        CombatExtra::None => true,
        CombatExtra::RockActivation => baseline.dormant_rocks_seen,
        CombatExtra::DungeonKey => baseline.inventory_count("edgevilledungeonkey") == 1,
        CombatExtra::WornShield => {
            baseline.equipment_id(catalog_item_id("antidragonbreathshield")) == 1
                && baseline.tile.is_some_and(|tile| tile.1 >= WILDERNESS_MIN_Z)
        }
        CombatExtra::DungeonAmulet => {
            held_id(baseline, catalog_item_id("glarials_amulet_waterfall_quest")) >= 1
                && held_id(baseline, catalog_item_id("rope")) >= 1
                && baseline.tile.is_some_and(|tile| tile.1 >= DUNGEON_MIN_Z)
        }
        CombatExtra::StolenFood => {
            baseline.level("thieving") >= 5
                && stall_food(baseline) == 0
                && baseline.inventory_count("chocolate_cake") == 0
        }
        CombatExtra::DungeonApproach => {
            held_id(baseline, catalog_item_id("glarials_amulet_waterfall_quest")) >= 1
                && held_id(baseline, catalog_item_id("rope")) >= 1
                && baseline.tile.is_some_and(|tile| tile.1 < DUNGEON_MIN_Z)
        }
    }
}

fn combat_consumable_ready(baseline: &Observation, spec: CombatSpec) -> bool {
    match spec.consumable {
        CombatConsumable::None => true,
        CombatConsumable::Special => {
            baseline.equipment_id(spec.weapon_id) >= 1
                && baseline.varp(SA_ARMED_VARP) != SA_ARMED_VALUE
        }
        CombatConsumable::Potions => {
            baseline.inventory_count("3dose2attack") >= 1
                && baseline.inventory_count("2dose2attack") == 0
                && baseline.inventory_count("3dose2strength") >= 1
                && baseline.inventory_count("2dose2strength") == 0
                && baseline.effective_level("attack") <= baseline.level("attack")
                && baseline.effective_level("strength") <= baseline.level("strength")
        }
    }
}

pub(super) fn prepared_combat_baseline_ready(case: CoreCase, baseline: &Observation) -> bool {
    // Mage is 70 Magic/Defence/HP with staff+shield. Rune armour and a
    // scimitar would falsify this branch; check it before armour_ready.
    if case == CoreCase::GreenDragonMagePrepared {
        return green_dragon_mage_prepared_ready(baseline);
    }
    let armour_ready = [
        catalog_item_id("rune_chainbody"),
        catalog_item_id("rune_platelegs"),
        catalog_item_id("rune_full_helm"),
    ]
    .into_iter()
    .all(|id| baseline.equipment_id(id) == 1);
    let Some(exact_stats) = exact_stats_ready(case, baseline) else {
        return false;
    };
    let Some(exact_food) = exact_food_ready(case, baseline) else {
        return false;
    };
    let exact_profile = exact_stats && armour_ready && exact_food;
    exact_profile && case_profile_ready(case, baseline)
}

fn green_dragon_mage_prepared_ready(baseline: &Observation) -> bool {
    ["magic", "defence", "hitpoints"]
        .into_iter()
        .all(|stat| baseline.level(stat) == REMAINING_COMBAT_PREPARED_LEVEL)
        && baseline.inventory_count("lobster") == GREEN_DRAGON_FOOD
        && baseline.equipment_id(catalog_item_id("staff_of_fire")) == 1
        && baseline.inventory_count("staff_of_fire") == 0
        && baseline.equipment_id(catalog_item_id("antidragonbreathshield")) == 1
        && baseline.inventory_count("antidragonbreathshield") == 0
        && baseline.inventory_count("mindrune") == AUTO_FIGHTER_MAGE_CASTS
        && baseline.inventory_count("airrune") == AUTO_FIGHTER_MAGE_AIR_RUNES
        && baseline.inventory_count("rune_scimitar") == 0
        && baseline.equipment_id(catalog_item_id("rune_scimitar")) == 0
        && [
            catalog_item_id("rune_chainbody"),
            catalog_item_id("rune_platelegs"),
            catalog_item_id("rune_full_helm"),
        ]
        .into_iter()
        .all(|id| baseline.equipment_id(id) == 0 && baseline.item_id(id) == 0)
}

fn exact_stats_ready(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::GreenDragonSpecialPrepared => ["attack", "strength", "defence", "hitpoints"]
            .into_iter()
            .all(|stat| baseline.level(stat) == REMAINING_COMBAT_PREPARED_LEVEL),
        CoreCase::GreenDragonPrepared | CoreCase::FireGiantPrepared => {
            baseline.level("defence") == COMBAT_ATTACK_LEVEL
        }
        CoreCase::GreenDragonPotionsPrepared => ["attack", "strength", "defence", "hitpoints"]
            .into_iter()
            .all(|stat| baseline.level(stat) == REMAINING_COMBAT_PREPARED_LEVEL),
        CoreCase::GreenDragonTele => ["attack", "strength", "defence", "hitpoints"]
            .into_iter()
            .all(|stat| baseline.level(stat) == GREEN_DRAGON_TELE_PREPARED_LEVEL),
        CoreCase::GreenDragonBankPrepared
        | CoreCase::GreenDragonBankDefaultPrepared
        | CoreCase::FireGiantBankPrepared
        | CoreCase::FireGiantCamelotPrepared => ["attack", "strength", "defence", "hitpoints"]
            .into_iter()
            .all(|stat| baseline.level(stat) == BANK_PRESSURE_PREPARED_LEVEL),
        CoreCase::MossGiantPrepared | CoreCase::HillGiantBankPrepared => {
            ["attack", "strength", "defence", "hitpoints"]
                .into_iter()
                .all(|stat| baseline.level(stat) == REMAINING_COMBAT_PREPARED_LEVEL)
        }
        _ => return None,
    };
    Some(ready)
}

fn exact_food_ready(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::GreenDragonPrepared => {
            baseline.inventory_count("lobster") == GREEN_DRAGON_BASE_FOOD
        }
        CoreCase::GreenDragonSpecialPrepared | CoreCase::GreenDragonPotionsPrepared => {
            baseline.inventory_count("lobster") == GREEN_DRAGON_FOOD
        }
        CoreCase::GreenDragonBankPrepared | CoreCase::GreenDragonBankDefaultPrepared => {
            baseline.inventory_count("lobster") == GREEN_DRAGON_BANK_PREPARED_FOOD
        }
        CoreCase::GreenDragonTele => baseline.inventory_count("lobster") == 0,
        CoreCase::FireGiantPrepared => baseline.inventory_count("lobster") == FIRE_GIANT_FOOD,
        CoreCase::FireGiantBankPrepared | CoreCase::FireGiantCamelotPrepared => {
            baseline.inventory_count("lobster") == FIRE_GIANT_BANK_PREPARED_INITIAL_FOOD
        }
        CoreCase::MossGiantPrepared => baseline.inventory_count("lobster") == MOSS_GIANT_FOOD,
        CoreCase::HillGiantBankPrepared => baseline.inventory_count("trout") == HILL_GIANT_FOOD,
        _ => return None,
    };
    Some(ready)
}

fn case_profile_ready(case: CoreCase, baseline: &Observation) -> bool {
    green_dragon_profile_ready(case, baseline)
        .or_else(|| giant_profile_ready(case, baseline))
        .unwrap_or(false)
}

fn green_dragon_profile_ready(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::GreenDragonPrepared => {
            baseline.inventory_count("rune_scimitar") == 1
                && baseline.equipment_id(catalog_item_id("rune_scimitar")) == 0
        }
        CoreCase::GreenDragonSpecialPrepared => {
            baseline.inventory_count("dragon_dagger") == 0
                && baseline.equipment_id(catalog_item_id("dragon_dagger")) == 1
                && baseline.inventory_count("antidragonbreathshield") == 0
                && baseline.varp(SA_ENERGY_VARP) >= DRAGON_DAGGER_SPECIAL_COST
        }
        CoreCase::GreenDragonPotionsPrepared => {
            baseline.inventory_count("rune_scimitar") == 1
                && baseline.equipment_id(catalog_item_id("rune_scimitar")) == 0
        }
        CoreCase::GreenDragonBankPrepared | CoreCase::GreenDragonBankDefaultPrepared => {
            baseline.inventory_count("rune_scimitar") == 0
                && baseline.equipment_id(catalog_item_id("rune_scimitar")) == 1
                && baseline.inventory_count("antidragonbreathshield") == 0
                && baseline.equipment_id(catalog_item_id("antidragonbreathshield")) == 1
        }
        CoreCase::GreenDragonTele => {
            baseline.inventory_count("rune_scimitar") == 0
                && baseline.equipment_id(catalog_item_id("rune_scimitar")) == 1
                && baseline.inventory_count("antidragonbreathshield") == 0
                && baseline.equipment_id(catalog_item_id("antidragonbreathshield")) == 1
                && baseline.level("magic") >= VARROCK_TELE_MAGIC
                && baseline.inventory_count("lawrune") >= 1
                && baseline.inventory_count("airrune") >= 3
                && baseline.inventory_count("firerune") >= 1
                && baseline.effective_level("hitpoints") == GREEN_DRAGON_TELE_PREPARED_HP
        }
        _ => return None,
    };
    Some(ready)
}

fn giant_profile_ready(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::FireGiantPrepared => {
            baseline.inventory_count("rune_scimitar") == 0
                && baseline.equipment_id(catalog_item_id("rune_scimitar")) == 1
        }
        CoreCase::FireGiantBankPrepared => {
            baseline.inventory_count("rune_scimitar") == 0
                && baseline.equipment_id(catalog_item_id("rune_scimitar")) == 1
        }
        CoreCase::FireGiantCamelotPrepared => {
            baseline.inventory_count("rune_scimitar") == 0
                && baseline.equipment_id(catalog_item_id("rune_scimitar")) == 1
                && baseline.equipment_id(catalog_item_id("glarials_amulet_waterfall_quest")) == 1
                && baseline.inventory_count("glarials_amulet_waterfall_quest") == 0
                && baseline.level("magic") >= CAMELOT_TELE_MAGIC
                && baseline.effective_level("magic") >= CAMELOT_TELE_MAGIC
                && baseline.inventory_count("airrune") >= CAMELOT_AIR_CARRY
                && baseline.inventory_count("lawrune") >= CAMELOT_LAW_CARRY
        }
        CoreCase::MossGiantPrepared => {
            baseline.inventory_count("rune_scimitar") == 0
                && baseline.equipment_id(catalog_item_id("rune_scimitar")) == 1
        }
        CoreCase::HillGiantBankPrepared => {
            baseline.inventory_count("adamant_scimitar") == 0
                && baseline.equipment_id(catalog_item_id("adamant_scimitar")) == 1
                && baseline.inventory_count("edgevilledungeonkey") == 1
        }
        _ => return None,
    };
    Some(ready)
}
