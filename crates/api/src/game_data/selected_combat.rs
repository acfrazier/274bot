use super::*;

impl SelectedGameData {
    /// Validate the selected NPC combat family before any combat table consumes it.
    pub fn validate_combat_facts(&self) -> Result<(), GameDataError> {
        validate_combat_facts_version(
            self.npc_names
                .as_ref()
                .map(|facts| facts.combat_facts_version),
        )
    }

    /// Return NPC combat facts only when their version matches this API.
    pub fn npc_combat_facts(&self) -> Result<&NpcNameFacts, GameDataError> {
        self.validate_combat_facts()?;
        self.npc_names.as_ref().ok_or(GameDataError::CombatFacts)
    }

    /// Minimal selected main-dialogue controls; no opt-in debug catalog is loaded.
    pub fn dialogue_ui(&self) -> Option<&DialogueUiIds> {
        self.dialogue_ui.as_ref().filter(|ids| ids.available())
    }

    pub fn duel_controls(&self) -> Option<&DuelControls> {
        self.duel.as_ref().filter(|controls| controls.available())
    }

    pub fn special_controls(&self) -> Option<&SpecialControls> {
        self.special
            .as_ref()
            .filter(|controls| controls.available())
    }

    pub fn special_cost(&self, weapon_name: &str) -> Option<i32> {
        self.special_controls()?.cost(weapon_name)
    }

    pub fn special_bar(&self, combat_tab_root: i32) -> i32 {
        self.special_controls()
            .map(|controls| controls.bar_for_root(combat_tab_root))
            .unwrap_or(-1)
    }

    /// `special_button(tab)`: the `specbar` component of one combat
    /// tab (codes 0-15 per `combat_tabs`), or `None` when the tab has no bar.
    ///
    /// Content: one `[if_button,combat_<tab>:specbar] @toggle_sa;` per tab
    /// (`skill_combat/scripts/player/specwep.rs2:51-115`). Joins
    /// `combat_tabs` (tab to interface root) with `special.bars`
    /// (root to bar); the staff and scythe tabs have no bar.
    pub fn special_button(&self, tab: u8) -> Option<i32> {
        let root = self
            .combat_tabs
            .iter()
            .find(|row| row.tab == tab)
            .map(|row| row.root_id)?;
        let bar = self
            .special_controls()
            .map(|controls| controls.bar_for_root(root))?;
        (bar >= 0).then_some(bar)
    }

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

    pub fn style_seqs(&self) -> &[StyleSequenceFact] {
        &self.style_seqs
    }

    pub fn style_spotanims(&self) -> &[StyleSpotanimFact] {
        &self.style_spotanims
    }

    pub fn combat_tabs(&self) -> &[CombatTabFact] {
        &self.combat_tabs
    }

    pub fn weapon_styles(&self) -> &[WeaponStyleFact] {
        &self.weapon_styles
    }

    /// Worn combat bonuses, one complete row per wearable obj with
    /// selected attack/defence and strength/range params or their defaults.
    pub fn item_combat_bonus_rows(&self) -> &[ItemCombatBonus] {
        &self.item_combat_bonus
    }

    /// Worn combat bonus for one selected wearable obj, or `None` for a
    /// non-wearable or unknown obj id.
    pub fn item_combat_bonus(&self, obj_id: i32) -> Option<ItemCombatBonus> {
        self.item_combat_bonus
            .iter()
            .find(|row| row.obj_id == obj_id)
            .copied()
    }

    /// Whether an obj can poison an NPC, or `None` when the selected data cannot
    /// prove that all NPC-poison sources depend on item parameters.
    pub fn poison_item(&self, obj_id: i32) -> Option<bool> {
        self.poison_item_ids()
            .map(|ids| ids.binary_search(&obj_id).is_ok())
    }

    /// Poison-capable objs, only when every NPC-poison source has an item-only proof.
    pub fn poison_item_ids(&self) -> Option<&[i32]> {
        self.poison_items
            .as_ref()
            .filter(|facts| facts.item_exclusive)
            .map(|facts| facts.obj_ids.as_slice())
    }

    /// Melee attack tiers from the `levelrequire` scripts.
    pub fn melee_weapon_tier_rows(&self) -> &[MeleeWeaponTier] {
        &self.melee_weapon_tiers
    }

    /// Melee attack tier for one selected obj id, or `None` when the
    /// obj is not a melee weapon. A `quest_gated` row is unusable unless the
    /// quest varp is set, never a plain tier.
    pub fn melee_weapon_tier(&self, obj_id: i32) -> Option<MeleeWeaponTier> {
        self.melee_weapon_tiers
            .iter()
            .find(|row| row.obj_id == obj_id)
            .copied()
    }

    /// Wear skill and quest gates extracted from `levelrequire/scripts/tier*.rs2`.
    pub fn wear_requirement_rows(&self) -> &[WearRequirement] {
        &self.wear_requirements
    }

    /// Wear requirement for one obj id, or `None` when the obj has no tier gate.
    pub fn wear_requirement(&self, obj_id: i32) -> Option<&WearRequirement> {
        self.wear_requirements
            .binary_search_by_key(&obj_id, |row| row.obj_id)
            .ok()
            .map(|idx| &self.wear_requirements[idx])
    }

    /// Duel zone constants from the content dbrows, or `None` for older generated data.
    pub fn duel_zones(&self) -> Option<&DuelZoneFacts> {
        self.duel_zones.as_ref()
    }

    pub fn melee_modes(&self) -> &[MeleeModeFact] {
        &self.melee_modes
    }

    pub fn melee_mode_varp(&self) -> Option<i32> {
        self.melee_mode_varp
    }

    pub fn ranged_weapons(&self) -> &[RangedWeaponFact] {
        &self.ranged_weapons
    }

    pub fn ranged_ammo(&self) -> &[RangedAmmoFact] {
        &self.ranged_ammo
    }

    pub fn ranged_modes(&self) -> &[RangedModeFact] {
        &self.ranged_modes
    }

    pub fn ranged_mode_varp(&self) -> Option<i32> {
        self.ranged_mode_varp
    }
}
