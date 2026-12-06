use super::*;
pub fn in_temple(tile: Option<(i32, i32, i32)>) -> bool {
    tile.is_some_and(|tile| tile.1 > TEMPLE_Z)
}

pub fn overworld(tile: Option<(i32, i32, i32)>) -> bool {
    tile.is_some_and(|tile| tile.1 <= TEMPLE_Z)
}

pub fn runecraft_baseline_ready(
    baseline: &Observation,
    bank: (i32, i32, i32),
    rune: i32,
    wrong_rune: i32,
    talisman: i32,
    rc_level: i32,
) -> bool {
    near(baseline.tile, bank, 6)
        && baseline.level("runecraft") >= rc_level
        && baseline.inventory_count("blankrune") == 0
        && baseline.inventory_count("cert_blankrune") == 0
        && baseline.item_id(rune) == 0
        && baseline.item_id(wrong_rune) == 0
        && baseline.item_id(talisman) == 0
}
/// Withdraw unnoted essence, enter the selected altar, convert to the selected
/// rune with Runecraft XP, portal out, deposit, restock, and craft again.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RuneCrafterCycle {
    pub withdrawn: Option<Observation>,
    pub entered: Option<Observation>,
    pub crafted: Option<Observation>,
    pub exited: Option<Observation>,
    pub deposited: Option<Observation>,
    pub restocked: Option<Observation>,
    pub returned: bool,
    pub further: bool,
    pub wrong_product: bool,
    pub noted: bool,
}

#[derive(Clone, Copy)]
pub struct RuneCrafterSpec {
    pub rune: i32,
    pub wrong_rune: i32,
    pub ruins: (i32, i32, i32),
    pub bank: (i32, i32, i32),
}

impl RuneCrafterCycle {
    pub fn observe(&mut self, spec: RuneCrafterSpec, baseline: &Observation, now: &Observation) {
        let RuneCrafterSpec { wrong_rune, .. } = spec;
        self.wrong_product |= now.item_id(wrong_rune) > 0 || now.bank_item_id(wrong_rune) > 0;
        self.noted |= now.inventory_count("cert_blankrune") > 0;
        self.observe_trip(baseline, now, spec);
        self.observe_exit_and_deposit(baseline, now, spec);
        self.observe_return_and_further(now, spec);
    }

    /// The withdrawal of blank runes, the temple entry, and the crafting.
    fn observe_trip(&mut self, baseline: &Observation, now: &Observation, spec: RuneCrafterSpec) {
        let RuneCrafterSpec { rune, bank, .. } = spec;
        if self.withdrawn.is_none()
            && overworld(now.tile)
            && near(now.tile, bank, 8)
            && now.inventory_count("blankrune") >= 1
            && now.item_id(rune) == 0
            && now.inventory_count("cert_blankrune") == 0
        {
            self.withdrawn = Some(now.clone());
        }
        if self.withdrawn.is_some()
            && self.entered.is_none()
            && in_temple(now.tile)
            && now.inventory_count("blankrune") >= 1
            && now.item_id(rune) == 0
        {
            self.entered = Some(now.clone());
        }
        self.observe_crafting(baseline, now, spec);
    }

    /// The first crafting of the trip's blank runes into runes.
    fn observe_crafting(
        &mut self,
        baseline: &Observation,
        now: &Observation,
        spec: RuneCrafterSpec,
    ) {
        let RuneCrafterSpec {
            rune,
            wrong_rune,
            ruins,
            ..
        } = spec;
        if self.entered.is_some()
            && self.crafted.is_none()
            && in_temple(now.tile)
            && now.item_id(rune) >= 1
            && now.inventory_count("blankrune") == 0
            && now.skill_xp("runecraft") > baseline.skill_xp("runecraft")
            && now.item_id(wrong_rune) == 0
            && now.inventory_count("cert_blankrune") == 0
        {
            self.crafted = Some(now.clone());
        }
        if self.crafted.is_some()
            && self.exited.is_none()
            && overworld(now.tile)
            && near(now.tile, ruins, 8)
            && now.item_id(rune) >= 1
        {
            self.exited = Some(now.clone());
        }
    }

    /// The exit from the temple, the deposit of the runes, and the restock.
    fn observe_exit_and_deposit(
        &mut self,
        baseline: &Observation,
        now: &Observation,
        spec: RuneCrafterSpec,
    ) {
        let RuneCrafterSpec { rune, .. } = spec;
        if self.exited.is_some()
            && self.deposited.is_none()
            && now.bank_open
            && now.bank_loaded
            && now.bank_generation > baseline.bank_generation
            && now.item_id(rune) == 0
            && now.bank_item_id(rune) >= 1
        {
            self.deposited = Some(now.clone());
        }
    }

    /// The return from the bank and the further crafting after it.
    fn observe_return_and_further(&mut self, now: &Observation, spec: RuneCrafterSpec) {
        let RuneCrafterSpec {
            rune,
            wrong_rune,
            ruins,
            ..
        } = spec;
        if let Some(deposited) = &self.deposited {
            if self.restocked.is_none()
                && now.bank_open
                && now.bank_loaded
                && now.bank_generation == deposited.bank_generation
                && now.inventory_count("blankrune") >= 1
                && now.bank_count("blankrune") < deposited.bank_count("blankrune")
            {
                self.restocked = Some(now.clone());
            }
        }
        if let Some(deposited) = &self.deposited {
            self.returned |= self.restocked.is_some()
                && !now.bank_open
                && !now.bank_loaded
                && now.bank_generation > deposited.bank_generation
                && (near(now.tile, ruins, 8) || in_temple(now.tile));
        }
        if let Some(crafted) = &self.crafted {
            self.further |= self.returned
                && !now.bank_open
                && now.item_id(rune) >= 1
                && now.inventory_count("blankrune") == 0
                && now.item_id(wrong_rune) == 0
                && now.skill_xp("runecraft") > crafted.skill_xp("runecraft");
        }
    }

    pub fn qualified(&self) -> bool {
        self.further
            && self.entered.is_some()
            && self.crafted.is_some()
            && self.exited.is_some()
            && self.deposited.is_some()
            && !self.wrong_product
            && !self.noted
    }
}
