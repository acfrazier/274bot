use super::*;

impl SelectedGameData {
    pub(crate) fn selected_revision(&self) -> Option<ClientRevision> {
        self.selected_revision
    }

    pub fn revision(&self) -> i32 {
        self.revision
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

    /// Verify and decode the selected recipe family, or share the copy another user holds. Off-pump only.
    pub fn prepare_recipes(
        &self,
        worker: &mut crate::selected::FamilyPreparation,
    ) -> Result<Arc<crate::recipes::RecipeCatalog>, crate::selected::FactError> {
        crate::recipes::prepare(self, worker)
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
        #[cfg(any(test, feature = "test-hooks"))]
        if let Some(catalog) = &self.test_gathering {
            return Some(Arc::clone(catalog));
        }
        crate::gather_methods::cached(self)
    }

    /// Cache-only: the prepared recipe catalog after its first process decode. Never decodes.
    pub fn try_recipes(&self) -> Option<Arc<crate::recipes::RecipeCatalog>> {
        #[cfg(any(test, feature = "test-hooks"))]
        if let Some(catalog) = &self.test_recipes {
            return Some(Arc::clone(catalog));
        }
        crate::recipes::cached(self)
    }

    /// Binds synthetic recipe and gathering catalogs to an isolated test `SelectedGameData`
    /// without mutating the process-wide revision family caches.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn bind_test_catalogs(
        &mut self,
        recipes: Arc<crate::recipes::RecipeCatalog>,
        gathering: Option<Arc<crate::gather_methods::GatherCatalog>>,
    ) {
        self.test_recipes = Some(recipes);
        self.test_gathering = gathering;
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub(crate) fn test_gathering_catalog(
        &self,
    ) -> Option<Arc<crate::gather_methods::GatherCatalog>> {
        self.test_gathering.as_ref().map(Arc::clone)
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
        let _ = data.indexes();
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
}
