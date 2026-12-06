//! Loading and reloading the Path registry source.

use api::selected::ClientRevision;
use script::preparation::{self, PreparationInput, PreparationKind};
use script::quester::path::PathDocument;
use script::quester::registry::{self, FolderSource};
use std::path::{Path, PathBuf};

/// Load the currently published Path bytes. `reload_quester_path_source`
/// decides whether that snapshot is bundled or supplied by a folder.
pub fn load_quester_path_document(quest: &str) -> Result<(PathDocument, &'static str), String> {
    let paths = registry::snapshot();
    let source = paths.path_source(quest).label();
    let bytes = paths
        .bytes(quest)
        .ok_or_else(|| format!("{quest} is not available from the {source} Path registry"))?;
    let path: PathDocument =
        serde_json::from_slice(bytes.as_ref()).map_err(|error| format!("{quest}: {error}"))?;
    if path.id.0.as_ref() != quest {
        return Err(format!(
            "Path registry returned id {:?} for requested {quest}",
            path.id.0
        ));
    }
    Ok((path, source))
}

/// Publish one source in the existing Path registry and ensure it serves the
/// requested id. An explicitly supplied folder must contain that Path rather
/// than silently falling back to the embedded index.
pub fn reload_quester_path_source(
    quest: &str,
    folder: Option<&Path>,
) -> Result<&'static str, String> {
    let source = folder_source(folder)?;
    let previous = registry::source();
    registry::set_source(source.clone());
    let loaded = reload_registry(quest, &source);
    if loaded.is_err() {
        registry::set_source(previous);
    }
    loaded
}

/// Explain why a folder Path did not load: its own compile diagnostics when the
/// registry rejected the file, otherwise a missing file.
fn folder_path_missing(
    quest: &str,
    folder: &std::path::Path,
    diagnostics: &[script::quester::registry::PathDiagnostic],
) -> String {
    use std::fmt::Write as _;

    let mut own = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic_is_quest(diagnostic, quest));
    let Some(first) = own.next() else {
        return format!(
            "{quest} is not present in QUESTER_PATH_DIR {} ({} other Path diagnostics)",
            folder.display(),
            diagnostics.len()
        );
    };
    let mut message = format!(
        "{quest} in QUESTER_PATH_DIR {} failed to compile: {first}",
        folder.display()
    );
    for diagnostic in own {
        write!(message, "; {diagnostic}").expect("writing to a String cannot fail");
    }
    message
}

/// The folder source for an explicitly supplied directory, or the default.
fn folder_source(folder: Option<&Path>) -> Result<FolderSource, String> {
    let Some(folder) = folder else {
        return Ok(FolderSource::default());
    };
    if !folder.is_absolute() || !folder.is_dir() {
        return Err(format!(
            "QUESTER_PATH_DIR must be an absolute directory: {}",
            folder.display()
        ));
    }
    Ok(FolderSource {
        enabled: true,
        folder: folder.to_owned(),
    })
}

/// The navigation pack lease from `WORLD_NAV_PACK`/`NAV_PACK`, for folder
/// sources that enable navigation.
fn nav_pack_lease(enabled: bool) -> Result<Option<nav_planner::contract::NavLease>, String> {
    if !enabled {
        return Ok(None);
    }
    let pack = std::env::var_os("WORLD_NAV_PACK")
        .or_else(|| std::env::var_os("NAV_PACK"))
        .map(PathBuf::from);
    let Some(pack) = pack else {
        return Ok(None);
    };
    let bytes = std::fs::read(&pack)
        .map_err(|error| format!("read navigation pack {}: {error}", pack.display()))?;
    let world = nav_planner::world::NavWorld::from_bytes(&bytes)
        .map_err(|error| format!("load navigation pack {}: {error}", pack.display()))?;
    let lease = nav_planner::contract::NavLease::wrap(std::sync::Arc::new(world))
        .map_err(|error| format!("bind navigation catalog: {error:?}"))?;
    Ok(Some(lease))
}

/// The selected R289 game data, prepared in a worker.
fn selected_data() -> Result<std::sync::Arc<api::game_data::SelectedGameData>, String> {
    let selected = preparation::submit(
        PreparationKind::Catalogue,
        api::identity::Scope::Process,
        PreparationInput::new(289, 0, 2 * 1024 * 1024, 2 * 1024 * 1024)
            .map_err(|error| format!("selected data charge: {error}"))?,
        |_| api::game_data::for_revision(ClientRevision::R289),
    )
    .map_err(|error| format!("selected data worker: {error}"))?
    .join()
    .map_err(|error| format!("selected data worker: {error}"))?
    .map_err(|error| format!("selected R289 data: {error}"))?;
    Ok(selected)
}

/// Publish `source` in the existing registry and confirm it serves `quest`.
fn reload_registry(quest: &str, source: &FolderSource) -> Result<&'static str, String> {
    let nav = nav_pack_lease(source.enabled)?;
    let selected = selected_data()?;
    let data = std::sync::Arc::clone(&selected);
    use script::preparation::CooperativePreparationStep as Step;
    use script::quester::registry::RegistryPreparation;
    let input = PreparationInput::new(290, 64 * 1024 * 1024, 32 * 1024 * 1024, 32 * 1024 * 1024)
        .map_err(|error| format!("Path registry charge: {error}"))?
        .with_quester_registry_actions();
    let preparation_source = source.clone();
    let mut preparation = None;
    let mut actions = 0_u32;
    let worker = preparation::submit_cooperative(
        PreparationKind::Catalogue,
        api::identity::Scope::Process,
        input,
        move |worker| {
            actions = actions
                .checked_add(1)
                .expect("bounded registry action count");
            if preparation.is_none() {
                match RegistryPreparation::from_source_without_catalog(
                    preparation_source.clone(),
                    std::sync::Arc::clone(&data),
                    nav.clone(),
                ) {
                    Ok(candidate) => preparation = Some(candidate),
                    Err(error) => {
                        return Step::Complete {
                            output: Err(error),
                            completed: actions,
                            total: Some(actions),
                        };
                    }
                }
            }
            match preparation
                .as_mut()
                .expect("registry preparation initialized")
                .step(worker)
            {
                Ok(Some(prepared)) => Step::Complete {
                    output: Ok(prepared),
                    completed: actions,
                    total: Some(actions),
                },
                Ok(None) => Step::Continue {
                    completed: actions,
                    total: None,
                },
                Err(error) => Step::Complete {
                    output: Err(error),
                    completed: actions,
                    total: Some(actions),
                },
            }
        },
    )
    .map_err(|error| format!("Path registry worker: {error}"))?;
    commit_served(quest, source, worker)
}

/// Commit the prepared registry snapshot and confirm it serves `quest`.
fn commit_served(
    quest: &str,
    source: &FolderSource,
    worker: script::preparation::PreparedTask<
        Result<script::quester::registry::PreparedRegistry, script::quester::compile::CompileError>,
    >,
) -> Result<&'static str, String> {
    let identity = worker.identity();
    let prepared = worker
        .join()
        .map_err(|error| format!("Path registry worker: {error}"))?
        .map_err(|error| format!("Path registry reload: {error:?}"))?;
    let loaded = registry::commit_snapshot(prepared, identity, identity)
        .map_err(|error| format!("Path registry reload: {error:?}"))?;
    let path_source = loaded.path_source(quest);
    if loaded.bytes(quest).is_none() {
        return Err(format!(
            "{quest} is not served by the {} Path registry",
            if source.enabled { "folder" } else { "embedded" }
        ));
    }
    if source.enabled
        && !matches!(
            path_source,
            script::quester::registry::PathSource::Folder
                | script::quester::registry::PathSource::Draft
        )
    {
        return Err(folder_path_missing(
            quest,
            &source.folder,
            loaded.diagnostics(),
        ));
    }
    Ok(path_source.label())
}

/// Whether `diagnostic`'s file stem is this quest's own file.
fn diagnostic_is_quest(
    diagnostic: &script::quester::registry::PathDiagnostic,
    quest: &str,
) -> bool {
    diagnostic.file.file_stem().and_then(|stem| stem.to_str()) == Some(quest)
}
