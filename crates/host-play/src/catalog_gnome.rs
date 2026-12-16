use super::*;
pub fn gnome_wrong_bows(observation: &Observation) -> bool {
    observation.inventory_count("magic_shortbow") > 0
        || observation.bank_count("magic_shortbow") > 0
        || observation.inventory_count("magic_longbow") > 0
        || observation.bank_count("magic_longbow") > 0
}

pub fn gnome_noted(observation: &Observation) -> bool {
    observation.inventory_count("cert_magic_logs") > 0
        || observation.bank_count("cert_magic_logs") > 0
        || observation.inventory_count("cert_unstrung_magic_shortbow") > 0
        || observation.bank_count("cert_unstrung_magic_shortbow") > 0
        || observation.inventory_count("cert_unstrung_magic_longbow") > 0
        || observation.bank_count("cert_unstrung_magic_longbow") > 0
}

pub fn gnome_resource_tools(observation: &Observation) -> bool {
    held_id(observation, catalog_item_id("rune_axe")) == 1
        && observation.inventory_count("knife") == GNOME_BALLAST_KNIVES
}

pub fn gnome_chop_baseline_ready(baseline: &Observation) -> bool {
    near(baseline.tile, GNOME_SOUTH_BANK_MAGIC_STAND, 1)
        && baseline.magic_tree_ready
        && baseline.level("woodcutting") >= 75
        && gnome_resource_tools(baseline)
        && baseline.inventory_count("magic_logs") == 0
        && baseline.inventory_count("unstrung_magic_shortbow") == 0
        && baseline.inventory_count("unstrung_magic_longbow") == 0
        && !gnome_wrong_bows(baseline)
        && !gnome_noted(baseline)
}

pub fn gnome_fletch_baseline_ready(
    baseline: &Observation,
    fletching: i32,
    max: Option<i32>,
) -> bool {
    gnome_chop_baseline_ready(baseline)
        && baseline.level("fletching") >= fletching
        && max
            .map(|max| baseline.level("fletching") <= max)
            .unwrap_or(true)
}
/// Chop magic logs 1513 with Woodcutting XP, deposit upstairs, return to
/// ground, chop again. Strung bows and noted logs fail.
#[derive(Debug, Clone, Default, Serialize)]
pub struct GnomeChopCycle {
    pub chopped: Option<Observation>,
    pub deposited: Option<Observation>,
    pub returned: bool,
    pub further: bool,
    pub wrong_product: bool,
    pub noted: bool,
}

impl GnomeChopCycle {
    pub fn observe(&mut self, baseline: &Observation, now: &Observation) {
        self.wrong_product |= gnome_wrong_bows(now)
            || now.inventory_count("unstrung_magic_shortbow") > 0
            || now.bank_count("unstrung_magic_shortbow") > 0
            || now.inventory_count("unstrung_magic_longbow") > 0
            || now.bank_count("unstrung_magic_longbow") > 0;
        self.noted |= gnome_noted(now);
        if self.chopped.is_none()
            && now.inventory_count("magic_logs") >= 1
            && baseline.inventory_count("magic_logs") == 0
            && now.skill_xp("woodcutting") > baseline.skill_xp("woodcutting")
            && gnome_resource_tools(now)
            && !gnome_wrong_bows(now)
            && !gnome_noted(now)
        {
            self.chopped = Some(now.clone());
        }
        if self.chopped.is_some()
            && self.deposited.is_none()
            && now.bank_open
            && now.bank_loaded
            && now.bank_generation > baseline.bank_generation
            && now.inventory_count("magic_logs") == 0
            && now.bank_count("magic_logs") >= 1
            && near(now.tile, GNOME_BANK_STAND, 8)
            && gnome_resource_tools(now)
        {
            self.deposited = Some(now.clone());
        }
        if let Some(deposited) = &self.deposited {
            self.returned |= !now.bank_open
                && !now.bank_loaded
                && now.bank_generation > deposited.bank_generation
                && near(now.tile, GNOME_BANK_STAIR_SOUTH, 30)
                && gnome_resource_tools(now);
        }
        if self.returned {
            self.further |= !now.bank_open
                && now.inventory_count("magic_logs") >= 1
                && gnome_resource_tools(now);
        }
    }

    /// Magic logs were chopped, deposited, and the cycle repeated once more.
    pub fn qualified(&self) -> bool {
        self.further
            && self.chopped.is_some()
            && self.deposited.is_some()
            && !self.wrong_product
            && !self.noted
    }
}

/// Chop logs, consume them into exact unstrung 72 or 70 with Fletching XP,
/// deposit upstairs, return, chop again. The other unstrung id and strung
/// 861/859 fail. Missing knife cannot qualify.
#[derive(Debug, Clone, Default, Serialize)]
pub struct GnomeFletchCycle {
    pub chopped: Option<Observation>,
    pub fletched: Option<Observation>,
    pub deposited: Option<Observation>,
    pub returned: bool,
    pub further: bool,
    pub wrong_product: bool,
    pub noted: bool,
}

impl GnomeFletchCycle {
    pub fn observe(&mut self, product: i32, other: i32, baseline: &Observation, now: &Observation) {
        self.wrong_product |=
            gnome_wrong_bows(now) || now.item_id(other) > 0 || now.bank_item_id(other) > 0;
        self.noted |= gnome_noted(now);
        self.observe_chop_and_fletch(baseline, now, product, other);
        self.observe_deposit_and_further(baseline, now, product);
    }

    /// The chopped logs, then the fletching of the bows from them.
    fn observe_chop_and_fletch(
        &mut self,
        baseline: &Observation,
        now: &Observation,
        product: i32,
        other: i32,
    ) {
        if self.chopped.is_none()
            && now.inventory_count("magic_logs") >= 1
            && baseline.inventory_count("magic_logs") == 0
            && now.skill_xp("woodcutting") > baseline.skill_xp("woodcutting")
            && now.item_id(product) == 0
            && gnome_resource_tools(now)
            && !gnome_wrong_bows(now)
            && !gnome_noted(now)
        {
            self.chopped = Some(now.clone());
        }
        if self.chopped.is_some()
            && self.fletched.is_none()
            && now.item_id(product) >= 1
            && now.inventory_count("magic_logs")
                < self
                    .chopped
                    .as_ref()
                    .map(|row| row.inventory_count("magic_logs"))
                    .unwrap_or(0)
            && now.skill_xp("fletching") > baseline.skill_xp("fletching")
            && now.item_id(other) == 0
            && gnome_resource_tools(now)
            && !gnome_wrong_bows(now)
            && !gnome_noted(now)
        {
            self.fletched = Some(now.clone());
        }
    }

    /// The deposit of the bows, then the return from the bank and the further fletching.
    fn observe_deposit_and_further(
        &mut self,
        baseline: &Observation,
        now: &Observation,
        product: i32,
    ) {
        if self.fletched.is_some()
            && self.deposited.is_none()
            && now.bank_open
            && now.bank_loaded
            && now.bank_generation > baseline.bank_generation
            && now.item_id(product) == 0
            && now.bank_item_id(product) >= 1
            && near(now.tile, GNOME_BANK_STAND, 8)
            && gnome_resource_tools(now)
        {
            self.deposited = Some(now.clone());
        }
        if let Some(deposited) = &self.deposited {
            self.returned |= !now.bank_open
                && !now.bank_loaded
                && now.bank_generation > deposited.bank_generation
                && near(now.tile, GNOME_BANK_STAIR_SOUTH, 30)
                && gnome_resource_tools(now);
        }
        if self.returned {
            self.further |= !now.bank_open
                && now.inventory_count("magic_logs") >= 1
                && gnome_resource_tools(now);
        }
    }

    /// Logs were chopped, fletched into the exact unstrung product, deposited,
    /// and the cycle repeated once more.
    pub fn qualified(&self) -> bool {
        self.further
            && self.chopped.is_some()
            && self.fletched.is_some()
            && self.deposited.is_some()
            && !self.wrong_product
            && !self.noted
    }
}
