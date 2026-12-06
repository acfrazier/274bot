use super::*;

impl JsLibrary {
    pub fn new(references: Arc<dyn CatalogueReferenceStore>) -> Self {
        Self::with_cache(references, default_js_cache_root())
    }

    /// Like [`JsLibrary::new`] but with an explicit JS cache root (tests
    /// must use a temp dir, never the operator's `~/.274bot`).
    pub fn with_cache(references: Arc<dyn CatalogueReferenceStore>, cache_root: PathBuf) -> Self {
        JsLibrary {
            references,
            file_references: Mutex::new(FileCardState::default()),
            cache: JsCache::new(cache_root),
            cards: Vec::new(),
            catalog_root: None,
            fingerprints: HashMap::new(),
            failures: HashMap::new(),
        }
    }

    pub fn references(&self) -> &Arc<dyn CatalogueReferenceStore> {
        &self.references
    }

    /// Persist an explicitly selected catalog root. A failed component read
    /// can be superseded by this explicit root command; it cannot authorize
    /// loading or saving another component.
    /// Return the absolute path that was committed.
    pub fn persist_catalog_root(&self, root: &Path) -> Result<PathBuf, String> {
        let root = canonical_catalog_root(root)?;
        let expected = match self.references.saved_root() {
            Ok(component) => Some(component.version),
            Err(CatalogueReferenceError::LegacySourceRefused { .. }) => None,
            Err(error) => return Err(format!("rs2b0t-path: {error}")),
        };
        self.references
            .save_root(expected, Some(root.clone()))
            .map(|_| root)
            .map_err(|error| format!("rs2b0t-path: {error}"))
    }

    /// Plan a non-blocking file-card save against the currently hydrated version.
    pub fn plan_file_cards_save(&self) -> FileCardsSavePlan {
        let state = self.file_references.lock();
        let Some(expected) = state.version else {
            return FileCardsSavePlan::NeedsHydration;
        };
        let (next, rows) = merge_file_card_references(&state.references, &self.cards);
        FileCardsSavePlan::Ready(PlannedFileCardsSave {
            expected,
            next,
            rows,
        })
    }

    /// Queue a non-blocking save for a planned file-card reference update.
    pub fn submit_file_cards_save(
        &self,
        plan: &PlannedFileCardsSave,
    ) -> PendingCatalogueOp<StoreVersion> {
        self.references
            .submit_save_file_cards(plan.expected, Arc::clone(&plan.rows))
    }

    /// Apply a settled non-blocking file-card hydration result.
    pub fn apply_hydrated_file_references(
        &self,
        component: CatalogueComponent<Arc<[FileCardReference]>>,
    ) {
        let mut state = self.file_references.lock();
        state.version = Some(component.version);
        state.references = component
            .value
            .iter()
            .cloned()
            .map(|reference| StoredFileCardReference {
                reference,
                resolved: false,
            })
            .collect();
        state.refusal = None;
    }

    /// Record a failed non-blocking file-card hydration without advancing version.
    pub fn record_file_references_error(&self, error: &CatalogueReferenceError) -> String {
        let refusal = format!("catalogue file cards: {error}");
        let mut state = self.file_references.lock();
        state.version = None;
        state.refusal = Some(refusal.clone());
        refusal
    }

    /// Advance the durable file-card version and rows only after durable commit.
    pub fn apply_saved_file_references(&self, version: StoreVersion, plan: PlannedFileCardsSave) {
        let mut state = self.file_references.lock();
        state.version = Some(version);
        state.references = plan.next;
        state.refusal = None;
    }

    pub(super) fn refresh_file_references_locked(
        &self,
        state: &mut FileCardState,
    ) -> Result<(), String> {
        match self.references.file_cards() {
            Ok(component) => {
                state.version = Some(component.version);
                state.references = component
                    .value
                    .iter()
                    .cloned()
                    .map(|reference| StoredFileCardReference {
                        reference,
                        resolved: false,
                    })
                    .collect();
                state.refusal = None;
                Ok(())
            }
            Err(error) => {
                let refusal = format!("catalogue file cards: {error}");
                state.version = None;
                state.refusal = Some(refusal.clone());
                Err(refusal)
            }
        }
    }

    pub(super) fn refresh_file_references(&self) -> Result<Vec<StoredFileCardReference>, String> {
        let mut state = self.file_references.lock();
        self.refresh_file_references_locked(&mut state)?;
        Ok(state.references.clone())
    }

    pub(super) fn ensure_file_references_loaded(&self) -> Result<(), String> {
        let mut state = self.file_references.lock();
        if state.version.is_some() {
            return Ok(());
        }
        self.refresh_file_references_locked(&mut state)
    }

    pub(super) fn mark_file_reference_resolved(&self, index: usize) {
        if let Some(reference) = self.file_references.lock().references.get_mut(index) {
            reference.resolved = true;
        }
    }

    /// Read ordered file references from the host store, then re-read and
    /// classify each source. A missing file remains referenced but is omitted
    /// quietly; refused paths and sources retain inspectable diagnostics.
    pub fn restore(&mut self) -> Result<(), String> {
        let entries = self.refresh_file_references()?;
        self.cards.clear();
        for (index, stored) in entries.iter().enumerate() {
            if let Some(card) = self.restored_card(stored) {
                self.cards.push(card);
                self.mark_file_reference_resolved(index);
                if let Some(last) = self.cards.last().cloned() {
                    self.remember_fingerprint(&last);
                }
            }
        }
        Ok(())
    }

    fn restored_card(&mut self, stored: &StoredFileCardReference) -> Option<JsCard> {
        let entry = &stored.reference;
        let (path, origin) = self.read_restorable_source(&entry.path, &entry.name)?;
        if is_reserved(&entry.name) {
            return None;
        }
        let compiled = match compile_entry(&self.cache, &path, &origin, ScriptSource::File) {
            Ok(compiled) => compiled,
            Err(refusal) => {
                // A shape that is not a bot stays silently unrestored, as
                // before; a refused declaration names its migration.
                if refusal.is_declaration() {
                    self.note_err(
                        ScriptSource::File,
                        &path,
                        &entry.name,
                        &refusal.message(&entry.name),
                        Some(&origin),
                    );
                }
                return None;
            }
        };
        let settings_schema = match file_settings_schema(&origin) {
            Ok(schema) => schema,
            Err(reason) => {
                self.note_err(
                    ScriptSource::File,
                    &path,
                    &entry.name,
                    &reason,
                    Some(&origin),
                );
                return None;
            }
        };
        let unloadable =
            first_unloadable_for_card(&origin, &path).map(UnloadReason::UnsupportedImport);
        let checked = compiled.checked();
        Some(JsCard {
            name: entry.name.clone(),
            path,
            checked,
            origin,
            js: compiled.cached.js,
            kind: shape_to_kind(checked.shape()),
            source: ScriptSource::File,
            sha256: compiled.cached.sha256,
            description: String::new(),
            category: String::new(),
            tags: Vec::new(),
            settings_schema,
            unloadable,
        })
    }

    fn read_restorable_source(
        &mut self,
        stored_path: &str,
        name: &str,
    ) -> Option<(PathBuf, String)> {
        let path = match restorable_path(stored_path) {
            Ok(path) => path,
            Err(reason) => {
                let diagnostic = format!("not restored: {reason}");
                self.note_err(
                    ScriptSource::File,
                    Path::new(stored_path),
                    name,
                    &diagnostic,
                    None,
                );
                return None;
            }
        };
        let origin = match read_stored_source(&path) {
            StoredSource::Text(origin) => origin,
            StoredSource::Gone => return None,
            StoredSource::Refused(reason) => {
                let diagnostic = format!("not restored: {reason}");
                self.note_err(ScriptSource::File, &path, name, &diagnostic, None);
                return None;
            }
        };
        Some((path, origin))
    }

    /// Register a JS bot from a filesystem path. Reads the origin, checks its
    /// manifest or compat shape, caches the execution JS under
    /// `~/.274bot/js-cache`, and reads the picker schema from the manifest
    /// (or the compat `export const SETTINGS`). V8 only runs on
    /// Start. Loading the same file path replaces its previous card;
    /// different paths remain distinct even when their file stems match.
    pub fn load(&mut self, path: &Path) -> Result<JsCard, String> {
        // Stored absolute and `..`-free, so a later restore means the same file
        // wherever the host is started from.
        let path = absolute_clean(path).map_err(|e| format!("load {}: {e}", path.display()))?;
        let path = path.as_path();
        if let Err(error) = self.ensure_file_references_loaded() {
            let name = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("");
            self.note_err(ScriptSource::File, path, name, &error, None);
            return Err(error);
        }
        self.load_cleaned(path, true)
    }

    /// Load a local JS/TS file into memory without performing blocking store
    /// persistence. Callers on frame/UI threads follow this with non-blocking
    /// file-card persistence.
    pub fn load_in_memory(&mut self, path: &Path) -> Result<JsCard, String> {
        let path = absolute_clean(path).map_err(|e| format!("load {}: {e}", path.display()))?;
        self.load_cleaned(path.as_path(), false)
    }

    pub(super) fn load_cleaned(&mut self, path: &Path, persist: bool) -> Result<JsCard, String> {
        match self.load_unrecorded(path, persist) {
            Ok(card) => {
                self.note_card_outcome(&card);
                Ok(card)
            }
            Err(e) => {
                let name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                let origin = std::fs::read_to_string(path).ok();
                self.note_err(ScriptSource::File, path, &name, &e, origin.as_deref());
                Err(e)
            }
        }
    }

    pub(super) fn load_unrecorded(&mut self, path: &Path, persist: bool) -> Result<JsCard, String> {
        let origin =
            std::fs::read_to_string(path).map_err(|e| format!("load {}: {e}", path.display()))?;
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("load {}: no file stem", path.display()))?
            .to_string();
        if is_reserved(&name) {
            return Err(format!("reserved: {name}"));
        }
        let card = self.build_unrecorded_card(path, origin, name)?;
        let new_cards = self.cards_with_file_card(&card);
        if persist {
            self.persist_file_cards(&new_cards)?;
        }
        self.cards = new_cards;
        self.remember_fingerprint(&card);
        Ok(card)
    }

    fn build_unrecorded_card(
        &self,
        path: &Path,
        origin: String,
        name: String,
    ) -> Result<JsCard, String> {
        let compiled = compile_entry(&self.cache, path, &origin, ScriptSource::File)
            .map_err(|refusal| refusal.message(&name))?;
        let settings_schema = file_settings_schema(&origin).map_err(|e| format!("{name}: {e}"))?;
        let unloadable =
            first_unloadable_for_card(&origin, path).map(UnloadReason::UnsupportedImport);
        let checked = compiled.checked();
        Ok(JsCard {
            name,
            path: path.to_path_buf(),
            checked,
            origin,
            js: compiled.cached.js,
            kind: shape_to_kind(checked.shape()),
            source: ScriptSource::File,
            sha256: compiled.cached.sha256,
            description: String::new(),
            category: String::new(),
            tags: Vec::new(),
            settings_schema,
            unloadable,
        })
    }

    fn cards_with_file_card(&self, card: &JsCard) -> Vec<JsCard> {
        self.cards
            .iter()
            .filter(|c| {
                !(c.source == ScriptSource::File
                    && script::identity::paths_match(&card.path.to_string_lossy(), &c.path))
            })
            .cloned()
            .chain(std::iter::once(card.clone()))
            .collect()
    }

    /// All registered cards, in load order (a re-load moves the card to
    /// the back; the picker shows them after the compiled ids).
    pub fn cards(&self) -> &[JsCard] {
        &self.cards
    }

    pub fn load_failures(&self) -> Vec<&LoadFailure> {
        let mut rows: Vec<&LoadFailure> = self.failures.values().collect();
        rows.sort_by(|a, b| Self::compare_load_failures(a, b));
        rows
    }

    fn compare_load_failures(a: &LoadFailure, b: &LoadFailure) -> std::cmp::Ordering {
        a.name
            .cmp(&b.name)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.identity_key.cmp(&b.identity_key))
    }

    /// How many load failures are recorded.
    pub fn load_failure_count(&self) -> usize {
        self.failures.len()
    }

    pub fn load_failure(&self, identity_key: &str) -> Option<&LoadFailure> {
        self.failures.get(identity_key)
    }

    pub fn named_failure_output(&self) -> String {
        format_load_failures(self.load_failures())
    }

    pub fn record_failure(&mut self, failure: LoadFailure) {
        self.failures.insert(failure.identity_key.clone(), failure);
    }

    /// Retain an initial runtime failure against the exact attempted card bytes.
    /// Refusals leave prior diagnostics untouched; success clears this identity.
    pub fn record_start_result(
        &mut self,
        card: &JsCard,
        result: Result<(), script::StartLoadError>,
    ) -> Result<(), String> {
        match result {
            Ok(()) => {
                self.clear_failure(&card.identity_key());
                Ok(())
            }
            Err(
                script::StartLoadError::RuntimeLoad(diagnostic)
                | script::StartLoadError::Surface(script::surface::SurfaceError::Spawn(diagnostic)),
            ) => {
                let user_diagnostic = missing_compat_api_export(card.source, &diagnostic)
                    .map(|export| {
                        format!(
                            "This script imports compatibility API member '{export}', which this build does not provide."
                        )
                    })
                    .unwrap_or_else(|| diagnostic.clone());
                let mut failure = LoadFailure::capture(
                    card.source,
                    &card.path,
                    &card.name,
                    &diagnostic,
                    Some(&card.origin),
                );
                // The typed spawn boundary, not diagnostic text, owns the stage.
                failure.stage = LoadStage::RuntimeLoad;
                self.record_failure(failure);
                Err(user_diagnostic)
            }
            Err(
                script::StartLoadError::Waiting(diagnostic)
                | script::StartLoadError::Refused(diagnostic)
                | script::StartLoadError::NoLoadouts(diagnostic),
            ) => Err(diagnostic),
            Err(script::StartLoadError::SettingValue(error)) => Err(error.to_string()),
            Err(script::StartLoadError::Surface(error)) => Err(error.to_string()),
        }
    }

    pub fn clear_failure(&mut self, identity_key: &str) {
        self.failures.remove(identity_key);
    }

    pub(super) fn note_err(
        &mut self,
        source: ScriptSource,
        path: &Path,
        name: &str,
        diagnostic: &str,
        origin: Option<&str>,
    ) {
        self.record_failure(LoadFailure::capture(source, path, name, diagnostic, origin));
    }

    pub(super) fn note_card_outcome(&mut self, card: &JsCard) {
        match card
            .unloadable
            .as_ref()
            .map(UnloadReason::failure_diagnostic)
        {
            Some(diagnostic) => {
                self.record_failure(LoadFailure::capture(
                    card.source,
                    &card.path,
                    &card.name,
                    &diagnostic,
                    Some(card.origin.as_str()),
                ));
            }
            None => self.clear_failure(&card.identity_key()),
        }
    }
}
