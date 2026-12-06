use super::*;

// Service, teleport, shop, and combat Start baseline readiness predicates, grouped so each lookup stays within the complexity budget.
fn combat_group_baseline_ready(case: CoreCase, baseline: &Observation) -> bool {
    combat_spec(case).is_some_and(|spec| {
        combat_baseline_ready(baseline, spec) && combat_case_extra_ready(case, baseline)
    })
}

fn combat_case_extra_ready(case: CoreCase, baseline: &Observation) -> bool {
    match case {
        CoreCase::ChaosDruidTower => baseline.level("thieving") >= 46,
        CoreCase::ChaosDruidYanille => baseline.level("agility") >= 40,
        // Bank cells start from a wielded melee weapon: every one of
        // these cards deposits (or is told to deposit) the pack, so a
        // carried weapon would be stashed instead of used. Each
        // card's loot class is refused by `combat_baseline_ready` itself
        // (`combat_loot_count == 0`): the cell's deposit class must
        // not be seeded before Start.
        CoreCase::AutoFighterBank => {
            baseline.equipment_id(catalog_item_id("adamant_scimitar")) == 1
        }
        CoreCase::MossGiantBank => {
            baseline.equipment_id(catalog_item_id("adamant_scimitar")) == 1
                && baseline.inventory_count("lobster") == MOSS_GIANT_BANK_FOOD
        }
        CoreCase::HillGiantBank => {
            baseline.equipment_id(catalog_item_id("adamant_scimitar")) == 1
                && baseline.inventory_count("trout") == HILL_GIANT_FOOD
        }
        CoreCase::ChaosDruidBank => {
            baseline.equipment_id(catalog_item_id("adamant_scimitar")) == 1
                && baseline.inventory_count("lobster") == CHAOS_DRUID_BANK_FOOD
        }
        CoreCase::ArdyFighterBank => {
            // Guard-drop emptiness is `combat_baseline_ready`'s
            // `CombatLoot::GuardDrop` count == 0.
            baseline.equipment_id(catalog_item_id("adamant_scimitar")) == 1
                && baseline.inventory_count("cake") == 0
                && baseline.inventory_count("chocolate_cake") == 0
        }
        // The melee RockCrab core fights with the scoped weapon:
        // the frozen card's own GearEquip refuses the carried
        // fixture, so the cell has to arrive already wearing 1331
        // (the fixture's own pre-Start wear is the native proof).
        CoreCase::RockCrab => baseline.equipment_id(catalog_item_id("adamant_scimitar")) == 1,
        _ => combat_remaining_extra_ready(case, baseline),
    }
}

fn combat_remaining_extra_ready(case: CoreCase, baseline: &Observation) -> bool {
    match case {
        CoreCase::GreenDragonPrepared
        | CoreCase::GreenDragonSpecialPrepared
        | CoreCase::GreenDragonPotionsPrepared
        | CoreCase::GreenDragonBankPrepared
        | CoreCase::GreenDragonBankDefaultPrepared
        | CoreCase::GreenDragonTele
        | CoreCase::FireGiantPrepared
        | CoreCase::FireGiantBankPrepared
        | CoreCase::FireGiantCamelotPrepared
        | CoreCase::MossGiantPrepared
        | CoreCase::HillGiantBankPrepared
        | CoreCase::GreenDragonMagePrepared => prepared_combat_baseline_ready(case, baseline),
        CoreCase::GreenDragonBank => baseline.equipment_id(catalog_item_id("rune_scimitar")) == 1,
        CoreCase::FireGiantBank => baseline.equipment_id(catalog_item_id("adamant_scimitar")) == 1,
        _ => true,
    }
}

pub(super) fn baseline_ready_chaos_druid(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::ChaosDruid
        | CoreCase::ChaosDruidTower
        | CoreCase::ChaosDruidYanille
        | CoreCase::MossGiant
        | CoreCase::MossGiantPrepared
        | CoreCase::HillGiant
        | CoreCase::AutoFighter
        | CoreCase::AutoFighterMage
        | CoreCase::AutoFighterRange
        | CoreCase::RockCrab
        | CoreCase::RockCrabRange
        | CoreCase::GreenDragon
        | CoreCase::GreenDragonPrepared
        | CoreCase::GreenDragonMagePrepared
        | CoreCase::GreenDragonSpecial
        | CoreCase::GreenDragonSpecialPrepared
        | CoreCase::GreenDragonPotions
        | CoreCase::GreenDragonPotionsPrepared
        | CoreCase::FireGiant
        | CoreCase::FireGiantPrepared
        | CoreCase::ArdyFighter
        | CoreCase::AutoFighterBank
        | CoreCase::MossGiantBank
        | CoreCase::HillGiantBank
        | CoreCase::HillGiantBankPrepared
        | CoreCase::ChaosDruidBank
        | CoreCase::ArdyFighterBank
        | CoreCase::GreenDragonBank
        | CoreCase::GreenDragonBankPrepared
        | CoreCase::GreenDragonBankDefaultPrepared
        | CoreCase::GreenDragonTele
        | CoreCase::FireGiantApproach
        | CoreCase::FireGiantBank
        | CoreCase::FireGiantBankPrepared
        | CoreCase::FireGiantCamelotPrepared => combat_group_baseline_ready(case, baseline),
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_aio_teleport(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::AioTeleport => {
            near(baseline.tile, LUMBRIDGE_BANK, 8)
                && baseline.level("magic") >= VARROCK_TELE_MAGIC
                && baseline.equipment_id(catalog_item_id("staff_of_air")) == 1
                && baseline.inventory_count("lawrune") >= AIO_LAW_PACK
                && baseline.inventory_count("firerune") >= 1
                && !near(baseline.tile, VARROCK_TELE_LAND, 8)
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_aio_teleport_falador(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::AioTeleportFalador => {
            near(baseline.tile, LUMBRIDGE_BANK, 8)
                && baseline.level("magic") >= FALADOR_TELE_MAGIC
                && baseline.equipment_id(catalog_item_id("staff_of_water")) == 1
                && baseline.inventory_count("lawrune") >= AIO_LAW_PACK
                && baseline.inventory_count("airrune") >= 3
                && !near(baseline.tile, FALADOR_TELE_LAND, 8)
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_aio_teleport_no_staff(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::AioTeleportNoStaff => {
            near(baseline.tile, LUMBRIDGE_BANK, 8)
                && baseline.level("magic") >= VARROCK_TELE_MAGIC
                && baseline.equipment_id(catalog_item_id("staff_of_air")) == 0
                && baseline.equipment_id(catalog_item_id("staff_of_water")) == 0
                && baseline.inventory_count("lawrune") >= AIO_LAW_PACK
                && baseline.inventory_count("airrune") >= 3
                && baseline.inventory_count("firerune") >= 1
                && !near(baseline.tile, VARROCK_TELE_LAND, 8)
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_shop_buyout(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::ShopBuyout => {
            near(baseline.tile, AEMAD_STAND, 6)
                && empty_pack(baseline)
                && baseline.inventory_count("vial_empty") == 0
        }
        CoreCase::ShopBuyoutAubury => {
            near(baseline.tile, AUBURY_STAND, 6)
                && empty_pack(baseline)
                && baseline.inventory_count("airrune") == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_shop_buyout_lowe(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::ShopBuyoutLowe => {
            near(baseline.tile, LOWE_STAND, 6)
                && empty_pack(baseline)
                && baseline.inventory_count("bronze_arrow") == 0
        }
        CoreCase::ShopBuyoutHickton => {
            near(baseline.tile, HICKTON_STAND, 6)
                && empty_pack(baseline)
                && baseline.inventory_count("bronze_arrow") == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_shop_buyout_harry(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::ShopBuyoutHarry => {
            near(baseline.tile, HARRY_STAND, 6)
                && empty_pack(baseline)
                && baseline.inventory_count("fishing_bait") == 0
        }
        CoreCase::ShopBuyoutBetty => {
            near(baseline.tile, BETTY_STAND, 6)
                && empty_pack(baseline)
                && baseline.inventory_count("firerune") == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_shop_buyout_gerrant(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::ShopBuyoutGerrant => {
            near(baseline.tile, GERRANT_STAND, 6)
                && empty_pack(baseline)
                && baseline.inventory_count("feather") == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_smithing_bot(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::SmithingBot => {
            near(baseline.tile, VARROCK_WEST_BANK, 8)
                && baseline.level("smithing") >= 1
                && empty_pack(baseline)
                && baseline.inventory_count("bronze_dagger") == 0
                && baseline.inventory_count("bronze_bar") == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_smithing_bot_platebody(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::SmithingBotPlatebody => {
            near(baseline.tile, VARROCK_WEST_BANK, 8)
                && baseline.level("smithing") >= BRONZE_PLATEBODY_SMITHING
                && empty_pack(baseline)
                && baseline.inventory_count("bronze_platebody") == 0
                && baseline.inventory_count("bronze_dagger") == 0
                && baseline.inventory_count("bronze_bar") == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_leather_crafter(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::LeatherCrafter => {
            near(baseline.tile, AL_KHARID_BANK, 8)
                && baseline.level("crafting") >= 1
                && empty_pack(baseline)
                && baseline.inventory_count("leather_gloves") == 0
                && baseline.inventory_count("leather") == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_leather_crafter_hard_body(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::LeatherCrafterHardBody => {
            near(baseline.tile, AL_KHARID_BANK, 8)
                && baseline.level("crafting") >= HARD_LEATHER_CRAFTING
                && empty_pack(baseline)
                && baseline.inventory_count("hardleather_body") == 0
                && baseline.inventory_count("hard_leather") == 0
                && baseline.inventory_count("leather_gloves") == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_firemaker(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::Firemaker => {
            near(baseline.tile, VARROCK_EAST_BANK, 8)
                && baseline.level("firemaking") >= 1
                && empty_pack(baseline)
                && baseline.inventory_count("logs") == 0
                && !fire_in_varrock_east_plot(baseline)
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_firemaker_oak(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::FiremakerOak => {
            near(baseline.tile, VARROCK_EAST_BANK, 8)
                && baseline.level("firemaking") >= OAK_FIREMAKING
                && empty_pack(baseline)
                && baseline.inventory_count("oak_logs") == 0
                && baseline.inventory_count("logs") == 0
                && !fire_in_varrock_east_plot(baseline)
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_climbing_boots(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::ClimbingBoots => {
            near(baseline.tile, TENZING_HUT_DOOR, 12)
                && baseline.inventory_count("death_climbingboots") == 0
                && baseline.bank_count("death_climbingboots") == 0
                && baseline.inventory_count("coins") == CLIMBING_BOOTS_WALK_PACK_COINS
                && baseline.inventory_count("lawrune") == 0
                && baseline.inventory_count("airrune") == 0
                && baseline.inventory_count("waterrune") == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_climbing_boots_teleport(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::ClimbingBootsTeleport => {
            near(baseline.tile, TENZING_HUT_DOOR, 12)
                && baseline.inventory_count("death_climbingboots") == 0
                && baseline.bank_count("death_climbingboots") == 0
                && baseline.inventory_count("coins") == CLIMBING_BOOTS_TELE_PACK_COINS
                && baseline.inventory_count("lawrune") == CLIMBING_BOOTS_RUNE_STOCK_MIN
                && baseline.inventory_count("airrune") == 3
                && baseline.inventory_count("waterrune") == 1
                && baseline.level("magic") >= FALADOR_TELE_MAGIC
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_ranging_guild_round(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::RangingGuildRound => ranging_guild_round_baseline_ready(baseline),
        CoreCase::RangingGuildRedeem => ranging_guild_redeem_baseline_ready(baseline),
        CoreCase::RangingGuildBank => ranging_guild_bank_baseline_ready(baseline),
        CoreCase::RangingGuildFull => ranging_guild_full_baseline_ready(baseline),
        CoreCase::BrimhavenMossInspectV1 => brimhaven_moss_inspect_v1_baseline_ready(baseline),
        _ => return None,
    };
    Some(ready)
}
