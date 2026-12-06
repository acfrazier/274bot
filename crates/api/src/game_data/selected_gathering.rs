use super::*;

impl SelectedGameData {
    pub fn herbs(&self) -> &[HerbFact] {
        &self.herbs
    }

    pub fn drop_tables(&self) -> &[DropTable] {
        &self.drop_tables
    }

    pub fn drop_table(&self, name: &str) -> Option<&DropTable> {
        let wanted = name.trim();
        self.drop_tables
            .iter()
            .find(|row| row.name.eq_ignore_ascii_case(wanted))
    }

    pub fn prayers(&self) -> &[PrayerFact] {
        &self.prayers
    }

    pub fn prayer_by_name(&self, name: &str) -> Option<&PrayerFact> {
        let wanted = name.trim();
        self.prayers
            .iter()
            .find(|row| row.name.eq_ignore_ascii_case(wanted))
    }

    pub fn nurmof_essence(&self) -> Option<&NurmofEssenceFacts> {
        self.nurmof_essence.as_ref()
    }

    pub fn flour_six(&self) -> Option<&FlourSixFacts> {
        self.flour_six.as_ref()
    }

    pub fn equipment_names(&self) -> Option<&EquipmentNamesFacts> {
        self.equipment_names.as_ref()
    }

    /// Roster identity. `None` is family absence, not an empty extract.
    pub fn quest_identity(&self) -> Option<&QuestIdentityFacts> {
        self.quest_identity.as_ref()
    }

    pub fn quest_starts(&self) -> Option<&QuestStartFacts> {
        self.quest_starts.as_ref()
    }

    /// The four-dial combination locks (Tribal Totem door, Seer's door). `None`
    /// is family absence, not an empty extract.
    pub fn combination_locks(&self) -> Option<&crate::combination_lock::CombinationLockFacts> {
        self.combination_locks.as_ref()
    }

    /// Resolved equipment family row by display name, when present.
    pub fn equipment_name(
        &self,
        family: &str,
        requested_name: &str,
    ) -> Option<&EquipmentNameEntry> {
        self.equipment_names()?.entry(family, requested_name)
    }

    /// Mapsquare predicate from generated facts. `None` when `nurmof_essence` is absent.
    pub fn in_essence_mine(&self, x: i32, z: i32) -> Option<bool> {
        let region = &self.nurmof_essence.as_ref()?.essence_region;
        Some((x >> 6) == region.mapsquare_mx && (z >> 6) == region.mapsquare_mz)
    }

    pub fn herb_level_default(&self) -> Option<i32> {
        self.herb_level_default
    }

    pub fn bank_placements(&self) -> Result<&crate::named_banks::BankPlacementFacts, FactError> {
        self.bank_placements
            .as_ref()
            .ok_or_else(|| FactError::FamilyUnavailable((*LOCAL_GAME_DATA_FAMILY).clone()))
    }

    /// Every cook surface placed in the selected map pack, in generator order.
    pub fn cook_surfaces(&self) -> Result<&[crate::cook_locations::CookSurface], FactError> {
        self.cook_surfaces
            .as_ref()
            .map(|facts| facts.rows.as_slice())
            .ok_or_else(|| FactError::FamilyUnavailable((*LOCAL_GAME_DATA_FAMILY).clone()))
    }

    pub(crate) fn shop_stock(&self) -> Option<&crate::shop_facts::ShopStockFacts> {
        self.shop_stock.as_ref()
    }

    pub(crate) fn shop_records(&self) -> Result<&[crate::shop_facts::ShopRecord], FactError> {
        self.shops
            .as_deref()
            .ok_or_else(|| FactError::FamilyUnavailable((*LOCAL_GAME_DATA_FAMILY).clone()))
    }

    /// Gas-rock hazard slice, carried by the core so consumers never decode the gathering family.
    /// `None` when not generated.
    pub fn mining_hazards(&self) -> Option<&[crate::gather_methods::MiningHazard]> {
        self.mining_hazards.as_deref()
    }

    /// Generated per-skill gather option rows in generator order; empty
    /// when not generated. The UI reads these, never the gathering family.
    pub fn gather_resources(&self) -> &[GatherResourceOption] {
        &self.gather_resources
    }

    /// Generated gather option rows for one skill (`woodcutting`, `mining`,
    /// `fishing`; trimmed, ASCII case-insensitive), in generator order.
    pub fn gather_resources_for<'a>(
        &'a self,
        skill: &'a str,
    ) -> impl Iterator<Item = &'a GatherResourceOption> {
        let wanted = skill.trim();
        self.gather_resources
            .iter()
            .filter(move |row| row.skill.eq_ignore_ascii_case(wanted))
    }

    /// One generated gather option by skill and selectable key or legacy alias
    /// (both trimmed, ASCII case-insensitive). Used by prepare to resolve a
    /// setting value to its method group.
    pub fn gather_option(&self, skill: &str, key: &str) -> Option<&GatherResourceOption> {
        let skill = skill.trim();
        let key = key.trim();
        self.gather_resources
            .iter()
            .find(|row| gather_row_matches(row, skill, key))
    }

    /// Named sites in generator order, without decoding the gathering family.
    pub fn gather_sites(&self) -> &[GatherSiteOption] {
        &self.gather_sites
    }

    pub fn gather_sites_for<'a>(
        &'a self,
        skill: &'a str,
    ) -> impl Iterator<Item = &'a GatherSiteOption> {
        let wanted = skill.trim();
        self.gather_sites
            .iter()
            .filter(move |row| row.skill.eq_ignore_ascii_case(wanted))
    }

    pub fn gather_site(&self, skill: &str, id: &str) -> Option<&GatherSiteOption> {
        let skill = skill.trim();
        let id = id.trim();
        self.gather_sites
            .iter()
            .find(|row| row.skill.eq_ignore_ascii_case(skill) && row.id.eq_ignore_ascii_case(id))
    }
}

fn gather_row_matches(row: &GatherResourceOption, skill: &str, key: &str) -> bool {
    row.skill.eq_ignore_ascii_case(skill)
        && (row.key.eq_ignore_ascii_case(key)
            || row
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(key)))
}
