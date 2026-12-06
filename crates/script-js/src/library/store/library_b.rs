use super::*;

impl JsLibrary {
    /// Re-read a card's origin from disk; when the SHA differs, fetch a new
    /// cached object and update that card in place. `name` is the card's
    /// identity lookup (a File card's path; a Catalog card's name), found
    /// through [`JsLibrary::get`], so two File cards with one stem stay
    /// distinct. Isolate respawn is the caller's job — the updated
    /// `js`/`sha256` are on the card when they do.
    pub fn refresh(&mut self, source: ScriptSource, name: &str) -> Result<(), String> {
        let prior = self
            .get(source, name)
            .map(|c| (c.path.clone(), c.name.clone()));
        match self.refresh_unrecorded(source, name) {
            Ok(()) => {
                if let Some(card) = self.get(source, name).cloned() {
                    self.note_card_outcome(&card);
                }
                Ok(())
            }
            Err(e) => {
                if let Some((path, card_name)) = prior {
                    let origin = std::fs::read_to_string(&path).ok();
                    self.note_err(source, &path, &card_name, &e, origin.as_deref());
                }
                Err(e)
            }
        }
    }

    pub(super) fn candidate_settings_schema(
        &self,
        card: &JsCard,
        origin: &str,
    ) -> Result<Vec<SettingDef>, String> {
        match card.source {
            ScriptSource::Catalog => {
                self.resolve_catalog_settings_schema(&card.name, &card.path, origin)
            }
            ScriptSource::File | ScriptSource::Builtin => {
                file_settings_schema(origin).map_err(|error| format!("{}: {error}", card.name))
            }
        }
    }

    pub(super) fn refresh_unrecorded(
        &mut self,
        source: ScriptSource,
        name: &str,
    ) -> Result<(), String> {
        let idx = self
            .position(source, name)
            .ok_or_else(|| format!("no card ({source:?}, {name})"))?;
        let original = self.cards[idx].clone();
        let path = original.path.clone();
        let origin = std::fs::read_to_string(&path)
            .map_err(|e| format!("refresh {}: {e}", path.display()))?;
        let compiled = compile_entry(&self.cache, &path, &origin, source)
            .map_err(|refusal| refusal.message(&original.name))?;
        let settings_schema = self.candidate_settings_schema(&original, &origin)?;
        let unloadable =
            first_unloadable_for_card(&origin, &path).map(UnloadReason::UnsupportedImport);
        let (description, category, tags) = if source == ScriptSource::Catalog {
            (original.description, original.category, original.tags)
        } else {
            (String::new(), String::new(), Vec::new())
        };
        let checked = compiled.checked();
        let card = &mut self.cards[idx];
        card.path = path;
        card.checked = checked;
        card.origin = origin;
        card.js = compiled.cached.js;
        card.kind = shape_to_kind(checked.shape());
        card.sha256 = compiled.cached.sha256;
        card.unloadable = unloadable;
        card.description = description;
        card.category = category;
        card.tags = tags;
        card.settings_schema = settings_schema;
        let snap = card.clone();
        self.remember_fingerprint(&snap);
        Ok(())
    }

    /// The card registered under `(source, name)`, if any. A File card
    /// matches its stored path first, then its stem (legacy lookup); other
    /// sources match by name.
    pub fn get(&self, source: ScriptSource, name: &str) -> Option<&JsCard> {
        self.position(source, name).map(|idx| &self.cards[idx])
    }

    pub(super) fn position(&self, source: ScriptSource, name: &str) -> Option<usize> {
        if source != ScriptSource::File {
            return self.position_by_name(source, name);
        }
        self.cards
            .iter()
            .position(|c| c.source == source && script::identity::paths_match(name, &c.path))
            .or_else(|| self.position_by_name(source, name))
    }

    fn position_by_name(&self, source: ScriptSource, name: &str) -> Option<usize> {
        self.cards
            .iter()
            .position(|c| c.source == source && c.name == name)
    }

    /// First card with `name`. Prefer [`JsLibrary::get`] when `(source, name)`
    /// is known — the same stem may exist as both catalog and file cards.
    pub fn find_name(&self, name: &str) -> Option<&JsCard> {
        self.cards.iter().find(|c| c.name == name)
    }

    /// Persist ordered file references through the host's component store.
    /// Errors propagate so a load that cannot persist is reported instead of
    /// silently lost.
    pub fn persist(&self) -> Result<(), String> {
        self.persist_file_cards(&self.cards)
    }

    pub(super) fn persist_file_cards(&self, cards: &[JsCard]) -> Result<(), String> {
        self.ensure_file_references_loaded()?;
        let mut state = self.file_references.lock();
        let Some(expected) = state.version else {
            return Err(state
                .refusal
                .clone()
                .unwrap_or_else(|| "catalogue file cards are unavailable".into()));
        };
        let (next, rows) = merge_file_card_references(&state.references, cards);
        let version = self
            .references
            .save_file_cards(expected, rows)
            .map_err(|error| format!("catalogue file cards: {error}"))?;
        state.version = Some(version);
        state.references = next;
        state.refusal = None;
        Ok(())
    }

    /// The SHA cache backing this library (Start sibling resolve).
    pub fn cache(&self) -> &JsCache {
        &self.cache
    }

    pub(super) fn remember_fingerprint(&mut self, card: &JsCard) {
        let fp = raw_content_fingerprint(&card.path, &card.origin);
        self.fingerprints.insert(card.identity_key(), fp);
    }

    pub fn stored_fingerprint(&self, key: &str) -> Option<&str> {
        self.fingerprints.get(key).map(String::as_str)
    }

    /// Hash raw entry + supported sibling bytes. No transpile.
    pub fn disk_fingerprint(&self, source: ScriptSource, name: &str) -> Result<String, String> {
        let card = self
            .get(source, name)
            .ok_or_else(|| format!("no card ({source:?}, {name})"))?;
        let origin = match std::fs::read_to_string(&card.path) {
            Ok(text) => text,
            Err(e) => {
                return Err(format!("missing {}: {e}", card.path.display()));
            }
        };
        Ok(raw_content_fingerprint(&card.path, &origin))
    }

    /// Compare stored fingerprint to current disk bytes. Unchanged means
    /// skip transpile/reload.
    pub fn raw_source_changed(&self, source: ScriptSource, name: &str) -> Result<bool, String> {
        let key = self
            .get(source, name)
            .map(|c| c.identity_key())
            .ok_or_else(|| format!("no card ({source:?}, {name})"))?;
        let now = self.disk_fingerprint(source, name)?;
        Ok(self.fingerprints.get(&key).map(String::as_str) != Some(now.as_str()))
    }

    /// Capture only the immutable metadata needed to prepare one candidate.
    /// The source, siblings, cache output and the rest of the library are not
    /// copied; disk work begins only when the snapshot runs on WorkAdmission.
    pub fn card_preparation_snapshot(
        &self,
        source: ScriptSource,
        name: &str,
        confirmation_fingerprint: Option<String>,
    ) -> Result<CardPreparationSnapshot, String> {
        let card = self
            .get(source, name)
            .ok_or_else(|| format!("no card ({source:?}, {name})"))?;
        let identity_key = card.identity_key();
        let snapshot = CardPreparationSnapshot {
            template: CardPreparationTemplate::from_card(card),
            cache_root: self.cache.root().to_path_buf(),
            catalog_root: self.catalog_root.clone(),
            stored_fingerprint: self.fingerprints.get(&identity_key).cloned(),
            confirmation_fingerprint,
            catalog_settings_schema: None,
            allow_unloadable: false,
            source_limit_override: None,
            force_prepare: false,
        };
        snapshot.source_limit()?;
        Ok(snapshot)
    }

    /// Retain a worker-side validation failure against the exact bytes that
    /// were validated.
    pub fn record_prepared_failure(&mut self, prepared: &PreparedCard, diagnostic: &str) {
        let mut failure = LoadFailure::capture_with_fingerprint(
            prepared.card.source,
            &prepared.card.path,
            &prepared.card.name,
            diagnostic,
            prepared.fingerprint.clone(),
        );
        // Validation batches are the typed runtime boundary; diagnostic
        // wording does not decide whether this was a transpile failure.
        failure.stage = LoadStage::RuntimeLoad;
        self.record_failure(failure);
    }

    pub fn commit_prepared(&mut self, prepared: PreparedCard) -> Result<JsCard, String> {
        self.commit_prepared_with_failure_policy(prepared, true)
    }

    /// Keep the prior runtime diagnostic visible until the newly prepared
    /// Start actually reaches Ready; preparation alone does not prove it runs.
    pub fn commit_prepared_for_start(&mut self, prepared: PreparedCard) -> Result<JsCard, String> {
        self.commit_prepared_with_failure_policy(prepared, false)
    }
    /// Commit a prepared card in memory without blocking store I/O. Frame
    /// callers pair this with non-blocking file-card persistence when the card
    /// has [`ScriptSource::File`].
    pub fn commit_prepared_in_memory(
        &mut self,
        prepared: PreparedCard,
        clear_failure: bool,
    ) -> JsCard {
        let key = prepared.card.identity_key();
        if let Some(idx) = self.cards.iter().position(|c| c.identity_key() == key) {
            self.cards[idx] = prepared.card.clone();
        } else {
            self.cards.push(prepared.card.clone());
        }
        self.fingerprints
            .insert(key.clone(), prepared.fingerprint.clone());
        if clear_failure {
            self.clear_failure(&key);
        }
        prepared.card
    }

    pub(super) fn commit_prepared_with_failure_policy(
        &mut self,
        prepared: PreparedCard,
        clear_failure: bool,
    ) -> Result<JsCard, String> {
        let key = prepared.card.identity_key();
        let mut next_cards = self.cards.clone();
        if let Some(idx) = next_cards.iter().position(|c| c.identity_key() == key) {
            next_cards[idx] = prepared.card.clone();
        } else {
            next_cards.push(prepared.card.clone());
        }
        if prepared.card.source == ScriptSource::File {
            self.persist_file_cards(&next_cards)?;
        }
        self.cards = next_cards;
        self.fingerprints
            .insert(key.clone(), prepared.fingerprint.clone());
        if clear_failure {
            self.clear_failure(&key);
        }
        Ok(prepared.card)
    }

    /// True when this card already holds transpiled JS (isolate-ready).
    pub fn js_is_ready(&self, source: ScriptSource, name: &str) -> bool {
        self.get(source, name).is_some_and(|c| !c.js.is_empty())
    }

    /// Catalog/file cards whose origin is not in the SHA cache yet.
    /// Cache hits are omitted — they are a disk read, not a transpile.
    pub fn cards_needing_transpile(&self) -> Vec<(ScriptSource, String)> {
        self.cards
            .iter()
            .filter(|c| {
                c.js.is_empty()
                    && !self
                        .cache
                        .is_cached(CacheRole::Entry, &c.path, c.origin.as_bytes())
            })
            .map(|c| (c.source, c.identity_id()))
            .collect()
    }

    /// Fill `card.js` from the SHA cache (transpile on miss). Idempotent
    /// when already ready. Does not spawn V8 — that is Start.
    pub fn ensure_js(&mut self, source: ScriptSource, name: &str) -> Result<(), String> {
        if self.js_is_ready(source, name) {
            return Ok(());
        }
        self.refresh(source, name)
    }
}
