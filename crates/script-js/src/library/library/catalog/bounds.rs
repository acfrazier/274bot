use super::*;

// Keep one maximum-size bounded card source plus metadata room for a first
// fill, then scale with measured index and retained origins.
pub(super) fn catalog_source_budget(
    measured: usize,
    snapshot: usize,
) -> Result<usize, CatalogSnapshotError> {
    let growth = measured
        .checked_mul(CATALOG_SOURCE_GROWTH_FACTOR)
        .and_then(|bytes| bytes.checked_add(MIN_CATALOG_SOURCE_BUDGET_BYTES))
        .ok_or(CatalogSnapshotError::SourceChargeOverflow)?;
    let available = MAX_CATALOG_INPUT_BYTES
        .checked_sub(snapshot)
        .ok_or(CatalogSnapshotError::SnapshotExceedsInputBound)?;
    Ok(growth.min(MAX_CATALOG_SOURCE_BYTES).min(available))
}

// A single card preparation needs the same minimum scratch as its bounded
// result; larger catalog input scales scratch up to the catalogue hard cap.
pub(super) fn catalog_scratch_budget(source_limit: usize) -> Result<usize, CatalogSnapshotError> {
    let derived = source_limit
        .checked_mul(CATALOG_SCRATCH_GROWTH_FACTOR)
        .ok_or(CatalogSnapshotError::ScratchChargeOverflow)?;
    Ok(derived.clamp(MAX_PREPARATION_RESULT_BYTES, MAX_CATALOG_SCRATCH_BYTES))
}

// Keep one card result possible for a small catalog and scale room for more
// output with measured source input, never past the catalog result ceiling.
pub(super) fn catalog_result_budget(source_limit: usize) -> Result<usize, CatalogSnapshotError> {
    let derived = source_limit
        .checked_mul(CATALOG_RESULT_GROWTH_FACTOR)
        .ok_or(CatalogSnapshotError::ResultChargeOverflow)?;
    Ok(derived.clamp(MAX_PREPARATION_RESULT_BYTES, MAX_CATALOG_RESULT_BYTES))
}

pub(super) fn add_catalog_bytes(total: &mut usize, bytes: usize) -> Result<(), ()> {
    *total = total.checked_add(bytes).ok_or(())?;
    Ok(())
}

pub(super) fn catalog_map_storage_bytes(capacity: usize, entry_bytes: usize) -> Option<usize> {
    capacity
        .checked_mul(entry_bytes.checked_add(1)?)?
        .checked_mul(2)
}

pub(super) fn ensure_catalog_diff_bound(
    diff: &CatalogDiff,
    result_limit: usize,
) -> Result<(), CatalogWorkerError> {
    if diff
        .retained_bytes()
        .is_none_or(|bytes| bytes > result_limit)
    {
        Err(CatalogWorkerError::DiffExceedsResultBound)
    } else {
        Ok(())
    }
}

pub(super) fn registry_card_bytes(card: &script::card::RegistryCard) -> Option<usize> {
    let mut bytes = std::mem::size_of::<script::card::RegistryCard>();
    for value in [
        &card.name,
        &card.rel_path,
        &card.description,
        &card.category,
        &card.version,
    ] {
        add_catalog_bytes(&mut bytes, value.capacity()).ok()?;
    }
    tags_bytes(&mut bytes, &card.tags, card.tags.capacity())?;
    add_schema_bytes(
        &mut bytes,
        &card.settings_schema,
        card.settings_schema.capacity(),
    )?;
    Some(bytes)
}

// Tag storage: the tag slots plus each tag's text.
fn tags_bytes(bytes: &mut usize, tags: &[String], capacity: usize) -> Option<()> {
    add_catalog_bytes(bytes, capacity.checked_mul(std::mem::size_of::<String>())?).ok()?;
    for tag in tags {
        add_catalog_bytes(bytes, tag.capacity()).ok()?;
    }
    Some(())
}

// Sibling storage: the pair slots plus each relative path and source text.
fn sibling_pairs_bytes(
    bytes: &mut usize,
    siblings: &[(String, String)],
    capacity: usize,
) -> Option<()> {
    add_catalog_bytes(
        bytes,
        capacity.checked_mul(std::mem::size_of::<(String, String)>())?,
    )
    .ok()?;
    for (relative, source) in siblings {
        add_catalog_bytes(bytes, relative.capacity()).ok()?;
        add_catalog_bytes(bytes, source.capacity()).ok()?;
    }
    Some(())
}

pub(super) fn load_failure_retained_bytes(failure: &LoadFailure) -> Option<usize> {
    let mut bytes = 0usize;
    for retained in [
        failure.identity_key.capacity(),
        failure.name.capacity(),
        failure.path.as_os_str().len(),
        failure.diagnostic.capacity(),
        failure.fingerprint.capacity(),
    ] {
        add_catalog_bytes(&mut bytes, retained).ok()?;
    }
    if let Some(sibling) = &failure.sibling {
        add_catalog_bytes(&mut bytes, sibling.capacity()).ok()?;
    }
    Some(bytes)
}

pub(super) fn prepared_card_retained_bytes(prepared: &PreparedCard) -> Option<usize> {
    let card = &prepared.card;
    let mut bytes = 0usize;
    for retained in [
        card.name.capacity(),
        card.path.as_os_str().len(),
        card.origin.capacity(),
        card.js.capacity(),
        card.sha256.capacity(),
        card.description.capacity(),
        card.category.capacity(),
        prepared.fingerprint.capacity(),
    ] {
        add_catalog_bytes(&mut bytes, retained).ok()?;
    }
    tags_bytes(&mut bytes, &card.tags, card.tags.capacity())?;
    add_schema_bytes(
        &mut bytes,
        &card.settings_schema,
        card.settings_schema.capacity(),
    )?;
    if let Some(unloadable) = &card.unloadable {
        add_catalog_bytes(&mut bytes, unloadable.retained_bytes()).ok()?;
    }
    sibling_pairs_bytes(&mut bytes, &prepared.siblings, prepared.siblings.capacity())?;
    Some(bytes)
}
