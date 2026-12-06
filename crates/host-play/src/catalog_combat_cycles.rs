use super::combat::*;
use super::*;

/// Sustained selected-target combat: two engagements, a verified defeat
/// that is not mere despawn, fresh selected work after that defeat,
/// selected-style XP, and exact loot where required.
#[derive(Debug, Clone, Default, Serialize)]
pub struct CombatCoreCycle {
    pub engagements: u32,
    pub defeats: u32,
    pub further_work: bool,
    pub style_xp: bool,
    pub autocast_armed: bool,
    pub mind_rune_consumed: bool,
    pub air_runes_consumed: bool,
    /// Rapid `com_mode` observed, the ranged branches' own style selection.
    pub combat_mode: bool,
    /// Highest worn projectile count seen; a later lower count means arrows fired.
    pub projectile_peak: i32,
    pub projectile_fired: bool,
    /// Spec bar armed (`%sa_attack`) and `%sa_energy` actually paid the cost.
    pub special_armed: bool,
    pub special_spent: bool,
    /// Highest `%sa_energy` seen; a later fall of a full cost means a real spend.
    pub special_energy_peak: i32,
    /// A three-dose flask became its two-dose form while in combat.
    pub potion_dose: bool,
    /// The matching native attack/strength boost landed after that dose.
    pub potion_boost: bool,
    pub looted: bool,
    pub noted: bool,
    pub activated: bool,
    pub shield_worn: bool,
    /// Mage-branch only: latched when Start wore 1540 and a later WornShield frame saw it off.
    /// Re-equipping does not clear this; `qualified()` still uses sticky `shield_worn` only.
    pub shield_continuity_break: bool,
    pub stolen_food: bool,
    pub wrong_item: bool,
    pub dormant_indexes: BTreeSet<usize>,
    pub dormant_tiles: BTreeMap<usize, (i32, i32, i32)>,
    pub last: BTreeMap<usize, CombatNpcLast>,
    pub currently_engaged: BTreeSet<usize>,
    #[serde(serialize_with = "serialize_ground_counts")]
    pub previous_ground: BTreeMap<(i32, i32, i32, i32), i32>,
    pub facts: Vec<CombatFact>,
}

fn baseline_ground_count(baseline: &Observation, item: &BoundedGround) -> i32 {
    baseline
        .ground_loot
        .iter()
        .filter(|old| old.id == item.id && old.tile == item.tile)
        .map(|old| old.count)
        .sum::<i32>()
}

impl CombatCoreCycle {
    pub fn observe(&mut self, spec: CombatSpec, baseline: &Observation, now: &Observation) {
        self.noted |= combat_noted(now);
        self.observe_style(spec, baseline, now);
        self.looted |= match spec.loot {
            CombatLoot::DragonBonesAndHide => {
                now.inventory_count("dragon_bones") > baseline.inventory_count("dragon_bones")
                    && now.inventory_count("dragonhide_green")
                        > baseline.inventory_count("dragonhide_green")
            }
            _ => combat_loot_count(now, spec.loot) > combat_loot_count(baseline, spec.loot),
        };
        self.wrong_item |= now.inventory_count("dragonhide_black") > 0
            || now.inventory_count("dragonhide_red") > 0
            || now.inventory_count("dragonhide_blue") > 0
            || now.inventory_count("chocolate_cake") > 0;
        self.observe_extra(spec, baseline, now);
        self.observe_consumable(spec, baseline, now);
        self.observe_npcs(spec, baseline, now);
    }

    fn observe_style(&mut self, spec: CombatSpec, baseline: &Observation, now: &Observation) {
        match spec.style {
            CombatStyleWitness::Strength => {
                self.style_xp |= now.skill_xp("strength") > baseline.skill_xp("strength");
            }
            CombatStyleWitness::FireStrike => {
                self.style_xp |= now.skill_xp("magic") > baseline.skill_xp("magic");
                self.autocast_armed |= now.varp(AUTOCAST_MAGIC_VARP) == AUTOCAST_ARMED_VALUE;
                self.mind_rune_consumed |=
                    now.inventory_count("mindrune") < baseline.inventory_count("mindrune");
                self.air_runes_consumed |= baseline
                    .item_id(catalog_item_id("airrune"))
                    .saturating_sub(now.inventory_count("airrune"))
                    >= 2;
            }
            // `combatStyle=range`: the source picks the rapid combat mode and fires
            // the worn stack down, so both are observed transitions of this branch.
            CombatStyleWitness::Ranged => {
                self.style_xp |= now.skill_xp("ranged") > baseline.skill_xp("ranged");
                self.combat_mode |= now.varp(COMBAT_MODE_VARP) == RAPID_COMBAT_MODE;
                if let Some(ammo) = spec.projectile {
                    let worn = now.equipment_id(ammo);
                    self.projectile_fired |= self.projectile_peak > worn;
                    self.projectile_peak = self.projectile_peak.max(worn);
                }
            }
        }
    }

    fn observe_extra(&mut self, spec: CombatSpec, baseline: &Observation, now: &Observation) {
        if spec.extra == CombatExtra::WornShield {
            self.shield_worn |= now.equipment_id(catalog_item_id("antidragonbreathshield")) >= 1;
            if baseline.equipment_id(catalog_item_id("antidragonbreathshield")) >= 1
                && now.equipment_id(catalog_item_id("antidragonbreathshield")) == 0
            {
                self.shield_continuity_break = true;
            }
        }
        if spec.extra == CombatExtra::StolenFood {
            self.stolen_food |= stall_food(now) > stall_food(baseline);
        }
        if spec.extra == CombatExtra::RockActivation {
            for npc in &now.npc_facts {
                let Some(name) = npc.name.as_deref().map(str::trim) else {
                    continue;
                };
                if name == ROCK_CRAB_DORMANT_NAME {
                    self.dormant_indexes.insert(npc.index);
                    self.dormant_tiles.insert(npc.index, npc.tile);
                }
                // Preserve the existing index OR tile identity match. An
                // unrelated index and tile cannot count as activation; this
                // predicate does not separately rule out reuse of an old slot.
                if name == spec.target
                    && (self.dormant_indexes.contains(&npc.index)
                        || self.dormant_tiles.values().any(|tile| *tile == npc.tile))
                {
                    self.activated = true;
                }
            }
        }
    }

    fn observe_consumable(&mut self, spec: CombatSpec, baseline: &Observation, now: &Observation) {
        match spec.consumable {
            CombatConsumable::None => {}
            // `useSpecial=true`: arming alone is not an execution, the pool has to
            // pay the wielded weapon's cost. A full cost below either the pre-Start
            // pool or the highest pool seen since is that payment; the energy only
            // ever regenerates, so a fall of this size cannot be anything else.
            CombatConsumable::Special => {
                self.special_armed |= now.varp(SA_ARMED_VARP) == SA_ARMED_VALUE;
                let energy = now.varp(SA_ENERGY_VARP);
                self.special_energy_peak = self.special_energy_peak.max(energy);
                self.special_spent |= baseline.varp(SA_ENERGY_VARP).saturating_sub(energy)
                    >= DRAGON_DAGGER_SPECIAL_COST
                    || self.special_energy_peak.saturating_sub(energy)
                        >= DRAGON_DAGGER_SPECIAL_COST;
            }
            // `usePotions=true`: the sip shows up as the three-dose flask becoming
            // its two-dose form in a fight, and the boost has to land afterwards.
            CombatConsumable::Potions => {
                if !self.potion_dose {
                    let attack_sip = baseline.inventory_count("3dose2attack")
                        > now.inventory_count("3dose2attack")
                        && now.inventory_count("2dose2attack")
                            > baseline.inventory_count("2dose2attack");
                    let strength_sip = baseline.inventory_count("3dose2strength")
                        > now.inventory_count("3dose2strength")
                        && now.inventory_count("2dose2strength")
                            > baseline.inventory_count("2dose2strength");
                    if (attack_sip || strength_sip) && now.local_in_combat {
                        self.potion_dose = true;
                    }
                }
                if self.potion_dose {
                    self.potion_boost |= now.effective_level("attack") > now.level("attack")
                        || now.effective_level("strength") > now.level("strength");
                }
            }
        }
    }

    fn observe_npcs(&mut self, spec: CombatSpec, baseline: &Observation, now: &Observation) {
        let mut seen = BTreeSet::new();
        for npc in &now.npc_facts {
            let Some(name) = npc.name.as_deref().map(str::trim) else {
                continue;
            };
            if name != spec.target {
                continue;
            }
            seen.insert(npc.index);
            self.observe_npc(now, npc, name);
        }
        self.observe_missing_npcs(spec, baseline, now, &seen);
        self.remember_ground_loot(now);
    }

    fn observe_npc(&mut self, now: &Observation, npc: &BoundedNpc, name: &str) {
        let prev = self.last.get(&npc.index).cloned();
        let selected_combat =
            npc.targeting_local || (now.local_target_npc == Some(npc.index) && now.local_in_combat);
        let health_drop = prev.as_ref().is_some_and(|prev| {
            prev.health > 0 && prev.health > npc.health && npc.health >= 0 && prev.engaged
        });
        let new_spawn = prev
            .as_ref()
            .is_some_and(|prev| prev.defeated && npc.total_health > 0 && npc.health > 0);
        if new_spawn {
            self.currently_engaged.remove(&npc.index);
        }
        // Defeated indexes stay dead until a positive-health respawn. A known
        // zero-health bar (total_health > 0) is a corpse/death frame — selected
        // combat on it must not open a new engagement or mark further work.
        // total_health == 0 remains unknown (no bar), not universally dead.
        let stale_defeated = prev.as_ref().is_some_and(|prev| prev.defeated) && !new_spawn;
        let known_corpse = npc.total_health > 0 && npc.health == 0;
        let was_engaged = self.currently_engaged.contains(&npc.index);
        let actual_work = !stale_defeated && !known_corpse && (selected_combat || health_drop);
        if self.defeats > 0 && was_engaged && actual_work {
            self.further_work = true;
        }
        if actual_work && !was_engaged {
            self.engagements += 1;
            self.currently_engaged.insert(npc.index);
            if self.facts.len() < 16 {
                self.facts.push(CombatFact {
                    kind: "engage",
                    index: npc.index,
                    name: name.to_string(),
                    health: npc.health,
                    animation: npc.animation,
                    loot_id: None,
                    zero_health: false,
                });
            }
        }
        if npc.total_health > 0
            && npc.health == 0
            && prev
                .as_ref()
                .is_some_and(|prev| prev.engaged && prev.health > 0)
            && self.currently_engaged.contains(&npc.index)
        {
            self.record_defeat(npc.index, name, npc.health, npc.animation, None, true);
        }
        let defeated = self.last.get(&npc.index).is_some_and(|last| last.defeated) && !new_spawn;
        self.last.insert(
            npc.index,
            CombatNpcLast {
                name: name.to_string(),
                health: npc.health,
                animation: npc.animation,
                tile: npc.tile,
                engaged: self.currently_engaged.contains(&npc.index),
                defeated,
            },
        );
    }

    fn observe_missing_npcs(
        &mut self,
        spec: CombatSpec,
        baseline: &Observation,
        now: &Observation,
        seen: &BTreeSet<usize>,
    ) {
        let missing: Vec<(usize, CombatNpcLast)> = self
            .last
            .iter()
            .filter(|(index, prev)| prev.engaged && !prev.defeated && !seen.contains(index))
            .map(|(index, prev)| (*index, prev.clone()))
            .collect();
        for (index, prev) in missing {
            let loot_id = now.ground_loot.iter().find_map(|item| {
                let key = (item.id, item.tile.0, item.tile.1, item.tile.2);
                let baseline_count = baseline_ground_count(baseline, item);
                let previous_count = self.previous_ground.get(&key).copied().unwrap_or(0);
                (item.tile == prev.tile
                    && combat_loot_id(item.id, spec.loot)
                    && item.count > baseline_count.max(previous_count))
                .then_some(item.id)
            });
            if loot_id.is_some() {
                self.record_defeat(
                    index,
                    &prev.name,
                    prev.health,
                    prev.animation,
                    loot_id,
                    false,
                );
            }
        }
    }

    fn remember_ground_loot(&mut self, now: &Observation) {
        self.previous_ground.clear();
        for item in &now.ground_loot {
            let key = (item.id, item.tile.0, item.tile.1, item.tile.2);
            *self.previous_ground.entry(key).or_insert(0) += item.count;
        }
    }

    pub fn record_defeat(
        &mut self,
        index: usize,
        name: &str,
        health: i32,
        animation: i32,
        loot_id: Option<i32>,
        zero_health: bool,
    ) {
        if self.last.get(&index).is_some_and(|prev| prev.defeated) {
            return;
        }
        self.defeats += 1;
        self.currently_engaged.remove(&index);
        if let Some(prev) = self.last.get_mut(&index) {
            prev.defeated = true;
            prev.engaged = false;
        }
        if self.facts.len() < 16 {
            self.facts.push(CombatFact {
                kind: "defeat",
                index,
                name: name.to_string(),
                health,
                animation,
                loot_id,
                zero_health,
            });
        }
    }

    pub fn qualified(&self, spec: CombatSpec) -> bool {
        let style_ok = match spec.style {
            CombatStyleWitness::Strength => self.style_xp,
            CombatStyleWitness::FireStrike => {
                self.style_xp
                    && self.autocast_armed
                    && self.mind_rune_consumed
                    && self.air_runes_consumed
            }
            // Ranged XP alone is not the branch: the source's rapid combat mode and
            // a projectile that actually left the quiver are both required.
            CombatStyleWitness::Ranged => {
                self.style_xp && self.combat_mode && self.projectile_fired
            }
        };
        let extra_ok = self.extra_qualified(spec);
        let consumable_ok = self.consumable_qualified(spec);
        self.engagements >= 2
            && self.defeats >= 1
            && self.further_work
            && style_ok
            && (spec.loot == CombatLoot::None || self.looted)
            && !self.noted
            && !self.wrong_item
            && extra_ok
            && consumable_ok
    }

    fn extra_qualified(&self, spec: CombatSpec) -> bool {
        match spec.extra {
            CombatExtra::None | CombatExtra::DungeonKey | CombatExtra::DungeonAmulet => true,
            CombatExtra::RockActivation => self.activated,
            CombatExtra::WornShield => self.shield_worn,
            CombatExtra::StolenFood => self.stolen_food,
            CombatExtra::DungeonApproach => true,
        }
    }

    fn consumable_qualified(&self, spec: CombatSpec) -> bool {
        match spec.consumable {
            CombatConsumable::None => true,
            CombatConsumable::Special => self.special_armed && self.special_spent,
            CombatConsumable::Potions => self.potion_dose && self.potion_boost,
        }
    }
}

/// Fire Strike prepared branch: one correct-target engagement, autocast,
/// Mind+Air spend, and the shield staying worn. Not a full-kill claim.
pub fn qualified_mage_branch(cycle: &CombatCoreCycle, spec: CombatSpec) -> bool {
    spec.style == CombatStyleWitness::FireStrike
        && spec.extra == CombatExtra::WornShield
        && cycle.engagements >= 1
        && cycle.style_xp
        && cycle.autocast_armed
        && cycle.mind_rune_consumed
        && cycle.air_runes_consumed
        && cycle.shield_worn
        && !cycle.shield_continuity_break
        && !cycle.noted
        && !cycle.wrong_item
}

/// Bank-only dart branch: script withdrawal/equip/travel plus one ranged
/// engagement. Never CombatCoreCycle::qualified() (2/1/further_work).
#[derive(Debug, Clone, Default, Serialize)]
pub struct CombatDartBranchCycle {
    pub combat: CombatCoreCycle,
    pub withdrawn: bool,
    pub worn: bool,
    pub arrived: bool,
    pub wrong_ammo: bool,
}

impl CombatDartBranchCycle {
    pub fn observe(&mut self, spec: CombatSpec, baseline: &Observation, now: &Observation) {
        self.combat.observe(spec, baseline, now);
        let bank_withdraw = baseline.bank_open
            && baseline.bank_loaded
            && now.bank_open
            && now.bank_loaded
            && baseline.bank_count("bronze_dart") > 0
            && now.bank_count("bronze_dart") < baseline.bank_count("bronze_dart");
        self.withdrawn |= now.inventory_count("bronze_dart") > 0 || bank_withdraw;
        self.worn |= now.equipment_id(catalog_item_id("bronze_dart")) >= 1;
        self.arrived |= near(now.tile, MOSS_GIANT_SAFESPOT, MOSS_GIANT_DART_FIELD_RADIUS);
        self.wrong_ammo |=
            held_id(now, catalog_item_id("rune_arrow")) > 0 || now.bank_count("rune_arrow") > 0;
    }

    pub fn qualified(&self) -> bool {
        self.withdrawn
            && self.worn
            && self.arrived
            && !self.wrong_ammo
            && self.combat.engagements >= 1
            && self.combat.style_xp
            && self.combat.combat_mode
            && self.combat.projectile_fired
            && !self.combat.noted
            && !self.combat.wrong_item
    }
}

pub fn combat_loot_id(id: i32, loot: CombatLoot) -> bool {
    match loot {
        CombatLoot::HerbLawNature => {
            unidentified_herb_id(id)
                || id == catalog_item_id("naturerune")
                || id == catalog_item_id("lawrune")
        }
        CombatLoot::BigBones => id == catalog_item_id("big_bones"),
        CombatLoot::BigBonesOrLimpwurt => {
            id == catalog_item_id("big_bones") || id == catalog_item_id("limpwurt_root")
        }
        CombatLoot::DragonBonesOrHide | CombatLoot::DragonBonesAndHide => {
            id == catalog_item_id("dragon_bones") || id == catalog_item_id("dragonhide_green")
        }
        CombatLoot::GuardDrop => GUARD_DROP_IDS.contains(&id),
        CombatLoot::Bones => id == catalog_item_id("bones"),
        CombatLoot::None => false,
    }
}

/// Bank/return cycle for the five bank cells: the reviewed combat witness plus
/// the declared bank trip the card itself has to execute — pack stock moves to
/// the booth's bank, the card's restock line (and selected exact count) is met
/// from that bank's own stock, the modal closes on a later bank session, the
/// trip returns to the card's tile, and work resumes there. A booth opened away
/// from the card's stand, a deposit the card never made, a return without
/// further work, or a bank that only ever opened (seed/readiness) cannot
/// qualify it.
#[derive(Debug, Clone, Default, Serialize)]
pub struct CombatBankCycle {
    /// The same reviewed combat witness the plain card core uses.
    pub combat: CombatCoreCycle,
    /// The observation that proved the trip's deposit: pack empty of the
    /// deposit class, bank's own stock above its pre-Start level.
    pub banked: Option<Observation>,
    /// Pack food count when the deposit was observed; the restock has to beat it.
    pub food_at_deposit: i32,
    /// The card's restock line was met from the bank's own stock.
    pub restocked: bool,
    /// The modal closed on a later bank session than the deposit.
    pub closed: bool,
    /// The trip returned to the card's own tile.
    pub returned: bool,
    /// Further work after that return.
    pub further: bool,
    /// Strength XP when the return landed; `further` must beat it.
    pub return_xp: Option<i32>,
    /// A loaded booth opened away from the card's declared stand.
    pub wrong_bank: bool,
    /// The optional via tile (Varrock land / barrel wash-up) was visited.
    pub via_seen: bool,
    /// Magic XP landed with the via tile when `via_magic` is set.
    pub via_magic: bool,
    /// A fresh post-Start player death line was observed.
    pub death_seen: bool,
}

impl CombatBankCycle {
    fn deposit_count(observation: &Observation, deposit: &[i32]) -> i32 {
        deposit.iter().map(|id| observation.item_id(*id)).sum()
    }

    fn bank_count(observation: &Observation, deposit: &[i32]) -> i32 {
        deposit.iter().map(|id| observation.bank_item_id(*id)).sum()
    }

    pub fn observe(
        &mut self,
        spec: CombatSpec,
        bank: CombatBankSpec,
        baseline: &Observation,
        now: &Observation,
    ) {
        self.combat.observe(spec, baseline, now);
        self.death_seen |= now.chat.iter().any(|line| {
            !baseline.chat.contains(line)
                && line.1.to_ascii_lowercase().contains("oh dear you are dead")
        });
        let open = now.bank_open && now.bank_loaded;
        let at_stand = near(now.tile, bank.stand, bank.stand_radius);
        if open && !at_stand {
            self.wrong_bank = true;
        }
        if let Some(via) = bank.via {
            if near(now.tile, via, bank.via_radius) {
                self.via_seen = true;
                if bank.via_magic {
                    self.via_magic |= now.skill_xp("magic") > baseline.skill_xp("magic");
                }
            }
        }
        let via_ready =
            bank.via.is_none() || (self.via_seen && (!bank.via_magic || self.via_magic));
        let deposited = if bank.deposit.is_empty() {
            true
        } else {
            Self::deposit_count(now, bank.deposit) == 0
                && Self::bank_count(now, bank.deposit) > Self::bank_count(baseline, bank.deposit)
        };
        if self.banked.is_none()
            && via_ready
            && open
            && at_stand
            // A fresh session: the pre-Start bank state cannot satisfy this.
            && now.bank_generation > baseline.bank_generation
            && deposited
        {
            self.food_at_deposit = bank.restock.map_or(0, |food| now.item_id(food));
            self.banked = Some(now.clone());
        }
        if let Some(banked) = &self.banked {
            if let Some(food) = bank.restock {
                self.restocked |= open
                    && now.bank_generation == banked.bank_generation
                    && now.item_id(food) > self.food_at_deposit
                    && now.bank_item_id(food) < banked.bank_item_id(food)
                    && bank
                        .restock_count
                        .is_none_or(|count| now.item_id(food) == count);
            }
            self.closed |=
                !now.bank_open && !now.bank_loaded && now.bank_generation > banked.bank_generation;
        }
        if self.closed {
            self.returned |= !now.bank_open && near(now.tile, bank.ret, bank.ret_radius);
            if self.returned {
                let xp = now.skill_xp("strength");
                let reference = *self.return_xp.get_or_insert(xp);
                self.further |= !now.bank_open && xp > reference;
            }
        }
    }

    pub fn qualified(&self, spec: CombatSpec, bank: CombatBankSpec) -> bool {
        let combat_ok = !bank.require_combat || self.combat.qualified(spec);
        combat_ok
            && (bank.via.is_none() || self.via_seen)
            && (!bank.via_magic || self.via_magic)
            && self.banked.is_some()
            && (bank.restock.is_none() || self.restocked)
            && self.closed
            && self.returned
            && self.further
            && !self.wrong_bank
            && (!bank.forbid_death || !self.death_seen)
    }
}

/// FireGiant `EnterDungeon` from the raft: Start is on the surface, the script
/// has to put the player at z>=9000, then Strength XP on a Fire giant. An
/// in-room core (already z>=9000 at Start) cannot qualify this cell.
#[derive(Debug, Clone, Default, Serialize)]
pub struct CombatApproachCycle {
    pub entered: bool,
    pub style_xp: bool,
}

impl CombatApproachCycle {
    pub fn observe(&mut self, spec: CombatSpec, baseline: &Observation, now: &Observation) {
        let baseline_surface = baseline.tile.is_some_and(|tile| tile.1 < DUNGEON_MIN_Z);
        self.entered |= baseline_surface && now.tile.is_some_and(|tile| tile.1 >= DUNGEON_MIN_Z);
        self.style_xp |= now.skill_xp("strength") > baseline.skill_xp("strength")
            && spec.style == CombatStyleWitness::Strength;
    }

    pub fn qualified(&self) -> bool {
        self.entered && self.style_xp
    }
}
/// Combat and exact Bones loot, then a fresh deposit, return r6, fresh Strength XP.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ChickenKillerBankCycle {
    pub combat_loot: bool,
    pub deposited: Option<Observation>,
    pub returned: bool,
    pub further: bool,
    pub return_xp: Option<i32>,
    pub returns: u8,
    pub restart_limit_spent: bool,
    pub return_bank_generation: u64,
}

impl ChickenKillerBankCycle {
    pub fn observe(&mut self, baseline: &Observation, now: &Observation) {
        self.combat_loot |= now.skill_xp("strength") > baseline.skill_xp("strength")
            && now.inventory_count("bones") >= 1
            && baseline.inventory_count("bones") == 0;
        if self.combat_loot
            && self.deposited.is_none()
            && now.bank_open
            && now.bank_loaded
            && now.bank_generation > baseline.bank_generation
            && now.inventory_count("bones") == 0
            && now.bank_count("bones") >= 1
        {
            self.deposited = Some(now.clone());
            self.return_bank_generation = now.bank_generation;
        }
        if self.returned
            && now.bank_open
            && now.bank_loaded
            && now.bank_generation > self.return_bank_generation
        {
            // Initial return plus at most CHICKEN_BANK_MAX_RESTARTS further returns.
            if self.returns > api::CHICKEN_BANK_MAX_RESTARTS {
                self.restart_limit_spent = true;
                self.further = false;
                return;
            }
            self.returned = false;
            self.return_xp = None;
            self.return_bank_generation = now.bank_generation;
        }
        if self.deposited.is_some()
            && !self.returned
            && !now.bank_open
            && !now.bank_loaded
            && now.bank_generation > self.return_bank_generation
            && near(now.tile, FALADOR_CHICKENS, 6)
        {
            self.returned = true;
            self.returns += 1;
            self.return_xp = Some(now.skill_xp("strength"));
            return;
        }
        if self.returned {
            let xp = now.skill_xp("strength");
            let reference = *self.return_xp.get_or_insert(xp);
            self.further |= !now.bank_open && !now.bank_loaded && xp > reference;
        }
    }

    pub fn qualified(&self) -> bool {
        self.further && !self.restart_limit_spent
    }
}
