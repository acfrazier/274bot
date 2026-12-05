use super::*;

impl SelectedGameData {
    pub fn consume_next_stage(&self, alias: &str) -> Option<&str> {
        self.consumable(alias)?.next_stage.as_deref()
    }

    /// Generated consumption rows that are qualified as a fixed hitpoint heal.
    pub fn fixed_food_heals(&self) -> impl Iterator<Item = (&str, i32)> {
        self.fixed_food_heals_index
            .iter()
            .map(|(_, name, heal)| (name.as_str(), *heal))
    }

    /// Fixed hitpoint heals joined to the selected object id for native combat.
    pub fn fixed_food_heal_items(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.fixed_food_heals_index
            .iter()
            .map(|(id, _, heal)| (*id, *heal))
    }

    /// Fixed-heal food names for a settings choice list, best heal first
    /// (ties keep source order).
    pub fn fixed_food_options_best_first(&self) -> Vec<&str> {
        let mut foods: Vec<(&str, i32)> = self.fixed_food_heals().collect();
        foods.sort_by_key(|&(_, heal)| std::cmp::Reverse(heal));
        foods.into_iter().map(|(name, _)| name).collect()
    }

    pub fn fixed_food_heal(&self, name: &str) -> Option<i32> {
        self.fixed_food_heal_index
            .get(&ascii_fold_hash(name))?
            .iter()
            .find_map(|index| {
                let (_, known, heal) = &self.fixed_food_heals_index[*index];
                known.eq_ignore_ascii_case(name).then_some(*heal)
            })
    }

    /// Required level for a generated pickpocket NPC display name.
    pub fn required_thieving(&self, name: &str) -> Option<i32> {
        self.pickpocket
            .iter()
            .find_map(|fact| pickpocket_fact_has_name(fact, name).then_some(fact.level))
    }

    /// Required Thieving level for a generated pickpocket NPC id.
    ///
    /// Conflicting selected rows are unknown: the caller must not choose a
    /// gate from a display name shared by unrelated NPCs.
    pub fn required_thieving_npc(&self, id: i32) -> Option<i32> {
        let mut facts = self
            .pickpocket
            .iter()
            .filter(|fact| pickpocket_fact_has_id(fact, id));
        let level = facts.next()?.level;
        facts.all(|fact| fact.level == level).then_some(level)
    }

    /// Selected NPC config's respawn window, in game ticks, for a generated
    /// pickpocket NPC id.
    ///
    /// The generator writes the config's `respawnrate`, or the engine default
    /// 100 when the config declares none (`engine/src/cache/config/NpcType.ts:105`).
    /// Conflicting selected rows are unknown, so a caller never waits a value
    /// one row does not declare.
    pub fn thieving_npc_respawn_ticks(&self, id: i32) -> Option<u32> {
        let mut rates = self
            .pickpocket
            .iter()
            .flat_map(|fact| fact.npcs.iter())
            .filter(|npc| npc.id == id)
            .map(|npc| npc.respawn_ticks);
        let rate = rates.next()?;
        rates.all(|other| other == rate).then_some(rate)
    }

    pub fn spells(&self) -> &[SpellFact] {
        &self.spells
    }

    pub fn staves(&self) -> &[StaffFact] {
        &self.staves
    }

    /// Selected `failedspell_impact` cache id for the shared miss splash.
    /// `None` when the selected cache does not publish it. Per-spell
    /// `impact_spotanim` excludes this shared splash, so consumers can distinguish
    /// failed casts from successful spell impacts without a style-fact join.
    pub fn failed_spell_impact(&self) -> Option<i32> {
        self.failed_spell_impact
    }

    /// Packed choose/grid/toggle identities from the selected cache.
    pub fn autocast_controls(&self) -> Option<&AutocastControls> {
        self.autocast
            .as_ref()
            .filter(|controls| controls.available())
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
}

fn pickpocket_fact_has_name(fact: &PickpocketFact, name: &str) -> bool {
    fact.npcs
        .iter()
        .any(|npc| npc.name.eq_ignore_ascii_case(name))
}

fn pickpocket_fact_has_id(fact: &PickpocketFact, id: i32) -> bool {
    fact.npcs.iter().any(|npc| npc.id == id)
}
