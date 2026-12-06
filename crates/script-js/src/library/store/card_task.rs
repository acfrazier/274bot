use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CardPreparationPhase {
    SourceLimit,
    ReadOrigin,
    FingerprintStart,
    Fingerprint,
    Settings,
    Shape,
    Cache,
    UnloadableStart,
    Unloadable,
    SiblingsStart,
    Siblings,
    FinalFingerprintStart,
    FinalFingerprint,
    FailureFingerprint,
    Finish,
    Complete,
}

// Keep the owned snapshot inline: boxing each card would add an allocation
// solely to shrink the already boxed preparation job's enum footprint.
#[expect(
    clippy::large_enum_variant,
    reason = "Keep the owned snapshot inline; boxing each card adds an allocation to the already boxed preparation job"
)]
#[derive(Debug)]
pub(super) enum CardTaskSnapshot {
    Owned(CardPreparationSnapshot),
    Shared(std::sync::Arc<CardPreparationSnapshot>),
}

impl std::ops::Deref for CardTaskSnapshot {
    type Target = CardPreparationSnapshot;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Owned(snapshot) => snapshot,
            Self::Shared(snapshot) => snapshot,
        }
    }
}

impl CardTaskSnapshot {
    pub(super) fn take_catalog_settings_schema(&mut self) -> Option<Vec<SettingDef>> {
        match self {
            Self::Owned(snapshot) => snapshot.catalog_settings_schema.take(),
            Self::Shared(snapshot) => {
                if let Some(unique) = std::sync::Arc::get_mut(snapshot) {
                    unique.catalog_settings_schema.take()
                } else {
                    snapshot.catalog_settings_schema.clone()
                }
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct CardPreparationTask {
    snapshot: CardTaskSnapshot,
    phase: CardPreparationPhase,
    source_limit: usize,
    origin: Option<String>,
    fingerprint_work: Option<PreparationFingerprintWork>,
    failure_work: Option<PreparationFingerprintWork>,
    pending_failure: Option<String>,
    settings_schema: Option<Vec<SettingDef>>,
    has_catalog_settings_schema: bool,
    checked: Option<CheckedOrigin>,
    meta: Option<CacheMeta>,
    cached: Option<CachedJs>,
    result_bytes: usize,
    unloadable_work: Option<FirstUnloadableWork>,
    unloadable: Option<UnloadReason>,
    siblings_work: Option<SiblingCompilationWork>,
    siblings: Option<Vec<(String, String)>>,
    fingerprint: Option<String>,
}

impl CardPreparationTask {
    pub(super) fn new(snapshot: CardPreparationSnapshot) -> Self {
        Self::with_snapshot(CardTaskSnapshot::Owned(snapshot))
    }

    pub(super) fn new_shared(snapshot: std::sync::Arc<CardPreparationSnapshot>) -> Self {
        Self::with_snapshot(CardTaskSnapshot::Shared(snapshot))
    }

    pub(super) fn with_snapshot(snapshot: CardTaskSnapshot) -> Self {
        let has_catalog_settings_schema = snapshot.catalog_settings_schema.is_some();
        Self {
            snapshot,
            phase: CardPreparationPhase::SourceLimit,
            source_limit: MAX_PREPARATION_SOURCE_BYTES,
            origin: None,
            fingerprint_work: None,
            failure_work: None,
            pending_failure: None,
            settings_schema: None,
            has_catalog_settings_schema,
            checked: None,
            meta: None,
            cached: None,
            result_bytes: 0,
            unloadable_work: None,
            unloadable: None,
            siblings_work: None,
            siblings: None,
            fingerprint: None,
        }
    }

    pub(crate) fn step(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        match self.phase {
            CardPreparationPhase::SourceLimit
            | CardPreparationPhase::ReadOrigin
            | CardPreparationPhase::FingerprintStart
            | CardPreparationPhase::Fingerprint
            | CardPreparationPhase::Shape
            | CardPreparationPhase::Settings
            | CardPreparationPhase::Cache => self.step_prepare(),
            CardPreparationPhase::UnloadableStart
            | CardPreparationPhase::Unloadable
            | CardPreparationPhase::SiblingsStart
            | CardPreparationPhase::Siblings
            | CardPreparationPhase::FinalFingerprintStart
            | CardPreparationPhase::FinalFingerprint => self.step_compile(),
            CardPreparationPhase::FailureFingerprint
            | CardPreparationPhase::Finish
            | CardPreparationPhase::Complete => self.step_finish(),
        }
    }

    fn step_prepare(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        match self.phase {
            CardPreparationPhase::SourceLimit => self.phase_source_limit(),
            CardPreparationPhase::ReadOrigin => self.phase_read_origin(),
            CardPreparationPhase::FingerprintStart => self.phase_fingerprint_start(),
            CardPreparationPhase::Fingerprint => self.phase_fingerprint(),
            CardPreparationPhase::Shape => self.phase_shape(),
            CardPreparationPhase::Settings => self.phase_settings(),
            CardPreparationPhase::Cache => self.phase_cache(),
            _ => unreachable!("phase is not in the prepare group"),
        }
    }

    fn step_compile(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        match self.phase {
            CardPreparationPhase::UnloadableStart => self.phase_unloadable_start(),
            CardPreparationPhase::Unloadable => self.phase_unloadable(),
            CardPreparationPhase::SiblingsStart => self.phase_siblings_start(),
            CardPreparationPhase::Siblings => self.phase_siblings(),
            CardPreparationPhase::FinalFingerprintStart => self.phase_final_fingerprint_start(),
            CardPreparationPhase::FinalFingerprint => self.phase_final_fingerprint(),
            _ => unreachable!("phase is not in the compile group"),
        }
    }

    fn step_finish(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        match self.phase {
            CardPreparationPhase::FailureFingerprint => self.phase_failure_fingerprint(),
            CardPreparationPhase::Finish => self.phase_finish(),
            CardPreparationPhase::Complete => self.phase_complete(),
            _ => unreachable!("phase is not in the finish group"),
        }
    }

    fn phase_source_limit(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        self.source_limit = match self.snapshot.source_limit() {
            Ok(source_limit) => source_limit,
            Err(error) => return self.begin_failure(error),
        };
        self.phase = CardPreparationPhase::ReadOrigin;
        Ok(None)
    }

    fn phase_read_origin(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        self.origin = match self.snapshot.read_origin(self.source_limit) {
            Ok(origin) => Some(origin),
            Err(error) => {
                return self.begin_failure(error);
            }
        };
        self.phase = CardPreparationPhase::FingerprintStart;
        Ok(None)
    }

    fn phase_fingerprint_start(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        let origin = self.origin.as_deref().expect("origin was read");
        self.fingerprint_work = match PreparationFingerprintWork::new(
            &self.snapshot.template.path,
            origin,
            self.source_limit,
        ) {
            Ok(work) => Some(work),
            Err(error) => {
                return self.begin_failure(error);
            }
        };
        self.phase = CardPreparationPhase::Fingerprint;
        Ok(None)
    }

    fn phase_fingerprint(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        let origin = self.origin.as_deref().expect("origin was read");
        match self
            .fingerprint_work
            .as_mut()
            .expect("fingerprint work exists")
            .step(origin)
        {
            Ok(None) => return Ok(None),
            Err(error) => {
                return self.begin_failure(error);
            }
            Ok(Some(fingerprint)) => {
                self.fingerprint_work = None;
                if self.snapshot.confirmation_fingerprint.as_deref() == Some(fingerprint.as_str()) {
                    self.phase = CardPreparationPhase::Complete;
                    return Ok(Some(CardPreparationOutcome::Confirmed));
                }
                if !self.snapshot.force_prepare
                    && self.snapshot.stored_fingerprint.as_deref() == Some(fingerprint.as_str())
                {
                    self.phase = CardPreparationPhase::Complete;
                    return Ok(Some(CardPreparationOutcome::Unchanged));
                }
                self.phase = CardPreparationPhase::Shape;
            }
        }
        Ok(None)
    }

    fn phase_settings(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        self.settings_schema = if let Some(schema) = self.snapshot.take_catalog_settings_schema() {
            Some(schema)
        } else {
            let origin = self.origin.as_deref().expect("origin was read");
            let result = match self.snapshot.template.source {
                ScriptSource::Catalog => catalog::resolve_catalog_settings_schema_bounded(
                    self.snapshot.catalog_root.as_deref(),
                    &self.snapshot.template.name,
                    &self.snapshot.template.path,
                    origin,
                    self.source_limit,
                ),
                ScriptSource::File | ScriptSource::Builtin => file_settings_schema(origin)
                    .map_err(|error| format!("{}: {error}", self.snapshot.template.name)),
            };
            match result {
                Ok(schema) => Some(schema),
                Err(error) => return self.begin_failure(error),
            }
        };
        self.phase = CardPreparationPhase::Cache;
        Ok(None)
    }

    fn phase_shape(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        let origin = self.origin.as_deref().expect("origin was read");
        let checked = match check_origin(&self.snapshot.template.path, origin) {
            Ok(checked) => checked,
            Err(refusal) => {
                let error = EntryRefusal::Origin(refusal).message(&self.snapshot.template.name);
                return self.begin_failure(error);
            }
        };
        self.checked = Some(checked);
        self.phase = CardPreparationPhase::Settings;
        Ok(None)
    }

    fn phase_cache(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        let origin = self.origin.as_deref().expect("origin was read");
        let checked = self.checked.as_ref().expect("origin was checked");
        let cache = JsCache::new(self.snapshot.cache_root.clone());
        let meta = cache_meta(checked.checked(), self.snapshot.template.source);
        let object = cache.object_path(
            CacheRole::Entry,
            &self.snapshot.template.path,
            &JsCache::origin_sha(origin.as_bytes()),
        );
        if std::fs::metadata(&object)
            .is_ok_and(|metadata| metadata.len() > MAX_PREPARATION_RESULT_BYTES as u64)
        {
            return self.begin_failure("cached JavaScript exceeds the 16 MiB result limit".into());
        }
        let cached = match cache.get_or_compile(
            CacheRole::Entry,
            &self.snapshot.template.path,
            origin,
            checked.execution(origin),
            meta.clone(),
        ) {
            Ok(cached) => cached,
            Err(error) => {
                let error = format!("{}: {error}", self.snapshot.template.name);
                return self.begin_failure(error);
            }
        };
        let result_bytes = match self.cached_result_bytes(origin, cached.js.capacity()) {
            Ok(bytes) => bytes,
            Err(error) => return self.begin_failure(error),
        };
        self.result_bytes = result_bytes;
        self.meta = Some(meta);
        self.cached = Some(cached);
        self.phase = CardPreparationPhase::UnloadableStart;
        Ok(None)
    }

    fn cached_result_bytes(&self, origin: &str, js_capacity: usize) -> Result<usize, String> {
        let limit_error = || "prepared card exceeds the 16 MiB result limit".to_string();
        let mut result_bytes = self
            .snapshot
            .template
            .retained_bytes()
            .and_then(|bytes| bytes.checked_add(origin.len()))
            .and_then(|bytes| bytes.checked_add(js_capacity))
            .ok_or_else(limit_error)?;
        if self.has_catalog_settings_schema {
            if let Some(schema) = &self.settings_schema {
                if add_schema_bytes(&mut result_bytes, schema, schema.capacity()).is_none() {
                    return Err(limit_error());
                }
            }
        }
        if result_bytes > MAX_PREPARATION_RESULT_BYTES {
            return Err(limit_error());
        }
        Ok(result_bytes)
    }

    fn phase_unloadable_start(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        let origin = self.origin.as_deref().expect("origin was read");
        self.unloadable_work =
            match FirstUnloadableWork::new(origin, &self.snapshot.template.path, self.source_limit)
            {
                Ok(work) => Some(work),
                Err(error) => {
                    return self.begin_failure(error);
                }
            };
        self.phase = CardPreparationPhase::Unloadable;
        Ok(None)
    }

    fn phase_unloadable(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        let first_unloadable = match self
            .unloadable_work
            .as_mut()
            .expect("unloadable work exists")
            .step()
        {
            Ok(None) => return Ok(None),
            Ok(Some(first_unloadable)) => first_unloadable,
            Err(error) => {
                return self.begin_failure(error);
            }
        };
        let unloadable = first_unloadable.map(UnloadReason::UnsupportedImport);
        if !self.snapshot.allow_unloadable {
            if let Some(reason) = &unloadable {
                return self.begin_failure(reason.failure_diagnostic());
            }
        }
        self.unloadable = unloadable;
        self.unloadable_work = None;
        self.phase = CardPreparationPhase::SiblingsStart;
        Ok(None)
    }

    fn phase_siblings_start(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        let origin = self.origin.as_deref().expect("origin was read");
        let work = match SiblingCompilationWork::new(
            &self.snapshot.template.path,
            origin,
            JsCache::new(self.snapshot.cache_root.clone()),
            self.meta.clone().expect("cache metadata exists"),
            self.result_bytes,
            self.source_limit,
        ) {
            Ok(work) => work,
            Err(error) => {
                return self.begin_failure(error);
            }
        };
        self.siblings_work = Some(work);
        self.phase = CardPreparationPhase::Siblings;
        Ok(None)
    }

    fn phase_siblings(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        match self
            .siblings_work
            .as_mut()
            .expect("sibling work exists")
            .step()
        {
            Ok(None) => return Ok(None),
            Ok(Some(siblings)) => {
                self.siblings = Some(siblings);
                self.siblings_work = None;
                self.phase = CardPreparationPhase::FinalFingerprintStart;
            }
            Err(error) => {
                return self.begin_failure(error);
            }
        }
        Ok(None)
    }

    fn phase_final_fingerprint_start(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        let origin = self.origin.as_deref().expect("origin was read");
        self.fingerprint_work = match PreparationFingerprintWork::new(
            &self.snapshot.template.path,
            origin,
            self.source_limit,
        ) {
            Ok(work) => Some(work),
            Err(error) => {
                return self.begin_failure(error);
            }
        };
        self.phase = CardPreparationPhase::FinalFingerprint;
        Ok(None)
    }

    fn phase_final_fingerprint(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        let origin = self.origin.as_deref().expect("origin was read");
        match self
            .fingerprint_work
            .as_mut()
            .expect("final fingerprint work exists")
            .step(origin)
        {
            Ok(None) => return Ok(None),
            Err(error) => {
                return self.begin_failure(error);
            }
            Ok(Some(fingerprint)) => {
                let Some(result_bytes) = self.result_bytes.checked_add(fingerprint.capacity())
                else {
                    return self
                        .begin_failure("prepared card exceeds the 16 MiB result limit".into());
                };
                if result_bytes > MAX_PREPARATION_RESULT_BYTES {
                    return self
                        .begin_failure("prepared card exceeds the 16 MiB result limit".into());
                }
                self.result_bytes = result_bytes;
                self.fingerprint = Some(fingerprint);
                self.fingerprint_work = None;
                self.phase = CardPreparationPhase::Finish;
            }
        }
        Ok(None)
    }

    fn phase_failure_fingerprint(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        let origin = self.origin.as_deref().expect("failed source exists");
        match self
            .failure_work
            .as_mut()
            .expect("failure fingerprint work exists")
            .step(origin)
        {
            Ok(None) => Ok(None),
            Ok(Some(fingerprint)) => {
                let error = self.pending_failure.take().expect("failure is pending");
                Ok(Some(self.finish_failure(error, fingerprint)))
            }
            Err(_) => {
                let error = self.pending_failure.take().expect("failure is pending");
                Ok(Some(self.finish_failure(error, String::new())))
            }
        }
    }

    fn phase_finish(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        let cached = self.cached.take().expect("cached card exists");
        let card = self.snapshot.template.build(
            self.origin.take().expect("origin was read"),
            CompiledEntry {
                origin: self.checked.take().expect("origin was checked"),
                cached,
            },
            self.settings_schema
                .take()
                .expect("settings schema was resolved"),
            self.unloadable.take(),
        );
        let prepared = PreparedCard {
            card,
            siblings: self.siblings.take().expect("siblings were compiled"),
            fingerprint: self
                .fingerprint
                .take()
                .expect("final fingerprint was computed"),
        };
        self.phase = CardPreparationPhase::Complete;
        Ok(Some(CardPreparationOutcome::Prepared(prepared)))
    }

    fn phase_complete(&mut self) -> Result<Option<CardPreparationOutcome>, String> {
        Err("card preparation task is already complete".into())
    }

    pub(super) fn begin_failure(
        &mut self,
        error: String,
    ) -> Result<Option<CardPreparationOutcome>, String> {
        let Some(origin) = self.origin.as_deref() else {
            self.phase = CardPreparationPhase::Complete;
            return Ok(Some(self.snapshot.failed_outcome(
                error,
                None,
                self.source_limit,
            )));
        };
        match PreparationFingerprintWork::new(
            &self.snapshot.template.path,
            origin,
            self.source_limit,
        ) {
            Ok(work) => {
                self.pending_failure = Some(error);
                self.failure_work = Some(work);
                self.phase = CardPreparationPhase::FailureFingerprint;
                Ok(None)
            }
            Err(_) => Ok(Some(self.finish_failure(error, String::new()))),
        }
    }

    pub(super) fn finish_failure(
        &mut self,
        error: String,
        fingerprint: String,
    ) -> CardPreparationOutcome {
        let failure = LoadFailure::capture_with_fingerprint(
            self.snapshot.template.source,
            &self.snapshot.template.path,
            &self.snapshot.template.name,
            &error,
            fingerprint,
        );
        self.phase = CardPreparationPhase::Complete;
        CardPreparationOutcome::Failed { error, failure }
    }
}
