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

    pub(crate) fn selected_revision(&self) -> Option<ClientRevision> {
        self.selected_revision
    }

    /// Return the prepared server-ordered catalog without authenticating the
    /// local content file that supplied it.
    pub fn server_ordered_catalog(
        &self,
    ) -> Result<
        &crate::interact::server_ordered::ServerOrderedCatalog,
        crate::interact::server_ordered::ContractError,
    > {
        use crate::interact::server_ordered::ContractError;
        self.server_ordered_status
            .as_ref()
            .ok_or(ContractError::ContractUnavailable)?
            .as_ref()
            .map_err(|error| *error)?;
        self.server_ordered
            .as_ref()
            .ok_or(ContractError::ContractUnavailable)
    }

    /// Validate and prepare selected quest facts off-pump.
    pub fn prepare_quests(
        &self,
        worker: &mut crate::selected::FamilyPreparation,
    ) -> Result<Arc<crate::quest_facts::QuestCatalog>, crate::selected::FactError> {
        crate::quest_facts::prepare(self, worker)
    }

    /// Verify and prepare the selected prerequisite-step family off-pump.
    pub fn prepare_prereq_steps(
        &self,
        worker: &mut crate::selected::FamilyPreparation,
    ) -> Result<Arc<crate::prereq_steps::PrereqCatalog>, crate::selected::FactError> {
        crate::prereq_steps::prepare(self, worker)
    }

    /// Verify and decode the selected gathering family, or share the copy another user holds. Off-pump only.
    pub fn prepare_gathering(
        &self,
        worker: &mut crate::selected::FamilyPreparation,
    ) -> Result<Arc<crate::gather_methods::GatherCatalog>, crate::selected::FactError> {
        crate::gather_methods::prepare(self, worker)
    }

    /// Return the prepared quest catalog from cache. This never decodes or hashes.
    pub fn try_quests(&self) -> Option<Arc<crate::quest_facts::QuestCatalog>> {
        crate::quest_facts::cached(self)
    }

    /// Return the prepared prerequisite catalog without decoding or hashing.
    pub fn try_prereq_steps(&self) -> Option<Arc<crate::prereq_steps::PrereqCatalog>> {
        crate::prereq_steps::cached(self)
    }

    /// Cache-only: the prepared gathering catalog after its first process decode. Never decodes.
    pub fn try_gathering(&self) -> Option<Arc<crate::gather_methods::GatherCatalog>> {
        crate::gather_methods::cached(self)
    }

    pub(super) fn decode(
        reader: impl Read,
        selected_revision: ClientRevision,
    ) -> Result<Arc<Self>, String> {
        let mut reader = BufReader::with_capacity(64 * 1024, reader);
        let mut data: Self = serde_json::from_reader(&mut reader)
            .map_err(|error| format!("generated game data decode: {error}"))?;
        data.validate_combat_facts()
            .map_err(|error| error.to_string())?;
        if data.schema_version != SCHEMA_VERSION {
            return Err(format!(
                "generated game data schema mismatch: expected {SCHEMA_VERSION}, got {}",
                data.schema_version
            ));
        }
        data.validate_karamja()?;
        data.validate_crossing_dialogues()?;
        data.validate_bank_placements()?;
        data.validate_cook_surfaces()?;
        data.validate_quest_identity()?;
        data.validate_quest_starts()?;
        data.validate_sparse_facts()?;
        data.validate_trails()?;
        data.validate_talk_key()?;
        data.validate_trio_givers()?;
        if let Some(facts) = &data.combination_locks {
            facts.validate()?;
        }
        data.revision = selected_revision.as_i32();
        data.selected_revision = Some(selected_revision);
        data.build_indexes();
        data.bind_server_ordered(selected_revision);
        Ok(Arc::new(data))
    }

    fn bind_server_ordered(&mut self, selected_revision: ClientRevision) {
        let catalog = match self.server_ordered_wire.take() {
            Some(facts) => crate::interact::server_ordered::ServerOrderedCatalog::bind(
                facts,
                selected_revision,
            ),
            None => Err(crate::interact::server_ordered::ContractError::ContractUnavailable),
        };
        self.server_ordered_status = Some(match catalog {
            Ok(catalog) => {
                self.server_ordered = Some(catalog);
                Ok(())
            }
            Err(error) => Err(error),
        });
    }

    pub fn revision(&self) -> i32 {
        self.revision
    }

    pub fn items(&self) -> &[GameItem] {
        &self.items
    }

    pub fn item_by_alias(&self, alias: &str) -> Option<&GameItem> {
        self.items
            .iter()
            .find(|item| item.alias.as_deref() == Some(alias))
    }

    /// Resolve an item key by exact alias, then by case-insensitive display
    /// name. Display-name collisions retain selected content order.
    pub fn resolve_item_name(&self, value: &str) -> Option<&GameItem> {
        if value.is_empty() {
            return None;
        }
        if let Some(item) = self.item_by_alias(value) {
            return Some(item);
        }
        self.items
            .iter()
            .find(|item| item_name_matches(item, value))
    }

    /// Generated consumption rows, including source effect and next item stage.
    pub fn consumption_facts(&self) -> &[ConsumptionFact] {
        &self.consumption
    }

    pub fn consumable(&self, alias: &str) -> Option<&ConsumptionFact> {
        self.consumption
            .iter()
            .find(|fact| fact.item.alias == alias)
    }
}

fn item_name_matches(item: &GameItem, value: &str) -> bool {
    item.name
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case(value))
}
