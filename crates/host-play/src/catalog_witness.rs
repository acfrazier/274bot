use super::*;
#[derive(Debug, Clone, Serialize)]
pub struct CoreWitness {
    pub case: CoreCase,
    pub baseline: Observation,
    pub start_preparation: Option<HerbCleanerStartPreparationReceipt>,
    pub latest: Observation,
    pub max_items: BTreeMap<String, i32>,
    pub max_xp: BTreeMap<String, i32>,
    pub saw_bury_chat: bool,
    pub post_start_observations: u64,
    #[serde(flatten)]
    pub cycles: WitnessCycles,
    pub ordered_first_exhausted: bool,
}

/// The per-case observation cycles, flattened into the witness's serialized
/// form so their keys stay at the witness's top level.
#[derive(Debug, Clone, Default, Serialize)]
pub struct WitnessCycles {
    pub bone_bank_cycle: BoneBankCycle,
    pub bank_fletcher_cycle: BankFletcherCycle,
    pub bank_fletcher_option_cycle: BankFletcherOptionCycle,
    pub bank_fletcher_string_cycle: BankFletcherStringCycle,
    pub bank_fletcher_cut_string_cycle: BankFletcherCutStringCycle,
    pub alcher_defaults_cycle: AlcherGeneratedCustomCycle,
    pub alcher_generated_custom_cycle: AlcherGeneratedCustomCycle,
    pub alcher_spell_cycle: AlcherGeneratedCustomCycle,
    pub alcher_swarm_cycle: AlcherSwarmDrainCycle,
    pub dart_fletcher_cycle: DartFletcherCycle,
    pub herb_cleaner_cycle: HerbCleanerCycle,
    pub herb_cleaner_empty_cycle: HerbCleanerEmptyCycle,
    pub gem_cutter_cycle: GemCutterCycle,
    pub door_opener_cycle: DoorOpenerCycle,
    pub gnome_course_cycle: GnomeCourseCycle,
    pub wildy_agility_cycle: WildyAgilityCycle,
    pub brimhaven_agility_cycle: BrimhavenAgilityCycle,
    pub flax_picker_cycle: FlaxPickerCycle,
    pub superheater_cycle: SuperheaterCycle,
    pub chicken_killer_bank_cycle: ChickenKillerBankCycle,
    pub vial_filler_cycle: VialFillerCycle,
    pub potion_maker_cycle: PotionMakerCycle,
    pub tanner_bot_cycle: TannerBotCycle,
    pub rune_crafter_cycle: RuneCrafterCycle,
    pub ardy_cakes_cycle: ArdyCakesCycle,
    pub ardy_cakes_fight_cycle: ArdyCakesFightCycle,
    pub ardy_thiever_cycle: ArdyThieverCycle,
    pub ardy_thiever_fight_cycle: ArdyThieverFightCycle,
    pub gnome_chop_cycle: GnomeChopCycle,
    pub gnome_fletch_cycle: GnomeFletchCycle,
    pub coal_trucks_cycle: CoalTrucksCycle,
    pub station_production_cycle: StationProductionCycle,
    pub flax_aio_cycle: FlaxAioCycle,
    pub flax_aio_pick_cycle: FlaxAioPickCycle,
    pub herblore_eggs_cycle: HerbloreEggsCycle,
    pub herblore_newt_cycle: HerbloreNewtCycle,
    pub combat_core_cycle: CombatCoreCycle,
    pub combat_dart_branch_cycle: CombatDartBranchCycle,
    pub combat_bank_cycle: CombatBankCycle,
    pub combat_approach_cycle: CombatApproachCycle,
    pub aio_teleport_cycle: AioTeleportCycle,
    pub shop_buyout_cycle: ShopBuyoutCycle,
    pub smithing_bot_cycle: SmithingBotCycle,
    pub leather_crafter_cycle: LeatherCrafterCycle,
    pub firemaker_cycle: FiremakerCycle,
    pub climbing_boots_cycle: ClimbingBootsCycle,
    pub ranging_guild_round_cycle: RangingGuildRoundCycle,
    pub ranging_guild_redeem_cycle: RangingGuildRedeemCycle,
    pub ranging_guild_bank_cycle: RangingGuildBankCycle,
    pub ranging_guild_full_cycle: RangingGuildFullCycle,
    pub brimhaven_moss_inspect_cycle: BrimhavenMossInspectCycle,
}
impl CoreWitness {
    pub fn new(case: CoreCase, baseline: Observation) -> Self {
        Self::new_with_start_preparation(case, baseline, None)
    }

    pub fn new_with_start_preparation(
        case: CoreCase,
        baseline: Observation,
        start_preparation: Option<HerbCleanerStartPreparationReceipt>,
    ) -> Self {
        Self {
            max_items: baseline.items.clone(),
            max_xp: baseline.xp.clone(),
            latest: baseline.clone(),
            baseline,
            start_preparation,
            case,
            saw_bury_chat: false,
            post_start_observations: 0,
            cycles: WitnessCycles::default(),
            ordered_first_exhausted: false,
        }
    }

    pub fn observe(&mut self, observation: &Observation) {
        if !observation.ingame
            || observation.scene_state != 2
            || observation.player != self.baseline.player
        {
            return;
        }
        self.observe_bank_and_fletcher_cycles(observation);
        self.observe_alchemy_dart_and_herb_cycles(observation);
        self.observe_herb_gem_door_and_agility_cycles(observation);
        self.observe_agility_flax_and_herblore_cycles(observation);
        self.observe_combat_and_teleport_cycles(observation);
        self.observe_shop_and_craft_cycles(observation);
        self.observe_ranging_guild_and_moss_cycles(observation);
        self.observe_superheater_and_chicken_cycles(observation);
        self.observe_vial_potion_tanner_and_rune_cycles_a(observation);
        self.observe_rune_crafter_and_ardy_cycles(observation);
        self.observe_gnome_fletch_coal_and_station_cycles(observation);
        self.observe_bookkeeping(observation);
    }

    /// The chat, the item and XP peaks, the ordered-chain flag, and the latest snapshot.
    fn observe_bookkeeping(&mut self, observation: &Observation) {
        let baseline_sequence = self
            .baseline
            .chat
            .iter()
            .map(|(sequence, _)| *sequence)
            .max()
            .unwrap_or(i32::MIN);
        self.saw_bury_chat |= observation.chat.iter().any(|(sequence, text)| {
            *sequence > baseline_sequence && text.to_ascii_lowercase().contains("bury the bones")
        });
        for (name, count) in &observation.items {
            let peak = self.max_items.entry(name.clone()).or_insert(*count);
            *peak = (*peak).max(*count);
        }
        for (name, xp) in &observation.xp {
            let peak = self.max_xp.entry(name.clone()).or_insert(*xp);
            *peak = (*peak).max(*xp);
        }
        self.ordered_first_exhausted |= self.max_items.get("Rune platebody").copied().unwrap_or(0)
            > 0
            && observation.item("Rune platebody") == 0
            && observation.item("Rune chainbody") > 0;
        self.latest = observation.clone();
        if let Some(receipt) = observation.script_lifecycle.clone() {
            self.observe_script_lifecycle(receipt);
        }
        self.post_start_observations += 1;
    }

    /// Observe one compact, non-consuming lifecycle value at the same native
    /// publication boundary as the latest snapshot.
    pub fn observe_script_lifecycle(&mut self, receipt: script::ScriptLifecycleReceipt) {
        match self.case {
            CoreCase::HerbCleanerEmptyBank => self
                .cycles
                .herb_cleaner_empty_cycle
                .observe_script_lifecycle(receipt),
            CoreCase::RangingGuildFull => self
                .cycles
                .ranging_guild_full_cycle
                .observe_script_lifecycle(receipt),
            _ => {}
        }
    }

    fn incomplete_delta_error(&self) -> String {
        if self.case == CoreCase::AlcherSwarmDrain {
            format!(
                "{} core post-Start delta incomplete {}",
                self.case.scenario_name(),
                self.cycles.alcher_swarm_cycle.phase_status()
            )
        } else {
            format!(
                "{} core post-Start delta incomplete",
                self.case.scenario_name()
            )
        }
    }

    pub(super) fn swarm_stopped_without_recovery(
        &self,
        observation: &Observation,
    ) -> Option<String> {
        if self.case != CoreCase::AlcherSwarmDrain || self.qualified() {
            return None;
        }
        let stopped = observation
            .script_lifecycle
            .as_ref()
            .is_some_and(|receipt| receipt.state == script::ScriptTerminalState::Stopped);
        stopped.then(|| {
            format!(
                "alcher_swarm_drain stopped without ordered recovery {}",
                self.cycles.alcher_swarm_cycle.phase_status()
            )
        })
    }

    pub fn peak_item(&self, name: &str) -> i32 {
        self.max_items.get(name).copied().unwrap_or(0)
    }

    pub fn xp_gained(&self, skill: &str) -> bool {
        self.latest.skill_xp(skill) > self.baseline.skill_xp(skill)
    }

    pub fn item_increased(&self, name: &str) -> bool {
        self.peak_item(name) > self.baseline.item(name)
    }

    pub fn item_consumed_from_baseline(&self, name: &str) -> bool {
        self.latest.item(name) < self.baseline.item(name)
    }

    pub fn acquired_then_consumed(&self, name: &str) -> bool {
        self.item_increased(name) && self.latest.item(name) < self.peak_item(name)
    }

    /// Cheap predicate used by headed UI polling. Evidence is serialized only
    /// once after this becomes true.
    pub fn qualified(&self) -> bool {
        if self.post_start_observations == 0 {
            return false;
        }
        self.qualified_bone_chicken_thief_and_spell_cases()
            .or_else(|| self.qualified_alchemy_spell_cases())
            .or_else(|| self.qualified_swarm_alchemy_and_bank_fletcher_cases())
            .or_else(|| self.qualified_herb_gem_door_and_agility_cases())
            .or_else(|| self.qualified_flax_superheat_potion_and_tanner_cases())
            .or_else(|| self.qualified_ardy_gnome_coal_and_station_cases())
            .or_else(|| self.qualified_flax_herblore_and_giant_teleport_cases())
            .or_else(|| self.qualified_shop_craft_boots_and_ranging_cases())
            .or_else(|| self.qualified_ranging_moss_and_dragon_cases())
            .unwrap_or(false)
    }

    /// Bone burying, chicken killing, thieving, and the first alchemy spells.
    fn qualified_bone_chicken_thief_and_spell_cases(&self) -> Option<bool> {
        match self.case {
            CoreCase::BoneBurier => {
                Some(self.cycles.bone_bank_cycle.buried_after_withdrawal && self.saw_bury_chat)
            }
            CoreCase::ChickenKiller => Some({
                self.xp_gained("strength")
                    && self.acquired_then_consumed("Bones")
                    && self.xp_gained("prayer")
                    && self.saw_bury_chat
            }),
            CoreCase::ChickenKillerBank => Some(self.cycles.chicken_killer_bank_cycle.qualified()),
            CoreCase::Thiever => Some(self.xp_gained("thieving") && self.item_increased("Coins")),
            CoreCase::Alcher
            | CoreCase::AlcherCustom
            | CoreCase::AlcherOrdered
            | CoreCase::AlcherLargeBatch => Some({
                self.xp_gained("magic")
                    && self.acquired_then_consumed("Nature rune")
                    && self.item_increased("Coins")
                    && match self.case {
                        CoreCase::AlcherOrdered => {
                            self.peak_item("Rune platebody") >= 1
                                && self.peak_item("Rune chainbody") >= 1
                                && self.ordered_first_exhausted
                                && self.acquired_then_consumed("Rune chainbody")
                        }
                        CoreCase::AlcherLargeBatch => {
                            self.peak_item("Rune chainbody") >= 1000
                                && self.peak_item("Nature rune") >= 1000
                                && self.acquired_then_consumed("Rune chainbody")
                        }
                        _ => self.acquired_then_consumed("Rune chainbody"),
                    }
            }),
            _ => None,
        }
    }

    /// The custom alchemy and the low and fire battlestaff alchemy spells.
    fn qualified_alchemy_spell_cases(&self) -> Option<bool> {
        match self.case {
            CoreCase::AlcherCustomAlias | CoreCase::AlcherCustomName => {
                Some(self.cycles.alcher_generated_custom_cycle.consumed)
            }
            CoreCase::AlcherLow | CoreCase::AlcherFireBattlestaff => {
                Some(self.cycles.alcher_spell_cycle.qualified_spell())
            }
            _ => None,
        }
    }

    /// Swarm drain, alchemy defaults, bank fletching, and dart fletching.
    fn qualified_swarm_alchemy_and_bank_fletcher_cases(&self) -> Option<bool> {
        match self.case {
            CoreCase::AlcherSwarmDrain => Some(self.cycles.alcher_swarm_cycle.qualified()),
            CoreCase::AlcherDefaults => Some(self.cycles.alcher_defaults_cycle.consumed),
            CoreCase::BankFletcher => Some({
                self.cycles.bank_fletcher_cycle.crafted_after_withdrawal
                    && self.xp_gained("fletching")
                    && self.item_consumed_from_baseline("Willow logs")
                    && self.item_increased("Willow shortbow")
            }),
            CoreCase::BankFletcherShafts | CoreCase::BankFletcherHeadless => {
                Some(self.cycles.bank_fletcher_option_cycle.qualified())
            }
            CoreCase::BankFletcherString => Some({
                self.cycles
                    .bank_fletcher_string_cycle
                    .strung_after_withdrawal
            }),
            CoreCase::BankFletcherCutString => Some({
                self.cycles
                    .bank_fletcher_cut_string_cycle
                    .string_pair_created
            }),
            CoreCase::DartFletcher | CoreCase::DartFletcherIron => {
                Some(self.cycles.dart_fletcher_cycle.qualified())
            }
            _ => None,
        }
    }

    /// Herb cleaning, gem cutting, doors, and the first agility courses.
    fn qualified_herb_gem_door_and_agility_cases(&self) -> Option<bool> {
        match self.case {
            CoreCase::HerbCleaner | CoreCase::HerbCleanerNamed => {
                Some(self.cycles.herb_cleaner_cycle.qualified())
            }
            CoreCase::HerbCleanerEmptyBank => {
                Some(self.cycles.herb_cleaner_empty_cycle.qualified())
            }
            CoreCase::GemCutter | CoreCase::GemCutterNamed => {
                Some(self.cycles.gem_cutter_cycle.qualified())
            }
            CoreCase::DoorOpener | CoreCase::DoorOpenerGate => {
                Some(self.cycles.door_opener_cycle.qualified())
            }
            CoreCase::GnomeCourse | CoreCase::GnomeCourseRadius => {
                Some(self.cycles.gnome_course_cycle.qualified())
            }
            CoreCase::WildyAgility => Some(self.cycles.wildy_agility_cycle.qualified()),
            CoreCase::BrimhavenAgility => Some(self.cycles.brimhaven_agility_cycle.qualified()),
            _ => None,
        }
    }

    /// Flax picking, superheating, vials, potions, tanning, and rune crafting.
    fn qualified_flax_superheat_potion_and_tanner_cases(&self) -> Option<bool> {
        match self.case {
            CoreCase::FlaxPicker => Some(self.cycles.flax_picker_cycle.qualified()),
            CoreCase::Superheater
            | CoreCase::SuperheaterSteel
            | CoreCase::SuperheaterFireBattlestaff
            | CoreCase::SuperheaterSilverLowNatures => {
                Some(self.cycles.superheater_cycle.qualified())
            }
            CoreCase::VialFiller | CoreCase::VialFillerEast => {
                Some(self.cycles.vial_filler_cycle.qualified())
            }
            CoreCase::PotionMaker | CoreCase::PotionMakerNamed => {
                Some(self.cycles.potion_maker_cycle.qualified())
            }
            CoreCase::TannerBot | CoreCase::TannerBotHard => {
                Some(self.cycles.tanner_bot_cycle.qualified())
            }
            CoreCase::RuneCrafter | CoreCase::RuneCrafterEarth | CoreCase::MuleCrafter => {
                Some(self.cycles.rune_crafter_cycle.qualified())
            }
            CoreCase::ArdyCakes => Some(self.cycles.ardy_cakes_cycle.qualified()),
            _ => None,
        }
    }

    /// Ardy cakes and thieving, gnome chopping and fletching, coal trucks, and station production.
    fn qualified_ardy_gnome_coal_and_station_cases(&self) -> Option<bool> {
        match self.case {
            CoreCase::ArdyCakesFight => Some(self.cycles.ardy_cakes_fight_cycle.qualified()),
            CoreCase::ArdyThiever | CoreCase::ArdyThieverKnight => {
                Some(self.cycles.ardy_thiever_cycle.qualified())
            }
            CoreCase::ArdyThieverFight => Some(self.cycles.ardy_thiever_fight_cycle.qualified()),
            CoreCase::GnomeChop => Some(self.cycles.gnome_chop_cycle.qualified()),
            CoreCase::GnomeFletchShort | CoreCase::GnomeFletchLong => {
                Some(self.cycles.gnome_fletch_cycle.qualified())
            }
            CoreCase::CoalTrucks => Some(self.cycles.coal_trucks_cycle.qualified()),
            CoreCase::CookBot
            | CoreCase::CookBotLobster
            | CoreCase::SmelterBot
            | CoreCase::SmelterBotSteel
            | CoreCase::FlaxSpinner
            | CoreCase::FlaxAioSpin => Some(self.cycles.station_production_cycle.qualified()),
            _ => None,
        }
    }

    /// Flax AIO, herblore secondaries, fighter banks, fire giants, and AIO teleports.
    fn qualified_flax_herblore_and_giant_teleport_cases(&self) -> Option<bool> {
        match self.case {
            CoreCase::FlaxAio => Some(self.cycles.flax_aio_cycle.qualified()),
            CoreCase::FlaxAioPick => Some(self.cycles.flax_aio_pick_cycle.qualified()),
            CoreCase::HerbloreSecondaries => Some(self.cycles.herblore_eggs_cycle.qualified()),
            CoreCase::HerbloreSecondariesNewt => Some(self.cycles.herblore_newt_cycle.qualified()),
            CoreCase::AutoFighterBank
            | CoreCase::MossGiantBank
            | CoreCase::HillGiantBank
            | CoreCase::HillGiantBankPrepared
            | CoreCase::ChaosDruidBank
            | CoreCase::ArdyFighterBank
            | CoreCase::GreenDragonBank
            | CoreCase::GreenDragonBankPrepared
            | CoreCase::GreenDragonBankDefaultPrepared
            | CoreCase::GreenDragonTele
            | CoreCase::FireGiantBank
            | CoreCase::FireGiantBankPrepared
            | CoreCase::FireGiantCamelotPrepared => Some({
                match (combat_spec(self.case), combat_bank_spec(self.case)) {
                    (Some(spec), Some(bank)) => self.cycles.combat_bank_cycle.qualified(spec, bank),
                    _ => false,
                }
            }),
            CoreCase::FireGiantApproach => Some(self.cycles.combat_approach_cycle.qualified()),
            CoreCase::AioTeleport | CoreCase::AioTeleportFalador | CoreCase::AioTeleportNoStaff => {
                Some(self.cycles.aio_teleport_cycle.qualified())
            }
            _ => None,
        }
    }

    /// Shop buyouts, smithing, leather, firemaking, boots, and ranging guild rounds.
    fn qualified_shop_craft_boots_and_ranging_cases(&self) -> Option<bool> {
        match self.case {
            CoreCase::ShopBuyout
            | CoreCase::ShopBuyoutAubury
            | CoreCase::ShopBuyoutLowe
            | CoreCase::ShopBuyoutHickton
            | CoreCase::ShopBuyoutHarry
            | CoreCase::ShopBuyoutBetty
            | CoreCase::ShopBuyoutGerrant => Some(self.cycles.shop_buyout_cycle.qualified()),
            CoreCase::SmithingBot | CoreCase::SmithingBotPlatebody => {
                Some(self.cycles.smithing_bot_cycle.qualified())
            }
            CoreCase::LeatherCrafter | CoreCase::LeatherCrafterHardBody => {
                Some(self.cycles.leather_crafter_cycle.qualified())
            }
            CoreCase::Firemaker | CoreCase::FiremakerOak => {
                Some(self.cycles.firemaker_cycle.qualified())
            }
            CoreCase::ClimbingBoots | CoreCase::ClimbingBootsTeleport => Some({
                match climbing_boots_spec(self.case) {
                    Some(spec) => self.cycles.climbing_boots_cycle.qualified(spec),
                    None => false,
                }
            }),
            CoreCase::RangingGuildRound => Some(self.cycles.ranging_guild_round_cycle.qualified()),
            CoreCase::RangingGuildRedeem => {
                Some(self.cycles.ranging_guild_redeem_cycle.qualified())
            }
            _ => None,
        }
    }

    /// Ranging guild banking, moss giants, the chaos druid, and the dragon mage.
    fn qualified_ranging_moss_and_dragon_cases(&self) -> Option<bool> {
        match self.case {
            CoreCase::RangingGuildBank => Some(self.cycles.ranging_guild_bank_cycle.qualified()),
            CoreCase::RangingGuildFull => Some(self.cycles.ranging_guild_full_cycle.qualified()),
            CoreCase::BrimhavenMossInspectV1 => {
                Some(self.cycles.brimhaven_moss_inspect_cycle.qualified())
            }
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
            | CoreCase::GreenDragonSpecial
            | CoreCase::GreenDragonSpecialPrepared
            | CoreCase::GreenDragonPotions
            | CoreCase::GreenDragonPotionsPrepared
            | CoreCase::FireGiant
            | CoreCase::FireGiantPrepared
            | CoreCase::ArdyFighter => Some(
                combat_spec(self.case)
                    .is_some_and(|spec| self.cycles.combat_core_cycle.qualified(spec)),
            ),
            CoreCase::MossGiantDart => Some(self.cycles.combat_dart_branch_cycle.qualified()),
            CoreCase::GreenDragonMagePrepared => {
                Some(combat_spec(self.case).is_some_and(|spec| {
                    qualified_mage_branch(&self.cycles.combat_core_cycle, spec)
                }))
            }
            _ => None,
        }
    }

    pub fn qualify(&self) -> Result<Value, String> {
        if self.post_start_observations == 0 {
            return Err("no post-Start observations".into());
        }
        let ok = self.qualified();
        if !ok {
            return Err(self.incomplete_delta_error());
        }
        Ok(json!({
            "case": self.case,
            "baseline": self.baseline,
            "latest": self.latest,
            "max_items": self.max_items,
            "max_xp": self.max_xp,
            "saw_bury_chat": self.saw_bury_chat,
            "post_start_observations": self.post_start_observations,
            "bone_bank_cycle": self.cycles.bone_bank_cycle,
            "bank_fletcher_cycle": self.cycles.bank_fletcher_cycle,
            "bank_fletcher_option_cycle": self.cycles.bank_fletcher_option_cycle,
            "bank_fletcher_string_cycle": self.cycles.bank_fletcher_string_cycle,
            "bank_fletcher_cut_string_cycle": self.cycles.bank_fletcher_cut_string_cycle,
            "alcher_defaults_cycle": self.cycles.alcher_defaults_cycle,
            "alcher_generated_custom_cycle": self.cycles.alcher_generated_custom_cycle,
            "alcher_spell_cycle": self.cycles.alcher_spell_cycle,
            "alcher_swarm_cycle": self.cycles.alcher_swarm_cycle,
            "dart_fletcher_cycle": self.cycles.dart_fletcher_cycle,
            "herb_cleaner_cycle": self.cycles.herb_cleaner_cycle,
            "herb_cleaner_empty_cycle": self.cycles.herb_cleaner_empty_cycle,
            "gem_cutter_cycle": self.cycles.gem_cutter_cycle,
            "door_opener_cycle": self.cycles.door_opener_cycle,
            "gnome_course_cycle": self.cycles.gnome_course_cycle,
            "wildy_agility_cycle": self.cycles.wildy_agility_cycle,
            "brimhaven_agility_cycle": self.cycles.brimhaven_agility_cycle,
            "flax_picker_cycle": self.cycles.flax_picker_cycle,
            "superheater_cycle": self.cycles.superheater_cycle,
            "chicken_killer_bank_cycle": self.cycles.chicken_killer_bank_cycle,
            "vial_filler_cycle": self.cycles.vial_filler_cycle,
            "potion_maker_cycle": self.cycles.potion_maker_cycle,
            "tanner_bot_cycle": self.cycles.tanner_bot_cycle,
            "rune_crafter_cycle": self.cycles.rune_crafter_cycle,
            "ardy_cakes_cycle": self.cycles.ardy_cakes_cycle,
            "ardy_cakes_fight_cycle": self.cycles.ardy_cakes_fight_cycle,
            "ardy_thiever_cycle": self.cycles.ardy_thiever_cycle,
            "ardy_thiever_fight_cycle": self.cycles.ardy_thiever_fight_cycle,
            "gnome_chop_cycle": self.cycles.gnome_chop_cycle,
            "gnome_fletch_cycle": self.cycles.gnome_fletch_cycle,
            "coal_trucks_cycle": self.cycles.coal_trucks_cycle,
            "station_production_cycle": self.cycles.station_production_cycle,
            "flax_aio_cycle": self.cycles.flax_aio_cycle,
            "flax_aio_pick_cycle": self.cycles.flax_aio_pick_cycle,
            "herblore_eggs_cycle": self.cycles.herblore_eggs_cycle,
            "herblore_newt_cycle": self.cycles.herblore_newt_cycle,
            "combat_core_cycle": self.cycles.combat_core_cycle,
            "combat_dart_branch_cycle": self.cycles.combat_dart_branch_cycle,
            "combat_bank_cycle": self.cycles.combat_bank_cycle,
            "combat_approach_cycle": self.cycles.combat_approach_cycle,
            "aio_teleport_cycle": self.cycles.aio_teleport_cycle,
            "shop_buyout_cycle": self.cycles.shop_buyout_cycle,
            "smithing_bot_cycle": self.cycles.smithing_bot_cycle,
            "leather_crafter_cycle": self.cycles.leather_crafter_cycle,
            "firemaker_cycle": self.cycles.firemaker_cycle,
            "climbing_boots_cycle": self.cycles.climbing_boots_cycle,
            "ranging_guild_round_cycle": self.cycles.ranging_guild_round_cycle,
            "ranging_guild_redeem_cycle": self.cycles.ranging_guild_redeem_cycle,
            "ranging_guild_bank_cycle": self.cycles.ranging_guild_bank_cycle,
            "ranging_guild_full_cycle": self.cycles.ranging_guild_full_cycle,
            "brimhaven_moss_inspect_cycle": self.cycles.brimhaven_moss_inspect_cycle,
            "ordered_first_exhausted": self.ordered_first_exhausted,
        }))
    }
}
