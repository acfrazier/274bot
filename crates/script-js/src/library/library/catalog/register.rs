use super::*;

impl JsLibrary {
    /// Same-dir siblings plus the registered root's `SHOP_DB` file.
    pub(super) fn complete_catalog_sources(sources: &mut HashMap<String, String>, root: &Path) {
        let sibling_rels: Vec<String> = sources
            .iter()
            .flat_map(|(rel, text)| {
                crate::library::rs2b0t_registry::same_dir_import_rels(rel, text)
            })
            .collect();
        for sib in sibling_rels {
            if sources.contains_key(&sib) {
                continue;
            }
            let Some(path) = script_file_path(root, &sib) else {
                continue;
            };
            if let Ok(text) = std::fs::read_to_string(&path) {
                sources.insert(sib, text);
            }
        }
        crate::library::rs2b0t_registry::insert_shop_db_from_root(sources, root);
    }

    pub(super) fn registry_sources(
        root: &Path,
        cards: &[script::card::RegistryCard],
    ) -> HashMap<String, String> {
        let mut sources = HashMap::new();
        for card in cards {
            let Some(path) = script_file_path(root, &card.rel_path) else {
                continue;
            };
            if let Ok(text) = std::fs::read_to_string(path) {
                sources.insert(card.rel_path.clone(), text);
            }
        }
        sources
    }

    /// Fill the library from the `$RS2B0T` catalog: statically parse
    /// `root/src/bot/scripts/index.ts` and register each script as a card
    /// under its register name. Sources are read and classified only — no
    /// transpile, no V8 Runtime, no isolate. Non-bot shapes are skipped.
    /// Persist the explicitly selected root only after registration succeeds.
    pub fn register_rs2b0t(&mut self, root: &Path) -> Result<usize, String> {
        self.register_rs2b0t_inner(root, true)
    }

    /// Register an effective environment or command-line root without
    /// replacing the user's explicitly saved catalog selection.
    pub fn register_rs2b0t_effective(&mut self, root: &Path) -> Result<usize, String> {
        self.register_rs2b0t_inner(root, false)
    }

    pub(super) fn register_rs2b0t_inner(
        &mut self,
        root: &Path,
        persist_root: bool,
    ) -> Result<usize, String> {
        let cards = Self::parse_registry_cards(root)?;
        let mut registered_cards = Vec::with_capacity(cards.len());
        for card in &cards {
            if let Some(registered) = self.registered_card(root, card) {
                registered_cards.push(registered);
            }
        }
        let n = registered_cards.len();
        let stored_root = if persist_root {
            self.persist_catalog_root(root)?
        } else {
            root.to_path_buf()
        };
        self.catalog_root = Some(stored_root);
        self.install_registered_cards(registered_cards);
        Ok(n)
    }

    fn parse_registry_cards(root: &Path) -> Result<Vec<script::card::RegistryCard>, String> {
        let index = crate::library::rs2b0t_registry::registry_index_path(root);
        let index_ts = std::fs::read_to_string(&index)
            .map_err(|e| format!("$RS2B0T registry {}: {e}", index.display()))?;
        let registry_cards = parse_registry_with_sources(&index_ts, &HashMap::new())
            .map_err(|e| format!("$RS2B0T registry {}: {e}", index.display()))?;
        let mut sources = Self::registry_sources(root, &registry_cards);
        Self::complete_catalog_sources(&mut sources, root);
        parse_registry_with_sources(&index_ts, &sources)
            .map_err(|e| format!("$RS2B0T registry {}: {e}", index.display()))
    }

    // Returns the registered card, or None when the card is skipped or recorded as a failure.
    fn registered_card(
        &mut self,
        root: &Path,
        card: &script::card::RegistryCard,
    ) -> Option<JsCard> {
        let Some(path) = script_file_path(root, &card.rel_path) else {
            self.note_err(
                ScriptSource::Catalog,
                Path::new(&card.rel_path),
                &card.name,
                &format!("missing {}", card.rel_path),
                None,
            );
            return None;
        };
        let origin = match std::fs::read_to_string(&path) {
            Ok(origin) => origin,
            Err(e) => {
                self.note_err(
                    ScriptSource::Catalog,
                    &path,
                    &card.name,
                    &format!("unreadable {}: {e}", path.display()),
                    None,
                );
                return None;
            }
        };
        let checked_origin = match check_origin(&path, &origin) {
            Ok(checked) => checked,
            // A shape that is not a bot is skipped without a record.
            Err(crate::library::prepare::OriginRefusal::NotBotShape) => return None,
            Err(refusal) => {
                self.note_err(
                    ScriptSource::Catalog,
                    &path,
                    &card.name,
                    &refusal.to_string(),
                    Some(&origin),
                );
                return None;
            }
        };
        // Origin/classify only — no transpile or V8. Frontends warm
        // selected cards on WorkAdmission before Start or Transpile all.
        let sha256 = JsCache::origin_sha(origin.as_bytes());
        let unloadable =
            first_unloadable_for_card(&origin, &path).map(UnloadReason::UnsupportedImport);
        Some(JsCard {
            name: card.name.clone(),
            path,
            checked: checked_origin.checked(),
            origin,
            js: String::new(),
            kind: card.kind,
            source: ScriptSource::Catalog,
            sha256,
            description: card.description.clone(),
            category: card.category.clone(),
            tags: card.tags.clone(),
            settings_schema: card.settings_schema.clone(),
            unloadable,
        })
    }

    fn install_registered_cards(&mut self, registered_cards: Vec<JsCard>) {
        for card in registered_cards {
            self.remember_fingerprint(&card);
            self.note_card_outcome(&card);
            self.cards.retain(|existing| {
                !(existing.source == ScriptSource::Catalog && existing.name == card.name)
            });
            self.cards.push(card);
        }
    }

    pub(crate) fn resolve_catalog_settings_schema(
        &self,
        name: &str,
        card_path: &Path,
        candidate_origin: &str,
    ) -> Result<Vec<script::card::SettingDef>, String> {
        resolve_catalog_settings_schema_bounded(
            self.catalog_root.as_deref(),
            name,
            card_path,
            candidate_origin,
            MAX_PREPARATION_SOURCE_BYTES,
        )
    }
    /// Apply an already-computed catalog diff. Added cards register as
    /// unstarted; removed catalog cards are dropped from the library (running
    /// isolates keep their frozen source). Changed cards are **not** mutated
    /// here — the caller must [`JsLibrary::commit_prepared`] only after a
    /// successful prepare so a failed card keeps its old registration.
    /// One failed card does not block others.
    pub fn apply_catalog_diff(&mut self, diff: CatalogDiff) -> CatalogApplyReport {
        let mut added = 0usize;
        let mut removed = 0usize;
        let failed = diff.failed.clone();
        for failure in &failed {
            self.record_failure(failure.clone());
        }
        for name in &diff.added {
            let Some(incoming) = diff.incoming.get(name) else {
                continue;
            };
            let (Some(origin), Some(addition), Some(fingerprint)) = (
                incoming.origin.as_ref(),
                incoming.addition.as_ref(),
                diff.current_fingerprints.get(name),
            ) else {
                continue;
            };
            self.install_added_card(name, incoming, origin, addition, fingerprint);
            added += 1;
        }
        for name in &diff.removed {
            self.remove_catalog_card(name);
            removed += 1;
        }
        CatalogApplyReport {
            added,
            changed: 0,
            removed,
            failed,
        }
    }

    fn install_added_card(
        &mut self,
        name: &str,
        incoming: &CatalogIncoming,
        origin: &str,
        addition: &CatalogAddedCard,
        fingerprint: &str,
    ) {
        let card = &incoming.card;
        let path = &incoming.path;
        let key = script::identity::card_identity_key(ScriptSource::Catalog, path, name);
        self.cards.retain(|candidate| {
            !(candidate.source == ScriptSource::Catalog && candidate.name == card.name)
        });
        let js_card = JsCard {
            name: card.name.clone(),
            path: path.clone(),
            checked: addition.checked,
            origin: origin.to_string(),
            js: String::new(),
            kind: card.kind,
            source: ScriptSource::Catalog,
            sha256: addition.sha256.clone(),
            description: card.description.clone(),
            category: card.category.clone(),
            tags: card.tags.clone(),
            settings_schema: card.settings_schema.clone(),
            unloadable: addition.unloadable.clone(),
        };
        self.fingerprints
            .insert(key.clone(), fingerprint.to_string());
        if let Some(diagnostic) = js_card
            .unloadable
            .as_ref()
            .map(UnloadReason::failure_diagnostic)
        {
            self.record_failure(LoadFailure::capture_with_fingerprint(
                ScriptSource::Catalog,
                &js_card.path,
                &js_card.name,
                &diagnostic,
                fingerprint.to_string(),
            ));
        } else {
            self.clear_failure(&key);
        }
        self.cards.push(js_card);
    }

    fn remove_catalog_card(&mut self, name: &str) {
        let key = script::identity::card_identity_key(ScriptSource::Catalog, Path::new(""), name);
        self.fingerprints.remove(&key);
        self.clear_failure(&key);
        self.cards
            .retain(|c| !(c.source == ScriptSource::Catalog && c.name == *name));
    }
}
