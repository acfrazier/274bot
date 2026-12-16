use super::*;
/// Soft-leather gloves wait the selected leather interface; hard-leather
/// body is the no-modal `flow=single` burst.
#[derive(Debug, Clone, Default, Serialize)]
pub struct LeatherCrafterCycle {
    pub interface: Option<Observation>,
    pub withdrawn: Option<Observation>,
    pub produced: Option<Observation>,
    pub deposited: Option<Observation>,
    pub restocked: Option<Observation>,
    pub returned: bool,
    pub further: bool,
    pub used_interface: bool,
    pub wrong_product: bool,
}

#[derive(Clone, Copy)]
pub struct LeatherCrafterSpec {
    pub product: i32,
    pub input: i32,
    pub wrong: i32,
    pub require_interface: bool,
}

pub fn leather_crafter_spec(case: CoreCase) -> Option<LeatherCrafterSpec> {
    match case {
        CoreCase::LeatherCrafter => Some(LeatherCrafterSpec {
            product: catalog_item_id("leather_gloves"),
            input: catalog_item_id("leather"),
            wrong: catalog_item_id("hardleather_body"),
            require_interface: true,
        }),
        CoreCase::LeatherCrafterHardBody => Some(LeatherCrafterSpec {
            product: catalog_item_id("hardleather_body"),
            input: catalog_item_id("hard_leather"),
            wrong: catalog_item_id("leather_gloves"),
            require_interface: false,
        }),
        _ => None,
    }
}

impl LeatherCrafterCycle {
    pub fn observe(&mut self, spec: LeatherCrafterSpec, baseline: &Observation, now: &Observation) {
        self.wrong_product |= now.item_id(spec.wrong) > 0 || now.bank_item_id(spec.wrong) > 0;
        self.observe_interface(now, spec);
        self.observe_withdrawal(baseline, now, spec);
        self.observe_bank(baseline, now, spec);
    }

    /// The crafting interface and its input before any withdrawal.
    fn observe_interface(&mut self, now: &Observation, spec: LeatherCrafterSpec) {
        let LeatherCrafterSpec { product, input, .. } = spec;
        if now.main_modal == LEATHER_IF && now.has_widget(LEATHER_GLOVES_MAKE10) {
            self.used_interface = true;
            if self.interface.is_none()
                && now.item_id(input) >= 1
                && now.item_id(product) == 0
                && now.inventory_count("needle") >= 1
            {
                self.interface = Some(now.clone());
            }
        }
    }

    /// The withdrawal of the input, then the product made from it.
    fn observe_withdrawal(
        &mut self,
        baseline: &Observation,
        now: &Observation,
        spec: LeatherCrafterSpec,
    ) {
        let LeatherCrafterSpec {
            product,
            input,
            wrong,
            require_interface,
            ..
        } = spec;
        if self.withdrawn.is_none()
            && now.item_id(input) >= 1
            && now.item_id(product) == 0
            && now.inventory_count("needle") >= 1
            && baseline.item_id(input) == 0
        {
            self.withdrawn = Some(now.clone());
        }
        let prior = if require_interface {
            self.interface.as_ref()
        } else {
            self.withdrawn.as_ref().filter(|_| !self.used_interface)
        };
        if let Some(prior) = prior {
            if self.produced.is_none()
                && now.item_id(product) >= 1
                && now.item_id(input) < prior.item_id(input)
                && now.skill_xp("crafting") > baseline.skill_xp("crafting")
                && now.item_id(wrong) == 0
            {
                self.produced = Some(now.clone());
            }
        }
    }

    /// The deposit, the restock, and the further work after the return.
    fn observe_bank(
        &mut self,
        baseline: &Observation,
        now: &Observation,
        spec: LeatherCrafterSpec,
    ) {
        let LeatherCrafterSpec {
            product,
            input,
            wrong,
            ..
        } = spec;
        if self.produced.is_some()
            && self.deposited.is_none()
            && now.bank_open
            && now.bank_loaded
            && now.bank_generation > baseline.bank_generation
            && now.item_id(product) == 0
            && now.bank_item_id(product) >= 1
            && now.inventory_count("needle") >= 1
        {
            self.deposited = Some(now.clone());
        }
        if let Some(deposited) = &self.deposited {
            if self.restocked.is_none()
                && now.bank_open
                && now.bank_loaded
                && now.bank_generation == deposited.bank_generation
                && now.item_id(input) >= 1
                && now.bank_item_id(input) < deposited.bank_item_id(input)
            {
                self.restocked = Some(now.clone());
            }
        }
        if let Some(deposited) = &self.deposited {
            self.returned |= self.restocked.is_some()
                && !now.bank_open
                && !now.bank_loaded
                && now.bank_generation > deposited.bank_generation;
        }
        if let Some(produced) = &self.produced {
            self.further |= self.returned
                && !now.bank_open
                && now.item_id(product) >= 1
                && now.skill_xp("crafting") > produced.skill_xp("crafting")
                && now.item_id(wrong) == 0;
        }
    }

    /// Tanned leather was produced, deposited, and the stall restocked.
    pub fn qualified(&self) -> bool {
        self.further
            && self.produced.is_some()
            && self.deposited.is_some()
            && self.restocked.is_some()
            && !self.wrong_product
    }
}
