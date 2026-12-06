use super::*;
pub fn superheater_baseline_ready(
    baseline: &Observation,
    bar: i32,
    primary: i32,
    secondary: i32,
    staff: i32,
    smithing: i32,
) -> bool {
    near(baseline.tile, (3185, 3440, 0), 6)
        && baseline.level("magic") >= 43
        && baseline.level("smithing") >= smithing
        && baseline.item_id(bar) == 0
        && baseline.item_id(primary) == 0
        && baseline.item_id(secondary) == 0
        && baseline.inventory_count("naturerune") == 0
        && baseline.item_id(staff) == 0
        && baseline.inventory_count("iron_bar") == 0
        && baseline.equipment_id(staff) == 0
}
/// Superheat a trip, deposit bars except natures, restock ores, then smelt again.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SuperheaterCycle {
    pub first_bars: bool,
    pub deposited: Option<Observation>,
    pub withdrawn: Option<Observation>,
    pub produced_after_withdrawal: bool,
    pub wrong_product: bool,
    pub wrong_staff: bool,
}

pub struct SuperheaterSpec {
    pub bar: i32,
    pub primary: i32,
    pub secondary: i32,
    pub staff: i32,
    pub steel: bool,
}

/// Whether any bar other than `bar` is in the pack or the bank.
fn wrong_bar_stock(now: &Observation, bar: i32) -> bool {
    [
        catalog_item_id("iron_bar"),
        catalog_item_id("bronze_bar"),
        catalog_item_id("steel_bar"),
        catalog_item_id("silver_bar"),
    ]
    .into_iter()
    .filter(|id| *id != bar)
    .any(|id| now.item_id(id) > 0 || now.bank_item_id(id) > 0)
}

impl SuperheaterCycle {
    pub fn observe(&mut self, spec: SuperheaterSpec, baseline: &Observation, now: &Observation) {
        let SuperheaterSpec {
            bar,
            primary,
            secondary,
            staff,
            steel,
            ..
        } = spec;
        let wrong_bars = wrong_bar_stock(now, bar);
        self.wrong_product |= wrong_bars;
        self.observe_wrong_staff(now, staff);
        self.observe_first_bars(baseline, now, bar, staff, wrong_bars);
        self.observe_deposit(baseline, now, bar, primary, secondary);
        self.observe_withdrawal(now, primary, secondary, steel);
        self.observe_production(now, bar, primary, secondary, staff);
    }

    /// A fire staff worn other than the selected one.
    fn observe_wrong_staff(&mut self, now: &Observation, staff: i32) {
        if now.equipment_id(catalog_item_id("staff_of_fire")) > 0
            && staff != catalog_item_id("staff_of_fire")
        {
            self.wrong_staff = true;
        }
        if now.equipment_id(catalog_item_id("fire_battlestaff")) > 0
            && staff != catalog_item_id("fire_battlestaff")
        {
            self.wrong_staff = true;
        }
    }

    /// The first smelt: the selected bars in the pack with the bar and staff proofs.
    fn observe_first_bars(
        &mut self,
        baseline: &Observation,
        now: &Observation,
        bar: i32,
        staff: i32,
        wrong_bars: bool,
    ) {
        self.first_bars |= now.item_id(bar) >= 1
            && now.inventory_count("naturerune") >= 1
            && now.item_id(staff) == 0
            && now.equipment_id(staff) >= 1
            && now.skill_xp("magic") > baseline.skill_xp("magic")
            && now.skill_xp("smithing") > baseline.skill_xp("smithing")
            && baseline.item_id(bar) == 0
            && !wrong_bars;
    }

    /// The deposit of the bars and the ingredients into the bank.
    fn observe_deposit(
        &mut self,
        baseline: &Observation,
        now: &Observation,
        bar: i32,
        primary: i32,
        secondary: i32,
    ) {
        if self.first_bars
            && self.deposited.is_none()
            && now.bank_open
            && now.bank_loaded
            && now.bank_generation > baseline.bank_generation
            && now.item_id(bar) == 0
            && now.bank_item_id(bar) >= 1
            && now.inventory_count("naturerune") >= 1
            && now.item_id(primary) == 0
            && now.item_id(secondary) == 0
        {
            self.deposited = Some(now.clone());
        }
    }

    /// The withdrawal of the ingredients from the deposit.
    fn observe_withdrawal(&mut self, now: &Observation, primary: i32, secondary: i32, steel: bool) {
        if let Some(deposited) = &self.deposited {
            if self.withdrawn.is_none()
                && now.bank_open
                && now.bank_loaded
                && now.bank_generation == deposited.bank_generation
                && now.item_id(primary) >= 1
                && now.item_id(secondary) >= 1
                && now.bank_item_id(primary) < deposited.bank_item_id(primary)
                && now.bank_item_id(secondary) < deposited.bank_item_id(secondary)
                && now.inventory_count("naturerune") >= 1
                && if steel {
                    now.item_id(secondary) == 2 * now.item_id(primary)
                } else {
                    now.item_id(primary) == now.item_id(secondary)
                }
            {
                self.withdrawn = Some(now.clone());
            }
        }
    }

    /// The bars produced after the withdrawal, with the ingredients spent.
    fn observe_production(
        &mut self,
        now: &Observation,
        bar: i32,
        primary: i32,
        secondary: i32,
        staff: i32,
    ) {
        if let Some(withdrawn) = &self.withdrawn {
            self.produced_after_withdrawal |= !now.bank_open
                && !now.bank_loaded
                && now.item_id(bar) >= 1
                && now.item_id(primary) < withdrawn.item_id(primary)
                && now.item_id(secondary) < withdrawn.item_id(secondary)
                && now.inventory_count("naturerune") < withdrawn.inventory_count("naturerune")
                && now.skill_xp("magic") > withdrawn.skill_xp("magic")
                && now.skill_xp("smithing") > withdrawn.skill_xp("smithing")
                && now.equipment_id(staff) >= 1;
        }
    }

    pub fn qualified(&self) -> bool {
        self.produced_after_withdrawal && !self.wrong_product && !self.wrong_staff
    }
}
