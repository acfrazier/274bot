use super::*;

impl SelectedGameData {
    pub fn loc_by_config(&self, config: &str) -> Option<&LocNameRow> {
        self.loc_names
            .as_ref()?
            .rows
            .iter()
            .find(|row| row.config == config)
    }

    pub fn karamja(&self) -> Option<&KaramjaFacts> {
        self.karamja.as_ref()
    }

    /// The loc op dialogues derived from the content scripts, shared without a copy.
    /// `None` is family absence (a revision the generator does not cover), not an empty extract.
    pub fn crossing_dialogues(&self) -> Option<Arc<[crate::crossing_dialogue::CrossingDialogue]>> {
        self.crossing_dialogues
            .as_ref()
            .map(crate::crossing_dialogue::CrossingDialogueFacts::rows)
    }

    /// Trail inventory and challenge answers. `None` is family absence, not an empty extract.
    pub fn trails(&self) -> Option<&TrailFacts> {
        self.trails.as_ref()
    }

    /// Talk steps and key keepers. `None` is family absence, not an empty extract.
    pub fn talk_key(&self) -> Option<&TalkKeyFacts> {
        self.talk_key.as_ref()
    }

    pub fn trio_givers(&self) -> Option<&TrioGiverFacts> {
        self.trio_givers.as_ref()
    }

    /// The selected held-item alias's content-derived direction-seeking facts.
    pub fn direction_seek(&self, held: &str) -> Option<&DirectionSeekFacts> {
        self.direction_seek
            .as_ref()
            .filter(|facts| facts.held == held)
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
}
