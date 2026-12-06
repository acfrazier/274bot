use super::*;

/// A reload candidate computed from one immutable card snapshot. `Unchanged`
/// skips V8; `Confirmed` means the warned fingerprint is still exact.

#[derive(Debug)]
pub enum CardPreparationOutcome {
    Unchanged,
    Confirmed,
    Prepared(PreparedCard),
    /// The card could not be prepared.
    Failed {
        error: String,
        failure: LoadFailure,
    },
}

// `Clone` is needed: `catalog.rs` clones the retained template out of the
// snapshot map once per card it prepares (`existing.get(&name).cloned()`).

#[derive(Debug, Clone)]
pub(super) struct CardPreparationTemplate {
    pub(super) name: String,
    pub(super) path: PathBuf,
    pub(super) source: ScriptSource,
    pub(super) description: String,
    pub(super) category: String,
    pub(super) tags: Vec<String>,
    pub(super) settings_schema: Vec<SettingDef>,
    pub(super) unloadable: Option<UnloadReason>,
}

impl CardPreparationTemplate {
    pub(super) fn from_card(card: &JsCard) -> Self {
        Self {
            name: card.name.clone(),
            path: card.path.clone(),
            source: card.source,
            description: card.description.clone(),
            category: card.category.clone(),
            tags: card.tags.clone(),
            settings_schema: card.settings_schema.clone(),
            unloadable: card.unloadable.clone(),
        }
    }

    pub(super) fn from_registry_card(card: &script::card::RegistryCard, path: PathBuf) -> Self {
        Self {
            name: card.name.clone(),
            path,
            source: ScriptSource::Catalog,
            description: card.description.clone(),
            category: card.category.clone(),
            tags: card.tags.clone(),
            settings_schema: card.settings_schema.clone(),
            unloadable: None,
        }
    }

    pub(super) fn retained_bytes(&self) -> Option<usize> {
        let mut bytes = std::mem::size_of::<Self>();
        add_capacity(&mut bytes, self.name.capacity())?;
        add_capacity(&mut bytes, self.path.as_os_str().len())?;
        add_capacity(&mut bytes, self.description.capacity())?;
        add_capacity(&mut bytes, self.category.capacity())?;
        add_capacity(
            &mut bytes,
            self.tags
                .capacity()
                .checked_mul(std::mem::size_of::<String>())?,
        )?;
        for tag in &self.tags {
            add_capacity(&mut bytes, tag.capacity())?;
        }
        if let Some(unloadable) = &self.unloadable {
            add_capacity(&mut bytes, unloadable.retained_bytes())?;
        }
        add_schema_bytes(
            &mut bytes,
            &self.settings_schema,
            self.settings_schema.capacity(),
        )?;
        Some(bytes)
    }

    pub(super) fn build(
        &self,
        origin: String,
        compiled: CompiledEntry,
        settings_schema: Vec<SettingDef>,
        unloadable: Option<UnloadReason>,
    ) -> JsCard {
        let checked = compiled.checked();
        // Catalog metadata comes from the registry; a File card leaves
        // picker metadata empty.
        let (description, category, tags) = if self.source == ScriptSource::Catalog {
            (
                self.description.clone(),
                self.category.clone(),
                self.tags.clone(),
            )
        } else {
            (String::new(), String::new(), Vec::new())
        };
        JsCard {
            name: self.name.clone(),
            path: self.path.clone(),
            checked,
            origin,
            js: compiled.cached.js,
            kind: shape_to_kind(checked.shape()),
            source: self.source,
            sha256: compiled.cached.sha256,
            description,
            category,
            tags,
            settings_schema,
            unloadable,
        }
    }
}

/// The only retained library state in a card preparation job: one card's
/// metadata, its cache root, registry root and generation-baseline hashes.
/// Source text and compiled JS are deliberately not cloned from the library.

#[derive(Debug)]
pub struct CardPreparationSnapshot {
    pub(super) template: CardPreparationTemplate,
    pub(super) cache_root: PathBuf,
    pub(super) catalog_root: Option<PathBuf>,
    pub(super) stored_fingerprint: Option<String>,
    pub(super) confirmation_fingerprint: Option<String>,
    pub(super) catalog_settings_schema: Option<Vec<SettingDef>>,
    pub(super) source_limit_override: Option<usize>,
    pub(super) force_prepare: bool,
    pub(super) allow_unloadable: bool,
}

impl CardPreparationSnapshot {
    /// Maximum charged bytes for this bounded card job.
    pub const fn input_bytes(&self) -> usize {
        MAX_PREPARATION_SOURCE_BYTES
    }

    pub const fn scratch_bytes(&self) -> usize {
        16 * 1024 * 1024
    }

    pub const fn result_bytes(&self) -> usize {
        MAX_PREPARATION_RESULT_BYTES
    }

    /// Prepare even when the stored source fingerprint matches.
    ///
    /// This is used to warm a card that was registered without transpiling;
    /// the bounded input, scratch, and result charges do not change.
    pub fn force_prepare(mut self) -> Self {
        self.force_prepare = true;
        self
    }

    /// Fingerprint captured with the library card before the worker read.
    /// A consumer checks this against the current library before publication.
    pub fn stored_fingerprint(&self) -> Option<&str> {
        self.stored_fingerprint.as_deref()
    }

    /// Check the card identity captured before preparation without copying
    /// its (potentially 8 MiB) source text back onto the UI thread.
    pub fn matches_card(&self, card: &JsCard) -> bool {
        self.template.source == card.source
            && self.template.name == card.name
            && self.template.path == card.path
    }

    /// Warm display/cache output even for an unavailable catalogue card.
    /// The prepared card retains its unloadable reason; Start still refuses it.
    pub fn cache_even_if_unloadable(mut self) -> Self {
        self.allow_unloadable = true;
        self
    }

    /// Source + siblings share the worker's 8 MiB input charge with the
    /// immutable metadata snapshot.
    pub fn source_limit(&self) -> Result<usize, String> {
        let retained = self.retained_snapshot_bytes()?;
        let remaining = MAX_PREPARATION_SOURCE_BYTES
            .checked_sub(retained)
            .filter(|remaining| *remaining > 0)
            .ok_or_else(|| "card metadata exceeds the 8 MiB preparation bound".to_string())?;
        Ok(self
            .source_limit_override
            .map_or(remaining, |limit| remaining.min(limit)))
    }

    // Bytes the immutable snapshot retains; the source and siblings share what remains.
    fn retained_snapshot_bytes(&self) -> Result<usize, String> {
        let mut retained = self
            .template
            .retained_bytes()
            .ok_or_else(|| "card preparation snapshot is too large".to_string())?;
        add_capacity(&mut retained, self.cache_root.as_os_str().len())
            .ok_or_else(|| "card preparation snapshot is too large".to_string())?;
        if let Some(root) = &self.catalog_root {
            add_capacity(&mut retained, root.as_os_str().len())
                .ok_or_else(|| "card preparation snapshot is too large".to_string())?;
        }
        if let Some(fingerprint) = &self.stored_fingerprint {
            add_capacity(&mut retained, fingerprint.capacity())
                .ok_or_else(|| "card preparation snapshot is too large".to_string())?;
        }
        if let Some(fingerprint) = &self.confirmation_fingerprint {
            add_capacity(&mut retained, fingerprint.capacity())
                .ok_or_else(|| "card preparation snapshot is too large".to_string())?;
        }
        if let Some(schema) = &self.catalog_settings_schema {
            add_schema_bytes(&mut retained, schema, schema.capacity())
                .ok_or_else(|| "catalog settings snapshot is too large".to_string())?;
        }
        Ok(retained)
    }

    /// Read and fingerprint on the worker; only changed candidates transpile.
    pub fn prepare(&self) -> Result<CardPreparationOutcome, String> {
        let source_limit = match self.source_limit() {
            Ok(limit) => limit,
            Err(error) => {
                return Ok(self.failed_outcome(error, None, MAX_PREPARATION_SOURCE_BYTES));
            }
        };
        let origin = match self.read_origin(source_limit) {
            Ok(origin) => origin,
            Err(error) => {
                return Ok(self.failed_outcome(error, None, source_limit));
            }
        };
        let fingerprint =
            match raw_content_fingerprint_bounded(&self.template.path, &origin, source_limit) {
                Ok(fingerprint) => fingerprint,
                Err(error) => {
                    return Ok(self.failed_outcome(error, Some(&origin), source_limit));
                }
            };
        if self.confirmation_fingerprint.as_deref() == Some(fingerprint.as_str()) {
            return Ok(CardPreparationOutcome::Confirmed);
        }
        if !self.force_prepare && self.stored_fingerprint.as_deref() == Some(fingerprint.as_str()) {
            return Ok(CardPreparationOutcome::Unchanged);
        }
        match self.prepare_candidate(origin, source_limit) {
            Ok(prepared) => Ok(CardPreparationOutcome::Prepared(prepared)),
            Err((error, origin)) => Ok(self.failed_outcome(error, Some(&origin), source_limit)),
        }
    }

    pub(super) fn failed_outcome(
        &self,
        error: String,
        origin: Option<&str>,
        source_limit: usize,
    ) -> CardPreparationOutcome {
        let failure = if let Some(origin) = origin {
            LoadFailure::capture_bounded(
                self.template.source,
                &self.template.path,
                &self.template.name,
                &error,
                origin,
                source_limit,
            )
        } else {
            LoadFailure::capture(
                self.template.source,
                &self.template.path,
                &self.template.name,
                &error,
                None,
            )
        };
        CardPreparationOutcome::Failed { error, failure }
    }

    pub(super) fn read_origin(&self, source_limit: usize) -> Result<String, String> {
        let limit = source_limit.min(MAX_SOURCE_BYTES as usize) as u64;
        vault::read_regular_file(&self.template.path, limit)
            .map_err(|error| format!("missing {}: {error}", self.template.path.display()))
    }

    pub(super) fn prepare_candidate(
        &self,
        origin: String,
        source_limit: usize,
    ) -> Result<PreparedCard, (String, String)> {
        let prepared = self.prepare_candidate_inner(&origin, source_limit);
        match prepared {
            Ok(prepared) => Ok(prepared),
            Err(error) => Err((error, origin)),
        }
    }

    fn candidate_settings_schema(
        &self,
        origin: &str,
        source_limit: usize,
    ) -> Result<Vec<script::card::SettingDef>, String> {
        if let Some(schema) = &self.catalog_settings_schema {
            return Ok(schema.clone());
        }
        match self.template.source {
            ScriptSource::Catalog => catalog::resolve_catalog_settings_schema_bounded(
                self.catalog_root.as_deref(),
                &self.template.name,
                &self.template.path,
                origin,
                source_limit,
            ),
            ScriptSource::File | ScriptSource::Builtin => file_settings_schema(origin)
                .map_err(|error| format!("{}: {error}", self.template.name)),
        }
    }

    // Refuses a cached object larger than the result limit before it is read.
    fn ensure_cached_object_fits(&self, cache: &JsCache, origin: &str) -> Result<(), String> {
        let object = cache.object_path(
            CacheRole::Entry,
            &self.template.path,
            &JsCache::origin_sha(origin.as_bytes()),
        );
        if std::fs::metadata(&object)
            .is_ok_and(|metadata| metadata.len() > MAX_PREPARATION_RESULT_BYTES as u64)
        {
            return Err("cached JavaScript exceeds the 16 MiB result limit".into());
        }
        Ok(())
    }

    fn candidate_result_bytes(&self, origin: &str, js_capacity: usize) -> Result<usize, String> {
        let mut result_bytes = self
            .template
            .retained_bytes()
            .and_then(|bytes| bytes.checked_add(origin.len()))
            .and_then(|bytes| bytes.checked_add(js_capacity))
            .ok_or_else(|| "prepared card exceeds the 16 MiB result limit".to_string())?;
        if let Some(schema) = &self.catalog_settings_schema {
            add_schema_bytes(&mut result_bytes, schema, schema.capacity())
                .ok_or_else(|| "prepared card exceeds the 16 MiB result limit".to_string())?;
        }
        Ok(result_bytes)
    }

    fn candidate_unloadable(
        &self,
        origin: &str,
        source_limit: usize,
    ) -> Result<Option<UnloadReason>, String> {
        let first_unloadable =
            first_unloadable_for_card_bounded(origin, &self.template.path, source_limit)?;
        let unloadable = first_unloadable.map(UnloadReason::UnsupportedImport);
        if !self.allow_unloadable {
            if let Some(reason) = &unloadable {
                return Err(reason.failure_diagnostic());
            }
        }
        Ok(unloadable)
    }

    pub(super) fn prepare_candidate_inner(
        &self,
        origin: &str,
        source_limit: usize,
    ) -> Result<PreparedCard, String> {
        let checked = check_origin(&self.template.path, origin)
            .map_err(|refusal| EntryRefusal::Origin(refusal).message(&self.template.name))?;
        let settings_schema = self.candidate_settings_schema(origin, source_limit)?;
        let cache = JsCache::new(self.cache_root.clone());
        let meta = cache_meta(checked.checked(), self.template.source);
        self.ensure_cached_object_fits(&cache, origin)?;
        let cached = cache
            .get_or_compile(
                CacheRole::Entry,
                &self.template.path,
                origin,
                checked.execution(origin),
                meta.clone(),
            )
            .map_err(|error| format!("{}: {error}", self.template.name))?;
        let mut result_bytes = self.candidate_result_bytes(origin, cached.js.capacity())?;
        if result_bytes > MAX_PREPARATION_RESULT_BYTES {
            return Err("prepared card exceeds the 16 MiB result limit".into());
        }
        let unloadable = self.candidate_unloadable(origin, source_limit)?;
        let siblings = resolve_sibling_modules_bounded(
            &self.template.path,
            origin,
            &cache,
            meta,
            result_bytes,
            source_limit,
        )?;
        let fingerprint =
            raw_content_fingerprint_bounded(&self.template.path, origin, source_limit)?;
        result_bytes = result_bytes
            .checked_add(fingerprint.capacity())
            .ok_or_else(|| "prepared card exceeds the 16 MiB result limit".to_string())?;
        if result_bytes > MAX_PREPARATION_RESULT_BYTES {
            return Err("prepared card exceeds the 16 MiB result limit".into());
        }
        let card = self.template.build(
            origin.to_string(),
            CompiledEntry {
                origin: checked,
                cached,
            },
            settings_schema,
            unloadable,
        );
        Ok(PreparedCard {
            card,
            siblings,
            fingerprint,
        })
    }

    /// Submit this captured card through one bounded preparation stage per
    /// worker dispatch, without cloning its retained source or card metadata.
    pub fn cooperative_prepare(
        self: std::sync::Arc<Self>,
    ) -> impl FnMut(
        &mut api::selected::FamilyPreparation,
    ) -> script::preparation::CooperativePreparationStep<
        Result<CardPreparationOutcome, String>,
    > + Send
           + 'static {
        let mut work = CardPreparationTask::new_shared(self);
        let mut completed = 0_u32;
        move |_| {
            completed = completed.saturating_add(1);
            match work.step() {
                Ok(None) => script::preparation::CooperativePreparationStep::Continue {
                    completed,
                    total: None,
                },
                Ok(Some(outcome)) => script::preparation::CooperativePreparationStep::Complete {
                    output: Ok(outcome),
                    completed,
                    total: Some(completed),
                },
                Err(error) => script::preparation::CooperativePreparationStep::Complete {
                    output: Err(error),
                    completed,
                    total: Some(completed),
                },
            }
        }
    }

    /// Begin incremental preparation; each call advances one bounded stage.
    pub(crate) fn start_cooperative(self) -> CardPreparationTask {
        CardPreparationTask::new(self)
    }
}
