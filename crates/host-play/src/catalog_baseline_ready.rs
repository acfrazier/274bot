use super::*;

// Skill and production Start baseline readiness predicates, grouped so each lookup stays within the complexity budget.
pub(super) fn baseline_ready_bone_burier(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::BoneBurier => {
            near(baseline.tile, (3220, 3212, 0), 8) && baseline.item("Bones") >= 5
        }
        CoreCase::ChickenKiller => near(baseline.tile, (3235, 3295, 0), 8),
        CoreCase::ChickenKillerBank => {
            near(baseline.tile, FALADOR_CHICKENS, 8)
                && baseline.level("attack") >= 30
                && baseline.level("strength") >= 30
                && baseline.inventory_count("bones") == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_thiever(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::Thiever => {
            near(baseline.tile, (2661, 3306, 0), 10)
                && baseline.item("Lobster") >= 10
                && baseline.level("thieving") >= 50
                && baseline.level("hitpoints") >= 50
        }
        CoreCase::Alcher
        | CoreCase::AlcherCustom
        | CoreCase::AlcherOrdered
        | CoreCase::AlcherLargeBatch => {
            near(baseline.tile, (3185, 3440, 0), 6) && baseline.level("magic") >= 55
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_alcher_low(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::AlcherLow => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && baseline.level("magic") >= LOW_ALCH_LEVEL
                && baseline.inventory_count("rune_chainbody") == 0
                && baseline.inventory_count("cert_rune_chainbody") == 0
                && baseline.inventory_count("naturerune") == 0
                && baseline.inventory_count("coins") == 0
                && baseline.inventory_count("staff_of_fire") == 0
                && baseline.inventory_count("fire_battlestaff") == 0
                && baseline.equipment_id(catalog_item_id("staff_of_fire")) == 0
                && baseline.equipment_id(catalog_item_id("fire_battlestaff")) == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_alcher_fire_battlestaff(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::AlcherFireBattlestaff => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && baseline.level("magic") >= HIGH_ALCH_LEVEL
                && baseline.level("attack") >= FIRE_BATTLESTAFF_WIELD_ATTACK
                && baseline.inventory_count("rune_chainbody") == 0
                && baseline.inventory_count("cert_rune_chainbody") == 0
                && baseline.inventory_count("naturerune") == 0
                && baseline.inventory_count("coins") == 0
                && baseline.inventory_count("staff_of_fire") == 0
                && baseline.inventory_count("fire_battlestaff") == 0
                && baseline.equipment_id(catalog_item_id("staff_of_fire")) == 0
                && baseline.equipment_id(catalog_item_id("fire_battlestaff")) == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_alcher_swarm_drain(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::AlcherSwarmDrain => {
            near(baseline.tile, VARROCK_WEST_BANK, 6)
                && baseline.level("magic") >= HIGH_ALCH_LEVEL
                && baseline.inventory_count("rune_chainbody") == 0
                && baseline.inventory_count("cert_rune_chainbody") == 0
                && baseline.inventory_count("yew_longbow") == 0
                && baseline.inventory_count("cert_yew_longbow") == 0
                && baseline.inventory_count("naturerune") == 0
                && baseline.inventory_count("coins") == 0
                && baseline.inventory_count("staff_of_fire") == 0
                && baseline.inventory_count("fire_battlestaff") == 0
                && baseline.equipment_id(catalog_item_id("staff_of_fire")) == 0
                && baseline.equipment_id(catalog_item_id("fire_battlestaff")) == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_alcher_defaults(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::AlcherDefaults => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && baseline.level("magic") >= 55
                && baseline.inventory_count("yew_longbow") == 0
                && baseline.inventory_count("cert_yew_longbow") == 0
                && baseline.inventory_count("coins") == 0
                && baseline.inventory_count("naturerune") == 0
                && baseline.item("Rune chainbody") == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_alcher_custom_alias(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::AlcherCustomAlias | CoreCase::AlcherCustomName => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && baseline.level("magic") >= 55
                && baseline.inventory_count("adamant_scimitar") == 0
                && baseline.inventory_count("cert_adamant_scimitar") == 0
                && baseline.inventory_count("coins") == 0
                && baseline.inventory_count("naturerune") == 0
                && baseline.item("Coins") == 0
                && baseline.item("Rune chainbody") == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_bank_fletcher(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::BankFletcher => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && baseline.item("Knife") >= 1
                && baseline.item("Willow logs") >= 27
                && baseline.level("fletching") >= 35
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_bank_fletcher_shafts(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::BankFletcherShafts => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && (held_id(baseline, catalog_item_id("knife")) == 1 || baseline.item("Knife") == 1)
                && baseline.inventory_count("logs") == 27
                && baseline.inventory_count("arrow_shaft") == 0
                && baseline.level("fletching") >= 1
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_bank_fletcher_headless(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::BankFletcherHeadless => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && baseline.inventory_count("feather") == 30
                && baseline.inventory_count("arrow_shaft") == 30
                && baseline.inventory_count("headless_arrow") == 0
                && baseline.level("fletching") >= 1
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_bank_fletcher_string(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::BankFletcherString => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && baseline.item_id(60) == 2
                && baseline.item_id(1777) == 2
                && baseline.item_id(849) == 0
                && baseline.level("fletching") >= 35
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_bank_fletcher_cut_string(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::BankFletcherCutString => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && baseline.item("Knife") == 1
                && baseline.item_id(1519) == 2
                && baseline.item_id(60) == 0
                && baseline.item_id(849) == 0
                && baseline.item_id(1777) == 0
                && baseline.level("fletching") >= 35
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_dart_fletcher(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::DartFletcher => {
            near(baseline.tile, (3220, 3212, 0), 8)
                && baseline.inventory_count("bronze_dart_tip") == 100
                && baseline.inventory_count("feather") == 100
                && baseline.inventory_count("bronze_dart") == 0
                && baseline.inventory_count("iron_dart") == 0
                && baseline.level("fletching") >= 1
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_dart_fletcher_iron(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::DartFletcherIron => {
            near(baseline.tile, (3220, 3212, 0), 8)
                && baseline.inventory_count("iron_dart_tip") == 100
                && baseline.inventory_count("feather") == 100
                && baseline.inventory_count("iron_dart") == 0
                && baseline.inventory_count("bronze_dart") == 0
                && baseline.level("fletching") >= 22
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_herb_cleaner(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::HerbCleaner => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && baseline.inventory_count("unidentified_guam") == 0
                && baseline.inventory_count("guam_leaf") == 0
                && baseline.level("herblore") >= 3
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_herb_cleaner_named(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::HerbCleanerNamed => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && baseline.inventory_count("unidentified_guam") == 0
                && baseline.inventory_count("guam_leaf") == 0
                && baseline.inventory_count("unidentified_marentill") == 0
                && baseline.level("herblore") >= 5
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_herb_cleaner_empty_bank(
    case: CoreCase,
    baseline: &Observation,
    start_preparation: Option<&HerbCleanerStartPreparationReceipt>,
) -> Option<bool> {
    let ready = match case {
        CoreCase::HerbCleanerEmptyBank => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && baseline.inventory_count("unidentified_guam") == 0
                && baseline.inventory_count("guam_leaf") == 0
                && baseline.inventory_count("unidentified_marentill") == 0
                && baseline.inventory_count("marentill") == 0
                && baseline.level("herblore") >= 20
                && match start_preparation {
                    Some(receipt) => {
                        !baseline.bank_open
                            && !baseline.bank_loaded
                            && baseline.bank.is_empty()
                            && baseline.bank_ids.is_empty()
                            && baseline
                                .player
                                .as_deref()
                                .is_some_and(|player| player.eq_ignore_ascii_case(&receipt.player))
                            && receipt.guam_count == 20
                            && receipt.marrentill_count == 0
                            && baseline.bank_generation > receipt.bank_generation
                            && baseline.tick >= receipt.tick
                    }
                    None => {
                        baseline.bank_open
                            && baseline.bank_loaded
                            && baseline.bank_count("unidentified_guam") == 20
                            && baseline.bank_count("unidentified_marentill") == 0
                    }
                }
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_gem_cutter(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::GemCutter => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && baseline.inventory_count("chisel") == 0
                && baseline.inventory_count("uncut_sapphire") == 0
                && baseline.inventory_count("sapphire") == 0
                && baseline.inventory_count("crushed_gemstone") == 0
                && baseline.level("crafting") >= 20
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_gem_cutter_named(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::GemCutterNamed => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && baseline.inventory_count("chisel") == 0
                && baseline.inventory_count("uncut_sapphire") == 0
                && baseline.inventory_count("sapphire") == 0
                && baseline.inventory_count("uncut_opal") == 0
                && baseline.inventory_count("crushed_gemstone") == 0
                && baseline.level("crafting") >= 20
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_door_opener(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::DoorOpener => {
            near(baseline.tile, LUMBRIDGE_DOOR_STAND, 1)
                && loc_at(baseline, WOODEN_DOOR_CLOSED_ID, LUMBRIDGE_DOOR, 1)
                    .is_some_and(|loc| loc.open)
        }
        CoreCase::DoorOpenerGate => {
            near(baseline.tile, LUMBRIDGE_GATE_STAND, 1)
                && loc_at(baseline, WOODEN_GATE_CLOSED_ID, LUMBRIDGE_GATE, 1)
                    .is_some_and(|loc| loc.open)
        }
        CoreCase::GnomeCourse => near(baseline.tile, GNOME_START, 2),
        CoreCase::GnomeCourseRadius => near(baseline.tile, GNOME_RADIUS_START, 0),
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_wildy_agility(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::WildyAgility => {
            near(baseline.tile, WILDY_START, 2)
                && baseline.level("agility") >= 52
                && baseline.level("hitpoints") >= 40
                && baseline.effective_level("hitpoints") >= 40
                && baseline.inventory_count("lobster") >= 5
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_brimhaven_agility(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::BrimhavenAgility => {
            near(baseline.tile, BRIMHAVEN_START, 2)
                && baseline.level("agility") >= 52
                && baseline.effective_level("agility") >= 52
                && baseline.inventory_count("coins") >= 200
                && baseline.inventory_count("lobster") >= 10
                && baseline.inventory_count("agilityarena_ticket") == 0
                && baseline.varp(BRIMHAVEN_ARENA_VARP) & 0b10 == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_flax_picker(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::FlaxPicker => {
            near(baseline.tile, FLAX_FIELD, 6) && baseline.inventory_count("flax") == 0
        }
        CoreCase::Superheater => superheater_baseline_ready(
            baseline,
            catalog_item_id("bronze_bar"),
            catalog_item_id("copper_ore"),
            catalog_item_id("tin_ore"),
            catalog_item_id("staff_of_fire"),
            1,
        ),
        CoreCase::SuperheaterSteel => superheater_baseline_ready(
            baseline,
            catalog_item_id("steel_bar"),
            catalog_item_id("iron_ore"),
            catalog_item_id("coal"),
            catalog_item_id("staff_of_fire"),
            30,
        ),
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_superheater_fire_battlestaff(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::SuperheaterFireBattlestaff => {
            superheater_baseline_ready(
                baseline,
                catalog_item_id("bronze_bar"),
                catalog_item_id("copper_ore"),
                catalog_item_id("tin_ore"),
                catalog_item_id("fire_battlestaff"),
                1,
            ) && baseline.inventory_count("staff_of_fire") == 0
                && baseline.equipment_id(catalog_item_id("staff_of_fire")) == 0
                && baseline.level("attack") >= 30
        }
        CoreCase::SuperheaterSilverLowNatures => superheater_baseline_ready(
            baseline,
            catalog_item_id("silver_bar"),
            catalog_item_id("silver_ore"),
            catalog_item_id("silver_ore"),
            catalog_item_id("staff_of_fire"),
            20,
        ),
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_vial_filler(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::VialFiller => {
            near(baseline.tile, FALADOR_WEST_BANK, 6)
                && baseline.inventory_count("vial_empty") == 0
                && baseline.inventory_count("vial_water") == 0
        }
        CoreCase::VialFillerEast => {
            near(baseline.tile, FALADOR_EAST_BANK, 6)
                && baseline.inventory_count("vial_empty") == 0
                && baseline.inventory_count("vial_water") == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_potion_maker(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::PotionMaker => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && baseline.inventory_count("guam_leaf") == 0
                && baseline.inventory_count("vial_water") == 0
                && baseline.inventory_count("eye_of_newt") == 0
                && baseline.inventory_count("guamvial") == 0
                && baseline.inventory_count("3dose1attack") == 0
                && baseline.level("herblore") >= 3
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_potion_maker_named(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::PotionMakerNamed => {
            near(baseline.tile, (3185, 3440, 0), 6)
                && baseline.inventory_count("ranarr_weed") == 0
                && baseline.inventory_count("vial_water") == 0
                && baseline.inventory_count("snape_grass") == 0
                && baseline.inventory_count("ranarrvial") == 0
                && baseline.inventory_count("3doseprayerrestore") == 0
                && baseline.inventory_count("guam_leaf") == 0
                && baseline.level("herblore") >= 38
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_tanner_bot(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::TannerBot | CoreCase::TannerBotHard => {
            near(baseline.tile, AL_KHARID_BANK, 6)
                && baseline.inventory_count("cow_hide") == 0
                && baseline.inventory_count("leather") == 0
                && baseline.inventory_count("hard_leather") == 0
                && baseline.inventory_count("coins") == 0
        }
        CoreCase::RuneCrafter => runecraft_baseline_ready(
            baseline,
            FALADOR_EAST_BANK,
            catalog_item_id("airrune"),
            catalog_item_id("earthrune"),
            catalog_item_id("air_talisman"),
            1,
        ),
        CoreCase::RuneCrafterEarth => runecraft_baseline_ready(
            baseline,
            VARROCK_EAST_BANK,
            catalog_item_id("earthrune"),
            catalog_item_id("airrune"),
            catalog_item_id("earth_talisman"),
            9,
        ),
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_mule_crafter(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::MuleCrafter => runecraft_baseline_ready(
            baseline,
            FALADOR_EAST_BANK,
            catalog_item_id("airrune"),
            catalog_item_id("earthrune"),
            catalog_item_id("air_talisman"),
            1,
        ),
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_ardy_cakes(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::ArdyCakes => {
            near(baseline.tile, ARDY_CAKES_STAND, 6)
                && baseline.level("thieving") >= 5
                && baseline.inventory_count("knife") == ARDY_CAKES_BALLAST_KNIVES
                && baseline.item_ids.values().copied().sum::<i32>() == ARDY_CAKES_BALLAST_KNIVES
                && stall_food(baseline) == 0
                && baseline.inventory_count("chocolate_cake") == 0
                && noted_stall_food(baseline) == 0
        }
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_ardy_cakes_fight(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::ArdyCakesFight => ardy_cakes_fight_baseline_ready(baseline),
        CoreCase::ArdyThiever => ardy_thiever_baseline_ready(baseline, 40),
        CoreCase::ArdyThieverFight => ardy_thiever_fight_baseline_ready(baseline),
        CoreCase::ArdyThieverKnight => ardy_thiever_baseline_ready(baseline, 55),
        CoreCase::GnomeChop => gnome_chop_baseline_ready(baseline),
        CoreCase::GnomeFletchShort => gnome_fletch_baseline_ready(baseline, 80, Some(84)),
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_gnome_fletch_long(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        CoreCase::GnomeFletchLong => gnome_fletch_baseline_ready(baseline, 85, None),
        CoreCase::CoalTrucks => coal_trucks_baseline_ready(baseline) && baseline.combat_level >= 55,
        CoreCase::CookBot => cook_bot_baseline_ready(
            baseline,
            catalog_item_id("raw_salmon"),
            catalog_item_id("salmon"),
            catalog_item_id("lobster"),
            catalog_item_id("cert_raw_salmon"),
            catalog_item_id("cert_salmon"),
        ),
        CoreCase::CookBotLobster => cook_bot_baseline_ready(
            baseline,
            catalog_item_id("raw_lobster"),
            catalog_item_id("lobster"),
            catalog_item_id("salmon"),
            catalog_item_id("cert_raw_lobster"),
            catalog_item_id("cert_lobster"),
        ),
        CoreCase::SmelterBot => smelter_bot_baseline_ready(
            baseline,
            catalog_item_id("copper_ore"),
            catalog_item_id("tin_ore"),
            catalog_item_id("bronze_bar"),
            catalog_item_id("steel_bar"),
            1,
        ),
        CoreCase::SmelterBotSteel => smelter_bot_baseline_ready(
            baseline,
            catalog_item_id("iron_ore"),
            catalog_item_id("coal"),
            catalog_item_id("steel_bar"),
            catalog_item_id("bronze_bar"),
            30,
        ),
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_flax_spinner(case: CoreCase, baseline: &Observation) -> Option<bool> {
    let ready = match case {
        CoreCase::FlaxSpinner => flax_spinner_baseline_ready(baseline),
        CoreCase::FlaxAio => flax_aio_baseline_ready(baseline),
        CoreCase::FlaxAioPick => flax_aio_pick_baseline_ready(baseline),
        CoreCase::FlaxAioSpin => flax_aio_spin_baseline_ready(baseline),
        CoreCase::HerbloreSecondaries => herblore_eggs_baseline_ready(baseline),
        CoreCase::HerbloreSecondariesNewt => herblore_newt_baseline_ready(baseline),
        _ => return None,
    };
    Some(ready)
}

pub(super) fn baseline_ready_moss_giant_dart(
    case: CoreCase,
    baseline: &Observation,
) -> Option<bool> {
    let ready = match case {
        // Bank-only dart Start is empty pack/worn. Do not route this through
        // combat_baseline_ready(Ranged), which requires worn weapon+projectile.
        CoreCase::MossGiantDart => moss_giant_dart_baseline_ready(baseline),
        _ => return None,
    };
    Some(ready)
}
