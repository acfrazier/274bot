use super::*;

pub(super) fn read_catalog_source(
    path: &Path,
    used: &mut usize,
    limit: usize,
) -> Result<String, CatalogSourceError> {
    let metadata =
        std::fs::metadata(path).map_err(|error| CatalogSourceError::File(error.to_string()))?;
    if !metadata.is_file() {
        return Err(CatalogSourceError::File("not a regular file".into()));
    }
    let size = usize::try_from(metadata.len())
        .map_err(|_| CatalogSourceError::File("catalog source size overflow".into()))?;
    if size > MAX_SOURCE_BYTES as usize {
        return Err(CatalogSourceError::File(
            "catalog source exceeds the 8 MiB file bound".into(),
        ));
    }
    let remaining = limit.saturating_sub(*used);
    if size > remaining {
        return Err(CatalogSourceError::Aggregate);
    }
    let text = vault::read_regular_file(path, remaining as u64)
        .map_err(|error| CatalogSourceError::File(error.to_string()))?;
    add_catalog_bytes(used, text.capacity()).map_err(|_| CatalogSourceError::Aggregate)?;
    if *used > limit {
        return Err(CatalogSourceError::Aggregate);
    }
    Ok(text)
}

pub(super) fn add_catalog_source(
    sources: &mut HashMap<String, String>,
    relative: &str,
    text: String,
    used: &mut usize,
    limit: usize,
) -> Result<(), CatalogSourceError> {
    if sources.contains_key(relative) {
        return Ok(());
    }
    let overhead = relative
        .len()
        .checked_add(std::mem::size_of::<(String, String)>())
        .and_then(|bytes| bytes.checked_add(128))
        .ok_or(CatalogSourceError::Aggregate)?;
    if overhead > limit.saturating_sub(*used) {
        return Err(CatalogSourceError::Aggregate);
    }
    *used += overhead;
    sources.insert(relative.to_string(), text);
    Ok(())
}

pub(super) fn complete_catalog_sources_bounded(
    root: &Path,
    sources: &mut HashMap<String, String>,
    used: &mut usize,
    source_limit: usize,
    source_files: &mut usize,
) -> Result<(), String> {
    read_curated_data_modules(root, sources, used, source_limit, source_files)?;
    let sibling_rels = collect_sibling_rels(sources)?;
    read_missing_siblings(
        root,
        sources,
        used,
        source_limit,
        source_files,
        sibling_rels,
    )?;
    read_shopdb_fallback(root, sources, used, source_limit, source_files)
}

fn collect_sibling_rels(sources: &HashMap<String, String>) -> Result<HashSet<String>, String> {
    let mut sibling_rels = HashSet::new();
    for (relative, text) in sources.iter() {
        let siblings = crate::library::rs2b0t_registry::same_dir_import_rels(relative, text);
        if siblings.len() > MAX_PREPARATION_SIBLINGS {
            return Err(format!(
                "catalog source {relative} has more than 128 sibling modules"
            ));
        }
        for sibling in siblings {
            sibling_rels.insert(sibling);
            if sibling_rels.len() > MAX_CATALOG_FILES {
                return Err("catalog source graph exceeds 8192 sibling modules".into());
            }
        }
    }
    Ok(sibling_rels)
}

fn read_missing_siblings(
    root: &Path,
    sources: &mut HashMap<String, String>,
    used: &mut usize,
    source_limit: usize,
    source_files: &mut usize,
    sibling_rels: HashSet<String>,
) -> Result<(), String> {
    for sibling in sibling_rels {
        if sources.contains_key(&sibling) {
            continue;
        }
        count_catalog_source_file(source_files)?;
        let Some(path) = script_file_path(root, &sibling) else {
            continue;
        };
        read_catalog_source_into(&path, &sibling, sources, used, source_limit)?;
    }
    Ok(())
}

fn read_shopdb_fallback(
    root: &Path,
    sources: &mut HashMap<String, String>,
    used: &mut usize,
    source_limit: usize,
    source_files: &mut usize,
) -> Result<(), String> {
    if sources.contains_key("./src/bot/data/shopdb.ts")
        || sources.contains_key("./src/bot/data/shopdb.js")
    {
        return Ok(());
    }
    for (relative, path) in [
        (
            "./src/bot/data/shopdb.ts",
            root.join("src/bot/data/shopdb.ts"),
        ),
        (
            "./src/bot/data/shopdb.js",
            root.join("src/bot/data/shopdb.js"),
        ),
    ] {
        if !path.exists() {
            continue;
        }
        count_catalog_source_file(source_files)?;
        if read_catalog_source_into(&path, relative, sources, used, source_limit)? {
            break;
        }
    }
    Ok(())
}

/// Read the curated rs2b0t data tables a catalog source imports. They are no
/// longer embedded shims, so a card that imports one needs its source present
/// in the catalog snapshot. Curated imports are `../`-relative (e.g.
/// `../../data/fishingLocations.js`); each resolves to `src/bot/<rel>` under
/// the catalog root, preferring the `.ts` twin. Bounded and charged like the
/// other catalog reads.
fn read_curated_data_modules(
    root: &Path,
    sources: &mut HashMap<String, String>,
    used: &mut usize,
    source_limit: usize,
    source_files: &mut usize,
) -> Result<(), String> {
    let mut curated_rels: HashSet<String> = HashSet::new();
    for text in sources.values() {
        for spec in crate::library::shape::scan_curated_data_js_imports(text) {
            if let Some(rel) = crate::library::shape::curated_data_module_rel(&spec) {
                if curated_rels.insert(rel) && curated_rels.len() > MAX_CATALOG_FILES {
                    return Err("catalog source graph exceeds 8192 curated modules".into());
                }
            }
        }
    }
    for rel in curated_rels {
        read_one_curated_data_module(root, &rel, sources, used, source_limit, source_files)?;
    }
    Ok(())
}

/// Read one curated data table (`rel` like `data/woodcuttingLocations.js`)
/// from `src/bot/<stem>.ts` or `.js` under the catalog root. Skips tables
/// already in the snapshot; a table absent from the catalog is left out (the
/// loader then fails closed at load with `Module not found`).
fn read_one_curated_data_module(
    root: &Path,
    rel: &str,
    sources: &mut HashMap<String, String>,
    used: &mut usize,
    source_limit: usize,
    source_files: &mut usize,
) -> Result<(), String> {
    let stem = rel.strip_suffix(".js").unwrap_or(rel);
    for ext in [".ts", ".js"] {
        let relative = format!("./src/bot/{stem}{ext}");
        if sources.contains_key(&relative) {
            return Ok(());
        }
        let path = root.join(format!("src/bot/{stem}{ext}"));
        if !path.exists() {
            continue;
        }
        count_catalog_source_file(source_files)?;
        if read_catalog_source_into(&path, &relative, sources, used, source_limit)? {
            return Ok(());
        }
    }
    Ok(())
}

fn count_catalog_source_file(source_files: &mut usize) -> Result<(), String> {
    *source_files = source_files.saturating_add(1);
    if *source_files > MAX_CATALOG_FILES {
        return Err("catalog source graph exceeds 8192 files".into());
    }
    Ok(())
}

fn read_catalog_source_into(
    path: &Path,
    relative: &str,
    sources: &mut HashMap<String, String>,
    used: &mut usize,
    source_limit: usize,
) -> Result<bool, String> {
    match read_catalog_source(path, used, source_limit) {
        Ok(text) => {
            add_catalog_source(sources, relative, text, used, source_limit)
                .map_err(|error| error.message())?;
            Ok(true)
        }
        Err(CatalogSourceError::Aggregate) => {
            Err("catalog sources exceed the bounded input limit".into())
        }
        Err(CatalogSourceError::File(_)) => Ok(false),
    }
}

pub(in crate::library::store) fn resolve_catalog_settings_schema_bounded(
    catalog_root: Option<&Path>,
    name: &str,
    card_path: &Path,
    candidate_origin: &str,
    source_limit: usize,
) -> Result<Vec<script::card::SettingDef>, String> {
    let root =
        catalog_root.ok_or_else(|| format!("catalog {name}: registry root is unavailable"))?;
    let (registry_index, registrations, index_capacity) =
        read_resolve_registry(root, source_limit)?;
    let registered = find_registered_card(root, name, card_path, &registrations)?;
    let mut used = charge_resolve_inputs(
        index_capacity,
        candidate_origin,
        &registrations,
        source_limit,
    )?;
    let (mut sources, mut source_files) = collect_resolve_sources(
        root,
        &registrations,
        registered,
        candidate_origin,
        &mut used,
        source_limit,
    )?;
    complete_catalog_sources_bounded(
        root,
        &mut sources,
        &mut used,
        source_limit,
        &mut source_files,
    )?;
    drop(registrations);
    registry_index
        .card_with_sources_bounded(&sources, name, source_limit)
        .map(|card| card.settings_schema)
        .map_err(|error| format!("catalog {name}: {error}"))
}

fn read_resolve_registry(
    root: &Path,
    source_limit: usize,
) -> Result<
    (
        crate::library::rs2b0t_registry::RegistryIndex,
        Vec<script::card::RegistryCard>,
        usize,
    ),
    String,
> {
    let index = crate::library::rs2b0t_registry::registry_index_path(root);
    let index_limit = source_limit.min(MAX_CATALOG_INDEX_BYTES);
    let index_ts = vault::read_regular_file(&index, index_limit as u64)
        .map_err(|error| format!("$RS2B0T registry {}: {error}", index.display()))?;
    let index_capacity = index_ts.capacity();
    let registry_index = crate::library::rs2b0t_registry::RegistryIndex::parse(&index_ts)
        .map_err(|error| format!("$RS2B0T registry {}: {error}", index.display()))?;
    let registrations = registry_index
        .registrations()
        .map_err(|error| format!("$RS2B0T registry {}: {error}", index.display()))?;
    if registrations.len() > MAX_CATALOG_CARDS {
        return Err("catalog has more than 4096 registrations".into());
    }
    Ok((registry_index, registrations, index_capacity))
}

fn find_registered_card<'a>(
    root: &Path,
    name: &str,
    card_path: &Path,
    registrations: &'a [script::card::RegistryCard],
) -> Result<&'a script::card::RegistryCard, String> {
    let registered = registrations
        .iter()
        .find(|card| card.name == name)
        .ok_or_else(|| format!("catalog {name}: registry entry no longer exists"))?;
    let registered_path = script_file_path(root, &registered.rel_path)
        .ok_or_else(|| format!("catalog {name}: registry source path is invalid"))?;
    if registered_path != card_path {
        return Err(format!(
            "catalog {name}: registry source path changed; refresh the catalog before preparing"
        ));
    }
    Ok(registered)
}

fn charge_resolve_inputs(
    index_capacity: usize,
    candidate_origin: &str,
    registrations: &[script::card::RegistryCard],
    source_limit: usize,
) -> Result<usize, String> {
    let mut used = index_capacity;
    add_catalog_bytes(&mut used, candidate_origin.len())
        .map_err(|_| "catalog preparation source bound overflow")?;
    for card in registrations {
        add_catalog_bytes(
            &mut used,
            registry_card_bytes(card).ok_or("catalog registry metadata size overflow")?,
        )
        .map_err(|_| "catalog registry metadata size overflow")?;
    }
    if used > source_limit {
        return Err("catalog inputs exceed the 8 MiB preparation bound".into());
    }
    Ok(used)
}

fn collect_resolve_sources(
    root: &Path,
    registrations: &[script::card::RegistryCard],
    registered: &script::card::RegistryCard,
    candidate_origin: &str,
    used: &mut usize,
    source_limit: usize,
) -> Result<(HashMap<String, String>, usize), String> {
    let mut sources = HashMap::new();
    let source_files = registrations.len();
    for card in registrations {
        if sources.contains_key(&card.rel_path) {
            continue;
        }
        if card.rel_path == registered.rel_path {
            let text = candidate_origin.to_string();
            add_catalog_bytes(used, text.capacity())
                .map_err(|_| "catalog inputs exceed the 8 MiB preparation bound")?;
            add_catalog_source(&mut sources, &card.rel_path, text, used, source_limit)
                .map_err(|error| error.message())?;
            continue;
        }
        let Some(path) = script_file_path(root, &card.rel_path) else {
            continue;
        };
        match read_catalog_source(&path, used, source_limit) {
            Ok(text) => add_catalog_source(&mut sources, &card.rel_path, text, used, source_limit)
                .map_err(|error| error.message())?,
            Err(CatalogSourceError::Aggregate) => {
                return Err("catalog inputs exceed the 8 MiB preparation bound".into());
            }
            Err(CatalogSourceError::File(_)) => {}
        }
    }
    Ok((sources, source_files))
}
