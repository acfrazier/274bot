use super::*;
use std::sync::LazyLock;

static DEPOSIT_BONES: LazyLock<[i32; 1]> = LazyLock::new(|| [catalog_item_id("bones")]);
static DEPOSIT_BIG_BONES_LIMPWURT: LazyLock<[i32; 2]> = LazyLock::new(|| {
    [
        catalog_item_id("big_bones"),
        catalog_item_id("limpwurt_root"),
    ]
});
static DEPOSIT_LOBSTER: LazyLock<[i32; 1]> = LazyLock::new(|| [catalog_item_id("lobster")]);
static DEPOSIT_DRAGON_BONES_HIDE: LazyLock<[i32; 2]> = LazyLock::new(|| {
    [
        catalog_item_id("dragon_bones"),
        catalog_item_id("dragonhide_green"),
    ]
});
static DEPOSIT_DRAGONHIDE: LazyLock<[i32; 1]> =
    LazyLock::new(|| [catalog_item_id("dragonhide_green")]);
static DEPOSIT_BIG_BONES: LazyLock<[i32; 1]> = LazyLock::new(|| [catalog_item_id("big_bones")]);

/// Cases starting at AutoFighterBank.
pub(super) fn combat_bank_spec_auto_fighter_bank(case: CoreCase) -> Option<CombatBankSpec> {
    match case {
        CoreCase::AutoFighterBank => Some(CombatBankSpec {
            deposit: &DEPOSIT_BONES[..],
            stand: ARDOUGNE_EAST_BANK,
            stand_radius: 6,
            restock: Some(catalog_item_id("trout")),
            restock_count: None,
            ret: ARDY_THIEVER_STAND,
            ret_radius: 6,
            via: None,
            via_radius: 0,
            via_magic: false,
            require_combat: true,
            forbid_death: false,
        }),
        CoreCase::MossGiantBank => Some(CombatBankSpec {
            deposit: &DEPOSIT_BIG_BONES_LIMPWURT[..],
            stand: MOSS_GIANT_BANK,
            stand_radius: 6,
            restock: Some(catalog_item_id("lobster")),
            restock_count: None,
            ret: MOSS_GIANT_SAFESPOT,
            ret_radius: 6,
            via: None,
            via_radius: 0,
            via_magic: false,
            require_combat: true,
            forbid_death: false,
        }),
        CoreCase::HillGiantBank => Some(CombatBankSpec {
            deposit: &DEPOSIT_BIG_BONES_LIMPWURT[..],
            stand: HILL_GIANT_BANK,
            stand_radius: 6,
            restock: Some(catalog_item_id("trout")),
            restock_count: None,
            ret: HILL_GIANT_PIT,
            ret_radius: 16,
            via: None,
            via_radius: 0,
            via_magic: false,
            require_combat: true,
            forbid_death: false,
        }),
        CoreCase::HillGiantBankPrepared => Some(CombatBankSpec {
            deposit: &DEPOSIT_BIG_BONES_LIMPWURT[..],
            stand: HILL_GIANT_BANK,
            stand_radius: 6,
            restock: Some(catalog_item_id("trout")),
            restock_count: Some(HILL_GIANT_BANK_PREPARED_RESTOCK),
            ret: HILL_GIANT_PIT,
            ret_radius: 16,
            via: None,
            via_radius: 0,
            via_magic: false,
            require_combat: true,
            forbid_death: false,
        }),
        _ => None,
    }
}

/// Cases starting at ChaosDruidBank.
pub(super) fn combat_bank_spec_chaos_druid_bank(case: CoreCase) -> Option<CombatBankSpec> {
    match case {
        CoreCase::ChaosDruidBank => Some(CombatBankSpec {
            deposit: &DEPOSIT_LOBSTER[..],
            stand: CHAOS_DRUID_BANK,
            stand_radius: 6,
            restock: Some(catalog_item_id("lobster")),
            restock_count: None,
            ret: CHAOS_DRUID_FIELD,
            ret_radius: 14,
            via: None,
            via_radius: 0,
            via_magic: false,
            require_combat: true,
            forbid_death: false,
        }),
        CoreCase::ArdyFighterBank => Some(CombatBankSpec {
            deposit: &GUARD_DROP_IDS[..],
            stand: ARDY_BANK,
            stand_radius: 6,
            restock: None,
            restock_count: None,
            ret: ARDY_THIEVER_STAND,
            ret_radius: 6,
            via: None,
            via_radius: 0,
            via_magic: false,
            require_combat: true,
            forbid_death: false,
        }),
        CoreCase::GreenDragonBank | CoreCase::GreenDragonBankPrepared => Some(CombatBankSpec {
            deposit: &DEPOSIT_DRAGON_BONES_HIDE[..],
            stand: GREEN_DRAGON_BANK,
            stand_radius: 8,
            restock: Some(catalog_item_id("lobster")),
            restock_count: None,
            ret: GREEN_DRAGON_FIELD,
            ret_radius: 22,
            via: None,
            via_radius: 0,
            via_magic: false,
            require_combat: true,
            forbid_death: false,
        }),
        CoreCase::GreenDragonBankDefaultPrepared => Some(CombatBankSpec {
            deposit: &DEPOSIT_DRAGONHIDE[..],
            stand: GREEN_DRAGON_BANK,
            stand_radius: 8,
            restock: Some(catalog_item_id("lobster")),
            restock_count: Some(GREEN_DRAGON_BANK_PREPARED_RESTOCK),
            ret: GREEN_DRAGON_FIELD,
            ret_radius: 22,
            via: None,
            via_radius: 0,
            via_magic: false,
            require_combat: true,
            forbid_death: false,
        }),
        _ => None,
    }
}

/// Cases starting at GreenDragonTele.
pub(super) fn combat_bank_spec_green_dragon_tele(case: CoreCase) -> Option<CombatBankSpec> {
    match case {
        CoreCase::GreenDragonTele => Some(CombatBankSpec {
            deposit: &[],
            stand: GREEN_DRAGON_BANK,
            stand_radius: 8,
            restock: Some(catalog_item_id("lobster")),
            restock_count: None,
            ret: GREEN_DRAGON_FIELD,
            ret_radius: 22,
            via: Some(VARROCK_TELE_LAND),
            via_radius: 8,
            via_magic: true,
            require_combat: false,
            forbid_death: true,
        }),
        CoreCase::FireGiantBank => Some(CombatBankSpec {
            deposit: &DEPOSIT_BIG_BONES[..],
            stand: FIRE_GIANT_BANK,
            stand_radius: 6,
            restock: Some(catalog_item_id("lobster")),
            restock_count: None,
            ret: FIRE_GIANT_ROOM,
            ret_radius: 10,
            via: Some(FIRE_GIANT_WASH),
            via_radius: 6,
            via_magic: false,
            require_combat: true,
            forbid_death: false,
        }),
        CoreCase::FireGiantBankPrepared => Some(CombatBankSpec {
            deposit: &DEPOSIT_BIG_BONES[..],
            stand: FIRE_GIANT_BANK,
            stand_radius: 6,
            restock: Some(catalog_item_id("lobster")),
            restock_count: Some(FIRE_GIANT_BANK_PREPARED_RESTOCK),
            ret: FIRE_GIANT_ROOM,
            ret_radius: 10,
            via: Some(FIRE_GIANT_WASH),
            via_radius: 6,
            via_magic: false,
            require_combat: true,
            forbid_death: false,
        }),
        CoreCase::FireGiantCamelotPrepared => Some(CombatBankSpec {
            deposit: &DEPOSIT_BIG_BONES[..],
            stand: SEERS_BANK,
            stand_radius: 6,
            restock: Some(catalog_item_id("lobster")),
            restock_count: Some(FIRE_GIANT_CAMELOT_PREPARED_RESTOCK),
            ret: FIRE_GIANT_ROOM,
            ret_radius: 10,
            via: Some(CAMELOT_TELE_LAND),
            via_radius: 8,
            via_magic: true,
            require_combat: true,
            forbid_death: false,
        }),
        _ => None,
    }
}
