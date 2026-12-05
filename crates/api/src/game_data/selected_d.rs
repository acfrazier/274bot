use super::*;

impl SelectedGameData {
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

    pub fn loc_names(&self) -> Option<&LocNameFacts> {
        self.loc_names.as_ref()
    }

    pub fn npc_placements(&self) -> Option<&NpcPlacementFacts> {
        self.npc_placements.as_ref()
    }

    /// Every ground spawn of the revision, in map-file order. A row's pick
    /// index is its position here. Empty when the data has no `OBJ` rows.
    pub fn obj_spawns(&self) -> &[ObjSpawn] {
        self.obj_spawns
            .as_ref()
            .map_or(&[][..], |facts| facts.rows.as_slice())
    }

    pub fn npc_by_config(&self, config: &str) -> Option<&NpcNameRow> {
        self.npc_names
            .as_ref()?
            .rows
            .iter()
            .find(|row| row.config == config)
    }
}
