use super::*;

impl SelectedGameData {
    /// Special-attack facts, one row per `specwep` obj.
    pub fn special_weapons(&self) -> &[SpecialWeaponFact] {
        &self.special_weapons
    }

    /// Special-attack fact for one selected obj id, or `None` when
    /// the obj has no special.
    pub fn special_weapon(&self, obj_id: i32) -> Option<SpecialWeaponFact> {
        self.special_weapons
            .iter()
            .find(|row| row.obj_id == obj_id)
            .copied()
    }

    pub fn teleports(&self) -> &[TeleportSpell] {
        &self.teleports
    }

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

    pub fn npc_names(&self) -> Option<&NpcNameFacts> {
        self.npc_names.as_ref()
    }

    pub fn npc_name(&self, id: i32) -> Option<&NpcNameRow> {
        let rows = &self.npc_names.as_ref()?.rows;
        rows.binary_search_by_key(&id, |row| row.id)
            .ok()
            .map(|index| &rows[index])
    }

    pub fn style_seqs(&self) -> &[StyleSequenceFact] {
        &self.style_seqs
    }

    pub fn style_spotanims(&self) -> &[StyleSpotanimFact] {
        &self.style_spotanims
    }

    pub fn combat_tabs(&self) -> &[CombatTabFact] {
        &self.combat_tabs
    }
}
