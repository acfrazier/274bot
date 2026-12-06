use super::*;

// Per-case Start baseline requirement text, grouped so each lookup stays within the complexity budget.
pub(super) fn baseline_requirement_bone_burier(case: CoreCase) -> Option<&'static str> {
    let requirement = match case {
        CoreCase::BoneBurier => "Lumbridge mainland and five Bones",
        CoreCase::ChickenKiller => "Lumbridge chicken pen",
        CoreCase::ChickenKillerBank => {
            "Falador south chickens (3029,3294,0), Attack/Strength 30 and no Bones 526"
        }
        CoreCase::Thiever => "Ardougne guard stand, ten Lobsters, and prepared stats",
        CoreCase::Alcher | CoreCase::AlcherCustom
        | CoreCase::AlcherOrdered
        | CoreCase::AlcherLargeBatch => "Varrock West bank and Magic 55",
        CoreCase::AlcherLow => {
            "Varrock West bank, Magic 21+, and no seeded chainbody note, coins, Nature rune, or staff"
        }
        CoreCase::AlcherFireBattlestaff => {
            "Varrock West bank, Magic 55+ and Attack 30+, no staff worn or seeded, and no seeded \
             chainbody note, coins, or Nature rune"
        }
        CoreCase::AlcherSwarmDrain => {
            "Varrock West bank, Magic 55+, and no seeded chainbody/yew-longbow note, coins, Nature rune, or staff"
        }
        _ => return None,
    };
    Some(requirement)
}

pub(super) fn baseline_requirement_alcher_defaults(case: CoreCase) -> Option<&'static str> {
    let requirement = match case {
        CoreCase::AlcherDefaults => {
            "Varrock West bank, Magic 55, and no seeded yew-longbow note, coins, Nature rune, or chainbody"
        }
        CoreCase::AlcherCustomAlias | CoreCase::AlcherCustomName => {
            "Varrock West bank, Magic 55, and no seeded coins/custom-target outcome"
        }
        CoreCase::BankFletcher => {
            "Varrock West bank, Knife, twenty-seven Willow logs, and Fletching 35"
        }
        CoreCase::BankFletcherShafts => {
            "Varrock West bank, Knife, exact id 1511x27, no id 52, and Fletching 1"
        }
        CoreCase::BankFletcherHeadless => {
            "Varrock West bank, exact ids 314x30 and 52x30, no id 53, and Fletching 1"
        }
        CoreCase::BankFletcherString => {
            "Varrock West bank, exact ids 60x2 and 1777x2, no id 849, and Fletching 35"
        }
        CoreCase::BankFletcherCutString => {
            "Varrock West bank, Knife, exact id 1519x2, no bow/string ids, and Fletching 35"
        }
        CoreCase::DartFletcher => {
            "Lumbridge courtyard, exact ids 819x100 and 314x100, no darts, and Fletching 1"
        }
        _ => return None,
    };
    Some(requirement)
}

pub(super) fn baseline_requirement_dart_fletcher_iron(case: CoreCase) -> Option<&'static str> {
    let requirement = match case {
        CoreCase::DartFletcherIron => {
            "Lumbridge courtyard, exact ids 820x100 and 314x100, no darts, and Fletching 22"
        }
        CoreCase::HerbCleaner => "Varrock West bank, empty pack of 199/249, and Herblore 3",
        CoreCase::HerbCleanerNamed => {
            "Varrock West bank, empty pack of 199/201/249, and Herblore 5"
        }
        CoreCase::HerbCleanerEmptyBank => {
            "Varrock West bank, Herblore 20, empty pack of 199/201/249/251, and this run's loaded bank id 199x20/id 201x0 acknowledged before a closed-bank Start"
        }
        CoreCase::GemCutter => {
            "Varrock West bank, empty pack of 1755/1623/1607/1633, and Crafting 20"
        }
        CoreCase::GemCutterNamed => {
            "Varrock West bank, empty pack of 1755/1623/1625/1607/1633, and Crafting 20"
        }
        CoreCase::DoorOpener => {
            "adjacent stand (3208,3212,0) and shut wooden door 1530 offering Open"
        }
        CoreCase::DoorOpenerGate => {
            "adjacent stand (3213,3260,0) and shut wooden gate 1551 offering Open"
        }
        _ => return None,
    };
    Some(requirement)
}

pub(super) fn baseline_requirement_gnome_course(case: CoreCase) -> Option<&'static str> {
    let requirement = match case {
        CoreCase::GnomeCourse => "Gnome Stronghold start (2474,3436,0)",
        CoreCase::GnomeCourseRadius => {
            "off-course start (2474,3446,0), 11 tiles from the Log balance"
        }
        CoreCase::WildyAgility => {
            "south ridge stand (2998,3916,0), Agility 52, base/effective Hitpoints 40, and five Lobsters 379"
        }
        CoreCase::BrimhavenAgility => {
            "surface entrance (2809,3194,0), Agility 52, at least 200 coins, ten Lobsters 379, no ticket 2996, and unpaid varp 309"
        }
        CoreCase::FlaxPicker => "Seers flax field (2741,3444,0) with empty pack of 1779",
        CoreCase::Superheater => {
            "Varrock West bank, Magic 43, Smithing 1, empty pack of 436/438/2349/561/1387"
        }
        CoreCase::SuperheaterSteel => {
            "Varrock West bank, Magic 43, Smithing 30, empty pack of 440/453/2353/561/1387"
        }
        CoreCase::SuperheaterFireBattlestaff => {
            "Varrock West bank, Magic 43, Attack 30, empty pack of 1393 and no 1387"
        }
        _ => return None,
    };
    Some(requirement)
}

pub(super) fn baseline_requirement_superheater_silver_low_natures(
    case: CoreCase,
) -> Option<&'static str> {
    let requirement = match case {
        CoreCase::SuperheaterSilverLowNatures => {
            "Varrock West bank, Magic 43, Smithing 20, empty pack of 442/2355/561/1387"
        }
        CoreCase::VialFiller => "Falador West bank (2946,3369,0) and empty pack of 229/227",
        CoreCase::VialFillerEast => "Falador East bank (3013,3355,0) and empty pack of 229/227",
        CoreCase::PotionMaker => "Varrock West bank, Herblore 3, empty pack of 249/227/221/91/121",
        CoreCase::PotionMakerNamed => {
            "Varrock West bank, Herblore 38, empty pack of 257/227/231/99/139/249"
        }
        CoreCase::TannerBot | CoreCase::TannerBotHard => {
            "Al-Kharid bank (3269,3167,0) and empty pack of 1739/1741/1743/995"
        }
        CoreCase::RuneCrafter => {
            "Falador East bank (3013,3355,0), Runecraft 1, and empty pack of 1436/1437/556/557"
        }
        CoreCase::RuneCrafterEarth => {
            "Varrock East bank (3253,3420,0), Runecraft 9, and empty pack of 1436/1437/557/556"
        }
        _ => return None,
    };
    Some(requirement)
}

pub(super) fn baseline_requirement_mule_crafter(case: CoreCase) -> Option<&'static str> {
    let requirement = match case {
        CoreCase::MuleCrafter => {
            "Falador East bank (3013,3355,0), Runecraft 1, blank partner, and empty pack of 1436/1437/556/557"
        }
        CoreCase::ArdyCakes => {
            "Baker's stall stand (2668,3312,0), Thieving 5, exactly 22 Knives 946, and no 1891/2309/1901/1897"
        }
        CoreCase::ArdyCakesFight => {
            "Baker's stall stand (2668,3312,0), Thieving 5, Attack/Strength/Hitpoints 40, scimitar 1331, 22 Knives 946, and no stall food"
        }
        CoreCase::ArdyThiever => {
            "Ardougne Guard stand (2661,3306,0), Thieving 40, and empty pack of 995/1891"
        }
        CoreCase::ArdyThieverFight => {
            "Ardougne Guard stand (2661,3306,0), Thieving 99, Attack/Strength/Hitpoints 40, scimitar 1331, cake 1891x8, no coins 995, real Guard Attack before Start"
        }
        CoreCase::ArdyThieverKnight => {
            "Ardougne Knight stand (2661,3306,0), Thieving 55, and empty pack of 995/1891"
        }
        CoreCase::GnomeChop => {
            "south-bank Magic tree stand (2433,3409,0), exact Chop-down tree 1306 at (2432,3410,0), Woodcutting 75, one Rune axe 1359, exactly 26 Knives 946, and no seeded 1513/72/70"
        }
        CoreCase::GnomeFletchShort => {
            "south-bank Magic tree, Woodcutting 75, Fletching 80-84, one Rune axe 1359, exactly 26 Knives 946, and no seeded 1513/72"
        }
        _ => return None,
    };
    Some(requirement)
}

pub(super) fn baseline_requirement_gnome_fletch_long(case: CoreCase) -> Option<&'static str> {
    let requirement = match case {
        CoreCase::GnomeFletchLong => {
            "south-bank Magic tree, Woodcutting 75, Fletching 85, one Rune axe 1359, exactly 26 Knives 946, and no seeded 1513/70"
        }
        CoreCase::CoalTrucks => {
            "coal mine (2582,3481,0), native combat level >=55, base/effective Mining 60, Rune pickaxe 1275, exactly 26 nonproduct Knives 946 (one free slot), and zero 453/454"
        }
        CoreCase::CookBot => {
            "Catherby bank (2809,3441,0), Cooking 80, empty pack of 331/329"
        }
        CoreCase::CookBotLobster => {
            "Catherby bank (2809,3441,0), Cooking 80, empty pack of 377/379"
        }
        CoreCase::SmelterBot => {
            "Al-Kharid bank (3269,3167,0), Smithing 1, empty pack of 436/438/2349"
        }
        CoreCase::SmelterBotSteel => {
            "Al-Kharid bank (3269,3167,0), Smithing 30, empty pack of 440/453/2353"
        }
        CoreCase::FlaxSpinner => {
            "Seers flax bank (2722,3493,0), Crafting 1, empty pack of 1779/1777"
        }
        CoreCase::FlaxAio => {
            "Seers flax field (2741,3444,0), Crafting 1, empty pack of 1779/1777"
        }
        _ => return None,
    };
    Some(requirement)
}

pub(super) fn baseline_requirement_flax_aio_pick(case: CoreCase) -> Option<&'static str> {
    let requirement = match case {
        CoreCase::FlaxAioPick => {
            "Seers flax field (2741,3444,0) with empty pack of 1779/1777"
        }
        CoreCase::FlaxAioSpin => {
            "FlaxAIO Seers bank (2725,3493,0), Crafting 1, empty pack of 1779/1777"
        }
        CoreCase::HerbloreSecondaries => {
            "Edgeville dungeon eggs (3120,9952,0) with empty pack of 223/221"
        }
        CoreCase::HerbloreSecondariesNewt => {
            "Betty shop (3012,3259,0) with empty pack of 221/223"
        }
        CoreCase::ChaosDruid => {
            "Edgeville dungeon (3110,9936,0), Attack/Strength/Hitpoints 40, lobster 12, scimitar 1331, empty herb/law/nature"
        }
        CoreCase::ChaosDruidTower => {
            "Chaos Druid Tower (2562,3356,0) r4, Thieving 46, Attack/Strength/Hitpoints 40, lobster 12, scimitar 1331, empty herb/law/nature"
        }
        CoreCase::ChaosDruidYanille => {
            "Yanille Dungeon warrior room (2580,9501,0) r8, Agility 40, Attack/Strength/Hitpoints 40, lobster 12, scimitar 1331, empty herb/law/nature"
        }
        CoreCase::MossGiant => {
            "Moss safespot (2553,3406,0), Attack/Strength/Hitpoints 40, lobster 10, scimitar 1331, empty big bones 532"
        }
        _ => return None,
    };
    Some(requirement)
}

pub(super) fn baseline_requirement_moss_giant_prepared(case: CoreCase) -> Option<&'static str> {
    let requirement = match case {
        CoreCase::MossGiantPrepared => {
            "Moss safespot (2553,3406,0), exact Attack/Strength/Defence/Hitpoints 70, exact lobster 10, worn rune scimitar 1333 and 1113/1079/1163, empty big bones 532"
        }
        CoreCase::MossGiantDart => {
            "Ardougne North bank (2615,3332,0) r2 with the booth still open, empty pack and worn, Ranged 50 / Defence 40 / Hitpoints 40, bank bronze dart 806x80 and lobster 15, no pack/worn/bank rune arrow 892"
        }
        CoreCase::HillGiant => {
            "Giant pit (3110,9832,0), Attack/Strength/Hitpoints 40, trout 8, scimitar 1331, empty 532/225"
        }
        CoreCase::AutoFighter => {
            "Ardougne Guard (2661,3306,0), Attack/Strength/Hitpoints 40, trout 8, scimitar 1331, banking None"
        }
        CoreCase::AutoFighterMage => {
            "Ardougne Guard (2661,3306,0), Magic 13, Hitpoints 40, trout 8, worn Staff of fire 1387, exact Mind rune 558x150 and Air rune 556x300, banking None"
        }
        CoreCase::RockCrab => {
            "safe stand (2712,3707,0), dormant Rocks observed in the supported field, Attack/Strength/Hitpoints 40, lobster 8, scimitar 1331, bank Off"
        }
        CoreCase::AutoFighterRange => {
            "Ardougne Guard (2661,3306,0), Hitpoints 40, Ranged 40, Maple shortbow 853 worn, Bronze arrow 882 x200 worn, Trout 8, bank None"
        }
        CoreCase::GreenDragon => {
            "Wilderness field (3096,3814,0) z>=3520, Attack/Strength/Hitpoints 40, lobster 20, rune scimitar 1333, worn shield 1540, empty 536/1753"
        }
        _ => return None,
    };
    Some(requirement)
}

pub(super) fn baseline_requirement_green_dragon_prepared(case: CoreCase) -> Option<&'static str> {
    let requirement = match case {
        CoreCase::GreenDragonPrepared => {
            "Wilderness field (3096,3814,0) z>=3520, Attack/Strength/Defence/Hitpoints 40, exact lobster 20, carried rune scimitar 1333, worn 1113/1079/1163/1540, empty 536/1753"
        }
        CoreCase::GreenDragonMagePrepared => {
            "Wilderness field (3096,3814,0) z>=3520, exact Magic/Defence/Hitpoints 70, exact lobster 12, worn Staff of fire 1387 and shield 1540, exact Mind rune 558x150 and Air rune 556x300, no rune armour or scimitar"
        }
        CoreCase::GreenDragonSpecial => {
            "Wilderness field (3096,3814,0) z>=3520, Attack 60, Hitpoints 40, worn dragon dagger 1215 and shield 1540, unarmed spec bar, lobster 12"
        }
        CoreCase::GreenDragonSpecialPrepared => {
            "Wilderness field (3096,3814,0) z>=3520, exact Attack/Strength/Defence/Hitpoints 70, exact lobster 12, worn dragon dagger 1215, shield 1540 and 1113/1079/1163, unarmed spec bar with at least 250 energy"
        }
        CoreCase::GreenDragonPotions => {
            "Wilderness field (3096,3814,0) z>=3520, Attack/Strength/Hitpoints 40, worn shield 1540, super attack(3) 145 and super strength(3) 157 with no two-dose flask and no live boost, lobster 12"
        }
        CoreCase::GreenDragonPotionsPrepared => {
            "Wilderness field (3096,3814,0) z>=3520, exact Attack/Strength/Defence/Hitpoints 70, exact lobster 12, carried rune scimitar 1333, worn shield 1540 and 1113/1079/1163, fresh 3-dose attack/strength flasks with no two-dose result or live boost"
        }
        CoreCase::RockCrabRange => {
            "safe stand (2712,3707,0), dormant Rocks observed in the supported field, Hitpoints and Ranged 40, Maple shortbow 853 worn, Bronze arrow 882 x200 worn, lobster 8, bank Off"
        }
        CoreCase::FireGiant => {
            "Fire giant room (2575,9893,0) z>=9000, Attack/Strength/Hitpoints 40, lobster 12, scimitar 1331, amulet 295, rope 954, empty 532"
        }
        _ => return None,
    };
    Some(requirement)
}

pub(super) fn baseline_requirement_fire_giant_prepared(case: CoreCase) -> Option<&'static str> {
    let requirement = match case {
        CoreCase::FireGiantPrepared => {
            "Fire giant room (2575,9893,0) z>=9000, Attack/Strength/Defence/Hitpoints 40, exact lobster 12, worn rune scimitar 1333 and 1113/1079/1163, amulet 295, rope 954, empty 532"
        }
        CoreCase::ArdyFighter => {
            "Ardougne Guard (2661,3306,0), Attack/Strength/Hitpoints 40, Thieving 5, scimitar 1331, empty cake/bread/slice, bank Off"
        }
        CoreCase::AutoFighterBank => {
            "Ardougne Guard (2661,3306,0) r8, Attack/Strength/Hitpoints 40, trout 8, worn scimitar 1331, banking Auto, loot Bones, buryBones off, empty 526"
        }
        CoreCase::MossGiantBank => {
            "Moss safespot (2553,3406,0) r10, Attack/Strength/Hitpoints 40, worn scimitar 1331, lobster 2 (below its restock line), empty 532/225"
        }
        CoreCase::HillGiantBank => {
            "Giant pit (3110,9832,0) r16, Attack/Strength/Hitpoints 40, worn scimitar 1331, trout 8, brass key 983, lootSlots 1, empty 532/225"
        }
        CoreCase::HillGiantBankPrepared => {
            "Giant pit (3110,9832,0) r16, exact Attack/Strength/Defence/Hitpoints 70, exact trout 8, worn adamant scimitar 1331 and 1113/1079/1163, brass key 983, lootSlots 1, empty 532/225"
        }
        CoreCase::ChaosDruidBank => {
            "Edgeville dungeon (3110,9936,0) r14, Attack/Strength/Hitpoints 40, worn scimitar 1331, lobster 8 (under foodWithdraw 12)"
        }
        CoreCase::ArdyFighterBank => {
            "Ardougne Guard (2661,3306,0) r12, Attack/Strength/Hitpoints 40, Thieving 5, worn scimitar 1331, empty cake pack, empty Guard-drop class 440/886/1446/565/562/561, bankStrategy Loot count"
        }
        _ => return None,
    };
    Some(requirement)
}

pub(super) fn baseline_requirement_green_dragon_bank(case: CoreCase) -> Option<&'static str> {
    let requirement = match case {
        CoreCase::GreenDragonBank => {
            "Wilderness field (3096,3814,0) z>=3520, Attack/Strength/Hitpoints 40, worn rune scimitar 1333 and shield 1540, lobster 12, empty 536/1753, escape Flee to bank"
        }
        CoreCase::GreenDragonBankPrepared => {
            "Wilderness field (3096,3814,0) z>=3520, exact Attack/Strength/Defence/Hitpoints 99, exact lobster 26, worn rune scimitar 1333, shield 1540 and 1113/1079/1163, empty 536/1753, stock-selected inventory-pressure Flee to bank"
        }
        CoreCase::GreenDragonBankDefaultPrepared => {
            "Wilderness field (3096,3814,0) z>=3520, exact Attack/Strength/Defence/Hitpoints 99, exact lobster 26, worn rune scimitar 1333, shield 1540 and 1113/1079/1163, empty 536/1753, source-default loot inventory-pressure Flee to bank"
        }
        CoreCase::GreenDragonTele => {
            "Wilderness field (3096,3814,0) z>=3520, exact Attack/Strength/Defence/Hitpoints 99 at exactly 70 current HP, zero lobster, Magic 25, worn rune scimitar 1333, shield 1540 and 1113/1079/1163, Law/Air/Fire runes, panicHp 98, escape Teleport to Varrock, no death recovery"
        }
        CoreCase::FireGiantApproach => {
            "raft stand (2510,3493,0) z<9000, Attack/Strength/Hitpoints 40, lobster 12, scimitar 1331, amulet 295, rope 954, Waterfall Quest"
        }
        CoreCase::FireGiantBank => {
            "Fire giant room (2575,9893,0) z>=9000, Attack/Strength/Hitpoints 40, worn scimitar 1331, lobster 12, amulet 295, rope 954, empty 532, escapeTele Barrel"
        }
        CoreCase::FireGiantBankPrepared => {
            "Fire giant room (2575,9893,0) z>=9000, exact Attack/Strength/Defence/Hitpoints 99, exact initial lobster 1, worn rune scimitar 1333 and 1113/1079/1163, amulet 295, rope 954, empty earned Big bones 532, stock-selected one-food escapeTele Barrel and exact restock 25"
        }
        CoreCase::FireGiantCamelotPrepared => {
            "Fire giant room (2575,9893,0) z>=9000, exact Attack/Strength/Defence/Hitpoints 99, Magic 45, exact initial lobster 1, worn rune scimitar 1333 and 1113/1079/1163, worn amulet 295, rope 954, Air 556x15 and Law 563x3, empty earned Big bones 532, escapeTele Camelot land 2757,3478 then Seers 24-lobster restock"
        }
        _ => return None,
    };
    Some(requirement)
}

pub(super) fn baseline_requirement_aio_teleport(case: CoreCase) -> Option<&'static str> {
    let requirement = match case {
        CoreCase::AioTeleport => {
            "Lumbridge bank (3092,3245,0) r8, Magic 25, worn staff of air 1381, pack law 563x2 and fire 554, not already at Varrock land"
        }
        CoreCase::AioTeleportFalador => {
            "Lumbridge bank (3092,3245,0) r8, Magic 37, worn staff of water 1383, pack law 563x2 and air 556, not already at Falador land"
        }
        CoreCase::AioTeleportNoStaff => {
            "Lumbridge bank (3092,3245,0) r8, Magic 25, pack law/air/fire, no covering air/water staff, not already at Varrock land"
        }
        CoreCase::ShopBuyout => {
            "Aemad stand (2613,3294,0) r6 and empty pack of coins/stock"
        }
        CoreCase::ShopBuyoutAubury => {
            "Aubury stand (3253,3401,0) r6 and empty pack of coins/stock"
        }
        CoreCase::ShopBuyoutLowe => {
            "Lowe stand (3231,3421,0) r6 and empty pack of coins/stock"
        }
        CoreCase::ShopBuyoutHickton => {
            "Hickton stand (2821,3442,0) r6 and empty pack of coins/stock"
        }
        CoreCase::ShopBuyoutHarry => {
            "Harry stand (2833,3443,0) r6 and empty pack of coins/stock"
        }
        _ => return None,
    };
    Some(requirement)
}

pub(super) fn baseline_requirement_shop_buyout_betty(case: CoreCase) -> Option<&'static str> {
    let requirement = match case {
        CoreCase::ShopBuyoutBetty => {
            "Betty stand (3012,3258,0) r6 and empty pack of coins/stock"
        }
        CoreCase::ShopBuyoutGerrant => {
            "Gerrant stand (3013,3224,0) r6 and empty pack of coins/stock"
        }
        CoreCase::SmithingBot => {
            "Varrock West bank (3185,3440,0), Smithing 1, empty pack of 2347/2349/1205"
        }
        CoreCase::SmithingBotPlatebody => {
            "Varrock West bank (3185,3440,0), Smithing 18, empty pack of 2347/2349/1117/1205"
        }
        CoreCase::LeatherCrafter => {
            "Al-Kharid bank (3269,3167,0), Crafting 1, empty pack of 1733/1734/1741/1059"
        }
        CoreCase::LeatherCrafterHardBody => {
            "Al-Kharid bank (3269,3167,0), Crafting 28, empty pack of 1733/1734/1743/1131/1059"
        }
        CoreCase::Firemaker => {
            "Varrock East bank (3253,3420,0), Firemaking 1, empty pack of 590/1511, no Fire loc in posted plot"
        }
        CoreCase::FiremakerOak => {
            "Varrock East bank (3253,3420,0), Firemaking 15, empty pack of 590/1521/1511, no Fire loc in posted plot"
        }
        _ => return None,
    };
    Some(requirement)
}

pub(super) fn baseline_requirement_climbing_boots(case: CoreCase) -> Option<&'static str> {
    let requirement = match case {
        CoreCase::ClimbingBoots => {
            "Tenzing hut door (2823,3555,0) r12, zero boots 3105 carried and banked, exact carried 336 coins (28 pair), no runes, Death Plateau complete"
        }
        CoreCase::ClimbingBootsTeleport => {
            "Tenzing hut door (2823,3555,0) r12, zero boots 3105 carried and banked, exact carried 300 coins (25 pair), Law 563x1/Air 556x3/Water 555x1, Magic 37, Death Plateau complete"
        }
        CoreCase::RangingGuildRound => {
            "range stand (2672,3419,0) r2, Ranged 70, Magic shortbow 861, 400 coins, no ticket 1464, no rune arrow 892, unpaid targetcount 156"
        }
        CoreCase::RangingGuildRedeem => {
            "merchant stand (2659,3430,0) r3, Ranged 70, Magic shortbow 861, seeded ticket 1464x2000, no rune arrow 892"
        }
        CoreCase::RangingGuildBank => {
            "Seers bank (2725,3491,0) r6, Ranged 70, seeded KEEP ticket 1464x1999, seeded rune arrow 892x50, no pack coins 995, no pack/worn Magic shortbow 861, unpaid targetcount 156"
        }
        CoreCase::RangingGuildFull => {
            "Seers bank (2725,3491,0) r6, Ranged 70, seeded KEEP ticket 1464x1999, no rune arrow 892 packed or banked, no pack coins 995, no pack/worn Magic shortbow 861, unpaid targetcount 156"
        }
        CoreCase::BrimhavenMossInspectV1 => {
            "Ardougne SE bank (2655,3283,0) r6, empty pack, Agility 30, no carried lobster/coins"
        }
        _ => return None,
    };
    Some(requirement)
}
