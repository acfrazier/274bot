use super::*;

#[derive(Debug, Clone, Copy, Default)]
pub(super) enum CatalogDiffPhase {
    #[default]
    Registry,
    RootSources,
    SiblingScan,
    SiblingSources,
    ShopDb,
    Analyze,
    FailedIndex,
    Removed,
    SortAdded,
    SortChanged,
    SortRemoved,
    Finish,
    Complete,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) enum CatalogAnalyzePhase {
    #[default]
    Start,
    Fingerprint,
    AddedHash,
    Unloadable,
    ParseCard,
}

#[derive(Debug)]
pub(super) struct CatalogAnalyzeState {
    pub(super) registration_index: usize,
    pub(super) path: PathBuf,
    pub(super) checked: CheckedLoad,
    pub(super) is_added: bool,
    pub(super) sha256: Option<String>,
    pub(super) addition: Option<CatalogAddedCard>,
}

#[derive(Debug, Default)]
pub(super) struct CatalogDiffWork {
    pub(super) phase: CatalogDiffPhase,
    pub(super) completed: u32,
    pub(super) used: usize,
    pub(super) source_limit: usize,
    pub(super) registry_index: Option<crate::library::rs2b0t_registry::RegistryIndex>,
    pub(super) registrations: Vec<script::card::RegistryCard>,
    pub(super) sources: HashMap<String, String>,
    pub(super) source_files: usize,
    pub(super) registration_index: usize,
    pub(super) source_iter: Option<std::collections::hash_map::IntoIter<String, String>>,
    pub(super) sibling_rels: HashSet<String>,
    pub(super) sibling_values_bytes: usize,
    pub(super) sibling_set_capacity: usize,
    pub(super) sibling_iter: Option<std::collections::hash_set::IntoIter<String>>,
    pub(super) shop_index: usize,
    pub(super) analyze_index: usize,
    pub(super) analyze_phase: CatalogAnalyzePhase,
    pub(super) analysis: Option<CatalogAnalyzeState>,
    pub(super) fingerprint_work: Option<PreparationFingerprintWork>,
    pub(super) unloadable_work: Option<FirstUnloadableWork>,
    pub(super) failed_indexes: Vec<usize>,
    pub(super) failed_index_fallback: bool,
    pub(super) removed_index: usize,
    pub(super) diff: Option<CatalogDiff>,
    pub(super) usage: Option<CatalogDiffUsage>,
}

impl CatalogDiffWork {
    pub(super) fn step(
        &mut self,
        snapshot: &CatalogPreparationSnapshot,
    ) -> Result<Option<(CatalogDiff, CatalogDiffUsage)>, CatalogWorkerError> {
        self.completed = self.completed.saturating_add(1);
        match self.phase {
            CatalogDiffPhase::Registry => self.read_registry(snapshot)?,
            CatalogDiffPhase::RootSources => self.read_root_source(snapshot)?,
            CatalogDiffPhase::SiblingScan => self.scan_siblings(snapshot.scratch_bytes())?,
            CatalogDiffPhase::SiblingSources => self.read_sibling_source(snapshot)?,
            CatalogDiffPhase::ShopDb => self.read_shop_db(snapshot)?,
            CatalogDiffPhase::Analyze => self.analyze_registration(snapshot)?,
            CatalogDiffPhase::FailedIndex => self.index_failures(snapshot.scratch_bytes())?,
            CatalogDiffPhase::Removed => self.add_removed(snapshot)?,
            CatalogDiffPhase::SortAdded
            | CatalogDiffPhase::SortChanged
            | CatalogDiffPhase::SortRemoved => self.sort_next(),
            CatalogDiffPhase::Finish | CatalogDiffPhase::Complete => return self.finish(),
        }
        Ok(None)
    }

    fn sort_next(&mut self) {
        let diff = self.diff.as_mut().expect("diff exists before sorting");
        match self.phase {
            CatalogDiffPhase::SortAdded => {
                diff.added.sort();
                self.phase = CatalogDiffPhase::SortChanged;
            }
            CatalogDiffPhase::SortChanged => {
                diff.changed.sort();
                self.phase = CatalogDiffPhase::SortRemoved;
            }
            _ => {
                diff.removed.sort();
                self.phase = CatalogDiffPhase::Finish;
            }
        }
    }

    fn finish(&mut self) -> Result<Option<(CatalogDiff, CatalogDiffUsage)>, CatalogWorkerError> {
        if matches!(self.phase, CatalogDiffPhase::Complete) {
            return Err(CatalogWorkerError::DiffCompletedMoreThanOnce);
        }
        let diff = self.diff.take().expect("diff exists at finish");
        let usage = self.usage.take().expect("diff usage exists at finish");
        ensure_catalog_diff_bound(&diff, usage.result_limit)?;
        self.phase = CatalogDiffPhase::Complete;
        Ok(Some((diff, usage)))
    }

    pub(super) fn read_registry(
        &mut self,
        snapshot: &CatalogPreparationSnapshot,
    ) -> Result<(), CatalogWorkerError> {
        self.source_limit = snapshot.source_limit();
        let (registry_index, registrations, used) =
            Self::read_catalog_registrations(&snapshot.root, self.source_limit)?;
        self.used = used;
        self.registry_index = Some(registry_index);
        self.registrations = registrations;
        let diff = CatalogDiff {
            added: Vec::new(),
            changed: Vec::new(),
            removed: Vec::new(),
            failed: Vec::new(),
            current_fingerprints: HashMap::new(),
            incoming: HashMap::new(),
        };
        self.usage = Some(CatalogDiffUsage::new(&diff, snapshot.result_bytes())?);
        self.diff = Some(diff);
        self.phase = CatalogDiffPhase::RootSources;
        Ok(())
    }

    // Parses the registry index and charges every registration against the
    // source limit; returns the index, its cards and the bytes charged so far.
    fn read_catalog_registrations(
        root: &Path,
        source_limit: usize,
    ) -> Result<
        (
            crate::library::rs2b0t_registry::RegistryIndex,
            Vec<script::card::RegistryCard>,
            usize,
        ),
        CatalogWorkerError,
    > {
        let index = crate::library::rs2b0t_registry::registry_index_path(root);
        let index_limit = source_limit.min(MAX_CATALOG_INDEX_BYTES);
        let index_ts = vault::read_regular_file(&index, index_limit as u64).map_err(|error| {
            CatalogWorkerError::Registry {
                path: index.display().to_string(),
                reason: error.to_string(),
            }
        })?;
        let mut used = index_ts.capacity();
        let registry_index = crate::library::rs2b0t_registry::RegistryIndex::parse(&index_ts)
            .map_err(|error| CatalogWorkerError::Registry {
                path: index.display().to_string(),
                reason: error,
            })?;
        let registrations =
            registry_index
                .registrations()
                .map_err(|error| CatalogWorkerError::Registry {
                    path: index.display().to_string(),
                    reason: error,
                })?;
        if registrations.len() > MAX_CATALOG_CARDS {
            return Err(CatalogWorkerError::TooManyRegistrations);
        }
        for card in &registrations {
            add_catalog_bytes(
                &mut used,
                registry_card_bytes(card).ok_or(CatalogWorkerError::RegistrySizeOverflow)?,
            )
            .map_err(|_| CatalogWorkerError::RegistryMetadataExceedsInputBound)?;
        }
        if used > source_limit {
            return Err(CatalogWorkerError::InputsExceedInputBound);
        }
        Ok((registry_index, registrations, used))
    }

    pub(super) fn read_root_source(
        &mut self,
        snapshot: &CatalogPreparationSnapshot,
    ) -> Result<(), CatalogWorkerError> {
        if self.registration_index >= self.registrations.len() {
            self.phase = CatalogDiffPhase::SiblingScan;
            self.source_iter = Some(std::mem::take(&mut self.sources).into_iter());
            return Ok(());
        }
        let registration = &self.registrations[self.registration_index];
        self.registration_index += 1;
        self.source_files = self.source_files.saturating_add(1);
        if self.source_files > MAX_CATALOG_FILES {
            return Err(CatalogWorkerError::TooManySourceFiles);
        }
        let Some(path) = script_file_path(&snapshot.root, &registration.rel_path) else {
            let failure = LoadFailure::capture(
                ScriptSource::Catalog,
                Path::new(&registration.rel_path),
                &registration.name,
                &format!("missing {}", registration.rel_path),
                None,
            );
            record_catalog_failure(&mut self.diff, &mut self.usage, failure)?;
            return Ok(());
        };
        match read_catalog_source(&path, &mut self.used, self.source_limit) {
            Ok(text) => add_catalog_source(
                &mut self.sources,
                &registration.rel_path,
                text,
                &mut self.used,
                self.source_limit,
            )
            .map_err(CatalogSourceError::into_worker_error),
            Err(CatalogSourceError::Aggregate) => Err(CatalogWorkerError::SourcesExceedInputBound),
            Err(CatalogSourceError::File(error)) => {
                let failure = LoadFailure::capture(
                    ScriptSource::Catalog,
                    &path,
                    &registration.name,
                    &error,
                    None,
                );
                record_catalog_failure(&mut self.diff, &mut self.usage, failure)
            }
        }
    }

    pub(super) fn scan_siblings(&mut self, scratch_limit: usize) -> Result<(), CatalogWorkerError> {
        let next_source = self.source_iter.as_mut().and_then(|iter| iter.next());
        let Some((relative, text)) = next_source else {
            self.source_iter = None;
            self.sibling_iter = Some(std::mem::take(&mut self.sibling_rels).into_iter());
            self.phase = CatalogDiffPhase::SiblingSources;
            return Ok(());
        };
        let siblings = crate::library::rs2b0t_registry::same_dir_import_rels(&relative, &text);
        if siblings.len() > MAX_PREPARATION_SIBLINGS {
            return Err(CatalogWorkerError::TooManySiblings { relative });
        }
        for sibling in siblings {
            let capacity = sibling.capacity();
            if !self.sibling_rels.insert(sibling) {
                continue;
            }
            add_catalog_bytes(&mut self.sibling_values_bytes, capacity)
                .map_err(|_| CatalogWorkerError::SiblingIndexSizeOverflow)?;
            self.sibling_set_capacity = self.sibling_rels.capacity();
            let set_bytes =
                catalog_map_storage_bytes(self.sibling_set_capacity, std::mem::size_of::<String>())
                    .ok_or(CatalogWorkerError::SiblingIndexSizeOverflow)?;
            let used_scratch = self
                .usage
                .as_ref()
                .expect("diff usage exists while scanning siblings")
                .bytes
                .checked_add(self.sibling_values_bytes)
                .and_then(|bytes| bytes.checked_add(set_bytes))
                .ok_or(CatalogWorkerError::SiblingIndexSizeOverflow)?;
            if used_scratch > scratch_limit {
                return Err(CatalogWorkerError::ScratchExceedsBound);
            }
            if self.sibling_rels.len() > MAX_CATALOG_FILES {
                return Err(CatalogWorkerError::TooManySiblingModules);
            }
        }
        self.sources.insert(relative, text);
        Ok(())
    }

    pub(super) fn read_sibling_source(
        &mut self,
        snapshot: &CatalogPreparationSnapshot,
    ) -> Result<(), CatalogWorkerError> {
        let Some(sibling) = self.sibling_iter.as_mut().and_then(|iter| iter.next()) else {
            self.sibling_iter = None;
            self.sibling_values_bytes = 0;
            self.sibling_set_capacity = 0;
            self.phase = CatalogDiffPhase::ShopDb;
            return Ok(());
        };
        if self.sources.contains_key(&sibling) {
            return Ok(());
        }
        self.source_files = self.source_files.saturating_add(1);
        if self.source_files > MAX_CATALOG_FILES {
            return Err(CatalogWorkerError::TooManySourceFiles);
        }
        let Some(path) = script_file_path(&snapshot.root, &sibling) else {
            return Ok(());
        };
        match read_catalog_source(&path, &mut self.used, self.source_limit) {
            Ok(text) => add_catalog_source(
                &mut self.sources,
                &sibling,
                text,
                &mut self.used,
                self.source_limit,
            )
            .map_err(CatalogSourceError::into_worker_error),
            Err(CatalogSourceError::Aggregate) => Err(CatalogWorkerError::SourcesExceedInputBound),
            Err(CatalogSourceError::File(_)) => Ok(()),
        }
    }

    pub(super) fn read_shop_db(
        &mut self,
        snapshot: &CatalogPreparationSnapshot,
    ) -> Result<(), CatalogWorkerError> {
        if self.sources.contains_key("./src/bot/data/shopdb.ts")
            || self.sources.contains_key("./src/bot/data/shopdb.js")
        {
            self.phase = CatalogDiffPhase::Analyze;
            self.analyze_index = 0;
            return Ok(());
        }
        let (relative, path) = match self.shop_index {
            0 => (
                "./src/bot/data/shopdb.ts",
                snapshot.root.join("src/bot/data/shopdb.ts"),
            ),
            1 => (
                "./src/bot/data/shopdb.js",
                snapshot.root.join("src/bot/data/shopdb.js"),
            ),
            _ => {
                self.phase = CatalogDiffPhase::Analyze;
                self.analyze_index = 0;
                return Ok(());
            }
        };
        self.shop_index += 1;
        if !path.exists() {
            return Ok(());
        }
        self.source_files = self.source_files.saturating_add(1);
        if self.source_files > MAX_CATALOG_FILES {
            return Err(CatalogWorkerError::TooManySourceFiles);
        }
        match read_catalog_source(&path, &mut self.used, self.source_limit) {
            Ok(text) => {
                add_catalog_source(
                    &mut self.sources,
                    relative,
                    text,
                    &mut self.used,
                    self.source_limit,
                )
                .map_err(CatalogSourceError::into_worker_error)?;
                self.phase = CatalogDiffPhase::Analyze;
                self.analyze_index = 0;
                Ok(())
            }
            Err(CatalogSourceError::Aggregate) => Err(CatalogWorkerError::SourcesExceedInputBound),
            Err(CatalogSourceError::File(_)) => Ok(()),
        }
    }

    pub(super) fn analyze_registration(
        &mut self,
        snapshot: &CatalogPreparationSnapshot,
    ) -> Result<(), CatalogWorkerError> {
        match self.analyze_phase {
            CatalogAnalyzePhase::Start => self.analyze_start(snapshot),
            CatalogAnalyzePhase::Fingerprint => self.analyze_fingerprint(snapshot),
            CatalogAnalyzePhase::AddedHash => self.analyze_added_hash(),
            CatalogAnalyzePhase::Unloadable => self.analyze_unloadable(),
            CatalogAnalyzePhase::ParseCard => self.analyze_parse_card(),
        }
    }

    fn analyze_start(
        &mut self,
        snapshot: &CatalogPreparationSnapshot,
    ) -> Result<(), CatalogWorkerError> {
        if self.analyze_index >= self.registrations.len() {
            self.release_sources();
            self.phase = CatalogDiffPhase::FailedIndex;
            return Ok(());
        }
        let registration_index = self.analyze_index;
        self.analyze_index += 1;
        match self.open_registration(snapshot, registration_index) {
            None => Ok(()),
            Some(failure) => record_catalog_failure(&mut self.diff, &mut self.usage, failure),
        }
    }

    /// Probe one registration's file and root source, then start its
    /// fingerprint. Returns the failure the caller records; `None` means the
    /// registration started, or was skipped because it is not bot-shaped.
    fn open_registration(
        &mut self,
        snapshot: &CatalogPreparationSnapshot,
        registration_index: usize,
    ) -> Option<LoadFailure> {
        let registration = &self.registrations[registration_index];
        let Some(path) = script_file_path(&snapshot.root, &registration.rel_path) else {
            return Some(LoadFailure::capture(
                ScriptSource::Catalog,
                Path::new(&registration.rel_path),
                &registration.name,
                &format!("missing {}", registration.rel_path),
                None,
            ));
        };
        let Some(origin) = self.sources.get(&registration.rel_path) else {
            return Some(LoadFailure::capture(
                ScriptSource::Catalog,
                &path,
                &registration.name,
                &format!("unreadable {}", path.display()),
                None,
            ));
        };
        let checked_origin = match check_origin(&path, origin) {
            Err(crate::library::prepare::OriginRefusal::NotBotShape) => return None,
            Err(refusal) => {
                return Some(catalog_bounded_failure(
                    &path,
                    &registration.name,
                    &refusal.to_string(),
                    origin,
                ));
            }
            Ok(checked) => checked,
        };
        let checked = checked_origin.checked();
        let fingerprint_work =
            match PreparationFingerprintWork::new(&path, origin, MAX_PREPARATION_SOURCE_BYTES) {
                Ok(work) => work,
                Err(error) => {
                    return Some(catalog_bounded_failure(
                        &path,
                        &registration.name,
                        &error,
                        origin,
                    ));
                }
            };
        self.analysis = Some(CatalogAnalyzeState {
            registration_index,
            path,
            checked,
            is_added: !snapshot.existing.contains_key(&registration.name),
            sha256: None,
            addition: None,
        });
        self.fingerprint_work = Some(fingerprint_work);
        self.analyze_phase = CatalogAnalyzePhase::Fingerprint;
        None
    }

    fn analyze_fingerprint(
        &mut self,
        snapshot: &CatalogPreparationSnapshot,
    ) -> Result<(), CatalogWorkerError> {
        let analysis = self
            .analysis
            .as_ref()
            .expect("registration analysis exists");
        let registration = &self.registrations[analysis.registration_index];
        let origin = self
            .sources
            .get(&registration.rel_path)
            .expect("root source exists during analysis");
        let fingerprint = match self
            .fingerprint_work
            .as_mut()
            .expect("fingerprint work exists")
            .step(origin)
        {
            Ok(Some(fingerprint)) => fingerprint,
            Ok(None) => return Ok(()),
            Err(error) => {
                let failure =
                    catalog_bounded_failure(&analysis.path, &registration.name, &error, origin);
                self.analysis = None;
                self.fingerprint_work = None;
                self.analyze_phase = CatalogAnalyzePhase::Start;
                return record_catalog_failure(&mut self.diff, &mut self.usage, failure);
            }
        };
        let identity_key = script::identity::card_identity_key(
            ScriptSource::Catalog,
            &analysis.path,
            &registration.name,
        );
        let is_changed = !analysis.is_added
            && snapshot.fingerprints.get(&identity_key).map(String::as_str)
                != Some(fingerprint.as_str());
        {
            let (diff, usage) = catalog_diff_and_usage(&mut self.diff, &mut self.usage)?;
            usage.set_fingerprint(diff, &registration.name, fingerprint)?;
        }
        self.fingerprint_work = None;
        if analysis.is_added {
            self.analyze_phase = CatalogAnalyzePhase::AddedHash;
        } else if is_changed {
            self.analyze_phase = CatalogAnalyzePhase::ParseCard;
        } else {
            self.analysis = None;
            self.analyze_phase = CatalogAnalyzePhase::Start;
        }
        Ok(())
    }

    fn analyze_added_hash(&mut self) -> Result<(), CatalogWorkerError> {
        let analysis = self
            .analysis
            .as_mut()
            .expect("registration analysis exists");
        let registration = &self.registrations[analysis.registration_index];
        let origin = self
            .sources
            .get(&registration.rel_path)
            .expect("root source exists during analysis");
        analysis.sha256 = Some(JsCache::origin_sha(origin.as_bytes()));
        let unloadable_work =
            match FirstUnloadableWork::new(origin, &analysis.path, MAX_PREPARATION_SOURCE_BYTES) {
                Ok(work) => work,
                Err(error) => {
                    let failure =
                        catalog_bounded_failure(&analysis.path, &registration.name, &error, origin);
                    self.analysis = None;
                    self.analyze_phase = CatalogAnalyzePhase::Start;
                    return record_catalog_failure(&mut self.diff, &mut self.usage, failure);
                }
            };
        self.unloadable_work = Some(unloadable_work);
        self.analyze_phase = CatalogAnalyzePhase::Unloadable;
        Ok(())
    }

    fn analyze_unloadable(&mut self) -> Result<(), CatalogWorkerError> {
        let analysis = self
            .analysis
            .as_ref()
            .expect("registration analysis exists");
        let registration = &self.registrations[analysis.registration_index];
        let origin = self
            .sources
            .get(&registration.rel_path)
            .expect("root source exists during analysis");
        let first_unloadable = match self
            .unloadable_work
            .as_mut()
            .expect("unloadable work exists")
            .step()
        {
            Ok(Some(first_unloadable)) => first_unloadable,
            Ok(None) => return Ok(()),
            Err(error) => {
                let failure =
                    catalog_bounded_failure(&analysis.path, &registration.name, &error, origin);
                self.analysis = None;
                self.unloadable_work = None;
                self.analyze_phase = CatalogAnalyzePhase::Start;
                return record_catalog_failure(&mut self.diff, &mut self.usage, failure);
            }
        };
        let analysis = self
            .analysis
            .as_mut()
            .expect("registration analysis exists");
        let sha256 = analysis.sha256.take().expect("added-card hash exists");
        let unloadable = first_unloadable.map(UnloadReason::UnsupportedImport);
        analysis.addition = Some(CatalogAddedCard {
            checked: analysis.checked,
            sha256,
            unloadable,
        });
        self.unloadable_work = None;
        self.analyze_phase = CatalogAnalyzePhase::ParseCard;
        Ok(())
    }

    fn analyze_parse_card(&mut self) -> Result<(), CatalogWorkerError> {
        let analysis = self.analysis.take().expect("registration analysis exists");
        let registration = &self.registrations[analysis.registration_index];
        let origin = self
            .sources
            .get(&registration.rel_path)
            .expect("root source exists during analysis");
        let card = self
            .registry_index
            .as_ref()
            .expect("registry index exists during analysis")
            .card_with_sources_bounded(
                &self.sources,
                &registration.name,
                MAX_PREPARATION_SOURCE_BYTES,
            )
            .map_err(|error| CatalogWorkerError::CardBounded {
                name: registration.name.clone(),
                reason: error,
            })?;
        let incoming = CatalogIncoming {
            card,
            path: analysis.path,
            origin: analysis.is_added.then(|| origin.clone()),
            addition: analysis.addition,
        };
        let list = if analysis.is_added {
            CatalogNameList::Added
        } else {
            CatalogNameList::Changed
        };
        let (diff, usage) = catalog_diff_and_usage(&mut self.diff, &mut self.usage)?;
        usage.push_name(diff, list, registration.name.clone())?;
        usage.set_incoming(diff, &registration.name, incoming)?;
        self.analyze_phase = CatalogAnalyzePhase::Start;
        Ok(())
    }

    pub(super) fn index_failures(
        &mut self,
        scratch_limit: usize,
    ) -> Result<(), CatalogWorkerError> {
        let diff = self.diff.as_ref().expect("diff exists before removals");
        let required = diff
            .failed
            .len()
            .checked_mul(std::mem::size_of::<usize>())
            .ok_or(CatalogWorkerError::FailureIndexSizeOverflow)?;
        if self
            .usage
            .as_ref()
            .expect("diff usage exists before removals")
            .bytes
            .checked_add(required)
            .is_some_and(|bytes| bytes <= scratch_limit)
        {
            self.failed_indexes = (0..diff.failed.len()).collect();
            self.failed_indexes.sort_unstable_by(|left, right| {
                diff.failed[*left].name.cmp(&diff.failed[*right].name)
            });
        } else {
            self.failed_index_fallback = true;
        }
        self.phase = CatalogDiffPhase::Removed;
        Ok(())
    }

    pub(super) fn add_removed(
        &mut self,
        snapshot: &CatalogPreparationSnapshot,
    ) -> Result<(), CatalogWorkerError> {
        if self.removed_index >= snapshot.existing.len() {
            self.failed_indexes = Vec::new();
            self.failed_index_fallback = false;
            self.phase = CatalogDiffPhase::SortAdded;
            return Ok(());
        }
        let name = snapshot
            .existing
            .keys()
            .nth(self.removed_index)
            .expect("existing card index is within map length");
        self.removed_index += 1;
        let should_remove = {
            let diff = self.diff.as_ref().expect("diff exists during removals");
            let not_failed = if self.failed_index_fallback {
                !diff
                    .failed
                    .iter()
                    .any(|failure| failure.name.as_str() == name.as_str())
            } else {
                self.failed_indexes
                    .binary_search_by(|index| diff.failed[*index].name.as_str().cmp(name.as_str()))
                    .is_err()
            };
            !diff.current_fingerprints.contains_key(name) && not_failed
        };
        if should_remove {
            let name = name.clone();
            let (diff, usage) = catalog_diff_and_usage(&mut self.diff, &mut self.usage)?;
            usage.push_name(diff, CatalogNameList::Removed, name)?;
        }
        Ok(())
    }

    pub(super) fn release_sources(&mut self) {
        self.registry_index = None;
        self.registrations = Vec::new();
        self.sources = HashMap::new();
        self.sibling_rels = HashSet::new();
        self.sibling_iter = None;
        self.sibling_values_bytes = 0;
        self.sibling_set_capacity = 0;
        self.used = 0;
        self.source_limit = 0;
    }
}

/// The bounded-hash failure every analysis phase records for one registration.
fn catalog_bounded_failure(path: &Path, name: &str, diagnostic: &str, origin: &str) -> LoadFailure {
    LoadFailure::capture_bounded(
        ScriptSource::Catalog,
        path,
        name,
        diagnostic,
        origin,
        MAX_PREPARATION_SOURCE_BYTES,
    )
}
