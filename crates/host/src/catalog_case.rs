use super::*;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreCase {
    BoneBurier,
    ChickenKiller,
    ChickenKillerBank,
    Thiever,
    Alcher,
    AlcherDefaults,
    AlcherCustom,
    AlcherCustomAlias,
    AlcherCustomName,
    AlcherOrdered,
    AlcherLargeBatch,
    AlcherLow,
    AlcherFireBattlestaff,
    AlcherSwarmDrain,
    BankFletcher,
    BankFletcherShafts,
    BankFletcherHeadless,
    BankFletcherString,
    BankFletcherCutString,
    DartFletcher,
    DartFletcherIron,
    HerbCleaner,
    HerbCleanerNamed,
    HerbCleanerEmptyBank,
    GemCutter,
    GemCutterNamed,
    DoorOpener,
    DoorOpenerGate,
    GnomeCourse,
    GnomeCourseRadius,
    WildyAgility,
    BrimhavenAgility,
    FlaxPicker,
    Superheater,
    SuperheaterSteel,
    SuperheaterFireBattlestaff,
    SuperheaterSilverLowNatures,
    VialFiller,
    VialFillerEast,
    PotionMaker,
    PotionMakerNamed,
    TannerBot,
    TannerBotHard,
    RuneCrafter,
    RuneCrafterEarth,
    MuleCrafter,
    ArdyCakes,
    ArdyCakesFight,
    ArdyThiever,
    ArdyThieverFight,
    ArdyThieverKnight,
    GnomeChop,
    GnomeFletchShort,
    GnomeFletchLong,
    CoalTrucks,
    CookBot,
    CookBotLobster,
    SmelterBot,
    SmelterBotSteel,
    FlaxSpinner,
    FlaxAio,
    FlaxAioPick,
    FlaxAioSpin,
    HerbloreSecondaries,
    HerbloreSecondariesNewt,
    ChaosDruid,
    ChaosDruidTower,
    ChaosDruidYanille,
    MossGiant,
    MossGiantPrepared,
    MossGiantDart,
    HillGiant,
    AutoFighter,
    AutoFighterMage,
    AutoFighterRange,
    RockCrab,
    RockCrabRange,
    GreenDragon,
    GreenDragonPrepared,
    GreenDragonMagePrepared,
    GreenDragonSpecial,
    GreenDragonSpecialPrepared,
    GreenDragonPotions,
    GreenDragonPotionsPrepared,
    FireGiant,
    FireGiantPrepared,
    ArdyFighter,
    AutoFighterBank,
    MossGiantBank,
    HillGiantBank,
    HillGiantBankPrepared,
    ChaosDruidBank,
    ArdyFighterBank,
    GreenDragonBank,
    GreenDragonBankPrepared,
    GreenDragonBankDefaultPrepared,
    GreenDragonTele,
    FireGiantApproach,
    FireGiantBank,
    FireGiantBankPrepared,
    FireGiantCamelotPrepared,
    AioTeleport,
    AioTeleportFalador,
    AioTeleportNoStaff,
    ShopBuyout,
    ShopBuyoutAubury,
    ShopBuyoutLowe,
    ShopBuyoutHickton,
    ShopBuyoutHarry,
    ShopBuyoutBetty,
    ShopBuyoutGerrant,
    SmithingBot,
    SmithingBotPlatebody,
    LeatherCrafter,
    LeatherCrafterHardBody,
    Firemaker,
    FiremakerOak,
    ClimbingBoots,
    ClimbingBootsTeleport,
    RangingGuildRound,
    RangingGuildRedeem,
    RangingGuildBank,
    RangingGuildFull,
    BrimhavenMossInspectV1,
}

/// Each core case with its scenario name and card name, one row per variant.
const CASE_ROWS: &[(CoreCase, &str, &str)] = &[
    (CoreCase::BoneBurier, "bone_burier", "BoneBurier"),
    (CoreCase::ChickenKiller, "chicken_killer", "ChickenKiller"),
    (
        CoreCase::ChickenKillerBank,
        "chicken_killer_bank",
        "ChickenKiller",
    ),
    (CoreCase::Thiever, "thiever", "Thiever"),
    (CoreCase::Alcher, "alcher", "Alcher"),
    (CoreCase::AlcherDefaults, "alcher_defaults", "Alcher"),
    (CoreCase::AlcherCustom, "alcher_custom", "Alcher"),
    (CoreCase::AlcherCustomAlias, "alcher_custom_alias", "Alcher"),
    (CoreCase::AlcherCustomName, "alcher_custom_name", "Alcher"),
    (CoreCase::AlcherOrdered, "alcher_ordered", "Alcher"),
    (CoreCase::AlcherLargeBatch, "alcher_large_batch", "Alcher"),
    (CoreCase::AlcherLow, "alcher_low", "Alcher"),
    (
        CoreCase::AlcherFireBattlestaff,
        "alcher_fire_battlestaff",
        "Alcher",
    ),
    (CoreCase::AlcherSwarmDrain, "alcher_swarm_drain", "Alcher"),
    (CoreCase::BankFletcher, "bank_fletcher", "BankFletcher"),
    (
        CoreCase::BankFletcherShafts,
        "bank_fletcher_shafts",
        "BankFletcher",
    ),
    (
        CoreCase::BankFletcherHeadless,
        "bank_fletcher_headless",
        "BankFletcher",
    ),
    (
        CoreCase::BankFletcherString,
        "bank_fletcher_string",
        "BankFletcher",
    ),
    (
        CoreCase::BankFletcherCutString,
        "bank_fletcher_cut_string",
        "BankFletcher",
    ),
    (CoreCase::DartFletcher, "dart_fletcher", "DartFletcher"),
    (
        CoreCase::DartFletcherIron,
        "dart_fletcher_iron",
        "DartFletcher",
    ),
    (CoreCase::HerbCleaner, "herb_cleaner", "HerbCleaner"),
    (
        CoreCase::HerbCleanerNamed,
        "herb_cleaner_named",
        "HerbCleaner",
    ),
    (
        CoreCase::HerbCleanerEmptyBank,
        "herb_cleaner_empty_bank",
        "HerbCleaner",
    ),
    (CoreCase::GemCutter, "gem_cutter", "GemCutter"),
    (CoreCase::GemCutterNamed, "gem_cutter_named", "GemCutter"),
    (CoreCase::DoorOpener, "door_opener", "DoorOpener"),
    (CoreCase::DoorOpenerGate, "door_opener_gate", "DoorOpener"),
    (CoreCase::GnomeCourse, "gnome_course", "GnomeCourse"),
    (
        CoreCase::GnomeCourseRadius,
        "gnome_course_radius",
        "GnomeCourse",
    ),
    (CoreCase::WildyAgility, "wildy_agility", "WildyAgility"),
    (
        CoreCase::BrimhavenAgility,
        "brimhaven_agility",
        "BrimhavenAgility",
    ),
    (CoreCase::FlaxPicker, "flax_picker", "FlaxPicker"),
    (CoreCase::Superheater, "superheater", "Superheater"),
    (
        CoreCase::SuperheaterSteel,
        "superheater_steel",
        "Superheater",
    ),
    (
        CoreCase::SuperheaterFireBattlestaff,
        "superheater_fire_battlestaff",
        "Superheater",
    ),
    (
        CoreCase::SuperheaterSilverLowNatures,
        "superheater_silver_low_natures",
        "Superheater",
    ),
    (CoreCase::VialFiller, "vial_filler", "VialFiller"),
    (CoreCase::VialFillerEast, "vial_filler_east", "VialFiller"),
    (CoreCase::PotionMaker, "potion_maker", "PotionMaker"),
    (
        CoreCase::PotionMakerNamed,
        "potion_maker_named",
        "PotionMaker",
    ),
    (CoreCase::TannerBot, "tanner_bot", "TannerBot"),
    (CoreCase::TannerBotHard, "tanner_bot_hard", "TannerBot"),
    (CoreCase::RuneCrafter, "rune_crafter", "RuneCrafter"),
    (
        CoreCase::RuneCrafterEarth,
        "rune_crafter_earth",
        "RuneCrafter",
    ),
    (CoreCase::MuleCrafter, "mule_crafter", "MuleCrafter"),
    (CoreCase::ArdyCakes, "ardy_cakes", "ArdyCakes"),
    (CoreCase::ArdyCakesFight, "ardy_cakes_fight", "ArdyCakes"),
    (CoreCase::ArdyThiever, "ardy_thiever", "ArdyThiever"),
    (
        CoreCase::ArdyThieverFight,
        "ardy_thiever_fight",
        "ArdyThiever",
    ),
    (
        CoreCase::ArdyThieverKnight,
        "ardy_thiever_knight",
        "ArdyThiever",
    ),
    (CoreCase::GnomeChop, "gnome_chop", "GnomeMagicChopper"),
    (
        CoreCase::GnomeFletchShort,
        "gnome_fletch_short",
        "GnomeMagicChopper",
    ),
    (
        CoreCase::GnomeFletchLong,
        "gnome_fletch_long",
        "GnomeMagicChopper",
    ),
    (CoreCase::CoalTrucks, "coal_trucks", "CoalTrucks"),
    (CoreCase::CookBot, "cook_bot", "CookBot"),
    (CoreCase::CookBotLobster, "cook_bot_lobster", "CookBot"),
    (CoreCase::SmelterBot, "smelter_bot", "SmelterBot"),
    (CoreCase::SmelterBotSteel, "smelter_bot_steel", "SmelterBot"),
    (CoreCase::FlaxSpinner, "flax_spinner", "FlaxSpinner"),
    (CoreCase::FlaxAio, "flax_aio", "FlaxAIO"),
    (CoreCase::FlaxAioPick, "flax_aio_pick", "FlaxAIO"),
    (CoreCase::FlaxAioSpin, "flax_aio_spin", "FlaxAIO"),
    (
        CoreCase::HerbloreSecondaries,
        "herblore_secondaries",
        "HerbloreSecondaries",
    ),
    (
        CoreCase::HerbloreSecondariesNewt,
        "herblore_secondaries_newt",
        "HerbloreSecondaries",
    ),
    (CoreCase::ChaosDruid, "chaos_druid", "ChaosDruidKiller"),
    (
        CoreCase::ChaosDruidTower,
        "chaos_druid_tower",
        "ChaosDruidKiller",
    ),
    (
        CoreCase::ChaosDruidYanille,
        "chaos_druid_yanille",
        "ChaosDruidKiller",
    ),
    (CoreCase::MossGiant, "moss_giant", "MossGiant"),
    (
        CoreCase::MossGiantPrepared,
        "moss_giant_prepared",
        "MossGiant",
    ),
    (CoreCase::MossGiantDart, "moss_giant_dart", "MossGiant"),
    (CoreCase::HillGiant, "hill_giant", "HillGiant"),
    (CoreCase::AutoFighter, "auto_fighter", "AutoFighter"),
    (
        CoreCase::AutoFighterMage,
        "auto_fighter_mage",
        "AutoFighter",
    ),
    (
        CoreCase::AutoFighterRange,
        "auto_fighter_range",
        "AutoFighter",
    ),
    (CoreCase::RockCrab, "rock_crab", "RockCrab"),
    (CoreCase::RockCrabRange, "rock_crab_range", "RockCrab"),
    (CoreCase::GreenDragon, "green_dragon", "GreenDragon"),
    (
        CoreCase::GreenDragonPrepared,
        "green_dragon_prepared",
        "GreenDragon",
    ),
    (
        CoreCase::GreenDragonMagePrepared,
        "green_dragon_mage_prepared",
        "GreenDragon",
    ),
    (
        CoreCase::GreenDragonSpecial,
        "green_dragon_special",
        "GreenDragon",
    ),
    (
        CoreCase::GreenDragonSpecialPrepared,
        "green_dragon_special_prepared",
        "GreenDragon",
    ),
    (
        CoreCase::GreenDragonPotions,
        "green_dragon_potions",
        "GreenDragon",
    ),
    (
        CoreCase::GreenDragonPotionsPrepared,
        "green_dragon_potions_prepared",
        "GreenDragon",
    ),
    (CoreCase::FireGiant, "fire_giant", "FireGiant"),
    (
        CoreCase::FireGiantPrepared,
        "fire_giant_prepared",
        "FireGiant",
    ),
    (CoreCase::ArdyFighter, "ardy_fighter", "ArdyFighter"),
    (
        CoreCase::AutoFighterBank,
        "auto_fighter_bank",
        "AutoFighter",
    ),
    (CoreCase::MossGiantBank, "moss_giant_bank", "MossGiant"),
    (CoreCase::HillGiantBank, "hill_giant_bank", "HillGiant"),
    (
        CoreCase::HillGiantBankPrepared,
        "hill_giant_bank_prepared",
        "HillGiant",
    ),
    (
        CoreCase::ChaosDruidBank,
        "chaos_druid_bank",
        "ChaosDruidKiller",
    ),
    (
        CoreCase::ArdyFighterBank,
        "ardy_fighter_bank",
        "ArdyFighter",
    ),
    (
        CoreCase::GreenDragonBank,
        "green_dragon_bank",
        "GreenDragon",
    ),
    (
        CoreCase::GreenDragonBankPrepared,
        "green_dragon_bank_prepared",
        "GreenDragon",
    ),
    (
        CoreCase::GreenDragonBankDefaultPrepared,
        "green_dragon_bank_default_prepared",
        "GreenDragon",
    ),
    (
        CoreCase::GreenDragonTele,
        "green_dragon_tele",
        "GreenDragon",
    ),
    (
        CoreCase::FireGiantApproach,
        "fire_giant_approach",
        "FireGiant",
    ),
    (CoreCase::FireGiantBank, "fire_giant_bank", "FireGiant"),
    (
        CoreCase::FireGiantBankPrepared,
        "fire_giant_bank_prepared",
        "FireGiant",
    ),
    (
        CoreCase::FireGiantCamelotPrepared,
        "fire_giant_camelot_prepared",
        "FireGiant",
    ),
    (CoreCase::AioTeleport, "aio_teleport", "AIO Teleport"),
    (
        CoreCase::AioTeleportFalador,
        "aio_teleport_falador",
        "AIO Teleport",
    ),
    (
        CoreCase::AioTeleportNoStaff,
        "aio_teleport_no_staff",
        "AIO Teleport",
    ),
    (CoreCase::ShopBuyout, "shop_buyout", "ShopBuyout"),
    (
        CoreCase::ShopBuyoutAubury,
        "shop_buyout_aubury",
        "ShopBuyout",
    ),
    (CoreCase::ShopBuyoutLowe, "shop_buyout_lowe", "ShopBuyout"),
    (
        CoreCase::ShopBuyoutHickton,
        "shop_buyout_hickton",
        "ShopBuyout",
    ),
    (CoreCase::ShopBuyoutHarry, "shop_buyout_harry", "ShopBuyout"),
    (CoreCase::ShopBuyoutBetty, "shop_buyout_betty", "ShopBuyout"),
    (
        CoreCase::ShopBuyoutGerrant,
        "shop_buyout_gerrant",
        "ShopBuyout",
    ),
    (CoreCase::SmithingBot, "smithing_bot", "SmithingBot"),
    (
        CoreCase::SmithingBotPlatebody,
        "smithing_bot_platebody",
        "SmithingBot",
    ),
    (
        CoreCase::LeatherCrafter,
        "leather_crafter",
        "LeatherCrafter",
    ),
    (
        CoreCase::LeatherCrafterHardBody,
        "leather_crafter_hard_body",
        "LeatherCrafter",
    ),
    (CoreCase::Firemaker, "firemaker", "Firemaker"),
    (CoreCase::FiremakerOak, "firemaker_oak", "Firemaker"),
    (CoreCase::ClimbingBoots, "climbing_boots", "ClimbingBoots"),
    (
        CoreCase::ClimbingBootsTeleport,
        "climbing_boots_teleport",
        "ClimbingBoots",
    ),
    (
        CoreCase::RangingGuildRound,
        "ranging_guild_round",
        "RangingGuild",
    ),
    (
        CoreCase::RangingGuildRedeem,
        "ranging_guild_redeem",
        "RangingGuild",
    ),
    (
        CoreCase::RangingGuildBank,
        "ranging_guild_bank",
        "RangingGuild",
    ),
    (
        CoreCase::RangingGuildFull,
        "ranging_guild_full",
        "RangingGuild",
    ),
    (
        CoreCase::BrimhavenMossInspectV1,
        "brimhaven_moss_inspect_v1",
        "BrimhavenMossGiants",
    ),
];

impl CoreCase {
    fn row(self) -> (&'static str, &'static str) {
        let (_, scenario, card) = CASE_ROWS
            .iter()
            .find(|(case, _, _)| *case == self)
            .expect("every core case has a row");
        (scenario, card)
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        CASE_ROWS
            .iter()
            .find(|(_, scenario, _)| *scenario == value)
            .map(|(case, _, _)| *case)
            .ok_or_else(|| format!("unknown CATALOG_SCENARIO {value:?}; expected {CORE_SCENARIOS}"))
    }

    pub fn scenario_name(self) -> &'static str {
        self.row().0
    }

    pub fn card_name(self) -> &'static str {
        self.row().1
    }

    pub fn copies_route_inspect(self) -> bool {
        matches!(self, Self::BrimhavenMossInspectV1)
    }
}

pub fn validate_case_catalog(case: CoreCase, commit: &str) -> Result<(), String> {
    if case == CoreCase::BankFletcherCutString && commit == CATALOG_COMMIT_A {
        return Err(format!(
            "catalog {CATALOG_COMMIT_A} BankFletcher has no mode setting; bank_fletcher_cut_string is supported only by {CATALOG_COMMIT_B}"
        ));
    }
    if case == CoreCase::SuperheaterFireBattlestaff && commit == CATALOG_COMMIT_A {
        return Err(format!(
            "catalog {CATALOG_COMMIT_A} Superheater requires Staff of fire; superheater_fire_battlestaff is supported only by {CATALOG_COMMIT_B}"
        ));
    }
    if matches!(case, CoreCase::AlcherLow | CoreCase::AlcherFireBattlestaff)
        && (commit == CATALOG_COMMIT_A || commit == CATALOG_COMMIT_B)
    {
        return Err(format!(
            "catalog {commit} Alcher is High-only and withdraws Staff of fire; the Low spell and the \
             alternative-staff branch are supported only by the current 96410ec5 Alcher (spell setting \
             and pickFireStaff over FIRE_STAVES)"
        ));
    }
    if case == CoreCase::HerbCleanerEmptyBank
        && (commit == CATALOG_COMMIT_A || commit == CATALOG_COMMIT_B)
    {
        return Err(format!(
            "catalog {commit} HerbCleaner does not carry the frozen 96410ec5 eventual empty-bank Stop behavior"
        ));
    }
    if case == CoreCase::AlcherSwarmDrain
        && (commit == CATALOG_COMMIT_A || commit == CATALOG_COMMIT_B)
    {
        return Err(format!(
            "catalog {commit} Alcher may batch a whole trip; alcher_swarm_drain is supported only by \
             the current 96410ec5 Alcher (single-cast yield between loop iterations)"
        ));
    }
    Ok(())
}
