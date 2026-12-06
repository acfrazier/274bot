use super::*;

// The per-case dispatch that feeds each cycle its observation, in order.
impl CoreWitness {
    /// Bone burying, bank fletching, and the first alchemy trade.
    pub(super) fn observe_bank_and_fletcher_cycles(&mut self, observation: &Observation) {
        if matches!(self.case, CoreCase::BoneBurier) {
            self.cycles
                .bone_bank_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::BankFletcher) {
            self.cycles
                .bank_fletcher_cycle
                .observe(&self.baseline, observation);
        }
        if let Some(spec) = bank_fletcher_option_spec(self.case) {
            self.cycles
                .bank_fletcher_option_cycle
                .observe(spec, &self.baseline, observation);
        }
        if matches!(self.case, CoreCase::BankFletcherString) {
            self.cycles
                .bank_fletcher_string_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::BankFletcherCutString) {
            self.cycles
                .bank_fletcher_cut_string_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(
            self.case,
            CoreCase::AlcherCustomAlias | CoreCase::AlcherCustomName
        ) {
            self.cycles
                .alcher_generated_custom_cycle
                .observe(&self.baseline, observation);
        }
    }

    /// Alchemy spells and swarm drain, dart fletching, and herb cleaning.
    pub(super) fn observe_alchemy_dart_and_herb_cycles(&mut self, observation: &Observation) {
        if matches!(self.case, CoreCase::AlcherDefaults) {
            self.cycles.alcher_defaults_cycle.observe_target(
                &self.baseline,
                observation,
                catalog_item_id("yew_longbow"),
                catalog_item_id("cert_yew_longbow"),
                YEW_LONGBOW_ALCH_COINS,
            );
        }
        if matches!(
            self.case,
            CoreCase::AlcherLow | CoreCase::AlcherFireBattlestaff
        ) {
            let expectation = match self.case {
                CoreCase::AlcherLow => *ALCHER_LOW_EXPECTATION,
                _ => *ALCHER_FIRE_BATTLESTAFF_EXPECTATION,
            };
            self.cycles.alcher_spell_cycle.observe_spelled(
                expectation,
                &self.baseline,
                observation,
                catalog_item_id("rune_chainbody"),
                catalog_item_id("cert_rune_chainbody"),
            );
        }
        if matches!(self.case, CoreCase::AlcherSwarmDrain) {
            self.cycles
                .alcher_swarm_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::DartFletcher) {
            self.cycles.dart_fletcher_cycle.observe(
                catalog_item_id("bronze_dart_tip"),
                catalog_item_id("feather"),
                catalog_item_id("bronze_dart"),
                catalog_item_id("iron_dart"),
                &self.baseline,
                observation,
            );
        }
        if matches!(self.case, CoreCase::DartFletcherIron) {
            self.cycles.dart_fletcher_cycle.observe(
                catalog_item_id("iron_dart_tip"),
                catalog_item_id("feather"),
                catalog_item_id("iron_dart"),
                catalog_item_id("bronze_dart"),
                &self.baseline,
                observation,
            );
        }
        if matches!(
            self.case,
            CoreCase::HerbCleaner | CoreCase::HerbCleanerNamed
        ) {
            self.cycles.herb_cleaner_cycle.observe(
                matches!(self.case, CoreCase::HerbCleanerNamed),
                &self.baseline,
                observation,
            );
        }
    }

    /// Herb bank, gem cutting, door opening, and the first agility courses.
    pub(super) fn observe_herb_gem_door_and_agility_cycles(&mut self, observation: &Observation) {
        if matches!(self.case, CoreCase::HerbCleanerEmptyBank) {
            self.cycles
                .herb_cleaner_empty_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::GemCutter | CoreCase::GemCutterNamed) {
            self.cycles.gem_cutter_cycle.observe(
                matches!(self.case, CoreCase::GemCutterNamed),
                &self.baseline,
                observation,
            );
        }
        if matches!(self.case, CoreCase::DoorOpener) {
            self.cycles.door_opener_cycle.observe(
                false,
                LUMBRIDGE_DOOR,
                WOODEN_DOOR_CLOSED_ID,
                WOODEN_DOOR_OPEN_ID,
                &self.baseline,
                observation,
            );
        }
        if matches!(self.case, CoreCase::DoorOpenerGate) {
            self.cycles.door_opener_cycle.observe(
                true,
                LUMBRIDGE_GATE,
                WOODEN_GATE_CLOSED_ID,
                WOODEN_GATE_OPEN_ID,
                &self.baseline,
                observation,
            );
        }
        if matches!(
            self.case,
            CoreCase::GnomeCourse | CoreCase::GnomeCourseRadius
        ) {
            self.cycles
                .gnome_course_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::WildyAgility) {
            self.cycles
                .wildy_agility_cycle
                .observe(&self.baseline, observation);
        }
    }

    /// Brimhaven agility, flax picking, and herblore secondaries.
    pub(super) fn observe_agility_flax_and_herblore_cycles(&mut self, observation: &Observation) {
        if matches!(self.case, CoreCase::BrimhavenAgility) {
            self.cycles
                .brimhaven_agility_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::FlaxPicker) {
            self.cycles
                .flax_picker_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::FlaxAio) {
            self.cycles
                .flax_aio_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::FlaxAioPick) {
            self.cycles
                .flax_aio_pick_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::HerbloreSecondaries) {
            self.cycles
                .herblore_eggs_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::HerbloreSecondariesNewt) {
            self.cycles
                .herblore_newt_cycle
                .observe(&self.baseline, observation);
        }
    }

    /// Combat fights and the MossGiantDart and FireGiantApproach branches.
    pub(super) fn observe_combat_and_teleport_cycles(&mut self, observation: &Observation) {
        if matches!(self.case, CoreCase::MossGiantDart) {
            if let Some(spec) = combat_spec(self.case) {
                self.cycles
                    .combat_dart_branch_cycle
                    .observe(spec, &self.baseline, observation);
            }
        } else if let Some(spec) = combat_spec(self.case) {
            self.cycles
                .combat_core_cycle
                .observe(spec, &self.baseline, observation);
        }
        if let (Some(spec), Some(bank)) = (combat_spec(self.case), combat_bank_spec(self.case)) {
            self.cycles
                .combat_bank_cycle
                .observe(spec, bank, &self.baseline, observation);
        }
        if matches!(self.case, CoreCase::FireGiantApproach) {
            if let Some(spec) = combat_spec(self.case) {
                self.cycles
                    .combat_approach_cycle
                    .observe(spec, &self.baseline, observation);
            }
        }
    }

    /// AIO teleports, shop buyouts, smithing, leather, firemaking, and boots.
    pub(super) fn observe_shop_and_craft_cycles(&mut self, observation: &Observation) {
        if let Some(spec) = aio_teleport_spec(self.case) {
            self.cycles
                .aio_teleport_cycle
                .observe(spec, &self.baseline, observation);
        }
        if let Some(spec) = shop_buyout_spec(self.case) {
            self.cycles
                .shop_buyout_cycle
                .observe(spec, &self.baseline, observation);
        }
        if let Some(spec) = smithing_bot_spec(self.case) {
            self.cycles
                .smithing_bot_cycle
                .observe(spec, &self.baseline, observation);
        }
        if let Some(spec) = leather_crafter_spec(self.case) {
            self.cycles
                .leather_crafter_cycle
                .observe(spec, &self.baseline, observation);
        }
        if let Some(spec) = firemaker_spec(self.case) {
            self.cycles
                .firemaker_cycle
                .observe(spec, &self.baseline, observation);
        }
        if let Some(spec) = climbing_boots_spec(self.case) {
            self.cycles
                .climbing_boots_cycle
                .observe(spec, &self.baseline, observation);
        }
    }

    /// Ranging guild rounds and the Brimhaven moss inspection.
    pub(super) fn observe_ranging_guild_and_moss_cycles(&mut self, observation: &Observation) {
        if matches!(self.case, CoreCase::RangingGuildRound) {
            self.cycles
                .ranging_guild_round_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::RangingGuildRedeem) {
            self.cycles
                .ranging_guild_redeem_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::RangingGuildBank) {
            self.cycles
                .ranging_guild_bank_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::RangingGuildFull) {
            self.cycles
                .ranging_guild_full_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::BrimhavenMossInspectV1) {
            self.cycles
                .brimhaven_moss_inspect_cycle
                .observe(&self.baseline, observation);
        }
    }

    /// Superheating in all three configurations and the chicken bank.
    pub(super) fn observe_superheater_and_chicken_cycles(&mut self, observation: &Observation) {
        if matches!(self.case, CoreCase::Superheater) {
            self.cycles.superheater_cycle.observe(
                SuperheaterSpec {
                    bar: catalog_item_id("bronze_bar"),
                    primary: catalog_item_id("copper_ore"),
                    secondary: catalog_item_id("tin_ore"),
                    staff: catalog_item_id("staff_of_fire"),
                    steel: false,
                },
                &self.baseline,
                observation,
            );
        }
        if matches!(self.case, CoreCase::SuperheaterSteel) {
            self.cycles.superheater_cycle.observe(
                SuperheaterSpec {
                    bar: catalog_item_id("steel_bar"),
                    primary: catalog_item_id("iron_ore"),
                    secondary: catalog_item_id("coal"),
                    staff: catalog_item_id("staff_of_fire"),
                    steel: true,
                },
                &self.baseline,
                observation,
            );
        }
        if matches!(self.case, CoreCase::SuperheaterFireBattlestaff) {
            self.cycles.superheater_cycle.observe(
                SuperheaterSpec {
                    bar: catalog_item_id("bronze_bar"),
                    primary: catalog_item_id("copper_ore"),
                    secondary: catalog_item_id("tin_ore"),
                    staff: catalog_item_id("fire_battlestaff"),
                    steel: false,
                },
                &self.baseline,
                observation,
            );
        }
        if matches!(self.case, CoreCase::SuperheaterSilverLowNatures) {
            // Single-ore: primary == secondary so the pair-ratio check is a no-op.
            self.cycles.superheater_cycle.observe(
                SuperheaterSpec {
                    bar: catalog_item_id("silver_bar"),
                    primary: catalog_item_id("silver_ore"),
                    secondary: catalog_item_id("silver_ore"),
                    staff: catalog_item_id("staff_of_fire"),
                    steel: false,
                },
                &self.baseline,
                observation,
            );
        }
        if matches!(self.case, CoreCase::ChickenKillerBank) {
            self.cycles
                .chicken_killer_bank_cycle
                .observe(&self.baseline, observation);
        }
    }

    /// Vial filling and potion making, then the tanner bot.
    pub(super) fn observe_vial_potion_tanner_and_rune_cycles_a(
        &mut self,
        observation: &Observation,
    ) {
        if matches!(self.case, CoreCase::VialFiller | CoreCase::VialFillerEast) {
            self.cycles
                .vial_filler_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::PotionMaker) {
            self.cycles.potion_maker_cycle.observe(
                PotionMakerSpec {
                    herb: catalog_item_id("guam_leaf"),
                    unf: catalog_item_id("guamvial"),
                    secondary: catalog_item_id("eye_of_newt"),
                    finished: catalog_item_id("3dose1attack"),
                    wrong_unf: catalog_item_id("ranarrvial"),
                    wrong_finished: catalog_item_id("3doseprayerrestore"),
                    named: false,
                },
                &self.baseline,
                observation,
            );
        }
        if matches!(self.case, CoreCase::PotionMakerNamed) {
            self.cycles.potion_maker_cycle.observe(
                PotionMakerSpec {
                    herb: catalog_item_id("ranarr_weed"),
                    unf: catalog_item_id("ranarrvial"),
                    secondary: catalog_item_id("snape_grass"),
                    finished: catalog_item_id("3doseprayerrestore"),
                    wrong_unf: catalog_item_id("guamvial"),
                    wrong_finished: catalog_item_id("3dose1attack"),
                    named: true,
                },
                &self.baseline,
                observation,
            );
        }
        if matches!(self.case, CoreCase::TannerBot) {
            self.cycles.tanner_bot_cycle.observe(
                TannerBotSpec {
                    product: catalog_item_id("leather"),
                    wrong_product: catalog_item_id("hard_leather"),
                    tan_all: SOFT_TAN_ALL_COM,
                },
                &self.baseline,
                observation,
            );
        }
    }

    /// Rune crafting, the Ardy cakes and thieving, and the gnome chopping.
    pub(super) fn observe_rune_crafter_and_ardy_cycles(&mut self, observation: &Observation) {
        if matches!(self.case, CoreCase::TannerBotHard) {
            self.cycles.tanner_bot_cycle.observe(
                TannerBotSpec {
                    product: catalog_item_id("hard_leather"),
                    wrong_product: catalog_item_id("leather"),
                    tan_all: HARD_TAN_ALL_COM,
                },
                &self.baseline,
                observation,
            );
        }
        if matches!(self.case, CoreCase::RuneCrafter) {
            self.cycles.rune_crafter_cycle.observe(
                RuneCrafterSpec {
                    rune: catalog_item_id("airrune"),
                    wrong_rune: catalog_item_id("earthrune"),
                    ruins: RUNECRAFTER_AIR_RUINS,
                    bank: FALADOR_EAST_BANK,
                },
                &self.baseline,
                observation,
            );
        }
        if matches!(self.case, CoreCase::RuneCrafterEarth) {
            self.cycles.rune_crafter_cycle.observe(
                RuneCrafterSpec {
                    rune: catalog_item_id("earthrune"),
                    wrong_rune: catalog_item_id("airrune"),
                    ruins: RUNECRAFTER_EARTH_RUINS,
                    bank: VARROCK_EAST_BANK,
                },
                &self.baseline,
                observation,
            );
        }
        if matches!(self.case, CoreCase::MuleCrafter) {
            self.cycles.rune_crafter_cycle.observe(
                RuneCrafterSpec {
                    rune: catalog_item_id("airrune"),
                    wrong_rune: catalog_item_id("earthrune"),
                    ruins: MULECRAFTER_AIR_RUINS,
                    bank: FALADOR_EAST_BANK,
                },
                &self.baseline,
                observation,
            );
        }
        if matches!(self.case, CoreCase::ArdyCakes) {
            self.cycles
                .ardy_cakes_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::ArdyCakesFight) {
            self.cycles
                .ardy_cakes_fight_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(
            self.case,
            CoreCase::ArdyThiever | CoreCase::ArdyThieverKnight
        ) {
            self.cycles
                .ardy_thiever_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::ArdyThieverFight) {
            self.cycles
                .ardy_thiever_fight_cycle
                .observe(&self.baseline, observation);
        }
    }

    /// Gnome fletching, coal trucks, and station production.
    pub(super) fn observe_gnome_fletch_coal_and_station_cycles(
        &mut self,
        observation: &Observation,
    ) {
        if matches!(self.case, CoreCase::GnomeChop) {
            self.cycles
                .gnome_chop_cycle
                .observe(&self.baseline, observation);
        }
        if matches!(self.case, CoreCase::GnomeFletchShort) {
            self.cycles.gnome_fletch_cycle.observe(
                catalog_item_id("unstrung_magic_shortbow"),
                catalog_item_id("unstrung_magic_longbow"),
                &self.baseline,
                observation,
            );
        }
        if matches!(self.case, CoreCase::GnomeFletchLong) {
            self.cycles.gnome_fletch_cycle.observe(
                catalog_item_id("unstrung_magic_longbow"),
                catalog_item_id("unstrung_magic_shortbow"),
                &self.baseline,
                observation,
            );
        }
        if matches!(self.case, CoreCase::CoalTrucks) {
            self.cycles
                .coal_trucks_cycle
                .observe(&self.baseline, observation);
        }
        if let Some(spec) = station_production_spec(self.case, observation) {
            self.cycles
                .station_production_cycle
                .observe(spec, &self.baseline, observation);
        }
    }
}
