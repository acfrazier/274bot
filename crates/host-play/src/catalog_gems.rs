use super::*;

/// Cut a chisel-kept pack, deposit except chisel, restock, then cut again.
#[derive(Debug, Clone, Default, Serialize)]
pub struct GemCutterCycle {
    pub first_pack: bool,
    pub deposited: Option<Observation>,
    pub withdrawn: Option<Observation>,
    pub cut_after_withdrawal: bool,
    pub filter_violated: bool,
}

impl GemCutterCycle {
    pub fn observe(&mut self, named: bool, baseline: &Observation, now: &Observation) {
        if now.inventory_count("crushed_gemstone") > 0 || now.bank_count("crushed_gemstone") > 0 {
            self.filter_violated = true;
        }
        if named
            && (now.inventory_count("uncut_opal") > 0
                || (now.bank_open
                    && now.bank_loaded
                    && now.bank_count("uncut_opal") < 4
                    && now.bank_generation > baseline.bank_generation))
        {
            self.filter_violated = true;
        }
        self.first_pack |= now.inventory_count("sapphire") >= 27
            && now.inventory_count("uncut_sapphire") == 0
            && now.inventory_count("chisel") == 1
            && now.skill_xp("crafting") > baseline.skill_xp("crafting")
            && baseline.inventory_count("sapphire") == 0;
        if self.first_pack
            && self.deposited.is_none()
            && now.bank_open
            && now.bank_loaded
            && now.bank_generation > baseline.bank_generation
            && now.inventory_count("sapphire") == 0
            && now.inventory_count("chisel") == 1
            && now.bank_count("sapphire") == 27
        {
            self.deposited = Some(now.clone());
        }
        if let Some(deposited) = &self.deposited {
            if self.withdrawn.is_none()
                && now.bank_open
                && now.bank_loaded
                && now.bank_generation == deposited.bank_generation
                && now.inventory_count("uncut_sapphire") >= 1
                && now.inventory_count("chisel") == 1
                && now.bank_count("uncut_sapphire") < deposited.bank_count("uncut_sapphire")
                && (!named || now.bank_count("uncut_opal") == 4)
            {
                self.withdrawn = Some(now.clone());
            }
        }
        if let Some(withdrawn) = &self.withdrawn {
            self.cut_after_withdrawal |= !now.bank_open
                && !now.bank_loaded
                && now.inventory_count("sapphire") > 0
                && now.inventory_count("chisel") == 1
                && now.inventory_count("uncut_sapphire")
                    < withdrawn.inventory_count("uncut_sapphire")
                && now.skill_xp("crafting") > withdrawn.skill_xp("crafting");
        }
    }

    pub fn qualified(&self) -> bool {
        self.cut_after_withdrawal && !self.filter_violated
    }
}
