use super::*;

#[derive(Debug, Clone, Copy, Default)]
pub(super) enum CatalogPreparationPhase {
    #[default]
    Diff,
    Candidates,
    Cleanup,
    Compact,
    Finish,
    Complete,
}

#[derive(Debug, Default)]
pub(super) struct CatalogPreparationWork {
    pub(super) phase: CatalogPreparationPhase,
    pub(super) completed: u32,
    pub(super) diff_work: CatalogDiffWork,
    pub(super) candidates: Option<CatalogCandidateWork>,
}

impl CatalogPreparationWork {
    pub(super) fn step(
        &mut self,
        snapshot: &CatalogPreparationSnapshot,
    ) -> Result<Option<CatalogPreparationResult>, CatalogWorkerError> {
        self.completed = self.completed.saturating_add(1);
        match self.phase {
            CatalogPreparationPhase::Diff => {
                if let Some((diff, usage)) = self.diff_work.step(snapshot)? {
                    self.candidates = Some(CatalogCandidateWork::new(
                        diff,
                        usage,
                        snapshot.scratch_bytes(),
                    )?);
                    self.phase = CatalogPreparationPhase::Candidates;
                }
            }
            CatalogPreparationPhase::Candidates => {
                let candidates = self
                    .candidates
                    .as_mut()
                    .expect("candidate state exists after diff");
                if !candidates.prepare_next(snapshot)? {
                    self.phase = CatalogPreparationPhase::Cleanup;
                }
            }
            CatalogPreparationPhase::Cleanup => {
                let candidates = self
                    .candidates
                    .as_mut()
                    .expect("candidate state exists during cleanup");
                if !candidates.cleanup_next(snapshot)? {
                    self.phase = CatalogPreparationPhase::Compact;
                }
            }
            CatalogPreparationPhase::Compact => {
                let candidates = self
                    .candidates
                    .as_mut()
                    .expect("candidate state exists during compaction");
                candidates.compact_changed()?;
                self.phase = CatalogPreparationPhase::Finish;
            }
            CatalogPreparationPhase::Finish => {
                let candidates = self
                    .candidates
                    .take()
                    .expect("candidate state exists at completion");
                candidates.ensure_result_bound()?;
                self.phase = CatalogPreparationPhase::Complete;
                return Ok(Some(CatalogPreparationResult {
                    diff: candidates.diff,
                    prepared: candidates.prepared,
                    warmed: candidates.warmed,
                    prepare_failed: candidates.prepare_failed,
                }));
            }
            CatalogPreparationPhase::Complete => {
                return Err(CatalogWorkerError::PreparationCompletedMoreThanOnce);
            }
        }
        Ok(None)
    }
}

#[derive(Debug)]
pub(super) struct CatalogCandidateWork {
    pub(super) diff: CatalogDiff,
    pub(super) usage: CatalogDiffUsage,
    pub(super) changed_len: usize,
    pub(super) candidate_count: usize,
    pub(super) candidate_index: usize,
    pub(super) card_task: Option<CardPreparationTask>,
    pub(super) card_task_index: usize,
    pub(super) card_task_is_added: bool,
    pub(super) prepared: Vec<PreparedCard>,
    pub(super) warmed: Vec<PreparedCard>,
    pub(super) prepare_failed: Vec<LoadFailure>,
    pub(super) unchanged_changed: Vec<usize>,
    pub(super) cleanup_index: usize,
    pub(super) result_bytes: usize,
    pub(super) result_limit: usize,
    pub(super) scratch_limit: usize,
}

impl CatalogCandidateWork {
    pub(super) fn new(
        diff: CatalogDiff,
        usage: CatalogDiffUsage,
        scratch_limit: usize,
    ) -> Result<Self, CatalogWorkerError> {
        let changed_len = diff.changed.len();
        let added_len = diff.added.len();
        let candidate_count = changed_len
            .checked_add(added_len)
            .ok_or(CatalogWorkerError::CandidateCountOverflow)?;
        let prepared = Vec::with_capacity(changed_len);
        let warmed = Vec::with_capacity(added_len);
        let prepare_failed = Vec::with_capacity(candidate_count);
        let unchanged_changed = Vec::new();
        let mut result_bytes = usage.bytes;
        add_catalog_bytes(
            &mut result_bytes,
            std::mem::size_of::<CatalogPreparationResult>()
                .checked_sub(std::mem::size_of::<CatalogDiff>())
                .ok_or(CatalogWorkerError::ResultSizeOverflow)?,
        )
        .map_err(|_| CatalogWorkerError::ResultSizeOverflow)?;
        for capacity in [prepared.capacity(), warmed.capacity()] {
            add_catalog_bytes(
                &mut result_bytes,
                capacity
                    .checked_mul(std::mem::size_of::<PreparedCard>())
                    .ok_or(CatalogWorkerError::ResultSizeOverflow)?,
            )
            .map_err(|_| CatalogWorkerError::ResultSizeOverflow)?;
        }
        add_catalog_bytes(
            &mut result_bytes,
            prepare_failed
                .capacity()
                .checked_mul(std::mem::size_of::<LoadFailure>())
                .ok_or(CatalogWorkerError::ResultSizeOverflow)?,
        )
        .map_err(|_| CatalogWorkerError::ResultSizeOverflow)?;
        let result_limit = usage.result_limit;
        let work = Self {
            diff,
            usage,
            changed_len,
            candidate_count,
            candidate_index: 0,
            card_task: None,
            card_task_index: 0,
            card_task_is_added: false,
            prepared,
            warmed,
            prepare_failed,
            unchanged_changed,
            cleanup_index: 0,
            result_bytes,
            result_limit,
            scratch_limit,
        };
        work.ensure_result_bound()?;
        work.ensure_scratch_bound()?;
        Ok(work)
    }

    pub(super) fn prepare_next(
        &mut self,
        snapshot: &CatalogPreparationSnapshot,
    ) -> Result<bool, CatalogWorkerError> {
        if let Some(card_task) = self.card_task.as_mut() {
            let outcome = card_task
                .step()
                .map_err(|_| CatalogWorkerError::CardTaskAlreadyComplete)?;
            let Some(outcome) = outcome else {
                return Ok(true);
            };
            self.finish_card_task(outcome)?;
            return Ok(true);
        }
        self.start_next_candidate(snapshot)
    }

    fn finish_card_task(
        &mut self,
        outcome: CardPreparationOutcome,
    ) -> Result<(), CatalogWorkerError> {
        let index = self.card_task_index;
        let is_added = self.card_task_is_added;
        self.card_task = None;
        match outcome {
            CardPreparationOutcome::Prepared(card) => {
                self.push_prepared(card, is_added)?;
            }
            CardPreparationOutcome::Failed { failure, .. } => {
                self.push_failure(failure)?;
            }
            CardPreparationOutcome::Unchanged if !is_added => {
                self.unchanged_changed.push(index);
                self.ensure_scratch_bound()?;
            }
            CardPreparationOutcome::Unchanged | CardPreparationOutcome::Confirmed => {}
        }
        Ok(())
    }

    fn start_next_candidate(
        &mut self,
        snapshot: &CatalogPreparationSnapshot,
    ) -> Result<bool, CatalogWorkerError> {
        if self.candidate_index >= self.candidate_count {
            return Ok(false);
        }
        let index = self.candidate_index;
        self.candidate_index += 1;
        let is_added = index >= self.changed_len;
        let name = self.candidate_name(index, is_added);
        let card_snapshot = self.card_snapshot_for(snapshot, &name, is_added)?;
        self.card_task_index = index;
        self.card_task_is_added = is_added;
        self.card_task = Some(card_snapshot.start_cooperative());
        Ok(true)
    }

    fn candidate_name(&self, index: usize, is_added: bool) -> String {
        if is_added {
            self.diff.added[index - self.changed_len].clone()
        } else {
            self.diff.changed[index].clone()
        }
    }

    fn card_snapshot_for(
        &self,
        snapshot: &CatalogPreparationSnapshot,
        name: &str,
        is_added: bool,
    ) -> Result<CardPreparationSnapshot, CatalogWorkerError> {
        let incoming = self.diff.incoming.get(name).ok_or_else(|| {
            CatalogWorkerError::ParsedRegistrationMissing {
                name: name.to_string(),
            }
        })?;
        let path = incoming.path.clone();
        let template = if is_added {
            CardPreparationTemplate::from_registry_card(&incoming.card, path.clone())
        } else {
            snapshot.existing.get(name).cloned().ok_or_else(|| {
                CatalogWorkerError::ExistingSnapshotMissing {
                    name: name.to_string(),
                }
            })?
        };
        let identity_key = script::identity::card_identity_key(ScriptSource::Catalog, &path, name);
        Ok(CardPreparationSnapshot {
            template,
            cache_root: snapshot.cache_root.clone(),
            catalog_root: Some(snapshot.root.clone()),
            stored_fingerprint: snapshot.fingerprints.get(&identity_key).cloned(),
            confirmation_fingerprint: None,
            catalog_settings_schema: Some(incoming.card.settings_schema.clone()),
            source_limit_override: Some(snapshot.source_limit()),
            allow_unloadable: false,
            force_prepare: false,
        })
    }

    pub(super) fn push_prepared(
        &mut self,
        card: PreparedCard,
        is_added: bool,
    ) -> Result<(), CatalogWorkerError> {
        let retained = prepared_card_retained_bytes(&card)
            .ok_or(CatalogWorkerError::PreparedCardSizeOverflow)?;
        let (capacity, next_capacity) = if is_added {
            let capacity = self.warmed.capacity();
            if self.warmed.len() == capacity {
                self.warmed.reserve(1);
            }
            (capacity, self.warmed.capacity())
        } else {
            let capacity = self.prepared.capacity();
            if self.prepared.len() == capacity {
                self.prepared.reserve(1);
            }
            (capacity, self.prepared.capacity())
        };
        let item_size = std::mem::size_of::<PreparedCard>();
        self.replace_result_bytes(
            capacity
                .checked_mul(item_size)
                .ok_or(CatalogWorkerError::ResultSizeOverflow)?,
            next_capacity
                .checked_mul(item_size)
                .ok_or(CatalogWorkerError::ResultSizeOverflow)?,
        )?;
        self.add_result_bytes(retained)?;
        self.ensure_result_bound()?;
        self.ensure_scratch_bound()?;
        if is_added {
            self.warmed.push(card);
        } else {
            self.prepared.push(card);
        }
        Ok(())
    }

    pub(super) fn push_failure(&mut self, failure: LoadFailure) -> Result<(), CatalogWorkerError> {
        let retained =
            load_failure_retained_bytes(&failure).ok_or(CatalogWorkerError::FailureSizeOverflow)?;
        let capacity = self.prepare_failed.capacity();
        if self.prepare_failed.len() == capacity {
            self.prepare_failed.reserve(1);
        }
        self.replace_result_bytes(
            capacity
                .checked_mul(std::mem::size_of::<LoadFailure>())
                .ok_or(CatalogWorkerError::ResultSizeOverflow)?,
            self.prepare_failed
                .capacity()
                .checked_mul(std::mem::size_of::<LoadFailure>())
                .ok_or(CatalogWorkerError::ResultSizeOverflow)?,
        )?;
        self.add_result_bytes(retained)?;
        self.ensure_result_bound()?;
        self.ensure_scratch_bound()?;
        self.prepare_failed.push(failure);
        Ok(())
    }

    pub(super) fn cleanup_next(
        &mut self,
        snapshot: &CatalogPreparationSnapshot,
    ) -> Result<bool, CatalogWorkerError> {
        let Some(index) = self.unchanged_changed.get(self.cleanup_index).copied() else {
            return Ok(false);
        };
        self.cleanup_index += 1;
        let name = self
            .diff
            .changed
            .get(index)
            .cloned()
            .ok_or(CatalogWorkerError::UnchangedCandidateIndexInvalid)?;
        let stored = self.diff.incoming.get(&name).map(|incoming| {
            let identity_key =
                script::identity::card_identity_key(ScriptSource::Catalog, &incoming.path, &name);
            snapshot.fingerprints.get(&identity_key).cloned()
        });
        let before = self.usage.bytes;
        if let Some(stored) = stored {
            if let Some(fingerprint) = stored {
                if self.diff.current_fingerprints.contains_key(&name) {
                    self.usage
                        .set_fingerprint(&mut self.diff, &name, fingerprint)?;
                }
            } else {
                self.usage.remove_fingerprint(&mut self.diff, &name)?;
            }
            self.usage.remove_incoming(&mut self.diff, &name)?;
        }
        self.adjust_for_diff_usage(before)?;
        Ok(true)
    }

    pub(super) fn compact_changed(&mut self) -> Result<(), CatalogWorkerError> {
        let before = self.usage.bytes;
        self.usage
            .remove_changed_names(&mut self.diff, &self.unchanged_changed)?;
        self.adjust_for_diff_usage(before)?;
        self.unchanged_changed = Vec::new();
        self.ensure_result_bound()?;
        self.ensure_scratch_bound()
    }

    pub(super) fn adjust_for_diff_usage(
        &mut self,
        before: usize,
    ) -> Result<(), CatalogWorkerError> {
        self.replace_result_bytes(before, self.usage.bytes)?;
        self.ensure_result_bound()
    }

    pub(super) fn replace_result_bytes(
        &mut self,
        old: usize,
        new: usize,
    ) -> Result<(), CatalogWorkerError> {
        if new >= old {
            self.add_result_bytes(new - old)
        } else {
            self.result_bytes = self
                .result_bytes
                .checked_sub(old - new)
                .ok_or(CatalogWorkerError::ResultSizeUnderflow)?;
            Ok(())
        }
    }

    pub(super) fn add_result_bytes(&mut self, bytes: usize) -> Result<(), CatalogWorkerError> {
        add_catalog_bytes(&mut self.result_bytes, bytes)
            .map_err(|_| CatalogWorkerError::ResultSizeOverflow)
    }

    pub(super) fn ensure_result_bound(&self) -> Result<(), CatalogWorkerError> {
        if self.result_bytes > self.result_limit {
            Err(CatalogWorkerError::PreparedResultExceedsBound)
        } else {
            Ok(())
        }
    }

    pub(super) fn ensure_scratch_bound(&self) -> Result<(), CatalogWorkerError> {
        let unchanged_bytes = self
            .unchanged_changed
            .capacity()
            .checked_mul(std::mem::size_of::<usize>())
            .ok_or(CatalogWorkerError::ScratchSizeOverflow)?;
        let scratch = self
            .result_bytes
            .checked_add(unchanged_bytes)
            .ok_or(CatalogWorkerError::ScratchSizeOverflow)?;
        if scratch > self.scratch_limit {
            Err(CatalogWorkerError::ScratchExceedsBound)
        } else {
            Ok(())
        }
    }
}

pub(super) fn catalog_diff_and_usage<'a>(
    diff: &'a mut Option<CatalogDiff>,
    usage: &'a mut Option<CatalogDiffUsage>,
) -> Result<(&'a mut CatalogDiff, &'a mut CatalogDiffUsage), CatalogWorkerError> {
    match (diff.as_mut(), usage.as_mut()) {
        (Some(diff), Some(usage)) => Ok((diff, usage)),
        _ => Err(CatalogWorkerError::DiffStateUnavailable),
    }
}

pub(super) fn record_catalog_failure(
    diff: &mut Option<CatalogDiff>,
    usage: &mut Option<CatalogDiffUsage>,
    failure: LoadFailure,
) -> Result<(), CatalogWorkerError> {
    let (Some(diff), Some(usage)) = (diff.as_mut(), usage.as_mut()) else {
        return Err(CatalogWorkerError::DiffStateUnavailable);
    };
    usage.push_failure(diff, failure)
}
