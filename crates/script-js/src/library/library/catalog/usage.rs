use super::*;

pub(super) enum CatalogSourceError {
    File(String),
    Aggregate,
}

impl CatalogSourceError {
    pub(super) fn into_worker_error(self) -> CatalogWorkerError {
        match self {
            Self::Aggregate => CatalogWorkerError::SourcesExceedBoundedInputLimit,
            Self::File(reason) => CatalogWorkerError::SourceFile { reason },
        }
    }
}

impl CatalogSourceError {
    pub(super) fn message(self) -> String {
        match self {
            Self::File(error) => error,
            Self::Aggregate => "catalog sources exceed the bounded input limit".into(),
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct CatalogDiffUsage {
    pub(super) bytes: usize,
    pub(super) added_capacity: usize,
    pub(super) changed_capacity: usize,
    pub(super) removed_capacity: usize,
    pub(super) failed_capacity: usize,
    pub(super) fingerprints_capacity: usize,
    pub(super) incoming_capacity: usize,
    pub(super) result_limit: usize,
}

impl CatalogDiffUsage {
    pub(super) fn new(diff: &CatalogDiff, result_limit: usize) -> Result<Self, CatalogWorkerError> {
        let mut usage = Self {
            bytes: std::mem::size_of::<CatalogDiff>(),
            result_limit,
            ..Self::default()
        };
        usage.sync_capacities(diff)?;
        for failure in &diff.failed {
            usage.add(
                load_failure_retained_bytes(failure)
                    .ok_or(CatalogWorkerError::FailureSizeOverflow)?,
            )?;
        }
        usage.ensure_bound()?;
        Ok(usage)
    }

    pub(super) fn add(&mut self, bytes: usize) -> Result<(), CatalogWorkerError> {
        add_catalog_bytes(&mut self.bytes, bytes).map_err(|_| CatalogWorkerError::DiffSizeOverflow)
    }

    pub(super) fn replace(&mut self, old: usize, new: usize) -> Result<(), CatalogWorkerError> {
        if new >= old {
            self.add(new - old)
        } else {
            self.bytes = self
                .bytes
                .checked_sub(old - new)
                .ok_or(CatalogWorkerError::DiffSizeUnderflow)?;
            Ok(())
        }
    }

    pub(super) fn sync_vec_capacity(
        &mut self,
        previous: usize,
        current: usize,
        item_bytes: usize,
    ) -> Result<usize, CatalogWorkerError> {
        let old_bytes = previous
            .checked_mul(item_bytes)
            .ok_or(CatalogWorkerError::DiffSizeOverflow)?;
        let new_bytes = current
            .checked_mul(item_bytes)
            .ok_or(CatalogWorkerError::DiffSizeOverflow)?;
        self.replace(old_bytes, new_bytes)?;
        Ok(current)
    }

    pub(super) fn sync_map_capacity(
        &mut self,
        previous: usize,
        current: usize,
        item_bytes: usize,
    ) -> Result<usize, CatalogWorkerError> {
        let old_bytes = catalog_map_storage_bytes(previous, item_bytes)
            .ok_or(CatalogWorkerError::DiffSizeOverflow)?;
        let new_bytes = catalog_map_storage_bytes(current, item_bytes)
            .ok_or(CatalogWorkerError::DiffSizeOverflow)?;
        self.replace(old_bytes, new_bytes)?;
        Ok(current)
    }

    pub(super) fn sync_capacities(&mut self, diff: &CatalogDiff) -> Result<(), CatalogWorkerError> {
        self.added_capacity = self.sync_vec_capacity(
            self.added_capacity,
            diff.added.capacity(),
            std::mem::size_of::<String>(),
        )?;
        self.changed_capacity = self.sync_vec_capacity(
            self.changed_capacity,
            diff.changed.capacity(),
            std::mem::size_of::<String>(),
        )?;
        self.removed_capacity = self.sync_vec_capacity(
            self.removed_capacity,
            diff.removed.capacity(),
            std::mem::size_of::<String>(),
        )?;
        self.failed_capacity = self.sync_vec_capacity(
            self.failed_capacity,
            diff.failed.capacity(),
            std::mem::size_of::<LoadFailure>(),
        )?;
        self.fingerprints_capacity = self.sync_map_capacity(
            self.fingerprints_capacity,
            diff.current_fingerprints.capacity(),
            std::mem::size_of::<(String, String)>(),
        )?;
        self.incoming_capacity = self.sync_map_capacity(
            self.incoming_capacity,
            diff.incoming.capacity(),
            std::mem::size_of::<(String, CatalogIncoming)>(),
        )?;
        Ok(())
    }

    pub(super) fn ensure_bound(&self) -> Result<(), CatalogWorkerError> {
        if self.bytes > self.result_limit {
            Err(CatalogWorkerError::DiffExceedsResultBound)
        } else {
            Ok(())
        }
    }

    pub(super) fn push_name(
        &mut self,
        diff: &mut CatalogDiff,
        list: CatalogNameList,
        name: String,
    ) -> Result<(), CatalogWorkerError> {
        let item_bytes = name.capacity();
        match list {
            CatalogNameList::Added => diff.added.push(name),
            CatalogNameList::Changed => diff.changed.push(name),
            CatalogNameList::Removed => diff.removed.push(name),
        }
        self.sync_capacities(diff)?;
        self.add(item_bytes)?;
        self.ensure_bound()
    }

    pub(super) fn push_failure(
        &mut self,
        diff: &mut CatalogDiff,
        failure: LoadFailure,
    ) -> Result<(), CatalogWorkerError> {
        let bytes =
            load_failure_retained_bytes(&failure).ok_or(CatalogWorkerError::FailureSizeOverflow)?;
        diff.failed.push(failure);
        self.sync_capacities(diff)?;
        self.add(bytes)?;
        self.ensure_bound()
    }

    pub(super) fn set_fingerprint(
        &mut self,
        diff: &mut CatalogDiff,
        name: &str,
        fingerprint: String,
    ) -> Result<(), CatalogWorkerError> {
        let old_bytes = match diff.current_fingerprints.get_key_value(name) {
            Some((key, value)) => key
                .capacity()
                .checked_add(value.capacity())
                .ok_or(CatalogWorkerError::DiffSizeOverflow)?,
            None => 0,
        };
        diff.current_fingerprints
            .insert(name.to_owned(), fingerprint);
        let new_bytes = diff
            .current_fingerprints
            .get_key_value(name)
            .and_then(|(key, value)| key.capacity().checked_add(value.capacity()))
            .ok_or(CatalogWorkerError::FingerprintInsertionDisappeared)?;
        self.replace(old_bytes, new_bytes)?;
        self.sync_capacities(diff)?;
        self.ensure_bound()
    }

    pub(super) fn set_incoming(
        &mut self,
        diff: &mut CatalogDiff,
        name: &str,
        incoming: CatalogIncoming,
    ) -> Result<(), CatalogWorkerError> {
        let old_bytes = match diff.incoming.get_key_value(name) {
            Some((key, value)) => key
                .capacity()
                .checked_add(
                    catalog_incoming_bytes(value).ok_or(CatalogWorkerError::DiffSizeOverflow)?,
                )
                .ok_or(CatalogWorkerError::DiffSizeOverflow)?,
            None => 0,
        };
        diff.incoming.insert(name.to_owned(), incoming);
        let new_bytes = match diff.incoming.get_key_value(name) {
            Some((key, value)) => key
                .capacity()
                .checked_add(
                    catalog_incoming_bytes(value).ok_or(CatalogWorkerError::DiffSizeOverflow)?,
                )
                .ok_or(CatalogWorkerError::DiffSizeOverflow)?,
            None => return Err(CatalogWorkerError::IncomingInsertionDisappeared),
        };
        self.replace(old_bytes, new_bytes)?;
        self.sync_capacities(diff)?;
        self.ensure_bound()
    }

    pub(super) fn remove_fingerprint(
        &mut self,
        diff: &mut CatalogDiff,
        name: &str,
    ) -> Result<(), CatalogWorkerError> {
        let bytes = match diff.current_fingerprints.get_key_value(name) {
            Some((key, value)) => key
                .capacity()
                .checked_add(value.capacity())
                .ok_or(CatalogWorkerError::DiffSizeOverflow)?,
            None => 0,
        };
        diff.current_fingerprints.remove(name);
        self.replace(bytes, 0)?;
        self.ensure_bound()
    }

    pub(super) fn remove_incoming(
        &mut self,
        diff: &mut CatalogDiff,
        name: &str,
    ) -> Result<(), CatalogWorkerError> {
        let bytes = match diff.incoming.get_key_value(name) {
            Some((key, value)) => key
                .capacity()
                .checked_add(
                    catalog_incoming_bytes(value).ok_or(CatalogWorkerError::DiffSizeOverflow)?,
                )
                .ok_or(CatalogWorkerError::DiffSizeOverflow)?,
            None => 0,
        };
        diff.incoming.remove(name);
        self.replace(bytes, 0)?;
        self.ensure_bound()
    }

    pub(super) fn remove_changed_names(
        &mut self,
        diff: &mut CatalogDiff,
        unchanged: &[usize],
    ) -> Result<(), CatalogWorkerError> {
        let mut removed = 0usize;
        for index in unchanged {
            if let Some(name) = diff.changed.get(*index) {
                add_catalog_bytes(&mut removed, name.capacity())
                    .map_err(|_| CatalogWorkerError::DiffSizeOverflow)?;
            }
        }
        self.replace(removed, 0)?;
        let mut unchanged_pos = 0;
        let mut changed_pos = 0;
        diff.changed.retain(|_| {
            let is_unchanged = unchanged.get(unchanged_pos).copied() == Some(changed_pos);
            if is_unchanged {
                unchanged_pos += 1;
            }
            changed_pos += 1;
            !is_unchanged
        });
        self.ensure_bound()
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum CatalogNameList {
    Added,
    Changed,
    Removed,
}

pub(super) fn catalog_incoming_bytes(incoming: &CatalogIncoming) -> Option<usize> {
    let card_bytes = registry_card_bytes(&incoming.card)?
        .checked_sub(std::mem::size_of::<script::card::RegistryCard>())?;
    let mut bytes = card_bytes.checked_add(incoming.path.as_os_str().len())?;
    if let Some(origin) = &incoming.origin {
        bytes = bytes.checked_add(origin.capacity())?;
    }
    if let Some(addition) = &incoming.addition {
        bytes = bytes.checked_add(addition.sha256.capacity())?;
        if let Some(unloadable) = &addition.unloadable {
            bytes = bytes.checked_add(unloadable.retained_bytes())?;
        }
    }
    Some(bytes)
}
