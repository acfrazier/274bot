use super::*;

impl SelectedGameData {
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

    pub fn npc_names(&self) -> Option<&NpcNameFacts> {
        self.npc_names.as_ref()
    }

    pub fn npc_name(&self, id: i32) -> Option<&NpcNameRow> {
        let rows = &self.npc_names.as_ref()?.rows;
        rows.binary_search_by_key(&id, |row| row.id)
            .ok()
            .map(|index| &rows[index])
    }

    pub fn npc_placements(&self) -> Option<&NpcPlacementFacts> {
        self.npc_placements.as_ref()
    }

    pub fn npc_by_config(&self, config: &str) -> Option<&NpcNameRow> {
        self.npc_names
            .as_ref()?
            .rows
            .iter()
            .find(|row| row.config == config)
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
